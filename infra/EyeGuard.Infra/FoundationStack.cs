using Amazon.CDK;
using Amazon.CDK.AWS.Route53;
using Amazon.CDK.AWS.S3;
using Constructs;

namespace EyeGuard.Infra;

public sealed class FoundationStackProps : StackProps
{
    public required string Stage { get; init; }

    /// <summary>
    /// The subdomain hosted zone to create, for example `eyeguard.akainth.me`. Optional: without it the
    /// service still runs, on the CloudFront hostname.
    /// </summary>
    public string? DomainName { get; init; }
}

/// <summary>
/// Account-level pieces the service stack needs before it can exist: somewhere to keep the function's
/// code, and the hosted zone the certificate validates in.
///
/// Deployed first, because the service stack's function reads its code from the bucket and its
/// certificate validates in the zone.
/// </summary>
public sealed class FoundationStack : Stack
{
    /// <summary>Holds the function's code zip. CI overwrites the object; the stack owns the bucket.</summary>
    public Bucket CodeBucket { get; }

    /// <summary>The service's hosted zone, when a domain was configured.</summary>
    public PublicHostedZone? Zone { get; }

    public FoundationStack(Construct scope, string id, FoundationStackProps props)
        : base(scope, id, props)
    {
        var isProduction = string.Equals(props.Stage, "prod", StringComparison.OrdinalIgnoreCase);

        CodeBucket = new Bucket(this, "Code", new BucketProps
        {
            BucketName = $"eyeguard-mesh-{props.Stage}-code-{Account}",
            BlockPublicAccess = BlockPublicAccess.BLOCK_ALL,
            Encryption = BucketEncryption.S3_MANAGED,
            // Keeps the build that is currently deployed recoverable when a publish goes wrong, and is what
            // makes the noncurrent-version lifecycle rule below do anything: without it, the rule is inert.
            Versioned = true,
            EnforceSSL = true,
            RemovalPolicy = isProduction ? RemovalPolicy.RETAIN : RemovalPolicy.DESTROY,
            AutoDeleteObjects = !isProduction,
            LifecycleRules =
            [
                new LifecycleRule
                {
                    Id = "old-function-builds",
                    Enabled = true,
                    Expiration = Duration.Days(isProduction ? 90 : 30),
                    NoncurrentVersionExpiration = Duration.Days(30),
                },
            ],
        });

        if (!string.IsNullOrWhiteSpace(props.DomainName))
        {
            Zone = new PublicHostedZone(this, "Zone", new PublicHostedZoneProps
            {
                ZoneName = props.DomainName!,
            });

            new CfnOutput(this, "NameServers", new CfnOutputProps
            {
                Value = Fn.Join(", ", Zone.HostedZoneNameServers!),
                Description = "Add these as NS records for the subdomain at your registrar",
            });
        }

        new CfnOutput(this, "CodeBucketName", new CfnOutputProps { Value = CodeBucket.BucketName });
    }
}
