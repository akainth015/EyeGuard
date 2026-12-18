using Amazon.CDK;
using Amazon.CDK.AWS.CertificateManager;
using Amazon.CDK.AWS.CloudFront;
using Amazon.CDK.AWS.CloudFront.Origins;
using Amazon.CDK.AWS.CloudWatch;
using Amazon.CDK.AWS.CloudWatch.Actions;
using Amazon.CDK.AWS.IAM;
using Amazon.CDK.AWS.Lambda;
using Amazon.CDK.AWS.Logs;
using Amazon.CDK.AWS.Route53;
using Amazon.CDK.AWS.Route53.Targets;
using Amazon.CDK.AWS.S3;
using Amazon.CDK.AWS.SNS;
using Amazon.CDK.AWS.SNS.Subscriptions;
using Constructs;
// CloudFront and Logs both define Distribution; CloudFront and Lambda both define Function.
using Distribution = Amazon.CDK.AWS.CloudFront.Distribution;
using Function = Amazon.CDK.AWS.Lambda.Function;
using FunctionProps = Amazon.CDK.AWS.Lambda.FunctionProps;

namespace EyeGuard.Infra;

public sealed class MeshStackProps : StackProps
{
    /// <summary>dev, staging, or prod. Drives names, retention, and how carefully things are kept.</summary>
    public required string Stage { get; init; }

    /// <summary>Bucket that holds the function's code zip.</summary>
    public required IBucket CodeBucket { get; init; }

    /// <summary>Object key of the code zip inside that bucket.</summary>
    public string CodeKey { get; init; } = "bootstrap.zip";

    /// <summary>
    /// The service's public name, for example `eyeguard.akainth.me`. When set (with the zone), the
    /// distribution serves it with an ACM certificate.
    /// </summary>
    public string? DomainName { get; init; }

    /// <summary>The subdomain's hosted zone, for certificate validation and the DNS records.</summary>
    public IPublicHostedZone? Zone { get; init; }

    /// <summary>Optional address that receives CloudWatch alarms.</summary>
    public string? AlertEmail { get; init; }

    /// <summary>`owner/name` of the GitHub repository allowed to publish code without stored keys.</summary>
    public string GitHubRepository { get; init; } = "akainth015/EyeGuard";

    /// <summary>
    /// How many invocations may run at once, or 0 to leave the function unreserved. The mesh lives in the
    /// execution environment, so 1 is the only correct value when the account can reserve one; an account
    /// whose concurrency limit is still 10 cannot reserve anything, because Lambda refuses to leave fewer
    /// than 10 unreserved. Raise the account quota instead of deploying this way for long.
    /// </summary>
    public int ReservedConcurrency { get; init; } = 1;

    /// <summary>
    /// How the service is reached. `cloudfront` puts a distribution, and the certificate and records a
    /// custom domain needs, in front of the function; `function-url` exposes the function's own HTTPS URL
    /// and nothing else, which is what an account CloudFront refuses can actually use.
    /// </summary>
    public string Ingress { get; init; } = "cloudfront";

    /// <summary>
    /// ARN of the GitHub OIDC provider to trust, when the account already has one. Referencing it skips
    /// CDK's provider construct, a custom resource whose create call fails against an account that already
    /// has a provider for GitHub's issuer.
    /// </summary>
    public string? GitHubOidcProviderArn { get; init; }

    /// <summary>Name of the foundation stack, so the publishing role can read the code bucket from it.</summary>
    public string? FoundationStackName { get; init; }

    /// <summary>CloudFront price class. The default covers North America and Europe only.</summary>
    public PriceClass PriceClass { get; init; } = PriceClass.PRICE_CLASS_100;
}

/// <summary>
/// Runs the Hydro mesh service as a Lambda function behind CloudFront.
///
/// The service keeps mesh state inside one execution environment, so the function is deployed with
/// reserved concurrency 1: two environments would each answer from half a mesh. Code comes from the
/// foundation stack's bucket, which CI overwrites, so a stack update never reinstalls a placeholder.
/// </summary>
public sealed class MeshStack : Stack
{
    public const string MetricsNamespace = "EyeGuard/Mesh";

