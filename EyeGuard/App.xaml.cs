using EyeGuard.Mesh.Contracts;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;
using Microsoft.Windows.AppNotifications;
using Microsoft.Windows.AppNotifications.Builder;
using System;
using System.Diagnostics;
using System.Threading.Tasks;
using Windows.UI.Shell;

namespace EyeGuard
{
    /// <summary>
    /// Provides application-specific behavior to supplement the default Application class.
    /// </summary>
    public partial class App : Application
    {
        private Break breakInstance;
        private readonly MeshClient meshClient = new(SettingsService.Instance);
        private int consecutiveRestartSkips = 0;
        private const int MAX_RESTART_SKIPS = 3;

        // Event to notify when the countdown changes
        public event EventHandler<int> CountdownChanged;

        // Property to expose the current countdown value
        public int MinutesBeforeNextBreak => minutesBeforeNextBreak;

        /// <summary>
        /// Initializes the singleton application object.  This is the first line of authored code
        /// executed, and as such is the logical equivalent of main() or WinMain().
        /// </summary>
        public App()
        {
            InitializeComponent();

            // Subscribe to settings changes
            SettingsService.Instance.BreakIntervalChanged += OnBreakIntervalChanged;
        }

        private void OnBreakIntervalChanged(object sender, int newInterval)
        {
            // Only update the countdown if the new interval is less than the time remaining
            // This prevents extending an existing countdown when increasing the interval
            if (newInterval < minutesBeforeNextBreak)
            {
                UpdateMinutesBeforeNextBreak(newInterval);
            }
        }

        /// <summary>
        /// Invoked when the application is launched.
        /// </summary>
        /// <param name="args">Details about the launch request and process.</param>
        protected override async void OnLaunched(LaunchActivatedEventArgs args)
        {
            var mainInstance = AppInstance.FindOrRegisterForKey("MainInstance");
            var activatedEventArgs = AppInstance.GetCurrent().GetActivatedEventArgs();

            if (!mainInstance.IsCurrent)
            {
                mainInstance.RedirectActivationToAsync(activatedEventArgs).AsTask().Wait();
                Process.GetCurrentProcess().Kill();
                return;
            }

            AppInstance.GetCurrent().Activated += ShowMainWindow;

            // If "suppressNotifications" is a command-line argument, then a notification that EyeGuard
            // is starting should be skipped. Reminder that the first command-line argument is the
            // path to the EyeGuard executable (hence the length check is 1 instead of 0)
            var clArgs = Environment.GetCommandLineArgs();
            if (activatedEventArgs.Kind == ExtendedActivationKind.Launch && clArgs.Length == 1)
            {
                NotifyStartingInBackground();

                // A leak-mitigation restart also launches the app, so only a user launch is an installation
                // coming online.
                meshClient.EnqueueEvent("app_started");
            }

            secretWindow = new MainWindow();

            while (true)
            {
                await Task.Delay(TimeSpan.FromMinutes(1));
                UpdateMinutesBeforeNextBreak(minutesBeforeNextBreak - 1);

                // If the user is not at their computer, the next break should be configured interval minutes after they
                // return and are using the computer for that duration straight.
                PInvokeUtils.SHQueryUserNotificationState(out var notificationState);
                if (notificationState == 1)
                {
                    int breakInterval = SettingsService.Instance.BreakInterval;
                    UpdateMinutesBeforeNextBreak(breakInterval);
                    Debug.WriteLine("Setting the next break to " + breakInterval + " minutes from now because the user is away");
                    continue;
                }

                // Heartbeat once a minute, and only while the device is unlocked and the user opted in.
                if (meshClient.IsEnabled)
                {
                    meshClient.QueueHeartbeat(new HeartbeatSnapshot
                    {
                        InstallationId = SettingsService.Instance.InstallationId,
                        NowUtc = DateTimeOffset.UtcNow,
                        LastActiveUtc = PInvokeUtils.GetLastInputUtc(),
                        UntilNextBreak = TimeSpan.FromMinutes(minutesBeforeNextBreak),
                        IsInterruptible = IsInterruptible(notificationState),
                        BreaksPaused = SettingsService.Instance.IsPaused,
                        BreakIntervalMinutes = SettingsService.Instance.BreakInterval,
                        BreakDurationSeconds = SettingsService.Instance.BreakDuration,
                    });
                }

                if (minutesBeforeNextBreak == 0)
                {
                    int breakInterval = SettingsService.Instance.BreakInterval;
                    UpdateMinutesBeforeNextBreak(breakInterval);

                    // Are breaks paused? Skip this break.
                    if (SettingsService.Instance.IsPaused)
                    {
                        Debug.WriteLine("Skipping break because breaks are paused");
                        // the break should trigger immediately after the pause period ends
                        UpdateMinutesBeforeNextBreak(1);
                        continue;
                    }

                    // Is it a focus session? Skip this break.
                    if (FocusSessionManager.IsSupported && FocusSessionManager.GetDefault().IsFocusActive)
                    {
                        Debug.WriteLine("Skipping break because of a focus session");
                        // the break should trigger immediately after the user is done with their focus session
                        UpdateMinutesBeforeNextBreak(1);
                        continue;
                    }

                    // Is the user doing a presentation, or playing a game? Skip this break.
                    if (notificationState != 5)
                    {
                        Debug.WriteLine("Skipping break because user is not accepting notifications");
                        // the break should trigger immediately after the user is done with their activity
                        UpdateMinutesBeforeNextBreak(1);
                        continue;
                    }

                    // Is the window the user is using full-screened? Skip this break.
                    IntPtr foregroundWindow = PInvokeUtils.GetForegroundWindow();
                    if (foregroundWindow != IntPtr.Zero && PInvokeUtils.isFullscreen(foregroundWindow))
                    {
                        Debug.WriteLine("Skipping break because the users's application is in full-screen");
                        // the break should trigger immediately after the user exits full screen
                        UpdateMinutesBeforeNextBreak(1);
                        continue;
                    }

                    breakInstance = new Break();
                    breakInstance.Ended += OnBreakEnded;
                    await Task.Delay(TimeSpan.FromSeconds(SettingsService.Instance.BreakDuration + 1));

                    // https://github.com/microsoft/microsoft-ui-xaml/issues/7282#issuecomment-1717060648
                    // The code below can be safely deleted once resolved.
                    if (mainWindow == null)
                    {
                        Debug.WriteLine("Restarting EyeGuard to mitigate a memory leak in the WinUI framework");
                        AppInstance.Restart("suppressNotification");
                    }
                    else
                    {
                        consecutiveRestartSkips++;
                        Debug.WriteLine($"Skipping app restart because the main window is open (skip {consecutiveRestartSkips}/{MAX_RESTART_SKIPS})");

                        if (consecutiveRestartSkips >= MAX_RESTART_SKIPS)
                        {
                            Debug.WriteLine($"Restarting anyway after {MAX_RESTART_SKIPS} consecutive skips to mitigate memory leak");
                            AppInstance.Restart("suppressNotification");
                        }
                    }
                }
            }
        }

