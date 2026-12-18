//! The HTTP wire contract, byte-compatible with what the EyeGuard client already sends and reads
//! (`EyeGuard.Mesh.Contracts` in C#). Field names and validation reasons must not drift: the shipped
//! client is the other half of this contract.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const PROTOCOL_VERSION: &str = "1";
pub const SHADOW_MODE: &str = "shadow";
pub const HEARTBEAT_PATH: &str = "/v1/heartbeat";
pub const EVENTS_PATH: &str = "/v1/events";
pub const HEALTH_PATH: &str = "/v1/health";

pub const MAX_EVENTS_PER_BATCH: usize = 64;
pub const MAX_ID_LENGTH: usize = 128;
pub const MAX_DEVICE_NAME_LENGTH: usize = 128;
pub const MAX_PLATFORM_LENGTH: usize = 32;
pub const MAX_APP_VERSION_LENGTH: usize = 32;
pub const MAX_EVENT_NAME_LENGTH: usize = 64;
pub const MAX_EVENT_PROPERTIES: usize = 16;
pub const MAX_PROPERTY_LENGTH: usize = 256;

pub const MIN_BREAK_INTERVAL_MINUTES: u32 = 1;
pub const MAX_BREAK_INTERVAL_MINUTES: u32 = 1440;
pub const MIN_BREAK_DURATION_SECONDS: u32 = 1;
pub const MAX_BREAK_DURATION_SECONDS: u32 = 3600;