    public MeshStack(Construct scope, string id, MeshStackProps props)
        : base(scope, id, props)
    {
        var stage = props.Stage;
        var isProduction = string.Equals(stage, "prod", StringComparison.OrdinalIgnoreCase);
        var useCloudFront = !string.Equals(props.Ingress, "function-url", StringComparison.OrdinalIgnoreCase);
        // The domain is served by the distribution, so an ingress without one cannot serve it either.
        var hasDomain = useCloudFront && !string.IsNullOrWhiteSpace(props.DomainName) && props.Zone is not null;

        var functionName = $"eyeguard-mesh-api-{stage}";

        // Lambda writes to /aws/lambda/<function name>; creating that group here gives it retention and
        // a removal policy instead of letting Lambda create a never-expiring one.
        var logGroup = new LogGroup(this, "ServiceLog", new LogGroupProps
        {
            LogGroupName = $"/aws/lambda/{functionName}",
            Retention = RetentionDays.ONE_MONTH,
            RemovalPolicy = isProduction ? RemovalPolicy.RETAIN : RemovalPolicy.DESTROY,
        });

        var function = new Function(this, "Api", new FunctionProps
        {
            FunctionName = functionName,
            Description = $"EyeGuard mesh service ({stage}), shadow mode: heartbeats and metrics only",
            Runtime = Runtime.PROVIDED_AL2023,
            Architecture = Architecture.ARM_64,
            Handler = "bootstrap",
            MemorySize = 512,
            Timeout = Duration.Seconds(10),
            // Mesh state lives in the execution environment, so there must be exactly one of them.
            ReservedConcurrentExecutions = props.ReservedConcurrency is > 0
                ? props.ReservedConcurrency
                : null,
            Code = Code.FromBucket(props.CodeBucket, props.CodeKey),
            Environment = new Dictionary<string, string>
            {
                ["MESH_METRICS_NAMESPACE"] = MetricsNamespace,
                ["MESH_METRICS"] = "stdout",
            },
        });

        var functionUrl = new FunctionUrl(this, "Url", new FunctionUrlProps
        {
            Function = function,
            // Behind CloudFront the URL is not public: the distribution signs origin requests. Served
            // directly it is the whole ingress, so it has to be reachable.
            AuthType = useCloudFront ? FunctionUrlAuthType.AWS_IAM : FunctionUrlAuthType.NONE,
            InvokeMode = InvokeMode.BUFFERED,
        });

        var distribution = useCloudFront ? CreateDistribution(props, hasDomain, functionUrl) : null;

        var serviceUrl = hasDomain
            ? $"https://{props.DomainName}"
            : distribution is not null
                ? $"https://{distribution.DistributionDomainName}"
                : functionUrl.Url;

        var alerts = CreateAlertTopic(this, props.AlertEmail);
        CreateAlarms(this, function, alerts);
        CreateDashboard(this, stage, function, distribution);

        GrantPublishing(props, function, logGroup);

        new CfnOutput(this, "ServiceUrl", new CfnOutputProps
        {
            Value = serviceUrl,
            Description = "Set this as the mesh server URL in the EyeGuard client",
        });

        new CfnOutput(this, "FunctionName", new CfnOutputProps { Value = function.FunctionName });
        new CfnOutput(this, "FunctionUrl", new CfnOutputProps { Value = functionUrl.Url });

        if (distribution is not null)
        {
            new CfnOutput(this, "DistributionDomainName", new CfnOutputProps { Value = distribution.DistributionDomainName });
        }
        new CfnOutput(this, "LogGroupName", new CfnOutputProps { Value = logGroup.LogGroupName });
        new CfnOutput(this, "MetricsNamespace", new CfnOutputProps { Value = MetricsNamespace });
    }

    private Distribution CreateDistribution(MeshStackProps props, bool hasDomain, FunctionUrl functionUrl)
    {
        Certificate? certificate = null;

        if (hasDomain)
        {
            // CloudFront requires the certificate in us-east-1, which is where this stack deploys.
            certificate = new Certificate(this, "Certificate", new CertificateProps
            {
                DomainName = props.DomainName!,
                Validation = CertificateValidation.FromDns(props.Zone),
            });
        }

        var distribution = new Distribution(this, "Cdn", new DistributionProps
        {
            Comment = $"EyeGuard mesh ({props.Stage})",
            DomainNames = hasDomain ? [props.DomainName!] : null,
            Certificate = certificate,
            PriceClass = props.PriceClass,
            DefaultBehavior = new BehaviorOptions
            {
                // The distribution exists for the name and the certificate, not for caching: every
                // request is a heartbeat that must reach the function.
                Origin = FunctionUrlOrigin.WithOriginAccessControl(functionUrl),
                ViewerProtocolPolicy = ViewerProtocolPolicy.HTTPS_ONLY,
                AllowedMethods = AllowedMethods.ALLOW_ALL,
                CachePolicy = CachePolicy.CACHING_DISABLED,
                OriginRequestPolicy = OriginRequestPolicy.ALL_VIEWER_EXCEPT_HOST_HEADER,
            },
            EnableLogging = false,
        });

        if (hasDomain)
        {
            var target = RecordTarget.FromAlias(new CloudFrontTarget(distribution));

            new ARecord(this, "AliasV4", new ARecordProps
            {
                Zone = props.Zone!,
                RecordName = props.DomainName!,
                Target = target,
            });

            new AaaaRecord(this, "AliasV6", new AaaaRecordProps
            {
                Zone = props.Zone!,
                RecordName = props.DomainName!,
                Target = target,
            });
        }

        return distribution;
    }

