<p align="center">
<img src="docs/images/eyeguard.png" height="256">
<h1>EyeGuard</h1>
</p>

![A black window with a 20-second timer and a skip break button](docs/images/RestWindow.png)

## How it works
EyeGuard will run at startup in the background and send you a notification every 20 minutes
(according to the
<a href="https://www.medicalnewstoday.com/articles/321536#supporting-evidence">20 20 20 rule</a>).
It will show a timer for how long you should redirect your eyes, and disappear after it ends.

If you are in focus mode, playing a game, or your app is taking up the full monitor it rests on, then
EyeGuard will skip the break to avoid interrupting you.

## EyeGuard Mesh (opt-in, shadow mode)
The home page has a checkbox that lets a device send a heartbeat to the EyeGuard Mesh service once a
minute while it is unlocked: when you were last active, when your next break is planned, and whether
EyeGuard would be allowed to interrupt you right now. It is off until you turn it on, and it needs no
account.

The service is a [Hydro](https://hydro.run) dataflow running in embedded mode, so the mesh rule is
checked by Hydro's simulator over every interleaving, and it lives in one Rust binary. It is in shadow
mode, so it answers with the mesh's next break and EyeGuard only records the answer: today's break
timing on a single device is exactly what it was before. See
[mesh-hydro/README.md](mesh-hydro/README.md) for the service and [infra/README.md](infra/README.md)
for deployment.

## Built with
EyeGuard is built with the Windows App SDK, WinUI 3, and P/Invoke. 
The latest version is inspired by 
<a href="https://github.com/slgobinath/SafeEyes">SafeEyes</a>, by slgobinath.
It is distribued with MSIX packaging, and built in Visual Studio.

If you'd like to contribute, set up the Windows App SDK through Visual Studio,
and have at it! If you encounter any issues, feel free to reach out via email or
GitHub issues/discussions.
