//! CloudWatch Embedded Metric Format publishing.
//!
//! Metrics are log lines rather than API calls: CloudWatch Logs turns them into metrics, so publishing
//! costs one log line per heartbeat and nothing else. The metric names and dimensions are the ones the
//! dashboard and alarms in `infra/` read.
//!
//! Every document carries exactly one dimension, `Mode`. Dimensions are what makes a series and what
//! CloudWatch charges for, so a dimension per platform, rejection reason, or event name would multiply the
//! bill and let any caller mint new series by inventing a reason or an event name. Those values travel as
//! properties instead: still in the log line, still filtered in Logs Insights, but not a series. A metric
//! query has to name every dimension of the series it wants, so this is also what makes the dashboard and
//! the alarm queries in `infra/` match anything at all.

use chrono::{DateTime, Utc};
use mesh_hydro::HeartbeatAnswer;
use mesh_hydro::wire;
use serde_json::{Value, json};
use std::time::Duration;

/// CloudWatch Embedded Metric Format publisher.
#[derive(Clone)]
pub struct Metrics {
    namespace: String,
    enabled: bool,
}

impl Metrics {
    pub fn new(namespace: impl Into<String>, enabled: bool) -> Self {
        Self {
            namespace: namespace.into(),
            enabled,
        }
    }

    /// One EMF line: CloudWatch derives the metric from it, so it must be the whole log message.
    fn emit(
        &self,
        timestamp_millis: i64,
        dimensions: &[(&str, String)],
        metrics: &[(&str, &str, f64)],
        properties: &[(&str, Value)],
    ) {
        if !self.enabled {
            return;
        }

        let dimension_names: Vec<&str> = dimensions.iter().map(|(name, _)| *name).collect();
        let metric_definitions: Vec<Value> = metrics
            .iter()
            .map(|(name, unit, _)| json!({ "Name": name, "Unit": unit }))
            .collect();

        let mut document = json!({
            "_aws": {
                "Timestamp": timestamp_millis,
                "CloudWatchMetrics": [{
                    "Namespace": self.namespace,
                    "Dimensions": [dimension_names],
                    "Metrics": metric_definitions,
                }],
            },
            "Namespace": self.namespace,
        });

        let object = document
            .as_object_mut()
            .expect("metrics document is an object");
        for (name, value) in dimensions {
            object.insert((*name).to_owned(), json!(value));
        }
        for (name, _, value) in metrics {
            object.insert((*name).to_owned(), json!(value));
        }
        for (name, value) in properties {
            object.insert((*name).to_owned(), value.clone());
        }

        println!("{document}");
    }

    pub fn heartbeat(
        &self,
        platform: &str,
        sent_at_utc: DateTime<Utc>,
        answer: &HeartbeatAnswer,
        latency: Duration,
    ) {
        let planned_lead_seconds = answer
            .response
            .lowest_planned_break_utc
            .map(|planned| {
                (planned - answer.response.server_time_utc).num_milliseconds() as f64 / 1000.0
            })
            .unwrap_or(0.0);
        let clock_skew_ms =
            (answer.response.server_time_utc - sent_at_utc).num_milliseconds() as f64;

        self.emit(
            answer.response.server_time_utc.timestamp_millis(),
            &[("Mode", wire::SHADOW_MODE.to_owned())],
            &[
                ("Heartbeats", "Count", 1.0),
                (
                    "HeartbeatLatency",
                    "Milliseconds",
                    round(latency.as_secs_f64() * 1000.0, 2),
                ),
                ("MeshDevices", "Count", answer.aggregate.device_count as f64),
                (
                    "EligibleDevices",
                    "Count",
                    answer.aggregate.eligible_device_count as f64,
                ),
                (
                    "SuppressedDevices",
                    "Count",
                    answer.aggregate.suppressed_device_count as f64,
                ),
                ("PlannedLead", "Seconds", round(planned_lead_seconds, 1)),
                ("ClientClockSkew", "Milliseconds", round(clock_skew_ms, 1)),
            ],
            &[
                ("Mode", json!(wire::SHADOW_MODE)),
                ("Platform", json!(platform)),
            ],
        );
    }

    pub fn rejected_heartbeat(&self, platform: &str, reason: &str) {
        self.emit(
            Utc::now().timestamp_millis(),
            &[("Mode", wire::SHADOW_MODE.to_owned())],
            &[("RejectedHeartbeats", "Count", 1.0)],
            &[("Platform", json!(platform)), ("Reason", json!(reason))],
        );
    }

    pub fn event(&self, platform: &str, event: &wire::MeshEvent, app_version: &str) {
        let properties = event
            .properties
            .as_ref()
            .map(|properties| {
                let mut pairs: Vec<String> = properties
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect();
                pairs.sort();
                pairs.join(";")
            })
            .unwrap_or_default();

        self.emit(
            event.occurred_at_utc.timestamp_millis(),
            &[("Mode", wire::SHADOW_MODE.to_owned())],
            &[("Events", "Count", 1.0)],
            &[
                ("Platform", json!(platform)),
                ("EventName", json!(event.name)),
                ("AppVersion", json!(app_version)),
                ("Properties", json!(properties)),
            ],
        );
    }

    pub fn rejected_events(&self, platform: &str, dropped: u32, reason: &str) {
        self.emit(
            Utc::now().timestamp_millis(),
            &[("Mode", wire::SHADOW_MODE.to_owned())],
            &[("RejectedEvents", "Count", dropped as f64)],
            &[("Platform", json!(platform)), ("Reason", json!(reason))],
        );
    }
}

fn round(value: f64, digits: i32) -> f64 {
    let factor = 10f64.powi(digits);
    (value * factor).round() / factor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_to_dashboard_precision() {
        assert_eq!(round(42.4567, 2), 42.46);
        assert_eq!(round(-1.25, 1), -1.3);
    }

    #[test]
    fn metrics_are_silent_when_disabled() {
        let metrics = Metrics::new("EyeGuard/Mesh", false);
        let answer = HeartbeatAnswer {
            request_id: 1,
            response: wire::HeartbeatResponse {
                mode: wire::SHADOW_MODE.to_owned(),
                protocol_version: wire::PROTOCOL_VERSION.to_owned(),
                server_time_utc: Utc::now(),
                lowest_planned_break_utc: None,
                mesh_device_count: 1,
                eligible_device_count: 1,
            },
            aggregate: mesh_hydro::policy::MeshAggregate::default(),
        };

        // Emitting with metrics off must not panic and must not print.
        metrics.heartbeat("windows", Utc::now(), &answer, Duration::from_millis(3));
        metrics.rejected_heartbeat("windows", "invalid-mesh-id");
    }
}
