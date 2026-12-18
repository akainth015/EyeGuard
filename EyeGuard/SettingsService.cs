using Microsoft.Windows.Storage;
using System;

namespace EyeGuard
{
    /// <summary>
    /// Service for managing application settings using ApplicationData.LocalSettings
    /// </summary>
    public class SettingsService
    {
        private const string BREAK_INTERVAL_KEY = "BreakInterval";
        private const int DEFAULT_BREAK_INTERVAL = 20; // minutes
        private const int MIN_BREAK_INTERVAL = 10; // minutes
        private const int MAX_BREAK_INTERVAL = 60; // minutes

        private const string BREAK_DURATION_KEY = "BreakDuration";
        private const int DEFAULT_BREAK_DURATION = 20; // seconds
        private const int MIN_BREAK_DURATION = 5; // seconds
        private const int MAX_BREAK_DURATION = 300; // seconds (5 minutes)

        private const string PAUSE_UNTIL_KEY = "PauseUntil";

        private const string BREAK_SOUND_KEY = "BreakSound";
        public const string DEFAULT_BREAK_SOUND = "ms-appx:///Assets/timer-done.wav";

        private const string SETTINGS_ADDON_PURCHASED_KEY = "SettingsAddonPurchased";

        private const string MESH_ENABLED_KEY = "MeshEnabled";
        private const string MESH_SERVER_URL_KEY = "MeshServerUrl";
        private const string INSTALLATION_ID_KEY = "InstallationId";

        private static SettingsService _instance;
        public static SettingsService Instance
        {
            get
            {
                if (_instance == null)
                {
                    _instance = new SettingsService();
                }
                return _instance;
            }
        }

        public event EventHandler<int> BreakIntervalChanged;
        public event EventHandler<int> BreakDurationChanged;
        public event EventHandler<DateTime?> PauseUntilChanged;

        private SettingsService()
        {
            // Initialize settings if they don't exist
            if (!ApplicationData.GetDefault().LocalSettings.Values.ContainsKey(BREAK_INTERVAL_KEY))
            {
                ApplicationData.GetDefault().LocalSettings.Values[BREAK_INTERVAL_KEY] = DEFAULT_BREAK_INTERVAL;
            }
            if (!ApplicationData.GetDefault().LocalSettings.Values.ContainsKey(BREAK_DURATION_KEY))
            {
                ApplicationData.GetDefault().LocalSettings.Values[BREAK_DURATION_KEY] = DEFAULT_BREAK_DURATION;
            }
        }

