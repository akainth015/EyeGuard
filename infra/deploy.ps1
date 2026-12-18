<#
.SYNOPSIS
    Deploys the mesh stacks: the code bucket (and hosted zone), then the Lambda function behind CloudFront.

.DESCRIPTION
    Deploy order matters twice. The function reads its code from the foundation stack's bucket, so that
    stack deploys first and the script seeds the object with a placeholder if it is missing. And when a
    domain is requested, the certificate validates in the hosted zone, which cannot succeed until the
    registrar delegates the subdomain - the script checks that before asking CloudFormation to wait on it.

    Code publishing is the `mesh lambda` workflow's job, not this script's: it needs no Docker and no
    local Linux toolchain.

.EXAMPLE
    ./deploy.ps1 -Stage dev
    ./deploy.ps1 -Stage dev -Domain eyeguard.akainth.me -AlertEmail me@example.com
#>
param(
    [string]$Stage = "dev",
    [string]$Domain = "",
    [string]$AlertEmail = "",
    # Reserved concurrency for the function. 1 keeps the mesh in one execution environment; 0 drops the
    # reservation, which an account whose Lambda concurrency limit is still 10 needs: reserving anything
    # would take unreserved concurrency below the 10 Lambda insists on.
    [int]$ReservedConcurrency = 1,
    # cloudfront (default) puts a distribution in front of the function; function-url serves the function's
    # own HTTPS URL instead, for an account CloudFront has not verified yet.
    [string]$Ingress = "cloudfront",
    [string]$Profile = "",
    [string]$Region = "us-east-1",
    [switch]$Force
)

$ErrorActionPreference = "Stop"

$foundationStack = "EyeGuard-Mesh-Foundation-$Stage"
$meshStack = "EyeGuard-Mesh-$Stage"

$awsArguments = @()
if ($Profile) { $awsArguments += @("--profile", $Profile) }
if ($Region) { $awsArguments += @("--region", $Region) }

