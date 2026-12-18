//! The mesh service as a Lambda function behind a CloudFront distribution.
//!
//! Embedded mode hands back a dataflow graph, and Lambda gives us somewhere to keep it: one execution
//! environment processes one invocation at a time, so the graph can own the mesh state in memory as long
//! as there is only one environment. That is why the function is deployed with reserved concurrency 1 —
//! two environments would each hold half a mesh — and why every invocation ticks the graph on the same
//! thread, synchronously, instead of through a channel and a worker thread.
//!
//! The environment is recycled at a time AWS chooses and on every deploy, which empties the mesh tables;
//! devices refill them within a heartbeat. Acceptable while the mesh is shadowed; milestone 2's live
//! policy would need a periodic snapshot.

/// The dataflow `build.rs` generates for this crate (see `build.rs` for the flow it describes).
#[allow(unused_imports, unused_qualifications, non_snake_case, clippy::all)]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}

use ::http::{HeaderMap, HeaderValue, Method, header};
use aws_lambda_events::apigw::{ApiGatewayV2httpRequest, ApiGatewayV2httpResponse};
use aws_lambda_events::encodings::Body;
use chrono::{DateTime, Utc};
use dfir_rs::scheduled::context::DfirErasedSync;
use hydro_lang::compile::embedded_runtime::{
    Acknowledgements, EmbeddedInputChannel, EmbeddedOutputChannel, Promises,
};
use hydro_lang::prelude::manual_proof;
use lambda_runtime::service_fn;
use mesh_hydro::wire::{self, HeartbeatRequest};
use mesh_hydro::{Heartbeat, HeartbeatAnswer, RequestId};
use mesh_hydro_service::Metrics;
use mesh_hydro_service::http::{self, ANSWER_TIMEOUT, HttpConfig, PendingRequests, Waiting};
use mesh_hydro_service::mailbox::Mailbox;
use std::cell::RefCell;
use std::time::Instant;
use tokio::sync::oneshot;

/// Everything one execution environment owns, and everything that must stay on its thread.
struct Environment {
    graph: DfirErasedSync<()>,
    pending: PendingRequests,
    mailbox: Mailbox,
    metrics: Metrics,
    next_request_id: RequestId,
}

thread_local! {
    static ENVIRONMENT: RefCell<Option<Environment>> = const { RefCell::new(None) };
}

impl Environment {
    fn new() -> Self {
        let config = HttpConfig::from_env();
        let metrics = config.metrics();
        let pending = http::new_pending();
        let mailbox = Mailbox::new();

        let inputs = generated::mesh_api::EmbeddedInputs {
            heartbeats: EmbeddedInputChannel::new(
                mailbox.clone(),
                Promises::new()
                    .total_order(
                        manual_proof!(/** an invocation enqueues its heartbeat before ticking */),
                    )
                    .exactly_once(manual_proof!(/** each heartbeat is enqueued once */)),
            ),
        };

        let outputs = generated::mesh_api::EmbeddedOutputs {
            answers: EmbeddedOutputChannel::new(
                {
                    let pending = pending.clone();
                    let metrics = metrics.clone();
                    move |answer: HeartbeatAnswer| http::complete(&pending, &metrics, answer)
                },
                Acknowledgements::new(),
            ),
        };

        Self {
            graph: generated::mesh_api(inputs, outputs).into_erased_sync(),
            pending,
            mailbox,
            metrics,
            next_request_id: 1,
        }
    }

