# EyeGuard Mesh service (Hydro, embedded mode)

The mesh service is a Hydro dataflow running in **embedded mode**: `mesh-hydro` holds the logic, and
`mesh-hydro-service` is an ordinary Rust binary whose `build.rs` compiles that logic into a plain Rust
function, which the binary drives itself.

```
mesh-hydro/            Hydro logic, no I/O
  src/lib.rs           mesh_service: heartbeats in, answers out (the dataflow)
  src/policy.rs        the mesh rule, plain Rust so it is testable without Hydro
  src/wire.rs          the HTTP contract, byte-compatible with the shipped client
  tests/wire_contract.rs  contract tests against fixtures written by the C# client
mesh-hydro-service/    the service binaries
  build.rs             FlowBuilder + generate_embedded -> $OUT_DIR/embedded.rs
  src/lib.rs           what both entry points share: wire handling, metrics, mailbox
  src/metrics.rs       CloudWatch Embedded Metric Format lines
  src/mailbox.rs       the stream Hydro reads heartbeats from when the host ticks synchronously
  src/http.rs          wire contract, validation, responses, axum router for the server
  src/bin/server.rs    long-running: axum over TCP, dataflow on its own thread
  src/bin/lambda.rs    Lambda: dataflow owned by one execution environment, ticked per invocation
```

Two entry points, one behaviour. `server` is what runs locally and on a VM; `mesh-lambda` is what the
infra deploys, and it exists because Lambda can hold the graph: an execution environment takes one
invocation at a time, so the mesh state stays consistent as long as the function is deployed with
reserved concurrency 1. Each invocation enqueues its heartbeat, ticks the graph synchronously, and
answers from the slot the graph wrote.

## What the dataflow does

One slice iterates the heartbeats that arrived, updates the mesh's device table from each one, and
answers each heartbeat from the table it just updated. That is what makes an answer reflect its own
heartbeat and every heartbeat before it, while a mesh's first heartbeat still gets an answer.

```
heartbeat ─► sliced! { use::batch(heartbeats) ; use::state(meshes).by_mut() }
                 │
                 └─► per heartbeat: meshes[mesh_id][device_id] = device state
                                    answer = policy::aggregate(meshes[mesh_id], now)
```

The rule itself (`policy.rs`) is the design's: the answer is the lowest planned break across devices
that are present (recently heartbeated) and interruptible, including a break the mesh is currently in.
Devices in full screen, focus mode, or a game are not eligible; paused devices are reported and counted.

Milestone 1 is shadow mode: the service computes and returns the mesh policy, and the client only
records it, so break timing on a single device is unchanged.

## Run it locally

```bash
cd mesh-hydro-service
cargo run --bin server
# mesh service listening on http://0.0.0.0:5047
```

Then point the client at it (Settings → EyeGuard Mesh → Mesh server URL = `http://localhost:5047`), or
poke it with curl:

```bash
curl -s http://localhost:5047/v1/health
curl -s -X POST http://localhost:5047/v1/heartbeat -H 'content-type: application/json' -d '{
  "protocolVersion": "1", "meshId": "dev", "installationId": "dev-a", "platform": "windows",
  "appVersion": "1.0.0", "lastActiveUtc": "2026-12-18T08:00:00Z",
  "plannedBreakUtc": "2026-12-18T08:20:00Z", "isInterruptible": true, "breaksPaused": false,
  "breakIntervalMinutes": 20, "breakDurationSeconds": 20, "sentAtUtc": "2026-12-18T08:00:00Z" }'
```

| Endpoint | Purpose |
| --- | --- |
| `POST /v1/heartbeat` | Records one device and answers with the mesh's lowest planned break |
| `POST /v1/events` | Records discrete events (`app_started`, `break_skipped`, `break_completed`) |
| `GET /v1/health` | Liveness, protocol version, and what owns the state (`hydro`) |

| Variable | Default | Meaning |
| --- | --- | --- |
| `MESH_HTTP_ADDR` | `0.0.0.0:5047` | Address the HTTP server binds |
| `MESH_METRICS` | `stdout` | `off` disables metric lines |
| `MESH_METRICS_NAMESPACE` | `EyeGuard/Mesh` | CloudWatch namespace for the EMF lines |

## Metrics

Each heartbeat writes one CloudWatch Embedded Metric Format line to stdout: `Heartbeats`,
`HeartbeatLatency`, `MeshDevices`, `EligibleDevices`, `SuppressedDevices`, `PlannedLead`,
`ClientClockSkew` (dimensions `Platform`, `Mode`), plus `Events`/`RejectedHeartbeats`/`RejectedEvents`
with their own dimensions. CloudWatch Logs turns those lines into metrics, so publishing costs one log
line per heartbeat and no API call.

## Tests

```bash
cd mesh-hydro && cargo test          # policy, wire, dataflow simulations, contract fixtures
cd mesh-hydro-service && cargo test  # wire handling, metric shaping, and the Lambda binary driven
                                     # with hand-built Function URL events
```

The dataflow tests run in the Hydro simulator with `exhaustive`, so every interleaving of batches and
sends is checked, not just one schedule. `tests/wire_contract.rs` checks the fixtures in
`mesh-hydro/tests/fixtures/`, which are written by the shipped C# client's own serializer settings.

## Limits worth knowing

- Mesh state lives in the dataflow's memory: a restart drops it, one task or one execution environment
  serves a mesh, and Lambda additionally recycles environments at a time AWS chooses. Replication and
  durable state are later milestones; the cheap shape of that is a periodic snapshot, not a write per
  heartbeat.
- Answers are computed from the state as of the slice, so a device's plan can lag another device's
  heartbeat by one slice. Shadow mode makes that invisible; live mode will need `use::atomic` for
  read-after-write.
- The service is unauthenticated in milestone 1: anyone who knows the URL can post heartbeats. The
  device pinning and pairing milestones add identity. In the deployed shape the function URL itself is
  IAM-only, signed by CloudFront's origin access control, so CloudFront is the only public entry.
- The Hydro revision is pinned in both `Cargo.toml` files. Hydro is pre-1.0, so upgrade deliberately.