        /// <summary>
        /// Whether a break triggered right now would be allowed to interrupt. This is the same verdict the
        /// loop uses before showing a break, reported to the mesh as eligibility.
        /// </summary>
        private static bool IsInterruptible(int notificationState)
        {
            if (notificationState != 5)
            {
                return false;
            }

            if (FocusSessionManager.IsSupported && FocusSessionManager.GetDefault().IsFocusActive)
            {
                return false;
            }

            IntPtr foregroundWindow = PInvokeUtils.GetForegroundWindow();
            return foregroundWindow == IntPtr.Zero || !PInvokeUtils.isFullscreen(foregroundWindow);
        }

        private void OnBreakEnded(object sender, bool skipped)
        {
            if (sender is Break endedBreak)
            {
                endedBreak.Ended -= OnBreakEnded;
            }

            meshClient.EnqueueEvent(skipped ? "break_skipped" : "break_completed");
        }

        private static void NotifyStartingInBackground()
        {
            var notification = new AppNotificationBuilder()
                .AddText("Successfully started")
                .AddText("EyeGuard is running in the background, and will open a window when it's time for a break.")
                .BuildNotification();

            AppNotificationManager.Default.Show(notification);
        }

        public void ShowMainWindow(object sender, AppActivationArguments e)
        {
            secretWindow.DispatcherQueue.TryEnqueue(() =>
            {
                if (mainWindow == null)
                {
                    mainWindow = new MainWindow();
                    mainWindow.Closed += ClearMainWindow;
                }
                mainWindow.Activate();
                // because EyeGuard doesn't currently have UI focus or whatever, the window is not opened on top
                // so I will force focus because the user has requested it
                mainWindow.ForceFocus();
            });
        }

        private void ClearMainWindow(object sender, WindowEventArgs args)
        {
            // Create a new main window the next time EyeGuard is launched
            mainWindow = null;
        }

        private void UpdateMinutesBeforeNextBreak(int value)
        {
            minutesBeforeNextBreak = value;
            CountdownChanged?.Invoke(this, minutesBeforeNextBreak);
        }

        private MainWindow mainWindow;
        private MainWindow secretWindow;
        private int minutesBeforeNextBreak = SettingsService.Instance.BreakInterval;

        public MainWindow Window => mainWindow;
        public MainWindow SecretWindow => secretWindow;
    }
}
