using System;
using System.Collections.Generic;
using System.Text.Json;

namespace EyeGuard.Mesh.Contracts
{
    /// <summary>
    /// Wire contract shared by EyeGuard clients and the EyeGuard Mesh service.
    /// </summary>
    public static class MeshProtocol
    {
        /// <summary>Protocol version sent by clients; the service accepts older versions.</summary>
        public const string Version = "1";

        /// <summary>
        /// Shadow mode. The service computes mesh policy but clients MUST NOT act on it yet.
        /// </summary>
        public const string ShadowMode = "shadow";

        public const string HeartbeatPath = "/v1/heartbeat";
        public const string EventsPath = "/v1/events";
        public const string HealthPath = "/v1/health";

        public const int MaxEventsPerBatch = 64;
        public const int MaxIdLength = 128;
        public const int MaxDeviceNameLength = 128;
        public const int MaxPlatformLength = 32;
        public const int MaxAppVersionLength = 32;
        public const int MaxEventNameLength = 64;
        public const int MaxEventProperties = 16;
        public const int MaxPropertyLength = 256;

        public const int MinBreakIntervalMinutes = 1;
        public const int MaxBreakIntervalMinutes = 1440;
        public const int MinBreakDurationSeconds = 1;
        public const int MaxBreakDurationSeconds = 3600;

        /// <summary>
        /// Longest a client may schedule a break ahead of the heartbeat that reports it.
        /// A planned break beyond this horizon is treated as garbage.
        /// </summary>
        public static readonly TimeSpan MaxPlannedHorizon = TimeSpan.FromHours(24);
    }

    /// <summary>Canonical JSON settings for the mesh protocol (camelCase, case-insensitive).</summary>
    public static class MeshJson
    {
        public static readonly JsonSerializerOptions Options = new(JsonSerializerDefaults.Web);
    }

    /// <summary>
    /// A single heartbeat: what the device knows about the user's activity and its next planned break.
    /// </summary>
    public sealed record HeartbeatRequest
    {
        public required string ProtocolVersion { get; init; }

        /// <summary>Mesh the device belongs to. In single-device shadow mode this is the installation id.</summary>
        public required string MeshId { get; init; }

        public required string InstallationId { get; init; }

        public string? DeviceName { get; init; }

        public required string Platform { get; init; }

        public required string AppVersion { get; init; }

        /// <summary>Epoch timestamp at which the user was last active on this device.</summary>
        public required DateTimeOffset LastActiveUtc { get; init; }

        /// <summary>
        /// Epoch timestamp at which this device plans its next break, or null when the device has no plan.
        /// May be in the past when the device is currently in a break.
        /// </summary>
        public DateTimeOffset? PlannedBreakUtc { get; init; }

        /// <summary>False while the device is in a non-interruptible state (full screen, focus mode, game).</summary>
        public required bool IsInterruptible { get; init; }

        public required bool BreaksPaused { get; init; }

        public required int BreakIntervalMinutes { get; init; }

        public required int BreakDurationSeconds { get; init; }

        public required DateTimeOffset SentAtUtc { get; init; }
    }

    /// <summary>Mesh policy answer. In shadow mode clients only record it.</summary>
    public sealed record HeartbeatResponse
    {
        public required string Mode { get; init; }

        public required string ProtocolVersion { get; init; }

        public required DateTimeOffset ServerTimeUtc { get; init; }

        /// <summary>Lowest planned break across eligible devices in the mesh, including a break in progress.</summary>
        public DateTimeOffset? LowestPlannedBreakUtc { get; init; }

        public required int MeshDeviceCount { get; init; }

        public required int EligibleDeviceCount { get; init; }
    }

    public sealed record MeshEvent
    {
        public required string Name { get; init; }

        public required DateTimeOffset OccurredAtUtc { get; init; }

        public IReadOnlyDictionary<string, string>? Properties { get; init; }
    }

    public sealed record EventBatchRequest
    {
        public required string InstallationId { get; init; }

        public required string Platform { get; init; }

        public required string AppVersion { get; init; }

        public required IReadOnlyList<MeshEvent> Events { get; init; }
    }

    public sealed record EventBatchResponse
    {
        public required int Accepted { get; init; }

        public required int Rejected { get; init; }
    }

    public sealed record ErrorResponse
    {
        public required string Error { get; init; }
    }

    public sealed record HealthResponse
    {
        public required string Status { get; init; }

        public required string Mode { get; init; }

        public required string ProtocolVersion { get; init; }

        public required string Store { get; init; }

        public required DateTimeOffset ServerTimeUtc { get; init; }
    }
}
