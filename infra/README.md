# EyeGuard Mesh infrastructure

AWS CDK app (C#) that runs the Hydro mesh service as a Lambda function behind CloudFront, with the code
bucket, hosted zone, logs, alarms, and dashboard around it. No ALB, no Fargate, no VPC.

## How it fits together

```mermaid
flowchart TB
  subgraph client["Client devices (Windows)"]
    APP["EyeGuard app<br/>MeshClient: one heartbeat per minute while unlocked"]
  end

  subgraph edge["Public entry"]
    CF["CloudFront distribution<br/>eyeguard.akainth.me - TLS - caching disabled<br/>price class 100 (NA + EU edges)"]
  end

  subgraph runtime["AWS us-east-1"]
    URL["Function URL<br/>AWS_IAM only: CloudFront signs with an origin access control"]
    FN["Lambda eyeguard-mesh-api-&lt;stage&gt;<br/>provided.al2023, arm64, 512 MiB, reserved concurrency 1<br/>Hydro DFIR graph + mesh tables in the execution environment"]
  end

  subgraph observe["Metrics and alerts"]
    LG["CloudWatch Logs<br/>/aws/lambda/eyeguard-mesh-api-&lt;stage&gt;, 30 day retention"]
    MET["CloudWatch metrics EyeGuard/Mesh<br/>dashboard + 3 alarms"]
    SNS["SNS topic, optional email"]
  end

  subgraph dns["Naming (foundation stack)"]
    R53["Route53 zone eyeguard.akainth.me<br/>A + AAAA aliases"]
    ACM["ACM certificate, DNS validated"]
  end

  subgraph ci["GitHub Actions, no stored keys"]
    WF["mesh lambda workflow<br/>cargo lambda build --arm64"]
    ROLE["OIDC role"]
    S3["S3 code bucket bootstrap.zip"]
  end

  APP -->|"POST /v1/heartbeat, /v1/events"| CF
  CF --> URL
  URL --> FN
  FN -->|"one EMF line per heartbeat"| LG
  LG --> MET
  MET -->|"errors, throttles, fleet silent"| SNS
  R53 -.->|"resolves to"| CF
  ACM -.->|"certificate"| CF
  WF --> ROLE
  ROLE -->|"PutObject"| S3
  ROLE -->|"UpdateFunctionCode"| FN
  S3 -->|"code"| FN
  FN -.->|"answer: recorded, not applied, in shadow mode"| APP
```

State lives in the function's execution environment, which is why reserved concurrency is 1 and why the
diagram has no database: the mesh is a dataflow, not a table.

## Ingress modes

`-Ingress`, default `cloudfront`:

| Mode | In front of the function | Use it when |
| --- | --- | --- |
| `cloudfront` | A distribution, with an `AWS_IAM` function URL the distribution signs through an origin access control, plus the certificate and the `A`/`AAAA` records when a domain is set | The account can create distributions. A custom domain needs one |
| `function-url` | Nothing. The function's own `https://<url-id>.lambda-url.us-east-1.on.aws`, `AuthType=NONE` because it is the whole ingress | CloudFront refuses the account: a new account gets `Access denied for operation 'AWS::CloudFront::Distribution': Your account must be verified` until AWS Support verifies it. The URL needs no certificate, no DNS, and drops the CloudFront request meter |

The function URL is unauthenticated, so a public deployment of this mode wants the installation tokens in
the milestone after this one. Nothing else changes between the modes: same function, same paths, same
metrics.

## What gets created

**`EyeGuard-Mesh-Foundation-<stage>`** — deployed first, because the function's code lives in its bucket
and its certificate validates in its zone.

| Resource | Notes |
| --- | --- |
| `eyeguard-mesh-<stage>-code-<account>` bucket | Holds `bootstrap.zip`; lifecycle-expires old builds (30 days, 90 in prod) |
| `eyeguard.akainth.me` hosted zone | Only with `-Domain`; delegate the subdomain to it at the registrar |

**`EyeGuard-Mesh-<stage>`**

| Resource | Notes |
| --- | --- |
| `eyeguard-mesh-api-<stage>` function | `provided.al2023`, arm64, 512 MiB, 10 s timeout, **reserved concurrency 1** |
| Function URL (`AWS_IAM`) | Not publicly invokable: CloudFront signs through an origin access control |
| CloudFront distribution | Aliases the domain, caching disabled, viewer HTTPS only, price class 100 |
| ACM certificate | DNS-validated in the hosted zone; free. Us-east-1, which CloudFront requires |
| Route53 `A`/`AAAA` | Point the domain at the distribution (only with `-Domain`) |
| `/aws/lambda/eyeguard-mesh-api-<stage>` | 30-day retention; the EMF metric lines live here |
| 3 alarms | Function errors, throttles, fleet silent for six hours |
| Dashboard | Heartbeats, devices per mesh, latency and clock skew, rejections, requests/errors |
| GitHub Actions OIDC role + provider | Publish code without stored AWS keys |

Reserved concurrency is 1 because the service keeps mesh state inside one execution environment: two
environments would each answer from half a mesh. When AWS recycles the environment — or you deploy — the
mesh tables empty and refill as devices heartbeat, which is invisible while the mesh is shadowed and is
what a snapshot in milestone 2 would fix.

## Deploy order

Prerequisites: Node (for the CDK CLI), AWS credentials, and a bootstrapped account/region.

The function reserves concurrency 1, which needs room under the account's Lambda concurrency limit: an
account still on the new-account limit of 10 cannot reserve anything, because Lambda will not leave fewer
than 10 unreserved, and the deploy fails with "decreases account's UnreservedConcurrentExecution below its
minimum value of [10]". Raise the quota (`aws service-quotas request-service-quota-increase --service-code
lambda --quota-code L-B99A9384 --desired-value 1000`) and redeploy before trusting a mesh to one
environment. `-ReservedConcurrency 0` gets a dev stack up without the reservation in the meantime, at the
cost of the single-environment guarantee.

```bash
npx -y aws-cdk@2 bootstrap aws://<account>/us-east-1   # one-time
```

1. **Create the foundations and the service:**

   ```powershell
   ./deploy.ps1 -Stage dev -Domain eyeguard.akainth.me
   ```

   Add `-Ingress function-url` on an account CloudFront has not verified yet: the distribution cannot be
   created, and this serves the function's own HTTPS URL instead.

   The first run deploys the bucket and zone, seeds `bootstrap.zip` with a placeholder, and deploys the
   function on the CloudFront hostname. It prints the four name servers.

2. **Delegate at the registrar.** At Namecheap, for `eyeguard.akainth.me`, add one `NS` record per name
   server the script printed.

3. **Add HTTPS** once the delegation resolves:

   ```powershell
   ./deploy.ps1 -Stage dev -Domain eyeguard.akainth.me -AlertEmail me@example.com
   ```

   The certificate validates in the delegated zone and the distribution starts serving the domain. The
   script resolves the subdomain's NS records first and stays on the CloudFront hostname until they
   match, so CloudFormation never waits an hour on validation. `-Force` skips that check.

4. **Publish the function.** Set the repository variable `AWS_ROLE_ARN` to the `GitHubActionsRoleArn`
   stack output, then run the `mesh lambda` workflow (push to `master`, or dispatch it). It builds the
   arm64 binary with `cargo lambda`, uploads it over the placeholder, and updates the function.

5. **Point the app at it:** `https://eyeguard.akainth.me` (the `ServiceUrl` output) goes into
   `MeshDefaults.ServerUrl` in `EyeGuard/MeshDefaults.cs`, then rebuild the app.

`npx -y aws-cdk@2 synth` needs no credentials or toolchain, and is the check to run in CI. Context:
`stage`, `domain`, `alertEmail`, `codeKey`, `githubRepository`, `priceClass`.

## What it costs

us-east-1 on-demand list prices, no traffic to speak of:

| Item | Basis | $/mo |
| --- | --- | --- |
| CloudWatch custom metrics | 9 @ $0.30, inside the free ten | **0.00** |
| CloudWatch alarms | 3 @ $0.10, inside the free ten | **0.00** |
| Route53 hosted zone | only with a domain | 0.50 |
| Lambda requests | 25,920 per device @ $0.20/M | 0.005 /device |
| Lambda duration | 512 MiB × ~5 ms | ≈0 (inside the 400k GB-s free tier) |
| CloudWatch Logs | 17 MB per device @ $0.50/GB | 0.008 /device |
| CloudFront requests | 25,920 per device @ ~$1.05/M past 10M free | 0.027 /device |
| Route53 queries | alias records to CloudFront | **0.00** |

DNS costs nothing for the reasons people expect it to: Route 53 does not charge for alias queries to
AWS resources, and our records are aliases pointing at the distribution. That is also why the records
should stay aliases — a `CNAME` is billed at $0.40/M queries, so switching to one *adds* cost.

Fleet totals, including every free tier (Lambda 1M requests + 400k GB-s, CloudFront 10M requests +
1 TB, CloudWatch 10 metrics + 10 alarms + 5 GB of logs). Metrics and alarms are not columns below: nine
metrics and three alarms sit inside the free ten of each.

| Fleet | Lambda req. | Logs | CloudFront req. | Zone | **Total** |
| --- | --- | --- | --- | --- | --- |
| 10 | 0 | 0 | 0 | 0.50 | **≈0.50** |
| 100 | 0.32 | 0 | 0 | 0.50 | **≈0.82** |
| 300 (current fleet) | 1.36 | 0.03 | 0 | 0.50 | **≈1.89** |
| 1,000 | 4.98 | 6.44 | 16.72 | 0.50 | **≈28.64** |
| 10,000 | 51.64 | 86.81 | 261.66 | 0.50 | **≈400.61** |

The CloudFront column is `cloudfront` ingress only; a `function-url` deployment drops it and bills
nothing for the URL itself.

Below a few hundred devices the whole bill is the Lambda requests past the free 1M plus a sliver of logs
past the free 5 GB. Past that, CloudFront requests and log ingestion are the meters to watch. Levers, in
order of effect: a slower heartbeat cadence (multiplies every per-device meter at once), keeping the
metric and alarm count inside CloudWatch's free ten, keeping heartbeat log lines short, and dropping the
domain if the function URL is acceptable.

At 300 devices — the current fleet — it is ≈$1.89, and with a five-minute heartbeat cadence ≈$0.61. For
comparison, a `t4g.nano` instance behind CloudFront is ≈$9.40 and the same instance behind an ALB is
≈$34.60, of which the ALB and its two public IPv4 addresses are $23.73.

## Notes

- **One dimension.** Every EMF line carries `Mode` and nothing else; platform, rejection reason, event
  name, and app version are properties, still filterable in Logs Insights. Dimensions are what makes a
  series and what CloudWatch charges for, so a dimension per reason or event name would let any caller
  mint series as fast as it can invent a name — and a metric query must name every dimension of the
  series it wants, which is why the dashboard and the alarms, which ask for `Mode=shadow`, only see
  lines published this way.
- **Price class 100** keeps the distribution on North American and European edges, which is the cheapest
  class; change `priceClass` if the fleet is elsewhere.
- Both `cdk deploy` calls pass `--exclusively`. Without it the CLI deploys a named stack's dependencies as
  well, so the mesh deploy re-synthesizes the foundation stack from the mesh context - which carries no
  `domain` until delegation is live - and CloudFormation deletes the hosted zone, name servers and all.
- The placeholder object exists only so the first `cdk deploy` can create the function. Any later deploy
  re-installs whatever the bucket holds — the real build, once the workflow has run — so stack updates
  do not break the function.
- Container Insights, VPC endpoints, NAT gateways, and load balancers are all absent by design: those are
  what made the previous shape cost eight times as much.
- The GitHub OIDC provider uses CDK's custom resource, which reuses an existing provider for the same URL.