    /// Enqueues one heartbeat, ticks the graph, and returns where its answer will arrive.
    ///
    /// Nothing here awaits, so the graph never becomes part of an async state machine.
    fn submit(
        &mut self,
        request: HeartbeatRequest,
        received_at_utc: DateTime<Utc>,
    ) -> oneshot::Receiver<HeartbeatAnswer> {
        let request_id = self.next_request_id;
        self.next_request_id += 1;

        let (answer_tx, answer_rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("pending requests are not poisoned")
            .insert(
                request_id,
                Waiting {
                    responder: answer_tx,
                    platform: request.platform.clone(),
                    sent_at_utc: request.sent_at_utc,
                    started: Instant::now(),
                },
            );

        self.mailbox.push((
            request_id,
            Heartbeat {
                received_at_utc,
                request,
            },
        ));
        self.graph.run_available_sync();

        answer_rx
    }
}

fn with_environment<R>(use_environment: impl FnOnce(&mut Environment) -> R) -> R {
    ENVIRONMENT.with(|cell| {
        let mut slot = cell.borrow_mut();
        use_environment(slot.get_or_insert_with(Environment::new))
    })
}

/// What one request resolved to: a finished reply, or a heartbeat the graph is still answering.
enum Routed {
    Reply(http::Reply),
    Waiting(oneshot::Receiver<HeartbeatAnswer>),
}

async fn handle(
    request: ApiGatewayV2httpRequest,
) -> Result<ApiGatewayV2httpResponse, lambda_runtime::Error> {
    let path = request
        .raw_path
        .clone()
        .or_else(|| request.request_context.http.path.clone())
        .unwrap_or_default();
    let method = request.request_context.http.method.clone();
    let body = request.body.unwrap_or_default();

    let routed = if path == wire::HEALTH_PATH && method == Method::GET {
        Routed::Reply(http::health())
    } else if path == wire::EVENTS_PATH && method == Method::POST {
        with_environment(|environment| {
            let metrics = environment.metrics.clone();
            Routed::Reply(http::handle_events(&body, &metrics))
        })
    } else if path == wire::HEARTBEAT_PATH && method == Method::POST {
        let received_at_utc = Utc::now();

        with_environment(|environment| {
            let metrics = environment.metrics.clone();

            match http::parse_heartbeat(&body, received_at_utc, &metrics) {
                Err(reply) => Routed::Reply(reply),
                Ok(request) => Routed::Waiting(environment.submit(request, received_at_utc)),
            }
        })
    } else {
        Routed::Reply(http::error(404, "not-found"))
    };

    let (status, body) = match routed {
        Routed::Reply(reply) => reply,
        Routed::Waiting(answer_rx) => match tokio::time::timeout(ANSWER_TIMEOUT, answer_rx).await {
            Ok(Ok(answer)) => http::answer_reply(answer),
            Ok(Err(_)) => http::error(503, "mesh-unavailable"),
            Err(_) => http::error(503, "mesh-timeout"),
        },
    };

    Ok(reply(status, body))
}

fn reply(status: u16, body: String) -> ApiGatewayV2httpResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );

    // The event types are non-exhaustive, so the response is filled in field by field.
    let mut response = ApiGatewayV2httpResponse::default();
    response.status_code = status as i64;
    response.headers = headers;
    response.body = Some(Body::Text(body));
    response
}

