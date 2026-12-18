//! The wire handling that both entry points share: the server binary (axum over TCP) and the Lambda
//! binary (Function URL events). Everything here is transport-agnostic except [`router`], which is the
//! axum adapter the server uses.

use crate::metrics::Metrics;
use chrono::{DateTime, Utc};
use mesh_hydro::wire::{self, HeartbeatRequest};
use mesh_hydro::{Heartbeat, HeartbeatAnswer, RequestId};
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A heartbeat that waits longer than this is reported as a service problem rather than hanging the client.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// Status code and JSON body of one response.
pub type Reply = (u16, String);

#[derive(Debug, Clone)]
pub struct HttpConfig {
    /// Address the server binary listens on, for example `0.0.0.0:5047`. Unused by the Lambda binary.
    pub addr: String,
    /// CloudWatch namespace for the EMF lines.
    pub metrics_namespace: String,
    /// Set false to run without publishing metrics.
    pub emit_metrics: bool,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            addr: "0.0.0.0:5047".to_owned(),
            metrics_namespace: "EyeGuard/Mesh".to_owned(),
            emit_metrics: true,
        }
    }
}

impl HttpConfig {
    /// Reads the address, namespace, and metric switch from the environment, which is how the container
    /// and the Lambda function are configured.
    pub fn from_env() -> Self {
        let config = Self::default();

        Self {
            addr: std::env::var("MESH_HTTP_ADDR").unwrap_or(config.addr),
            metrics_namespace: std::env::var("MESH_METRICS_NAMESPACE")
                .unwrap_or(config.metrics_namespace),
            emit_metrics: std::env::var("MESH_METRICS")
                .map(|mode| mode != "off")
                .unwrap_or(config.emit_metrics),
        }
    }

    pub fn metrics(&self) -> Metrics {
        Metrics::new(self.metrics_namespace.clone(), self.emit_metrics)
    }
}

/// One request waiting for the dataflow's answer.
pub struct Waiting {
    pub responder: tokio::sync::oneshot::Sender<HeartbeatAnswer>,
    pub platform: String,
    pub sent_at_utc: DateTime<Utc>,
    pub started: Instant,
}

pub type PendingRequests = Arc<Mutex<HashMap<RequestId, Waiting>>>;

pub fn new_pending() -> PendingRequests {
    Arc::new(Mutex::new(HashMap::new()))
}

/// Records the answer where the waiting request can find it. Runs on whichever thread owns the graph.
pub fn complete(pending: &PendingRequests, metrics: &Metrics, answer: HeartbeatAnswer) {
    let Some(waiting) = pending
        .lock()
        .expect("pending requests are not poisoned")
        .remove(&answer.request_id)
    else {
        return;
    };

    // Shadow mode: the answer is measured and recorded, never applied to the client's timer.
    metrics.heartbeat(
        &waiting.platform,
        waiting.sent_at_utc,
        &answer,
        waiting.started.elapsed(),
    );

    let _ = waiting.responder.send(answer);
}

pub fn health() -> Reply {
    let body = wire::HealthResponse {
        status: "ok".to_owned(),
        mode: wire::SHADOW_MODE.to_owned(),
        protocol_version: wire::PROTOCOL_VERSION.to_owned(),
        store: "hydro".to_owned(),
        server_time_utc: Utc::now(),
    };

    (200, json!(body).to_string())
}

/// Validates one heartbeat, recording the rejection metric when it does not pass.
pub fn parse_heartbeat(
    body: &str,
    now: DateTime<Utc>,
    metrics: &Metrics,
) -> Result<HeartbeatRequest, Reply> {
    let request: HeartbeatRequest = match serde_json::from_str(body) {
        Ok(request) => request,
        Err(_) => return Err(error(400, "invalid-json")),
    };

    if let Some(reason) = wire::validate_heartbeat(&request, now) {
        metrics.rejected_heartbeat(&request.platform, reason);
        return Err(error(400, reason));
    }

    Ok(request)
}

pub fn answer_reply(answer: HeartbeatAnswer) -> Reply {
    (200, json!(answer.response).to_string())
}

/// Handles a batch of client events, which never touches the dataflow.
pub fn handle_events(body: &str, metrics: &Metrics) -> Reply {
    let request: wire::EventBatchRequest = match serde_json::from_str(body) {
        Ok(request) => request,
        Err(_) => return error(400, "invalid-json"),
    };

    if let Some(reason) = wire::validate_event_batch(&request) {
        metrics.rejected_events(&request.platform, request.events.len() as u32, reason);
        return error(400, reason);
    }

    let mut accepted = 0u32;
    for event in &request.events {
        if wire::is_event_name(&event.name) && wire::has_acceptable_properties(event) {
            accepted += 1;
            metrics.event(&request.platform, event, &request.app_version);
        }
    }

    let rejected = request.events.len() as u32 - accepted;
    if rejected > 0 {
        metrics.rejected_events(&request.platform, rejected, "invalid-event");
    }

    (
        202,
        json!({ "accepted": accepted, "rejected": rejected }).to_string(),
    )
}

pub fn error(status: u16, reason: &str) -> Reply {
    (status, json!({ "error": reason }).to_string())
}

