using System;

namespace EyeGuard.Mesh.Contracts
{
    /// <summary>
    /// Everything a device knows when it is time to heartbeat.
    /// </summary>
    public sealed record HeartbeatSnapshot
    {
        public required string InstallationId { get; init; }

        public required DateTimeOffset NowUtc { get; init; }

        public required DateTimeOffset LastActiveUtc { get; init; }

        /// <summary>Time left on the local countdown. Negative means the break is due right now.</summary>
        public required TimeSpan UntilNextBreak { get; init; }

        public required bool IsInterruptible { get; init; }

        public required bool BreaksPaused { get; init; }

        public required int BreakIntervalMinutes { get; init; }

        public required int BreakDurationSeconds { get; init; }

        /// <summary>Null until pairing exists; the installation id is used as a single-device mesh.</summary>
        public string? MeshId { get; init; }

        public string? DeviceName { get; init; }

        public string Platform { get; init; } = "windows";

        public string AppVersion { get; init; } = "unknown";
    }

    /// <summary>
    /// Turns local state into a wire heartbeat. Pure so clients and tests share one implementation.
    /// </summary>
    public static class HeartbeatFactory
    {
        /// <summary>Timestamps are truncated to whole seconds: 500 ms clock agreement is plenty.</summary>
        public static DateTimeOffset TruncateToSecond(DateTimeOffset value) =>
            DateTimeOffset.FromUnixTimeSeconds(value.ToUnixTimeSeconds());

        public static HeartbeatRequest Create(HeartbeatSnapshot snapshot)
        {
            ArgumentNullException.ThrowIfNull(snapshot);

            if (string.IsNullOrWhiteSpace(snapshot.InstallationId))
            {
                throw new ArgumentException("Installation id is required.", nameof(snapshot));
            }

            var now = TruncateToSecond(snapshot.NowUtc);

            // A device may not claim to have been active in the future; local clocks do drift.
            var lastActive = TruncateToSecond(snapshot.LastActiveUtc);
            if (lastActive > now)
            {
                lastActive = now;
            }

            // The countdown can momentarily read negative while a break is due.
            var untilNextBreak = snapshot.UntilNextBreak < TimeSpan.Zero ? TimeSpan.Zero : snapshot.UntilNextBreak;
            var plannedBreak = now + untilNextBreak;

            return new HeartbeatRequest
            {
                ProtocolVersion = MeshProtocol.Version,
                MeshId = string.IsNullOrWhiteSpace(snapshot.MeshId) ? snapshot.InstallationId : snapshot.MeshId!,
                InstallationId = snapshot.InstallationId,
                DeviceName = snapshot.DeviceName,
                Platform = string.IsNullOrWhiteSpace(snapshot.Platform) ? "unknown" : snapshot.Platform,
                AppVersion = string.IsNullOrWhiteSpace(snapshot.AppVersion) ? "unknown" : snapshot.AppVersion,
                LastActiveUtc = lastActive,
                PlannedBreakUtc = TruncateToSecond(plannedBreak),
                IsInterruptible = snapshot.IsInterruptible,
                BreaksPaused = snapshot.BreaksPaused,
                BreakIntervalMinutes = Clamp(
                    snapshot.BreakIntervalMinutes,
                    MeshProtocol.MinBreakIntervalMinutes,
                    MeshProtocol.MaxBreakIntervalMinutes),
                BreakDurationSeconds = Clamp(
                    snapshot.BreakDurationSeconds,
                    MeshProtocol.MinBreakDurationSeconds,
                    MeshProtocol.MaxBreakDurationSeconds),
                SentAtUtc = now,
            };
        }

        private static int Clamp(int value, int min, int max) => value < min ? min : value > max ? max : value;
    }
}