    /// <summary>
    /// Lets GitHub Actions publish new function code without storing AWS keys: the workflow assumes this
    /// role through the repository's OIDC token and can only write this function's code object and update
    /// this function.
    /// </summary>
    private void GrantPublishing(MeshStackProps props, Function function, LogGroup logGroup)
    {
        var providerArn = props.GitHubOidcProviderArn;
        if (string.IsNullOrWhiteSpace(providerArn))
        {
            providerArn = new OpenIdConnectProvider(this, "GitHubOidc", new OpenIdConnectProviderProps
            {
                Url = "https://token.actions.githubusercontent.com",
                ClientIds = ["sts.amazonaws.com"],
            }).OpenIdConnectProviderArn;
        }

        var role = new Role(this, "GitHubActions", new RoleProps
        {
            RoleName = $"eyeguard-mesh-{props.Stage}-github-actions",
            Description = "Assumed by GitHub Actions to publish the mesh function",
            AssumedBy = new WebIdentityPrincipal(providerArn, new Dictionary<string, object>
            {
                ["StringEquals"] = new Dictionary<string, object>
                {
                    ["token.actions.githubusercontent.com:aud"] = "sts.amazonaws.com",
                },
                ["StringLike"] = new Dictionary<string, object>
                {
                    // Only the publishing branch. A wildcard here admits every other branch and pull
                    // request in the repository, and this role can replace the deployed function code.
                    ["token.actions.githubusercontent.com:sub"] = $"repo:{props.GitHubRepository}:ref:refs/heads/master",
                },
            }),
        });

        props.CodeBucket.GrantPut(role, props.CodeKey);
        // Updating the function reads the object back with the caller's permissions, so the role needs read
        // as well: without it Lambda reports AccessDenied from S3 rather than from itself.
        props.CodeBucket.GrantRead(role, props.CodeKey);

        // The workflow asks the foundation stack where the bucket is rather than being told, so the role needs
        // to read that one stack's outputs.
        role.AddToPolicy(new PolicyStatement(new PolicyStatementProps
        {
            Actions = ["cloudformation:DescribeStacks"],
            Resources = [$"arn:aws:cloudformation:{Region}:{Account}:stack/{props.FoundationStackName}/*"],
        }));

        role.AddToPolicy(new PolicyStatement(new PolicyStatementProps
        {
            Actions = ["lambda:UpdateFunctionCode", "lambda:GetFunction", "lambda:GetFunctionConfiguration"],
            Resources = [function.FunctionArn],
        }));

        role.AddToPolicy(new PolicyStatement(new PolicyStatementProps
        {
            Actions = ["logs:DescribeLogStreams"],
            Resources = [logGroup.LogGroupArn],
        }));

        new CfnOutput(this, "GitHubActionsRoleArn", new CfnOutputProps
        {
            Value = role.RoleArn,
            Description = "Set this as the AWS_ROLE_ARN repository variable for the publish workflow",
        });
    }

    private static ITopic? CreateAlertTopic(Construct scope, string? alertEmail)
    {
        if (string.IsNullOrWhiteSpace(alertEmail))
        {
            return null;
        }

        var topic = new Topic(scope, "Alerts", new TopicProps
        {
            TopicName = "eyeguard-mesh-alerts",
            DisplayName = "EyeGuard mesh alerts",
        });

        topic.AddSubscription(new EmailSubscription(alertEmail!));
        return topic;
    }

