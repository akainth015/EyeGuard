//! The mesh rule, as plain Rust: given the devices a shard knows about and a clock, decide the lowest
//! planned break. Keeping this out of the dataflow makes the rule testable on its own and keeps the
//! Hydro code a thin wrapper around it.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Epoch milliseconds, the unit the wire protocol uses.
pub type UtcMillis = i64;

/// Last known state of one device, as reported by its heartbeats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceState {
    pub device_id: String,
    pub platform: String,
    pub app_version: String,
    pub last_active_utc: UtcMillis,
    pub planned_break_utc: Option<UtcMillis>,
    pub is_interruptible: bool,
    pub breaks_paused: bool,
    pub break_interval_minutes: u32,
    pub break_duration_seconds: u32,
    pub received_at_utc: UtcMillis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshPolicyOptions {
    /// A device counts as present while it heartbeated recently, so a sleeping device cannot drag the
    /// mesh's next break to a stale timestamp.
    pub device_presence_window: Duration,
    /// Tolerance on the 500 ms clock agreement assumption, plus network latency.
    pub clock_skew: Duration,
    /// A planned break stops being relevant once the break it describes has ended. Heartbeats arrive
    /// about once a minute, so a device that broke for 20 s reports a start time already in the past.
    pub break_grace: Duration,
    /// Longest a client may schedule a break ahead of the heartbeat that reports it.
    pub max_planned_horizon: Duration,
}

/// The windows milestone 1 runs with. Constants rather than configuration so the dataflow can use them
/// inside a `q!` closure without capturing anything.
pub const DEFAULT_OPTIONS: MeshPolicyOptions = MeshPolicyOptions {
    device_presence_window: Duration::from_secs(180),
    clock_skew: Duration::from_secs(2),
    break_grace: Duration::from_secs(3),
    max_planned_horizon: Duration::from_secs(24 * 60 * 60),
};