/// Builds the axum router the server binary serves, and the state the dataflow thread reports through.
pub fn router(
    inbound: tokio::sync::mpsc::Sender<(RequestId, Heartbeat)>,
    pending: PendingRequests,
    notify: Arc<tokio::sync::Notify>,
    metrics: Metrics,
) -> axum::Router {
    use axum::extract::State;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::{Json, Router};

    #[derive(Clone)]
    struct ServiceState {
        inbound: tokio::sync::mpsc::Sender<(RequestId, Heartbeat)>,
        pending: PendingRequests,
        next_request_id: Arc<std::sync::atomic::AtomicU64>,
        notify: Arc<tokio::sync::Notify>,
        metrics: Metrics,
    }

    async fn post_heartbeat(State(state): State<ServiceState>, body: String) -> impl IntoResponse {
        let received_at_utc = Utc::now();

        let request = match parse_heartbeat(&body, received_at_utc, &state.metrics) {
            Ok(request) => request,
            Err((status, body)) => {
                return (
                    axum::http::StatusCode::from_u16(status).expect("valid status"),
                    Json(body),
                );
            }
        };

        let request_id = state
            .next_request_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
        state
            .pending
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

        let heartbeat = Heartbeat {
            received_at_utc,
            request: request.clone(),
        };

        if state.inbound.send((request_id, heartbeat)).await.is_err() {
            state
                .pending
                .lock()
                .expect("pending requests are not poisoned")
                .remove(&request_id);
            let (status, body) = error(503, "mesh-unavailable");
            return (
                axum::http::StatusCode::from_u16(status).expect("valid status"),
                Json(body),
            );
        }

        state.notify.notify_one();

        let (status, body) = match tokio::time::timeout(ANSWER_TIMEOUT, answer_rx).await {
            Ok(Ok(answer)) => answer_reply(answer),
            Ok(Err(_)) => error(503, "mesh-unavailable"),
            Err(_) => {
                state
                    .pending
                    .lock()
                    .expect("pending requests are not poisoned")
                    .remove(&request_id);
                error(503, "mesh-timeout")
            }
        };

        (
            axum::http::StatusCode::from_u16(status).expect("valid status"),
            Json(body),
        )
    }

    async fn post_events(State(state): State<ServiceState>, body: String) -> impl IntoResponse {
        let (status, body) = handle_events(&body, &state.metrics);
        (
            axum::http::StatusCode::from_u16(status).expect("valid status"),
            Json(body),
        )
    }

    async fn health_handler() -> impl IntoResponse {
        let (status, body) = health();
        (
            axum::http::StatusCode::from_u16(status).expect("valid status"),
            Json(body),
        )
    }

    Router::new()
        .route(wire::HEARTBEAT_PATH, post(post_heartbeat))
        .route(wire::EVENTS_PATH, post(post_events))
        .route(wire::HEALTH_PATH, get(health_handler))
        .with_state(ServiceState {
            inbound,
            pending,
            next_request_id: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            notify,
            metrics,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metrics() -> Metrics {
        Metrics::new("EyeGuard/Mesh/Test", false)
    }

    #[test]
    fn health_reports_the_hydro_store() {
        let (status, body) = health();

        assert_eq!(status, 200);
        assert!(body.contains(r#""store":"hydro""#));
        assert!(body.contains(r#""mode":"shadow""#));
    }

    #[test]
    fn a_malformed_heartbeat_is_rejected_as_json() {
        let (status, body) = parse_heartbeat("not json", Utc::now(), &metrics()).unwrap_err();

        assert_eq!(status, 400);
        assert_eq!(body, r#"{"error":"invalid-json"}"#);
    }

    #[test]
    fn an_unusable_mesh_id_is_rejected_with_its_reason() {
        let request = json!({
            "protocolVersion": "1",
            "meshId": "mesh id",
            "installationId": "device-a",
            "platform": "windows",
            "appVersion": "1.0.0",
            "lastActiveUtc": "2026-12-18T08:00:00+00:00",
            "plannedBreakUtc": null,
            "isInterruptible": true,
            "breaksPaused": false,
            "breakIntervalMinutes": 20,
            "breakDurationSeconds": 20,
            "sentAtUtc": "2026-12-18T08:00:00+00:00",
        })
        .to_string();

        let now = DateTime::from_timestamp(1_797_580_800, 0).unwrap();
        let (status, body) = parse_heartbeat(&request, now, &metrics()).unwrap_err();

        assert_eq!(status, 400);
        assert_eq!(body, r#"{"error":"invalid-mesh-id"}"#);
    }

    #[test]
    fn events_are_accepted_individually() {
        let request = json!({
            "installationId": "device-a",
            "platform": "windows",
            "appVersion": "1.0.0",
            "events": [
                { "name": "app_started", "occurredAtUtc": "2026-12-18T08:00:00+00:00" },
                { "name": "not a metric name", "occurredAtUtc": "2026-12-18T08:00:00+00:00" },
            ],
        })
        .to_string();

        let (status, body) = handle_events(&request, &metrics());

        assert_eq!(status, 202);
        assert_eq!(body, r#"{"accepted":1,"rejected":1}"#);
    }

    /// The timeouts and pending map both key off `RequestId`; a mismatch would lose answers silently.
    #[test]
    fn an_answer_completes_the_request_that_waits_for_it() {
        let pending = new_pending();
        let metrics = metrics();
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        pending.lock().unwrap().insert(
            7,
            Waiting {
                responder: tx,
                platform: "windows".to_owned(),
                sent_at_utc: Utc::now(),
                started: Instant::now(),
            },
        );

        complete(
            &pending,
            &metrics,
            HeartbeatAnswer {
                request_id: 7,
                response: wire::HeartbeatResponse {
                    mode: wire::SHADOW_MODE.to_owned(),
                    protocol_version: wire::PROTOCOL_VERSION.to_owned(),
                    server_time_utc: Utc::now(),
                    lowest_planned_break_utc: None,
                    mesh_device_count: 1,
                    eligible_device_count: 1,
                },
                aggregate: mesh_hydro::policy::MeshAggregate::default(),
            },
        );

        assert_eq!(
            rx.try_recv()
                .expect("the waiting request is answered")
                .request_id,
            7
        );
        assert!(pending.lock().unwrap().is_empty());
    }
}