    private static void CreateAlarms(Construct scope, Function function, ITopic? alerts)
    {
        var errors = new Alarm(scope, "FunctionErrors", new AlarmProps
        {
            AlarmDescription = "The mesh function is failing invocations",
            Metric = function.MetricErrors(new MetricOptions
            {
                Period = Duration.Minutes(5),
                Statistic = "Sum",
            }),
            Threshold = 5,
            EvaluationPeriods = 1,
            ComparisonOperator = ComparisonOperator.GREATER_THAN_OR_EQUAL_TO_THRESHOLD,
            TreatMissingData = TreatMissingData.NOT_BREACHING,
        });

        // With reserved concurrency 1, throttling is how the fleet outgrowing one environment shows up.
        var throttles = new Alarm(scope, "FunctionThrottles", new AlarmProps
        {
            AlarmDescription = "Heartbeats are being throttled: one environment is not keeping up",
            Metric = function.MetricThrottles(new MetricOptions
            {
                Period = Duration.Minutes(5),
                Statistic = "Sum",
            }),
            Threshold = 1,
            EvaluationPeriods = 1,
            ComparisonOperator = ComparisonOperator.GREATER_THAN_OR_EQUAL_TO_THRESHOLD,
            TreatMissingData = TreatMissingData.NOT_BREACHING,
        });

        // Shadow mode is only useful while heartbeats arrive: silence means the fleet stopped reporting,
        // and a recycled execution environment looks the same until devices heartbeat again.
        var silentFleet = new Alarm(scope, "FleetSilent", new AlarmProps
        {
            AlarmDescription = "No mesh heartbeats for six hours",
            Metric = ShadowMetric("Heartbeats", "Sum", Duration.Hours(1)),
            Threshold = 1,
            EvaluationPeriods = 6,
            DatapointsToAlarm = 6,
            ComparisonOperator = ComparisonOperator.LESS_THAN_THRESHOLD,
            TreatMissingData = TreatMissingData.BREACHING,
        });

        if (alerts is not null)
        {
            errors.AddAlarmAction(new SnsAction(alerts));
            throttles.AddAlarmAction(new SnsAction(alerts));
            silentFleet.AddAlarmAction(new SnsAction(alerts));
        }
    }

    private void CreateDashboard(Construct scope, string stage, Function function, Distribution? distribution)
    {
        var dashboard = new Dashboard(scope, "Dashboard", new DashboardProps
        {
            DashboardName = $"eyeguard-mesh-{stage}",
        });

        // Without a distribution the function's own metrics are the traffic view.
        var traffic = distribution is not null
            ? new IMetric[]
            {
                distribution.MetricRequests(new MetricOptions { Period = Duration.Minutes(5), Statistic = "Sum" }),
                distribution.MetricTotalErrorRate(new MetricOptions { Period = Duration.Minutes(5), Statistic = "Average" }),
            }
            : new IMetric[]
            {
                function.MetricInvocations(new MetricOptions { Period = Duration.Minutes(5), Statistic = "Sum" }),
                function.MetricErrors(new MetricOptions { Period = Duration.Minutes(5), Statistic = "Sum" }),
            };

        dashboard.AddWidgets(
            new GraphWidget(new GraphWidgetProps
            {
                Title = "Heartbeats per hour",
                Width = 12,
                Height = 6,
                Left = [ShadowMetric("Heartbeats", "Sum", Duration.Hours(1))],
            }),
            new GraphWidget(new GraphWidgetProps
            {
                Title = "Devices per mesh",
                Width = 12,
                Height = 6,
                Left =
                [
                    ShadowMetric("MeshDevices", "Maximum", Duration.Minutes(5)),
                    ShadowMetric("EligibleDevices", "Maximum", Duration.Minutes(5)),
                    ShadowMetric("SuppressedDevices", "Maximum", Duration.Minutes(5)),
                ],
            }),
            new GraphWidget(new GraphWidgetProps
            {
                Title = "Heartbeat latency and client clock skew",
                Width = 12,
                Height = 6,
                Left =
                [
                    ShadowMetric("HeartbeatLatency", "Average", Duration.Minutes(5)),
                    ShadowMetric("ClientClockSkew", "Average", Duration.Minutes(5)),
                ],
            }),
            new GraphWidget(new GraphWidgetProps
            {
                Title = "Rejected heartbeats",
                Width = 12,
                Height = 6,
                Left = [ShadowMetric("RejectedHeartbeats", "Sum", Duration.Minutes(5))],
            }),
            new GraphWidget(new GraphWidgetProps
            {
                Title = "Requests, errors, throttles",
                Width = 12,
                Height = 6,
                Left = traffic,
            }));

        new CfnOutput(scope, "DashboardUrl", new CfnOutputProps
        {
            Value = $"https://{Region}.console.aws.amazon.com/cloudwatch/home?region={Region}#dashboards:name=eyeguard-mesh-{stage}",
            Description = "Mesh dashboard",
        });
    }

    private static Metric ShadowMetric(string name, string statistic, Duration period)
        => new(new MetricProps
        {
            Namespace = MetricsNamespace,
            MetricName = name,
            Statistic = statistic,
            Period = period,
            DimensionsMap = new Dictionary<string, string> { ["Mode"] = "shadow" },
        });
}