impl Default for MeshPolicyOptions {
    fn default() -> Self {
        DEFAULT_OPTIONS
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MeshAggregate {
    /// Lowest planned break across present, interruptible devices, including a break in progress.
    pub lowest_planned_break_utc: Option<UtcMillis>,
    pub device_count: u32,
    pub eligible_device_count: u32,
    pub suppressed_device_count: u32,
}

impl MeshAggregate {
    pub fn merge(&self, other: &Self) -> Self {
        let lowest = match (
            self.lowest_planned_break_utc,
            other.lowest_planned_break_utc,
        ) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };

        Self {
            lowest_planned_break_utc: lowest,
            device_count: self.device_count + other.device_count,
            eligible_device_count: self.eligible_device_count + other.eligible_device_count,
            suppressed_device_count: self.suppressed_device_count + other.suppressed_device_count,
        }
    }
}

pub fn is_present(device: &DeviceState, now: UtcMillis, options: &MeshPolicyOptions) -> bool {
    // Future last-active timestamps are clock drift, not activity: clamp them to now.
    let last_active = device.last_active_utc.min(now);
    now - last_active <= options.device_presence_window.as_millis() as i64
}

/// A planned break that is still relevant: not yet finished, and not further away than the protocol
/// horizon allows. `None` for devices that report no plan.
pub fn relevant_planned_break(
    device: &DeviceState,
    now: UtcMillis,
    options: &MeshPolicyOptions,
) -> Option<UtcMillis> {
    let planned = device.planned_break_utc?;

    if planned > now + options.max_planned_horizon.as_millis() as i64 {
        return None;
    }

    let break_ends = planned
        + device.break_duration_seconds as i64 * 1000
        + options.break_grace.as_millis() as i64;

    if break_ends < now - options.clock_skew.as_millis() as i64 {
        return None;
    }

    Some(planned)
}

/// The mesh rule from the design: the response is the lowest planned break across devices that are
/// present and interruptible, including a break the mesh is currently in.
pub fn aggregate<'a>(
    devices: impl IntoIterator<Item = &'a DeviceState>,
    now: UtcMillis,
    options: &MeshPolicyOptions,
) -> MeshAggregate {
    let mut aggregate = MeshAggregate::default();

    for device in devices {
        aggregate.device_count += 1;

        if !is_present(device, now, options) || !device.is_interruptible {
            continue;
        }

        aggregate.eligible_device_count += 1;

        if device.breaks_paused {
            aggregate.suppressed_device_count += 1;
        }

        if let Some(planned) = relevant_planned_break(device, now, options) {
            aggregate.lowest_planned_break_utc = Some(match aggregate.lowest_planned_break_utc {
                Some(current) => current.min(planned),
                None => planned,
            });
        }
    }

    aggregate
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> UtcMillis {
        1_767_225_600_000
    }

    fn device(device_id: &str) -> DeviceState {
        DeviceState {
            device_id: device_id.to_owned(),
            platform: "windows".to_owned(),
            app_version: "1.0.0".to_owned(),
            last_active_utc: now() - 10_000,
            planned_break_utc: None,
            is_interruptible: true,
            breaks_paused: false,
            break_interval_minutes: 20,
            break_duration_seconds: 20,
            received_at_utc: now(),
        }
    }

    fn options() -> MeshPolicyOptions {
        MeshPolicyOptions::default()
    }

    #[test]
    fn empty_mesh_has_no_planned_break() {
        let result = aggregate([], now(), &options());

        assert_eq!(result.lowest_planned_break_utc, None);
        assert_eq!(result.device_count, 0);
        assert_eq!(result.eligible_device_count, 0);
    }

    #[test]
    fn picks_the_lowest_planned_break_across_present_devices() {
        let devices = [
            DeviceState {
                planned_break_utc: Some(now() + 12 * 60_000),
                ..device("a")
            },
            DeviceState {
                planned_break_utc: Some(now() + 3 * 60_000),
                ..device("b")
            },
            DeviceState {
                planned_break_utc: Some(now() + 7 * 60_000),
                ..device("c")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 3 * 60_000));
        assert_eq!(result.eligible_device_count, 3);
    }

    #[test]
    fn excludes_non_interruptible_devices() {
        let devices = [
            DeviceState {
                planned_break_utc: Some(now() + 60_000),
                is_interruptible: false,
                ..device("a")
            },
            DeviceState {
                planned_break_utc: Some(now() + 9 * 60_000),
                ..device("b")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 9 * 60_000));
        assert_eq!(result.device_count, 2);
        assert_eq!(result.eligible_device_count, 1);
    }

    #[test]
    fn excludes_devices_that_stopped_heartbeating() {
        let devices = [
            DeviceState {
                planned_break_utc: Some(now() + 30_000),
                last_active_utc: now() - 6 * 60_000,
                ..device("a")
            },
            DeviceState {
                planned_break_utc: Some(now() + 9 * 60_000),
                ..device("b")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 9 * 60_000));
        assert_eq!(result.eligible_device_count, 1);
    }

    #[test]
    fn includes_a_break_the_mesh_is_currently_in() {
        let devices = [
            DeviceState {
                planned_break_utc: Some(now() - 5_000),
                break_duration_seconds: 20,
                ..device("a")
            },
            DeviceState {
                planned_break_utc: Some(now() + 9 * 60_000),
                ..device("b")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() - 5_000));
    }

    #[test]
    fn excludes_a_break_that_already_ended() {
        let devices = [
            DeviceState {
                planned_break_utc: Some(now() - 3 * 60_000),
                break_duration_seconds: 20,
                ..device("a")
            },
            DeviceState {
                planned_break_utc: Some(now() + 9 * 60_000),
                ..device("b")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 9 * 60_000));
    }

    #[test]
    fn excludes_planned_breaks_beyond_the_protocol_horizon() {
        let devices = [
            DeviceState {
                planned_break_utc: Some(now() + 48 * 60 * 60_000),
                ..device("a")
            },
            DeviceState {
                planned_break_utc: Some(now() + 9 * 60_000),
                ..device("b")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 9 * 60_000));
        assert_eq!(result.eligible_device_count, 2);
    }

    #[test]
    fn counts_suppressed_devices_without_excluding_them() {
        let devices = [DeviceState {
            planned_break_utc: Some(now() + 4 * 60_000),
            breaks_paused: true,
            ..device("a")
        }];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 4 * 60_000));
        assert_eq!(result.suppressed_device_count, 1);
    }

    #[test]
    fn device_without_a_plan_is_eligible_but_planless() {
        let devices = [
            device("a"),
            DeviceState {
                planned_break_utc: Some(now() + 11 * 60_000),
                ..device("b")
            },
        ];

        let result = aggregate(&devices, now(), &options());

        assert_eq!(result.lowest_planned_break_utc, Some(now() + 11 * 60_000));
        assert_eq!(result.eligible_device_count, 2);
    }

    #[test]
    fn clamps_future_last_active_to_now() {
        let device = DeviceState {
            last_active_utc: now() + 5 * 60_000,
            ..device("a")
        };

        assert!(is_present(&device, now(), &options()));
    }

    #[test]
    fn tolerates_seconds_of_clock_skew_on_a_break_that_just_ended() {
        let device = DeviceState {
            planned_break_utc: Some(now() - 22_000),
            break_duration_seconds: 20,
            ..device("a")
        };

        assert_eq!(
            relevant_planned_break(&device, now() + 1_000, &options()),
            Some(now() - 22_000)
        );
    }

    #[test]
    fn aggregate_merge_takes_the_earliest_break_and_sums_counts() {
        let left = MeshAggregate {
            lowest_planned_break_utc: Some(now() + 5_000),
            device_count: 2,
            eligible_device_count: 1,
            suppressed_device_count: 0,
        };
        let right = MeshAggregate {
            lowest_planned_break_utc: Some(now() + 1_000),
            device_count: 3,
            eligible_device_count: 2,
            suppressed_device_count: 1,
        };

        let merged = left.merge(&right);

        assert_eq!(merged.lowest_planned_break_utc, Some(now() + 1_000));
        assert_eq!(merged.device_count, 5);
        assert_eq!(merged.eligible_device_count, 3);
        assert_eq!(merged.suppressed_device_count, 1);
    }
}
