# Rustic Game Engine

Rustic Game Engine is a native 2D/3D engine and editor under active development. The
repository currently implements the M0-M6 foundation: project/authoring applications,
an engine-owned RHI with a `wgpu` adapter, ECS scenes, an incremental asset pipeline,
and isolated playtesting through an authenticated child runtime.

Electron is not used. The desktop applications are native Rust executables rendered through `egui`/`wgpu`.

## Implemented slice

- [Editor plugins and the add-on API](docs/EDITOR_PLUGINS.md)
- Separate native project manager, authoring editor, runtime, and asset worker.
- Versioned projects, templates, scenes, sidecars, catalogs, settings, snapshots, and IPC.
- Transactional persistence, safe VFS paths, stable IDs, bounded jobs/logging, and recovery.
- Engine-owned RHI/resource model plus isolated `renderer-wgpu` WGSL rendering to both
  deterministic offscreen targets and live native `winit` surfaces.
- ECS hierarchy, deterministic scene migration, primitives, extraction, and centralized undo.
- SQLite/DDC asset pipeline with required baseline importers and isolated risky decoding.
- Dockable editor panels, project locking/read-only mode, workspace recovery, and play controls.
- Authenticated isolated runtime with bounded frames, embedded Play, distinct native New
  Window/Standalone shells, live console, exact frame advance, crash supervision, and
  explicit undoable runtime-change review/apply.
- External-editor-first Lua, JavaScript, Python, C#, C/C++, Java, PHP, and Web gameplay
  with stable script identities, generated VS Code
  workspace/API annotations, versioned manifests/components, isolated execution,
  deterministic input actions, clickable diagnostics, and last-known-good hot reload.
- File → Build Project packaging for Windows games and custom installers, playable websites,
  and generated Android apps. See [Build and distribute a project](docs/PROJECT_BUILDS.md).
- Strict locked workspace gates, dependency/license/advisory policy, and Windows/Linux CI.

The architectural baseline and staged roadmap live in
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) and
[`docs/ROADMAP.md`](docs/ROADMAP.md). Current acceptance evidence and remaining manual
qualification are recorded in [`docs/M0-M6_STATUS.md`](docs/M0-M6_STATUS.md).

## Build

Native Linux builds need pkg-config and the libudev development package (`libudev-dev` on Debian and Ubuntu) for controller input.

Install the Rust toolchain named in `rust-toolchain.toml`, then run:

```powershell
cargo install cargo-deny --locked --version 0.20.2
cargo xtask doctor
cargo xtask test

# Equivalent individual quality commands:
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --workspace --all-targets
```

Launch the native project manager with `cargo xtask run project-manager`. It can create
or import a project and starts the editor as a separate native process.

## Windows installer

Installed Windows builds check GitHub Releases for updates on launch and hourly
while Rustic is open, including when an earlier update is waiting. Newer releases
download automatically and prompt once per release in a focused Rustic window; a small **Update** title-bar button remains after dismissal. Updating
asks to save unsaved scenes, closes Rustic gracefully, then reopens its windows
and projects after installation succeeds. Updates after a normal exit do not
reopen the app. Windows may request
elevation for an all-users installation. Older builds need one manual upgrade to
receive the updater. See [Automatic desktop updates](docs/AUTOMATIC_UPDATES.md)
for verification, logs and source-build limitations.

From PowerShell, build a self-contained `.exe` installer with:

```powershell
powershell -ExecutionPolicy Bypass -File .\tools\build-windows-installer.ps1
```

The command installs the pinned Rust toolchain and Inno Setup locally under `.tools`
when either is missing, verifies rustup against its official SHA-256 checksum and
Inno Setup's Authenticode signature, then writes the installer to `dist`. The installed application
ships the project manager, editor, runtime, and asset worker and does not require Rust,
Cargo, or Inno Setup. Setup lets users select Python, C#, C/C++, Java, and PHP; selected
toolchains are installed through Windows Package Manager. Lua 5.4, JavaScript/QuickJS,
and HTML/CSS support are bundled. Users can install more toolchains later from the
Start-menu Language Toolchain Manager or by rerunning Setup; shared toolchains can be
removed through Windows Installed Apps. Because it is a desktop application, its
folder is not added to `PATH` by default; pass `-InstallDirectoryOnPath` to select that
installer option by default.

The builder validates the installer script with Inno Setup before compiling the
engine. This preflight omits the unbuilt binaries and disables output; it cannot
produce a distributable installer.

Setup checks and installs all selected optional toolchains in one noninteractive
PowerShell process as the original user. A bundled GUI setup helper starts PowerShell
and the agent backend with `CREATE_NO_WINDOW`; the manager also starts WinGet without
a console. The project manager uses the Windows GUI subsystem, including when
launched from Setup's Finish screen. Already-installed toolchains
are skipped. If PowerShell cannot start, or WinGet returns an initialization failure
(`142` or `0xc0000142`), Setup reports the optional-toolchain failure once and leaves
the installed engine usable with its bundled languages. Setup always saves a log in
`%TEMP%` named `Setup Log ...txt`; the failure dialog gives its exact path. To choose
a persistent location, run `RusticGameEngine-Setup-<version>.exe /LOG="C:\path\setup.log"`.
If PowerShell started, its transcript is in the original user's
`%LOCALAPPDATA%\Rustic Game Engine\logs\toolchain-install.log`. The helper captures
child output and exit codes in that user's `logs\setup-launch.log` under the same
directory. The Setup log records failures to start the helper even when neither
child log could be created. If `0xc0000142` occurs only during Setup or its Finish
launch but Rustic opens from Start, use a build containing the console-free helper.
Diagnose PowerShell or Microsoft App Installer separately if **Language Toolchain
Manager** also fails outside Setup. Agent integration errors are reported separately;
retry with `rustic-agent-backend.exe --install-user-integrations` after closing Setup.

On Windows, run the toolchain regression tests with
`powershell -NoProfile -ExecutionPolicy Bypass -File .\tools\test-language-toolchains.ps1`.
Pass `-InstallerPath .\dist\RusticGameEngine-Setup-<version>.exe` to also test silent
packaged Setup with all optional languages, simulated WinGet initialization failures,
and bundled languages only. The tests use a local mock WinGet executable and never
download or install external toolchains.
The builder also runs `tools\test-installer-launch.ps1` against the distribution
helper and project manager to check GUI subsystem headers, console-free child
launches, output capture, argument forwarding, and exact child exit codes.

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for the decision-record and project-file safety
conventions.

To build an installer in the cloud, use the repository's **Windows installer**
GitHub Actions workflow (`.github/workflows/windows-installer.yml` at the repository
root). Once the workflow is on the default branch, select **Run workflow** and
choose the branch to build. It runs the same installer script on a Windows runner.
After a successful run, download the **RusticGameEngine-Windows-Installer** artifact
from the run page and extract the ZIP to obtain the setup `.exe`. Artifacts require
GitHub access to this repository and are retained for 30 days.

Explorer rename, clipboard, drag and script-scope controls are described in [`docs/EXPLORER.md`](docs/EXPLORER.md).

3D camera controls and keyboard-focus troubleshooting are described in [`docs/VIEWPORT_NAVIGATION.md`](docs/VIEWPORT_NAVIGATION.md).

Gameplay authors should start with [`docs/GAMEPLAY_PROGRAMMING.md`](docs/GAMEPLAY_PROGRAMMING.md).
