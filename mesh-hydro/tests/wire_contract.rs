//! Contract test against the shipped EyeGuard client.
//!
//! `tests/fixtures/*.json` are written by the client's own serializer settings
//! (`EyeGuard.Mesh.Contracts` in C#, `MeshJson.Options`), so these tests fail if the Rust wire types
//! or field names drift away from what the client already sends and reads.

use mesh_hydro::policy::{self, MeshAggregate, MeshPolicyOptions};
use mesh_hydro::wire::{self, HeartbeatRequest};
use mesh_hydro::{Heartbeat, answer_heartbeat};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    fs::read_to_string(&path).unwrap_or_else(|err| panic!("cannot read {path}: {err}"))
}

fn keys(json: &str) -> BTreeSet<String> {
    let value: Value = serde_json::from_str(json).expect("fixture is JSON");
    value
        .as_object()
        .expect("fixture is a JSON object")
        .keys()
        .cloned()
        .collect()
}

#[test]
fn the_clients_heartbeat_parses_and_validates() {
    let json = fixture("heartbeat_request.json");
    let request: HeartbeatRequest =
        serde_json::from_str(&json).expect("the client's payload parses");

    assert_eq!(request.protocol_version, wire::PROTOCOL_VERSION);
    assert_eq!(request.mesh_id, "mesh-1");
    assert_eq!(request.installation_id, "device-a");
    assert_eq!(request.device_name.as_deref(), Some("laptop"));
    assert!(request.is_interruptible);
    assert_eq!(request.break_interval_minutes, 20);
    assert_eq!(request.break_duration_seconds, 20);

    // The client writes offsets (`+00:00`), not just `Z`.
    assert_eq!(
        request.sent_at_utc,
        chrono::DateTime::from_timestamp(1_797_580_800, 0).unwrap(),
        "the fixture's 2026-12-18T08:00:00+00:00 must survive parsing"
    );

    assert_eq!(
        wire::validate_heartbeat(&request, request.sent_at_utc),
        None,
        "the client's own heartbeat must pass validation"
    );
}

#[test]
fn our_answer_carries_exactly_the_fields_the_client_requires() {
    let request: HeartbeatRequest =
        serde_json::from_str(&fixture("heartbeat_request.json")).unwrap();
    let heartbeat = Heartbeat {
        received_at_utc: request.sent_at_utc,
        request,
    };

    let answer = answer_heartbeat(42, &heartbeat, None);
    let ours = serde_json::to_string(&answer.response).expect("the answer serializes");

    assert_eq!(
        keys(&ours),
        keys(&fixture("heartbeat_response.json")),
        "the client deserializes HeartbeatResponse with required members: extra or missing names break it"
    );

    // And the response shape is the one the client's serializer produces, so it parses both ways.
    let parsed: wire::HeartbeatResponse =
        serde_json::from_str(&fixture("heartbeat_response.json")).unwrap();
    assert_eq!(parsed.mode, wire::SHADOW_MODE);
    assert_eq!(
        parsed.lowest_planned_break_utc,
        Some(parsed.server_time_utc + chrono::Duration::minutes(18))
    );
}

#[test]
fn our_answer_reports_the_mesh_it_was_computed_from() {
    let request: HeartbeatRequest =
        serde_json::from_str(&fixture("heartbeat_request.json")).unwrap();
    let heartbeat = Heartbeat {
        received_at_utc: request.sent_at_utc,
        request,
    };

    let answer = answer_heartbeat(42, &heartbeat, None);

    assert_eq!(answer.request_id, 42);
    assert_eq!(answer.response.mesh_device_count, 1);
    assert_eq!(answer.response.eligible_device_count, 1);
    assert_eq!(answer.aggregate.device_count, 1);
    assert_eq!(
        answer.response.lowest_planned_break_utc,
        Some(heartbeat.received_at_utc + chrono::Duration::minutes(18))
    );
}

#[test]
fn the_health_response_matches_the_client_shape() {
    let expected = keys(&fixture("health_response.json"));

    let ours = serde_json::to_string(&wire::HealthResponse {
        status: "ok".to_owned(),
        mode: wire::SHADOW_MODE.to_owned(),
        protocol_version: wire::PROTOCOL_VERSION.to_owned(),
        store: "hydro".to_owned(),
        server_time_utc: chrono::DateTime::from_timestamp(1_797_580_800, 0).unwrap(),
    })
    .unwrap();

    assert_eq!(keys(&ours), expected);
}

/// The windows the policy runs with are part of the shadow-mode deployment, not of the wire contract,
/// but a fixture pins them so a change is deliberate.
#[test]
fn the_policy_windows_are_pinned() {
    let options = MeshPolicyOptions::default();

    assert_eq!(options, policy::DEFAULT_OPTIONS);
    assert_eq!(options.device_presence_window.as_secs(), 180);
    assert_eq!(options.clock_skew.as_secs(), 2);
    assert_eq!(options.break_grace.as_secs(), 3);
    assert_eq!(options.max_planned_horizon.as_secs(), 24 * 60 * 60);
    assert_eq!(MeshAggregate::default().device_count, 0);
}