        /// <summary>
        /// Gets or sets the break interval in minutes (between 10 and 60)
        /// </summary>
        public int BreakInterval
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(BREAK_INTERVAL_KEY, out var value))
                {
                    if (value is int interval)
                    {
                        // Ensure the value is within valid range
                        return Math.Clamp(interval, MIN_BREAK_INTERVAL, MAX_BREAK_INTERVAL);
                    }
                }
                return DEFAULT_BREAK_INTERVAL;
            }
            set
            {
                // Clamp the value to the valid range
                int clampedValue = Math.Clamp(value, MIN_BREAK_INTERVAL, MAX_BREAK_INTERVAL);
                ApplicationData.GetDefault().LocalSettings.Values[BREAK_INTERVAL_KEY] = clampedValue;
                BreakIntervalChanged?.Invoke(this, clampedValue);
            }
        }

        public int MinBreakInterval => MIN_BREAK_INTERVAL;
        public int MaxBreakInterval => MAX_BREAK_INTERVAL;

        /// <summary>
        /// Gets or sets the break duration in seconds (between 5 and 300)
        /// </summary>
        public int BreakDuration
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(BREAK_DURATION_KEY, out var value))
                {
                    if (value is int duration)
                    {
                        // Ensure the value is within valid range
                        return Math.Clamp(duration, MIN_BREAK_DURATION, MAX_BREAK_DURATION);
                    }
                }
                return DEFAULT_BREAK_DURATION;
            }
            set
            {
                // Clamp the value to the valid range
                int clampedValue = Math.Clamp(value, MIN_BREAK_DURATION, MAX_BREAK_DURATION);
                ApplicationData.GetDefault().LocalSettings.Values[BREAK_DURATION_KEY] = clampedValue;
                BreakDurationChanged?.Invoke(this, clampedValue);
            }
        }

        public int MinBreakDuration => MIN_BREAK_DURATION;
        public int MaxBreakDuration => MAX_BREAK_DURATION;

        /// <summary>
        /// Gets or sets the UTC date/time until which breaks are paused. Null means not paused.
        /// </summary>
        public DateTime? PauseUntil
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(PAUSE_UNTIL_KEY, out var value))
                {
                    if (value is long ticks)
                    {
                        var utcDateTime = new DateTime(ticks, DateTimeKind.Utc);
                        // If the pause time has passed, return null
                        if (utcDateTime <= DateTime.UtcNow)
                        {
                            return null;
                        }
                        return utcDateTime;
                    }
                }
                return null;
            }
            set
            {
                if (value.HasValue)
                {
                    // Store as UTC ticks
                    var utcValue = value.Value.Kind == DateTimeKind.Utc
                        ? value.Value
                        : value.Value.ToUniversalTime();
                    ApplicationData.GetDefault().LocalSettings.Values[PAUSE_UNTIL_KEY] = utcValue.Ticks;
                }
                else
                {
                    // Remove the setting
                    ApplicationData.GetDefault().LocalSettings.Values.Remove(PAUSE_UNTIL_KEY);
                }
                PauseUntilChanged?.Invoke(this, value);
            }
        }

        /// <summary>
        /// Checks if breaks are currently paused
        /// </summary>
        public bool IsPaused => PauseUntil.HasValue && PauseUntil.Value > DateTime.UtcNow;

        /// <summary>
        /// Gets or sets the break sound file path (URI or file path)
        /// </summary>
        public string BreakSound
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(BREAK_SOUND_KEY, out var value))
                {
                    if (value is string soundPath && !string.IsNullOrWhiteSpace(soundPath))
                    {
                        // If it's an app resource URI, return it
                        if (soundPath.StartsWith("ms-appx://"))
                        {
                            return soundPath;
                        }

                        // If it's a file path, check if it exists
                        if (System.IO.File.Exists(soundPath))
                        {
                            return soundPath;
                        }

                        // File doesn't exist, fall back to default
                    }
                }
                return DEFAULT_BREAK_SOUND;
            }
            set
            {
                ApplicationData.GetDefault().LocalSettings.Values[BREAK_SOUND_KEY] = value ?? DEFAULT_BREAK_SOUND;
            }
        }

        /// <summary>
        /// Gets or sets the cached license status for the Settings Add-on.
        /// Null means unknown/never verified, false means verified as not purchased, true means verified as purchased.
        /// </summary>
        public bool? CachedSettingsAddonPurchased
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(SETTINGS_ADDON_PURCHASED_KEY, out var value))
                {
                    if (value is bool purchased)
                    {
                        return purchased;
                    }
                }
                return null;
            }
            set
            {
                if (value.HasValue)
                {
                    ApplicationData.GetDefault().LocalSettings.Values[SETTINGS_ADDON_PURCHASED_KEY] = value.Value;
                }
                else
                {
                    ApplicationData.GetDefault().LocalSettings.Values.Remove(SETTINGS_ADDON_PURCHASED_KEY);
                }
            }
        }

        /// <summary>
        /// Whether the user opted in to mesh heartbeats. Off until they say otherwise: the mesh is the only
        /// part of EyeGuard that talks to a server.
        /// </summary>
        public bool MeshEnabled
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(MESH_ENABLED_KEY, out var value))
                {
                    if (value is bool enabled)
                    {
                        return enabled;
                    }
                }
                return false;
            }
            set
            {
                ApplicationData.GetDefault().LocalSettings.Values[MESH_ENABLED_KEY] = value;
            }
        }

        /// <summary>
        /// Where heartbeats go. Empty means this build has no mesh server, which disables heartbeats even
        /// when the user has opted in.
        /// </summary>
        public string MeshServerUrl
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(MESH_SERVER_URL_KEY, out var value))
                {
                    if (value is string url && !string.IsNullOrWhiteSpace(url))
                    {
                        return url;
                    }
                }
                return MeshDefaults.ServerUrl;
            }
            set
            {
                var trimmed = value?.Trim() ?? string.Empty;

                if (trimmed.Length == 0)
                {
                    ApplicationData.GetDefault().LocalSettings.Values.Remove(MESH_SERVER_URL_KEY);
                }
                else
                {
                    ApplicationData.GetDefault().LocalSettings.Values[MESH_SERVER_URL_KEY] = trimmed;
                }
            }
        }

        /// <summary>
        /// Anonymous identifier for this installation, created on first use. It is the device's identity in
        /// the mesh until pairing exists, and it is not tied to a user account.
        /// </summary>
        public string InstallationId
        {
            get
            {
                if (ApplicationData.GetDefault().LocalSettings.Values.TryGetValue(INSTALLATION_ID_KEY, out var value))
                {
                    if (value is string id && !string.IsNullOrWhiteSpace(id))
                    {
                        return id;
                    }
                }

                var created = Guid.NewGuid().ToString("n");
                ApplicationData.GetDefault().LocalSettings.Values[INSTALLATION_ID_KEY] = created;
                return created;
            }
        }
    }
}