/// Longest a client may schedule a break ahead of the heartbeat that reports it.
pub const MAX_PLANNED_HORIZON_SECONDS: i64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatRequest {
    pub protocol_version: String,
    pub mesh_id: String,
    pub installation_id: String,
    pub device_name: Option<String>,
    pub platform: String,
    pub app_version: String,
    /// Epoch time the user was last active on this device.
    pub last_active_utc: DateTime<Utc>,
    /// Epoch time of this device's next planned break; may be in the past during a break.
    pub planned_break_utc: Option<DateTime<Utc>>,
    pub is_interruptible: bool,
    pub breaks_paused: bool,
    pub break_interval_minutes: u32,
    pub break_duration_seconds: u32,
    pub sent_at_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatResponse {
    pub mode: String,
    pub protocol_version: String,
    pub server_time_utc: DateTime<Utc>,
    pub lowest_planned_break_utc: Option<DateTime<Utc>>,
    pub mesh_device_count: u32,
    pub eligible_device_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshEvent {
    pub name: String,
    pub occurred_at_utc: DateTime<Utc>,
    pub properties: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBatchRequest {
    pub installation_id: String,
    pub platform: String,
    pub app_version: String,
    pub events: Vec<MeshEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBatchResponse {
    pub accepted: u32,
    pub rejected: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: String,
    pub mode: String,
    pub protocol_version: String,
    pub store: String,
    pub server_time_utc: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorResponse {
    pub error: String,
}

/// Rejects heartbeats the mesh cannot use. The reason string is a metric dimension, so it must stay
/// stable and specific.
pub fn validate_heartbeat(request: &HeartbeatRequest, now: DateTime<Utc>) -> Option<&'static str> {
    if !is_identifier(&request.mesh_id) {
        return Some("invalid-mesh-id");
    }

    if !is_identifier(&request.installation_id) {
        return Some("invalid-installation-id");
    }

    if request
        .device_name
        .as_ref()
        .is_some_and(|name| name.len() > MAX_DEVICE_NAME_LENGTH)
    {
        return Some("invalid-device-name");
    }

    if request.platform.trim().is_empty() || request.platform.len() > MAX_PLATFORM_LENGTH {
        return Some("invalid-platform");
    }

    if request.app_version.trim().is_empty() || request.app_version.len() > MAX_APP_VERSION_LENGTH {
        return Some("invalid-app-version");
    }

    // A client claiming activity in the future is a clock problem, not activity.
    if request.last_active_utc > now + chrono::Duration::minutes(5) {
        return Some("last-active-in-future");
    }

    if request.last_active_utc < now - chrono::Duration::days(400) {
        return Some("last-active-too-old");
    }

    if request.planned_break_utc.is_some_and(|planned| {
        planned > now + chrono::Duration::seconds(MAX_PLANNED_HORIZON_SECONDS)
    }) {
        return Some("planned-break-beyond-horizon");
    }

    if !(MIN_BREAK_INTERVAL_MINUTES..=MAX_BREAK_INTERVAL_MINUTES)
        .contains(&request.break_interval_minutes)
    {
        return Some("invalid-break-interval");
    }

    if !(MIN_BREAK_DURATION_SECONDS..=MAX_BREAK_DURATION_SECONDS)
        .contains(&request.break_duration_seconds)
    {
        return Some("invalid-break-duration");
    }

    if request.sent_at_utc < now - chrono::Duration::days(30)
        || request.sent_at_utc > now + chrono::Duration::hours(1)
    {
        return Some("invalid-sent-at");
    }

    None
}

pub fn validate_event_batch(request: &EventBatchRequest) -> Option<&'static str> {
    if !is_identifier(&request.installation_id) {
        return Some("invalid-installation-id");
    }

    if request.platform.trim().is_empty() || request.platform.len() > MAX_PLATFORM_LENGTH {
        return Some("invalid-platform");
    }

    if request.app_version.trim().is_empty() || request.app_version.len() > MAX_APP_VERSION_LENGTH {
        return Some("invalid-app-version");
    }

    if request.events.is_empty() {
        return Some("no-events");
    }

    if request.events.len() > MAX_EVENTS_PER_BATCH {
        return Some("too-many-events");
    }

    None
}

/// Event names become CloudWatch metric dimensions, so keep them boring.
pub fn is_event_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_EVENT_NAME_LENGTH
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

pub fn has_acceptable_properties(event: &MeshEvent) -> bool {
    match &event.properties {
        None => true,
        Some(properties) => {
            properties.len() <= MAX_EVENT_PROPERTIES
                && properties.iter().all(|(key, value)| {
                    !key.trim().is_empty()
                        && key.len() <= MAX_EVENT_NAME_LENGTH
                        && value.len() <= MAX_PROPERTY_LENGTH
                })
        }
    }
}

fn is_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_ID_LENGTH
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_767_225_600, 0).unwrap()
    }

    fn heartbeat() -> HeartbeatRequest {
        HeartbeatRequest {
            protocol_version: PROTOCOL_VERSION.to_owned(),
            mesh_id: "mesh-1".to_owned(),
            installation_id: "device-a".to_owned(),
            device_name: None,
            platform: "windows".to_owned(),
            app_version: "1.0.0".to_owned(),
            last_active_utc: now(),
            planned_break_utc: Some(now() + chrono::Duration::minutes(10)),
            is_interruptible: true,
            breaks_paused: false,
            break_interval_minutes: 20,
            break_duration_seconds: 20,
            sent_at_utc: now(),
        }
    }

    #[test]
    fn accepts_a_typical_heartbeat() {
        assert_eq!(validate_heartbeat(&heartbeat(), now()), None);
    }

    #[test]
    fn accepts_a_break_that_is_already_in_progress() {
        let request = HeartbeatRequest {
            planned_break_utc: Some(now() - chrono::Duration::seconds(8)),
            ..heartbeat()
        };

        assert_eq!(validate_heartbeat(&request, now()), None);
    }

    #[test]
    fn accepts_a_client_with_no_plan() {
        let request = HeartbeatRequest {
            planned_break_utc: None,
            ..heartbeat()
        };

        assert_eq!(validate_heartbeat(&request, now()), None);
    }

    #[test]
    fn rejects_unusable_identifiers() {
        let bad_mesh = HeartbeatRequest {
            mesh_id: "mesh 1".to_owned(),
            ..heartbeat()
        };
        assert_eq!(
            validate_heartbeat(&bad_mesh, now()),
            Some("invalid-mesh-id")
        );

        let bad_installation = HeartbeatRequest {
            installation_id: "device/a".to_owned(),
            ..heartbeat()
        };
        assert_eq!(
            validate_heartbeat(&bad_installation, now()),
            Some("invalid-installation-id")
        );
    }

    #[test]
    fn rejects_activity_in_the_future() {
        let request = HeartbeatRequest {
            last_active_utc: now() + chrono::Duration::minutes(30),
            ..heartbeat()
        };

        assert_eq!(
            validate_heartbeat(&request, now()),
            Some("last-active-in-future")
        );
    }

    #[test]
    fn rejects_planned_breaks_beyond_the_horizon() {
        let request = HeartbeatRequest {
            planned_break_utc: Some(now() + chrono::Duration::days(3)),
            ..heartbeat()
        };

        assert_eq!(
            validate_heartbeat(&request, now()),
            Some("planned-break-beyond-horizon")
        );
    }

    #[test]
    fn rejects_settings_outside_the_protocol_range() {
        let bad_interval = HeartbeatRequest {
            break_interval_minutes: 0,
            ..heartbeat()
        };
        assert_eq!(
            validate_heartbeat(&bad_interval, now()),
            Some("invalid-break-interval")
        );

        let bad_duration = HeartbeatRequest {
            break_duration_seconds: 99_999,
            ..heartbeat()
        };
        assert_eq!(
            validate_heartbeat(&bad_duration, now()),
            Some("invalid-break-duration")
        );
    }

    #[test]
    fn rejects_a_stale_sent_at() {
        let request = HeartbeatRequest {
            sent_at_utc: now() - chrono::Duration::days(60),
            ..heartbeat()
        };

        assert_eq!(validate_heartbeat(&request, now()), Some("invalid-sent-at"));
    }

    #[test]
    fn rejects_oversized_fields() {
        let request = HeartbeatRequest {
            platform: "w".repeat(MAX_PLATFORM_LENGTH + 1),
            ..heartbeat()
        };
        assert_eq!(
            validate_heartbeat(&request, now()),
            Some("invalid-platform")
        );

        let request = HeartbeatRequest {
            device_name: Some("d".repeat(MAX_DEVICE_NAME_LENGTH + 1)),
            ..heartbeat()
        };
        assert_eq!(
            validate_heartbeat(&request, now()),
            Some("invalid-device-name")
        );
    }

    #[test]
    fn only_dimension_safe_event_names_are_accepted() {
        assert!(is_event_name("app_started"));
        assert!(is_event_name("break-skipped"));
        assert!(!is_event_name("Break_Skipped"));
        assert!(!is_event_name("break skipped"));
        assert!(!is_event_name(""));
    }

    #[test]
    fn rejects_empty_and_oversized_event_batches() {
        let empty = EventBatchRequest {
            installation_id: "device-a".to_owned(),
            platform: "windows".to_owned(),
            app_version: "1.0.0".to_owned(),
            events: vec![],
        };
        assert_eq!(validate_event_batch(&empty), Some("no-events"));

        let oversized = EventBatchRequest {
            events: (0..=MAX_EVENTS_PER_BATCH)
                .map(|_| MeshEvent {
                    name: "app_started".to_owned(),
                    occurred_at_utc: now(),
                    properties: None,
                })
                .collect(),
            ..empty
        };
        assert_eq!(validate_event_batch(&oversized), Some("too-many-events"));
    }

    #[test]
    fn round_trips_the_client_field_names() {
        let json = serde_json::to_string(&heartbeat()).unwrap();

        assert!(json.contains("\"protocolVersion\":\"1\""));
        assert!(json.contains("\"meshId\":\"mesh-1\""));
        assert!(json.contains("\"installationId\":\"device-a\""));
        assert!(json.contains("\"lastActiveUtc\":"));

        let parsed: HeartbeatRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.installation_id, "device-a");
    }
}
