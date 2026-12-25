# allgetgpui

> **Disclaimer: 100% vibecoded.** Built entirely through AI-assisted coding sessions as a fast, lightweight experiment. Use at your own risk, review code before running elevated, and expect rough edges.

A faster, simpler, ultra-low-RAM alternative to **[UniGetUI](https://github.com/marticliment/UniGetUI)** built natively in **Rust** with **GPUI** (`gpui-kit`). Zero Electron, zero WebView2, zero Chromium, zero Tokio — just a single snappy Windows executable that unifies **Winget**, **Scoop (portable)**, and **Chocolatey**.

> Inspired by [UniGetUI](https://github.com/marticliment/UniGetUI) by Martí Climent.

---

## Why allgetgpui?

- **Native Rust + GPUI** — renders directly on the GPU for instant startup and smooth scrolling.
- **Very little RAM** — a fraction of WebView/managed desktop package managers, with bounded task history (max 50 entries) and cached metadata/icons.
- **Fast & simple** — instant cached Updates view on launch, streaming parallel search across managers, and background auto-updates with 0% CPU while idle.

---

## Security Features

- **Strict least-privilege elevation (ask once):** The GPUI interface stays unprivileged. Only explicit installs/updates/uninstalls invoke a same-binary elevated helper over a secured Named Pipe (`PIPE_REJECT_REMOTE_CLIENTS`, DACL restricted to `SYSTEM`, `Administrators`, and the caller's exact user SID + Medium Mandatory Label).
- **Never grants admin rights to updated apps:** `reopen_closed_instances` and `open_log_file` hard-block spawning if the calling process is elevated, so updated apps never inherit Administrator privileges from `allgetgpui`.
- **Zero shell injection & strict input validation:** Every subprocess passes arguments directly via `Command::arg` / `Command::args` (never interpolating package IDs or versions into `cmd /c` or `powershell -Command`). Strict allowlist validators guard package IDs, version strings, and source names.
- **No hash/signature bypasses:** Never passes `--ignore-security-hash` or `--ignore-checksums`.
- **Verified installer integrity:** The custom `allgetgpui-installer.exe` embeds the compressed binary and verifies PE header + **SHA-256** integrity before replacing the target executable.
- **Trust indicators & pre-install safety warnings:**
  - Displays **`Official`** for curated publishers (`Microsoft`, `Mozilla`, `Google`, `Anthropic`, `OpenAI`, `Meta`, `Valve`, etc.) and **Microsoft Store** packages (`9...` / `XP...` Store IDs such as WhatsApp, ChatGPT, and Claude).
  - Surfaces **`Unverified`** (amber) and **`Caution`** (red, for risky keywords) badges with a confirmation modal advising users to verify the publisher ID and scan with **Windows Defender / antivirus** before installing.
  - Shows a per-app loading spinner while metadata is still fetching so `Unverified` never flashes prematurely.
- **Safe destructive defaults:** Bulk uninstall confirmation modals list exact package IDs to remove, and Deep Clean is **off by default** so user configs/data are kept unless explicitly selected. Protected system/shared folders (`Windows`, `System32`, `Microsoft`, `Steam`, `Google`, `Adobe`, etc.) are blocked during both leftover scanning and deletion.

---

## Features

### Unified Discovery & Package Management
- **Three managers in one UI:** Search, install, update, and uninstall across **Winget**, **Scoop (portable)**, and **Chocolatey**.
- **Smart deduplication & priority:** One entry per app preferring **Winget → Scoop (portable) → Chocolatey**, with an inline source dropdown. Scoop entries clearly display **`(portable)`**. Updates always prefer the **original package manager** first.
- **Relevance ranking & aliases:** Main stable apps rank ahead of dev/beta/nightly/ESR builds; shorthand aliases (like `vscode` → `Microsoft.VisualStudioCode`, `whatsapp` → `9NKSQGP7F2NH`) jump straight to the official package.
- **Rich metadata:** Real cached icons (`%LOCALAPPDATA%\allgetgpui\icons`), Chocolatey download counts (`111.8 M Downloads`), `Official` badges, and package sizes (hides meaningless `0 Downloads` tags).
- **Missing manager installer:** One-click setup buttons in Settings for unavailable package managers.

### Fast Updates & Queue Resilience
- **Microsoft Store-style Updates page:** Update 1 app, selected apps, or all at once, with clear **`No updates available`** empty state and instant launch cache (`updates_cache.json`).
- **SemVer risk badges & release notes:** Distinguishes **`Major`**, **`Minor`**, and **`Patch`** updates, plus a one-click **Open release notes / page** (`https://`) link on each row.
- **Per-app update policies:** Persist **`Pin current version`**, **`Ignore this update`**, or **`Auto-update (default)`** per package.
- **Smart running-app handling:**
  - Automatically closes matching background instances before updating/uninstalling and reopens them unelevated after a successful update.
  - If an app is **open in the foreground**, prompts **`Update now`** (warns it will close & reopen) or **`Update later`** (automatically updates **2 minutes after you close the app**).
- **Background auto-update & metered-network protection:** Pauses on metered Wi-Fi/data with an in-app + OS notification asking before downloading.
- **Version-aware skipped updates:** Automatically suppresses WinGet `-1978335189` (not applicable) and `-1978335145` (modified portable, e.g. `yt-dlp`) by `(manager, id, version)` so auto-update never loops — and reappears when a newer version is released.
- **Special-package update guides:** Inline hints for ecosystems that update better via their own toolchain (**Rust/Rustup** `rustup update`, **NVM**, **FNM**, **UV**, **Conda**, game launchers, and MSIX/Store apps).
- **Resilient parallel queue:** Configurable concurrency (`2`, `4`, `6`, `8`; WinGet serialized to avoid `0x80070020` locks), **`Pause / Resume queue`**, **`Retry`**, expandable **`Show logs`**, plain-English error summaries, and one-click **`Copy`** error buttons.
- **Unified monotonic progress bar:** Smooth `3% → 100%` phase-mapped progress with live ETA, speed, and bottom-right live Windows download speed (`GetIfTable`) + RAM readout.

### Bulk Crap Uninstaller-Style **Installed** & **Deep Cleaner**
- **Installed page:** Categorized into **`All` | `Apps` | `Games`**, plus a **`Not in Winget/Scoop/Choco`** compatibility filter, multi-select bulk **`Uninstall selected (N)`**, and **Export / Import** JSON manifests (`%LOCALAPPDATA%\allgetgpui\installed_manifest.json`).
- **Dedicated Deep Cleaner tab:** Automatically scans uninstalled apps for leftover AppData/ProgramData/Program Files folders and `HKCU`/`HKLM` registry keys, **grouped by uninstalled app** with color-coded **`Safe`**, **`Check`**, and **`Caution`** confidence badges. Includes a manual **Scan app** input for previously uninstalled apps.

### Windows Integration & Custom Installer
- **Custom Kraft & Obsidian installer (`allgetgpui-installer.exe`):** Mimics the app's Discover page, auto-types **`allgetgpui`**, shows **`Install`** & **`Uninstall`**, and offers Desktop shortcut, Start Menu shortcut, **Allow auto updates** (on by default), and **Open when finished**. Supports `/S` / `--silent`.
- **Single-instance mutex**, live **`Processes (N)`** dropdown, quick **`Commands`** menu, cardboard box system tray icon with **Start with Windows**, close-to-tray, and **Kraft & Obsidian** Dark / Light / System themes.

---

## Screenshots

### Pages

| Updates | Discover (search results + metadata) |
| --- | --- |
| ![Updates page](docs/screenshots/updates.png) | ![Discover page](docs/screenshots/discover.png) |

| Installed apps | Activity (errors, copy & skipped auto-updates) |
| --- | --- |
| ![Installed page](docs/screenshots/installed.png) | ![Activity page](docs/screenshots/activity.png) |

| Settings | Title bar — `Processes (N)` dropdown |
| --- | --- |
| ![Settings page](docs/screenshots/settings.png) | ![Processes dropdown](docs/screenshots/processes-dropdown.png) |

---

## Install

Download **`allgetgpui-installer.exe`** (or portable **`allgetgpui.exe`**) from [GitHub Releases](https://github.com/ZaneYeet/allgetgpui/releases).

## Build from Source

Requires Windows 10/11, Rust (2024 edition), and MSVC Build Tools (`vcvars64.bat`).

```powershell
cargo build --release
```

The compiled executable will be at `target\release\allgetgpui.exe`.

## Data Locations

- Settings: `%APPDATA%\allgetgpui\settings.json`
- Updates & skipped cache: `%LOCALAPPDATA%\allgetgpui\updates_cache.json`
- Exported manifest: `%LOCALAPPDATA%\allgetgpui\installed_manifest.json`
- Cached icons: `%LOCALAPPDATA%\allgetgpui\icons\`
- Logs: `%LOCALAPPDATA%\allgetgpui\allgetgpui.log`

## License

MIT — see [LICENSE](LICENSE).