function Get-StackOutput([string]$stackName, [string]$key) {
    $value = aws cloudformation describe-stacks `
        --stack-name $stackName `
        --query "Stacks[0].Outputs[?OutputKey=='$key'].OutputValue" `
        --output text @awsArguments 2>$null

    if ($value -and $value.Trim() -ne "None") { return $value.Trim() }
    return $null
}

Push-Location $PSScriptRoot
try {
    Write-Host "Deploying $foundationStack (code bucket and hosted zone)..."
    $foundationContext = @("--context", "stage=$Stage")
    if ($Domain) { $foundationContext += @("--context", "domain=$Domain") }

    # --exclusively deploys only the named stack. Without it the CLI also deploys a stack's dependencies:
    # the mesh deploy below would re-synthesize this stack from the mesh context, which carries no domain
    # until delegation is live, and CloudFormation would delete the hosted zone along with its name servers.
    npx -y aws-cdk@2 deploy $foundationStack --exclusively --require-approval never @awsArguments @foundationContext
    if ($LASTEXITCODE -ne 0) { throw "cdk deploy of $foundationStack failed" }

    # The function's code comes from this object, so it has to exist before the mesh stack is created.
    # The workflow overwrites it with the real build; the placeholder only satisfies the first deploy.
    $bucket = Get-StackOutput $foundationStack "CodeBucketName"
    $existing = aws s3api head-object --bucket $bucket --key bootstrap.zip @awsArguments 2>$null
    if (-not $existing) {
        Write-Host "Seeding s3://$bucket/bootstrap.zip with a placeholder..."
        # Scratch for the seed object. Beside the script this would put a shell script and a zip in the
        # repository, where they would be committed by the next person who runs `git add -A`.
        $placeholder = Join-Path ([IO.Path]::GetTempPath()) "eyeguard-mesh-placeholder"
        New-Item -ItemType Directory -Force -Path $placeholder | Out-Null

        $bootstrap = Join-Path $placeholder "bootstrap"
        [IO.File]::WriteAllText($bootstrap, "#!/bin/sh`necho 'placeholder: publish with the mesh lambda workflow' >&2`nexit 1`n")

        $zip = Join-Path $placeholder "bootstrap.zip"
        Remove-Item -Force $zip -ErrorAction SilentlyContinue
        Compress-Archive -Path $bootstrap -DestinationPath $zip

        aws s3 cp $zip "s3://$bucket/bootstrap.zip" @awsArguments | Out-Null
        Write-Host "Run the 'mesh lambda' workflow to publish the real function."
    }

    $meshContext = @(
        "--context", "stage=$Stage",
        "--context", "reservedConcurrency=$ReservedConcurrency",
        "--context", "ingress=$Ingress"
    )
    $delegated = $false
    if ($AlertEmail) { $meshContext += @("--context", "alertEmail=$AlertEmail") }

    # The provider construct is a custom resource whose create call fails against an account that already
    # has a provider for GitHub's issuer ("Invalid ARN: Could not be parsed!"), so reference the existing
    # one instead of asking CloudFormation to manage it.
    $oidcProviderArn = aws iam list-open-id-connect-providers `
        --query "OpenIDConnectProviderList[?contains(Arn, 'token.actions.githubusercontent.com')].Arn" `
        --output text @awsArguments 2>$null
    if ($oidcProviderArn -and $oidcProviderArn.Trim() -ne "None") {
        Write-Host "Reusing OIDC provider $($oidcProviderArn.Trim())"
        $meshContext += @("--context", "githubOidcProviderArn=$($oidcProviderArn.Trim())")
    }

    if ($Domain) {
        # Adding the certificate makes CloudFormation wait for ACM validation, which cannot succeed until
        # the registrar delegates the subdomain to the zone: check before blocking on it.
        $nameServers = (Get-StackOutput $foundationStack "NameServers") -split ',' |
            ForEach-Object { $_.Trim().TrimEnd('.').ToLowerInvariant() } |
            Where-Object { $_ }

        $live = @()
        try {
            $live = (Resolve-DnsName -Name $Domain -Type NS -ErrorAction Stop |
                Where-Object { $_.Type -eq 'NS' } |
                ForEach-Object { $_.NameHost.TrimEnd('.').ToLowerInvariant() })
        }
        catch {
            Write-Warning "Could not resolve NS records for $Domain."
        }

        $missing = @($nameServers | Where-Object { $live -notcontains $_ })
        if ($missing.Count -eq 0 -or $Force) {
            $meshContext += @("--context", "domain=$Domain")
            $delegated = $true
            Write-Host "Delegation for $Domain is live; the service will serve HTTPS on it."
        }
        else {
            Write-Warning "Delegation for $Domain is not visible yet (resolved: $($live -join ', '))."
            Write-Warning "Deploying on the CloudFront hostname so CloudFormation does not wait on the certificate."
            Write-Warning "Add the NS records at the registrar, then run this script again (or pass -Force)."
        }
    }

    Write-Host "Deploying $meshStack..."
    npx -y aws-cdk@2 deploy $meshStack --exclusively --require-approval never @awsArguments @meshContext
    if ($LASTEXITCODE -ne 0) { throw "cdk deploy of $meshStack failed" }

    Write-Host ""
    $outputs = aws cloudformation describe-stacks `
        --stack-name $meshStack `
        --query "Stacks[0].Outputs" `
        --output json @awsArguments | ConvertFrom-Json

    foreach ($output in $outputs) {
        Write-Host ("{0,-24} {1}" -f $output.OutputKey, $output.OutputValue)
    }

    if ($Domain -and -not $delegated) {
        $nameServers = Get-StackOutput $foundationStack "NameServers"
        Write-Host ""
        Write-Host "Add these NS records at the registrar for $Domain, then run this script again:"
        foreach ($nameServer in ($nameServers -split ',')) {
            Write-Host "  NS  $($nameServer.Trim())"
        }
    }
}
finally {
    Pop-Location
}