fn main() {
    // One thread, so the graph and its thread-local stay put: Lambda hands this environment one
    // invocation at a time, and no two invocations can touch the graph from different threads.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("the Lambda runtime builds");

    runtime.block_on(async {
        lambda_runtime::run(service_fn(
            |event: lambda_runtime::LambdaEvent<ApiGatewayV2httpRequest>| async move {
                handle(event.payload).await
            },
        ))
        .await
        .expect("the Lambda runtime runs");
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        Utc::now()
    }

    /// The event a CloudFront-fronted Function URL delivers, built by hand: this is what a real
    /// invocation parses, so a shape change in the function shows up here first.
    fn event(method: &str, path: &str, body: &str) -> ApiGatewayV2httpRequest {
        serde_json::from_value(json!({
            "version": "2.0",
            "routeKey": "$default",
            "rawPath": path,
            "rawQueryString": "",
            "headers": { "content-type": "application/json" },
            "requestContext": {
                "accountId": "123456789012",
                "apiId": "abc123",
                "domainName": "eyeguard.akainth.me",
                "http": { "method": method, "path": path, "protocol": "HTTP/1.1", "sourceIp": "203.0.113.7", "userAgent": "EyeGuard" },
                "requestId": "test-request",
                "stage": "$default",
            },
            "body": body,
            "isBase64Encoded": false,
        }))
        .expect("the Function URL event shape parses")
    }

    fn heartbeat_body(mesh_id: &str, installation_id: &str, break_in_seconds: i64) -> String {
        json!({
            "protocolVersion": "1",
            "meshId": mesh_id,
            "installationId": installation_id,
            "deviceName": "laptop",
            "platform": "windows",
            "appVersion": "1.0.0",
            "lastActiveUtc": now().to_rfc3339(),
            "plannedBreakUtc": (now() + ChronoDuration::seconds(break_in_seconds)).to_rfc3339(),
            "isInterruptible": true,
            "breaksPaused": false,
            "breakIntervalMinutes": 20,
            "breakDurationSeconds": 20,
            "sentAtUtc": now().to_rfc3339(),
        })
        .to_string()
    }

    fn body_of(response: &ApiGatewayV2httpResponse) -> serde_json::Value {
        match response.body.as_ref() {
            Some(Body::Text(text)) => serde_json::from_str(text).expect("the body is JSON"),
            other => panic!("expected a text body, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn health_and_unknown_routes_are_answered_without_the_graph() {
        let health = handle(event("GET", "/v1/health", "")).await.unwrap();
        assert_eq!(health.status_code, 200);
        assert_eq!(body_of(&health)["store"], "hydro");

        let missing = handle(event("GET", "/v1/nope", "")).await.unwrap();
        assert_eq!(missing.status_code, 404);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_function_url_heartbeat_is_answered_from_the_graph() {
        let response = handle(event(
            "POST",
            "/v1/heartbeat",
            &heartbeat_body("mesh-lambda-a", "device-a", 600),
        ))
        .await
        .unwrap();

        assert_eq!(response.status_code, 200);
        let body = body_of(&response);
        assert_eq!(body["mode"], "shadow");
        assert_eq!(body["meshDeviceCount"], 1);
        assert_eq!(body["eligibleDeviceCount"], 1);
        assert!(body["lowestPlannedBreakUtc"].is_string());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_environment_keeps_the_mesh_between_invocations() {
        // Two invocations of the same environment: the second device sees the first, which is the whole
        // reason reserved concurrency is 1.
        let first = handle(event(
            "POST",
            "/v1/heartbeat",
            &heartbeat_body("mesh-lambda-b", "device-a", 900),
        ))
        .await
        .unwrap();
        assert_eq!(body_of(&first)["meshDeviceCount"], 1);

        let second = handle(event(
            "POST",
            "/v1/heartbeat",
            &heartbeat_body("mesh-lambda-b", "device-b", 300),
        ))
        .await
        .unwrap();
        let body = body_of(&second);

        assert_eq!(body["meshDeviceCount"], 2);
        assert_eq!(body["eligibleDeviceCount"], 2);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn a_rejected_heartbeat_never_reaches_the_graph() {
        let bad = heartbeat_body("mesh x", "device-a", 300);
        let response = handle(event("POST", "/v1/heartbeat", &bad)).await.unwrap();

        assert_eq!(response.status_code, 400);
        assert_eq!(body_of(&response)["error"], "invalid-mesh-id");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn events_are_accepted_without_the_graph() {
        let body = json!({
            "installationId": "device-a",
            "platform": "windows",
            "appVersion": "1.0.0",
            "events": [
                { "name": "app_started", "occurredAtUtc": now().to_rfc3339() },
                { "name": "not a metric name", "occurredAtUtc": now().to_rfc3339() },
            ],
        })
        .to_string();

        let response = handle(event("POST", "/v1/events", &body)).await.unwrap();

        assert_eq!(response.status_code, 202);
        assert_eq!(body_of(&response)["accepted"], 1);
        assert_eq!(body_of(&response)["rejected"], 1);
    }
}
