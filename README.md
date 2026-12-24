# allgetgpui

> **Disclaimer: 100% vibecoded.** Built entirely through AI-assisted coding sessions as a fast, lightweight experiment. Use at your own risk, review code before running elevated, and expect rough edges.

A faster, simpler, ultra-low-RAM alternative to **[UniGetUI](https://github.com/marticliment/UniGetUI)** built natively in **Rust** with **GPUI** (`gpui-kit`). Zero Electron, zero WebView2, zero Chromium, zero Tokio — just a single snappy Windows executable that unifies **Winget**, **Scoop (portable)**, and **Chocolatey**.

> Inspired by [UniGetUI](https://github.com/marticliment/UniGetUI) by Martí Climent.

---

## Why allgetgpui?

- **Native Rust + GPUI** — renders directly on the GPU for instant startup and smooth scrolling.
- **Very little RAM** — typically a fraction of WebView/managed desktop package managers, with bounded task history (max 50 entries) and cached metadata/icons.
- **Fast & simple** — instant cached Updates view on launch, streaming parallel search across managers, and background auto-updates with 0% CPU while idle.

---

## Features

### Unified Package Management
- **Three managers in one UI:** Search, install, update, and uninstall across **Winget**, **Scoop (portable)**, and **Chocolatey**.
- **Smart deduplication & priority:**
  - Search results show **one entry per app**, preferring **Winget → Scoop (portable) → Chocolatey**, with an inline dropdown to switch sources.
  - Scoop entries clearly show **`(portable)`** next to them.
  - Updates always prefer the **original package manager** first, then fall back to **Winget → Scoop (portable) → Chocolatey**.
- **Relevance ranking:** Main stable releases (e.g. *Mozilla Firefox*) are ranked ahead of dev/beta/nightly/ESR builds.
- **Rich app metadata:** Real cached app icons (`%LOCALAPPDATA%\allgetgpui\icons`), Chocolatey download counts (e.g. `111.8 M Downloads`), **Official** Winget publisher badges (shows both when both apply), and app sizes, with a loading spinner while fetching details.
- **Missing manager installer:** Built-in one-click setup buttons in Settings to install unavailable package managers.

### Fast Updates & Background Automation
- **Microsoft Store-style Updates page:** Update a single app, a selected subset with checkboxes, or everything at once.
- **Clear empty state:** Explicitly displays **No updates available** instead of spinning forever once a scan finishes.
- **Instant launch cache:** Persists installed apps, available updates, and skipped items to `%LOCALAPPDATA%\allgetgpui\updates_cache.json` so the UI renders immediately while refreshing in the background.
- **Background auto-update:** Periodically checks and installs updates in the background (with configurable interval: `30m`, `1h`, `6h`, `12h`, `24h`).
- **Metered-network protection:** Uses Windows `NetworkInformation` to auto-update only on unmetered networks. On metered Wi-Fi/mobile data, pauses and sends both an in-app and OS notification asking whether to update now.
- **Version-aware skipped updates:** Updates that fail because they don't apply to your system (Winget `-1978335189`) are persisted by `(manager, id, version)` so they stop looping across restarts, and **automatically reappear** when a newer supported version is released.

### Parallel Execution & Unified Progress
- **Parallel downloads & installs:** Configurable concurrency (`2`, `4`, `6`, `8` parallel jobs). WinGet jobs are automatically serialized (1 at a time) to avoid `0x80070020` database lock errors while Scoop and Chocolatey continue in parallel.
- **Monotonic unified progress bar:** Single `3% → 100%` phase-mapped progress bar with live ETA and transfer speed — no bouncing back and forth to 100%.
- **Live system diagnostics in status bar:** Real-time Windows download speed (`↓ X.X MB/s` via Win32 `GetIfTable`, zero subprocesses) and live RAM usage (`XX.X MB RAM`).
- **Copyable errors:** One-click copy button directly on failed items in Activity and Updates.

### Single-Shot Permissions & Windows Integration
- **Ask for admin once:** Uses a same-binary elevated helper over a secured named pipe (restricted DACL to `SYSTEM`, `Administrators`, and the caller's exact user SID + Medium Mandatory Label, `PIPE_REJECT_REMOTE_CLIENTS`). Winget and Chocolatey share the single elevated session without repeated UAC prompts.
- **Automatic user-scope fallback:** Detects Winget `-1978335107` and automatically retries user-scope packages unelevated.
- **Single-instance enforcement:** Named Win32 mutex ensures only one instance runs at a time.
- **Live `Processes (N)` dropdown:** Title bar dropdown lists the UI process, elevated helper PID (with click-to-release), active scans/searches, and running child task PIDs (with click-to-cancel).
- **System tray & autostart:** Custom kraft cardboard box icon with **Open allgetgpui**, **Check for updates**, **Start with Windows** (`HKCU\...\Run`), close-to-tray, and **Exit**.
- **Themes & polish:** Custom **Kraft & Obsidian** Dark, Light, and System themes with skeleton ghost loading states, subtle animations, and rotating logs at `%LOCALAPPDATA%\allgetgpui\allgetgpui.log`.

---

## Screenshots

> Add real captures to `docs/screenshots/` to populate all pages and states below.

### Pages

| Updates (pending updates) | Discover (search results + metadata) |
| --- | --- |
| ![Updates page](docs/screenshots/updates.png) | ![Discover page](docs/screenshots/discover.png) |

| Installed apps | Activity (parallel queue & progress) |
| --- | --- |
| ![Installed page](docs/screenshots/installed.png) | ![Activity page](docs/screenshots/activity.png) |

| Settings | Light theme |
| --- | --- |
| ![Settings page](docs/screenshots/settings.png) | ![Light theme](docs/screenshots/light-theme.png) |

### States & Overlays

| Updates — Empty (`No updates available`) | Updates — Ghost skeleton loading |
| --- | --- |
| ![No updates available](docs/screenshots/updates-empty.png) | ![Updates loading skeleton](docs/screenshots/updates-loading.png) |

| Updates — Metered network prompt | Discover — Empty / Quick search |
| --- | --- |
| ![Metered network prompt](docs/screenshots/updates-metered.png) | ![Discover empty](docs/screenshots/discover-empty.png) |

| Activity — Error with one-click Copy | Title bar — `Processes (N)` dropdown |
| --- | --- |
| ![Activity error state](docs/screenshots/activity-error.png) | ![Processes dropdown](docs/screenshots/processes-dropdown.png) |

| System tray menu (cardboard box icon) |
| --- |
| ![System tray menu](docs/screenshots/tray-menu.png) |

---

## Build from Source

Requires Windows 10/11, Rust (2024 edition), and MSVC Build Tools (`vcvars64.bat`).

```powershell
cargo build --release
```

The compiled executable will be at `target\release\allgetgpui.exe`.

---

## Configuration & Data Locations

- Settings: `%APPDATA%\allgetgpui\settings.json`
- Updates & skipped cache: `%LOCALAPPDATA%\allgetgpui\updates_cache.json`
- Cached icons: `%LOCALAPPDATA%\allgetgpui\icons\`
- Logs: `%LOCALAPPDATA%\allgetgpui\allgetgpui.log`
