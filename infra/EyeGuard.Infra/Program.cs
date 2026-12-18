using Amazon.CDK;

namespace EyeGuard.Infra;

public static class Program
{
    public static void Main(string[] args)
    {
        var app = new App();

        var stage = app.Node.TryGetContext("stage") as string ?? "dev";
        var domain = app.Node.TryGetContext("domain") as string;
        var reservedConcurrency = app.Node.TryGetContext("reservedConcurrency") is { } value
            ? System.Convert.ToInt32(value, System.Globalization.CultureInfo.InvariantCulture)
            : 1;
        var ingress = app.Node.TryGetContext("ingress") as string ?? "cloudfront";
        var githubOidcProviderArn = app.Node.TryGetContext("githubOidcProviderArn") as string;
        var alertEmail = app.Node.TryGetContext("alertEmail") as string;
        var codeKey = app.Node.TryGetContext("codeKey") as string ?? "bootstrap.zip";
        var gitHubRepository = app.Node.TryGetContext("githubRepository") as string ?? "akainth015/EyeGuard";
        var priceClass = app.Node.TryGetContext("priceClass") as string ?? "PRICE_CLASS_100";

        var foundation = new FoundationStack(app, $"EyeGuard-Mesh-Foundation-{stage}", new FoundationStackProps
        {
            Stage = stage,
            DomainName = domain,
            Description = $"EyeGuard mesh foundations ({stage}): code bucket and hosted zone",
            Tags = Tags(stage),
        });

        new MeshStack(app, $"EyeGuard-Mesh-{stage}", new MeshStackProps
        {
            Stage = stage,
            CodeBucket = foundation.CodeBucket,
            FoundationStackName = foundation.StackName,
            CodeKey = codeKey,
            DomainName = domain,
            Zone = foundation.Zone,
            ReservedConcurrency = reservedConcurrency,
            AlertEmail = alertEmail,
            GitHubRepository = gitHubRepository,
            Ingress = ingress,
            GitHubOidcProviderArn = githubOidcProviderArn,
            PriceClass = System.Enum.Parse<Amazon.CDK.AWS.CloudFront.PriceClass>(priceClass),
            Description = $"EyeGuard mesh service ({stage}), shadow mode: heartbeats and metrics only",
            Tags = Tags(stage),
        });

        app.Synth();
    }

    private static Dictionary<string, string> Tags(string stage) => new()
    {
        ["Application"] = "EyeGuard",
        ["Component"] = "Mesh",
        ["Stage"] = stage,
    };
}
