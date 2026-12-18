#nullable enable
using EyeGuard.Mesh.Contracts;
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Net.Http;
using System.Net.Http.Json;
using System.Reflection;
using System.Text.Json;
using System.Threading.Tasks;

namespace EyeGuard
{
    /// <summary>
    /// Best-effort client for the EyeGuard mesh service. The mesh is an enhancement, so every call is
    /// fire and forget: a failure must never disturb the break timer.
    /// </summary>
    internal sealed class MeshClient
    {
        private const int MaxQueuedEvents = 64;

        private static readonly HttpClient Http = new() { Timeout = TimeSpan.FromSeconds(10) };
        private static readonly string AppVersion =
            Assembly.GetExecutingAssembly().GetName().Version?.ToString(3) ?? "unknown";

        private readonly Queue<MeshEvent> pendingEvents = new();
        private readonly object pendingEventsLock = new();
        private readonly SettingsService settings;

        internal MeshClient(SettingsService settings)
        {
            this.settings = settings;
        }

        internal bool IsEnabled => settings.MeshEnabled && !string.IsNullOrWhiteSpace(settings.MeshServerUrl);

        internal string Status
        {
            get
            {
                if (!settings.MeshEnabled)
                {
                    return "Off. EyeGuard sends nothing.";
                }

                return string.IsNullOrWhiteSpace(settings.MeshServerUrl)
                    ? "On, but this build has no mesh server configured."
                    : "On. A heartbeat is sent once a minute while this device is unlocked.";
            }
        }

        /// <summary>Queues a discrete event; events ride along with the next heartbeat.</summary>
        internal void EnqueueEvent(string name, IReadOnlyDictionary<string, string>? properties = null)
        {
            if (!IsEnabled)
            {
                return;
            }

            lock (pendingEventsLock)
            {
                if (pendingEvents.Count >= MaxQueuedEvents)
                {
                    pendingEvents.Dequeue();
                }

                pendingEvents.Enqueue(new MeshEvent
                {
                    Name = name,
                    OccurredAtUtc = HeartbeatFactory.TruncateToSecond(DateTimeOffset.UtcNow),
                    Properties = properties,
                });
            }
        }

        /// <summary>
        /// Sends one heartbeat without blocking the caller: the break timer runs on the same loop, and a
        /// slow mesh must not delay a break.
        /// </summary>
        internal void QueueHeartbeat(HeartbeatSnapshot snapshot)
        {
            if (!IsEnabled)
            {
                return;
            }

            _ = PerformHeartbeatAsync(snapshot);
        }

        private async Task PerformHeartbeatAsync(HeartbeatSnapshot snapshot)
        {
            try
            {
                var request = HeartbeatFactory.Create(snapshot);
                var response = await PostAsync<HeartbeatRequest, HeartbeatResponse>(MeshProtocol.HeartbeatPath, request)
                    .ConfigureAwait(false);

                if (response is not null)
                {
                    // Shadow mode: the service answers, and EyeGuard only records the answer. The local
                    // countdown stays authoritative, so one device behaves exactly as it does today.
                    Debug.WriteLine(
                        $"Mesh heartbeat accepted: mode={response.Mode} devices={response.MeshDeviceCount} " +
                        $"eligible={response.EligibleDeviceCount} lowest={response.LowestPlannedBreakUtc:o}");
                }

                await FlushEventsAsync().ConfigureAwait(false);
            }
            catch (Exception ex)
            {
                Debug.WriteLine($"Mesh heartbeat failed: {ex.Message}");
            }
        }

        private async Task FlushEventsAsync()
        {
            List<MeshEvent> batch = new();

            lock (pendingEventsLock)
            {
                while (batch.Count < MeshProtocol.MaxEventsPerBatch && pendingEvents.Count > 0)
                {
                    batch.Add(pendingEvents.Dequeue());
                }
            }

            if (batch.Count == 0)
            {
                return;
            }

            var request = new EventBatchRequest
            {
                InstallationId = settings.InstallationId,
                Platform = MeshDefaults.Platform,
                AppVersion = AppVersion,
                Events = batch,
            };

            // Dropped on failure on purpose: these are sampled metrics, not a ledger worth retrying.
            await PostAsync<EventBatchRequest, EventBatchResponse>(MeshProtocol.EventsPath, request).ConfigureAwait(false);
        }

        private async Task<TResponse?> PostAsync<TRequest, TResponse>(string path, TRequest body)
        {
            try
            {
                var url = settings.MeshServerUrl.TrimEnd('/') + path;
                using var response = await Http.PostAsJsonAsync(url, body, MeshJson.Options).ConfigureAwait(false);

                if (!response.IsSuccessStatusCode)
                {
                    Debug.WriteLine($"Mesh {path} returned {(int)response.StatusCode}");
                    return default;
                }

                return await response.Content.ReadFromJsonAsync<TResponse>(MeshJson.Options).ConfigureAwait(false);
            }
            catch (Exception ex) when (ex is HttpRequestException or TaskCanceledException or JsonException or UriFormatException or NotSupportedException)
            {
                Debug.WriteLine($"Mesh {path} failed: {ex.Message}");
                return default;
            }
        }
    }
}
