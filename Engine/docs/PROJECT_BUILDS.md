# Build and distribute a project

Open a writable project in the editor, choose **File → Build Project…**, and select a target. Every build gets a new `project-*` folder in the project's configured builds directory. The dialog displays requirements, build failures, and the successful output path. Settings are saved in `config/build.json` when you build. Failed output folders are removed; previous successful builds remain available.

Game packages contain a validated snapshot of the **active scene, including unsaved edits**, other scenes in `scene/` or `scenes/`, assets in `assets/`, HTML/CSS UI in `ui/`, game settings, and registered script sources. Save other scenes before building. This packages the engine runtime and scripts; it does not translate scripts into machine code. The current snapshot collector uses these standard content folders. Projects with custom content paths should move referenced content into the standard folders before exporting.

The editor and game runtime automatically reuse geometry for repeated primitives and imported meshes. They skip camera draws for meshes whose bounds are fully outside the view. Shadow passes can still use objects outside the camera view. Games carry the runtime from the engine version used to build them, so rebuild and redistribute your project after updating the engine to get rendering improvements in an existing game.

Desktop games now pass rendered pixels directly to the window in the same
color format. Embedded Play keeps only the latest completed frame. Static web
and Android players read completed frames directly from WebAssembly memory.
Rebuild and deploy the whole package together so the loader and runtime match.
For a performance comparison, use the same scene, camera and window size,
then compare frame times after the scene finishes loading. Hosted web builds
still compress and send images over the network.

## Resolution and aspect ratio

Rebuild your game with the updated editor and runtime. Desktop, static web,
hosted web and Android builds use the available physical pixels automatically.
No script or resolution setting is required. The engine fits each frame within 7,680 pixels per edge and 33,177,600 pixels total (8K UHD). Larger views scale proportionally.
For example, a 7,680 × 4,320 display can render at full resolution when the
game fills the screen. Rotate or resize the game and click an object near
the edge to check that its shape and picking stay aligned. If a desktop game
still shows bars, check startup scripts for an explicit `aspectRatio` and
clear it with `game.window.configure({aspectRatio=false})` in Lua.

8K requires sufficient GPU texture capacity and memory. A single uncompressed
8K color frame uses about 127 MiB. Hosted games also need enough network
bandwidth for each PNG. Reduce the window size if rendering stalls.

## Windows game, installer and uninstaller

Build on Windows with `rustic-runtime.exe` beside the editor. Installed engine distributions include it; source users should build the workspace. A compatible Windows GPU/driver is required to run the game.

1. Select **Windows game (.exe)** and enter the application name.
2. Leave **Create a custom installer** enabled to build setup, or disable it for a portable game folder.
3. For setup, leave the **Inno Setup compiler** field as `ISCC.exe` (or blank). When you click **Build Project**, the background worker finds Inno Setup on PATH, in standard installation folders, or through its Windows uninstall registration. If missing, it downloads the signed Inno Setup 6.7.3 installer from the official GitHub release and installs it for the current user without administrator access. The compiler folder is added to your user PATH, and this build continues without restarting the editor. First installation requires internet access. To use a custom installation, expand **Design installer** and enter its existing absolute `ISCC.exe` path.
4. Set a numeric version such as `1.0.0`, publisher and welcome message. Choose modern/classic wizard styling and whether to offer a desktop shortcut. The dialog shows a text preview.
5. Optionally use **Browse…** beside the license, setup icon, and wizard image fields to select a plain text (`.txt`) license, `.ico` setup icon, and `.bmp` wizard image. The file explorer starts in your project folder and stores the selected path relative to it. Copy files from outside the project into it before selecting them; otherwise the dialog reports an error and keeps the previous value. You can also type or clear these optional paths directly. For example, `branding/license.txt`, `branding/setup.ico`, and `branding/wizard.bmp`. Inno Setup validates image formats/dimensions; its standard large wizard image is 164 × 314 pixels. The compiled wizard displays these images; the editor preview displays text.
6. Click **Build Project**. For the standard wizard, distribute `setup.exe`; for a custom UI, distribute `install/setup.exe`. Alternatively, distribute the complete `game/` folder containing `<Application name>.exe` and `data/`. Launch the game by opening the executable; the editor is not required.

The standard installer uses Inno Setup. If your game uses C# behaviors, install .NET SDK 10 or newer on the computer that runs the game.

Setup installs per user into `%LOCALAPPDATA%\Programs\<Application name>`, adds a Start menu shortcut and an uninstaller, and optionally offers a desktop shortcut. The generated `installer.iss` is kept at the build root for inspection. The setup icon customizes the installer, not the game executable's embedded icon. These are unsigned builds; signing and store publication are separate steps.

The game opens a native window and an isolated simulation. Each game window receives keyboard, mouse and touch input. Closing the main window stops the simulation. Use the [native game window APIs](game-windows.md) to configure display modes, resize limits and secondary scene windows. Logs are written under `%LOCALAPPDATA%\RusticGames\<Application name>\logs` on Windows. Lua 5.4, JavaScript and HTML/CSS script support are bundled. Available sibling DLLs and `rustic-luau-host.exe` are copied. Other external script languages still require their supported toolchains on the player's machine; test the result on a clean machine.

The camera follows the game window's aspect ratio. Resize the game to a tall or
wide window to check framing and pointer alignment.

### Custom UI in `scripts/install` (Windows)

You can replace the setup front end with your own **C# Windows Forms** UI or
**HTML, CSS and JavaScript**. This is a Windows x64 installer feature; gameplay
script registration is not involved. Create these files in your game's project,
then use **File → Build Project… → Windows game (.exe)** with **Create a custom
installer** enabled. No manifest means the standard wizard is used.

The `kind` field explicitly selects a compiled front end. Manifests without
`kind` retain the companion HTTP installer API format; they do not require .NET
or generate `install/setup.exe`. The two manifest schemas are separate: use the
examples below only for a compiled UI. Compiled manifests do not also generate
the Python companion bundle. A portable export with setup disabled does not
compile the UI or export the compiled manifest as an HTTP configuration.

Install **.NET SDK 8 or newer** on the build machine. Rustic checks PATH and
standard .NET installation folders automatically. For a custom installation,
set `DOTNET_ROOT` to the folder containing `dotnet.exe` before opening Rustic.
Publishing restores Microsoft WebView2 from NuGet and the
Windows/.NET runtime packs, requiring network access on the first build. Players
do not need .NET. Web interfaces require the **Microsoft Edge WebView2 Runtime**
on the player's Windows machine; install it from Microsoft if startup reports it
missing. This does not bundle a browser runtime or automatically install it.

#### HTML/CSS/JavaScript example

Create `scripts/install/installer.json`:

```json
{"kind":"web","entry":"index.html"}
```

Create `scripts/install/index.html`:

```html
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Game setup</title>
<style>
  body { font: 18px system-ui; margin: 3rem; background: #17202a; color: white; }
  input { width: 100%; margin-block: 1rem; }
  button { padding: .7rem 1.5rem; }
</style>
<h1 id="title">Game setup</h1>
<label>Install folder <input id="folder"></label>
<button id="install" disabled>Install</button>
<button id="close">Close</button>
<p id="status" role="status"></p>
<script>
const bridge = window.chrome.webview;
const folder = document.getElementById('folder');
const install = document.getElementById('install');
const status = document.getElementById('status');
bridge.addEventListener('message', ({data}) => {
  if (data.type === 'ready') {
    document.getElementById('title').textContent = data.name + ' Setup';
    folder.value = data.directory;
    install.disabled = false;
  }
  if (data.type === 'installing') {
    install.disabled = true;
    status.textContent = 'Installing…';
  }
  if (data.type === 'complete') status.textContent = 'Installed successfully.';
  if (data.type === 'error') {
    install.disabled = false;
    status.textContent = data.message || 'Installation failed: ' + data.exitCode;
  }
});
install.onclick = () => bridge.postMessage({
  type: 'install', directory: folder.value, desktopShortcut: false
});
document.getElementById('close').onclick = () => bridge.postMessage({type: 'close'});
bridge.postMessage({type: 'ready'});
</script>
</html>
```

Put CSS, JavaScript, images and other static assets beside the page and reference
them with relative URLs. The page runs in WebView2 at
`https://installer.rustic/`; navigation to other origins and popup windows are
blocked. The installation bridge accepts messages from this local origin only.
Use `ready` after attaching your message listener. `install` accepts an optional
absolute `directory` (defaults to the local Programs folder) and a Boolean
`desktopShortcut`. Responses are `installing`, `complete` (exit code 0), or
`error` (message or Inno Setup exit code). `close` closes the window when idle.
Only one installation can run, and closing is blocked during installation.
There is no percentage progress or in-progress cancellation API. TypeScript,
React, Sass and other web build tools must produce static HTML/CSS/JavaScript
inside this directory before building the game. Server languages such as PHP
are not executed here.

#### C# example

Use this `scripts/install/installer.json`:

```json
{"kind":"csharp","entry":"InstallerUi.cs"}
```

Create `scripts/install/InstallerUi.cs`:

```csharp
using System.Windows.Forms;

public sealed class InstallerUi : Form
{
    public InstallerUi(InstallerContext context)
    {
        Text = context.GameName + " Setup";
        Width = 600;
        var folder = new TextBox { Dock = DockStyle.Top, Text = context.DefaultDirectory };
        var button = new Button { Dock = DockStyle.Bottom, Text = "Install" };
        Controls.Add(folder);
        Controls.Add(button);
        button.Click += async (_, _) =>
        {
            button.Enabled = false;
            try
            {
                var code = await context.InstallAsync(folder.Text, desktopShortcut: false);
                button.Text = code == 0 ? "Installed" : "Retry (exit " + code + ")";
                button.Enabled = code != 0;
            }
            catch (System.Exception error)
            {
                MessageBox.Show(error.Message);
                button.Enabled = true;
            }
        };
    }
}
```

The entry is a single C# source file defining `public class InstallerUi : Form`
with an `InstallerUi(InstallerContext context)` constructor. The engine supplies
the application entry point and compiles it with .NET 8 Windows Forms. Additional
project files, NuGet dependencies, WPF and arbitrary `.csproj` entry points are
not supported. Put helper classes in the same source file. Access copied assets
through `context.AssetsDirectory`, the extracted folder for bundled UI assets. `InstallAsync(directory, desktopShortcut)`
returns the Inno Setup exit code; `Installing` and `Installed` expose state.
The host prevents window closing during installation.

#### Window title bar, size and controls

For either compiled UI kind, add an optional `window` object to
`scripts/install/installer.json`. For example, this web installer hides the
Windows title bar, starts at 900 × 650, and stays between 600 × 400 and
1200 × 900:

```json
{
  "kind": "web",
  "entry": "index.html",
  "window": {
    "titleBar": false,
    "width": 900,
    "height": 650,
    "minWidth": 600,
    "minHeight": 400,
    "maxWidth": 1200,
    "maxHeight": 900,
    "resizable": true,
    "minimizeButton": true,
    "maximizeButton": true,
    "startMaximized": false
  }
}
```

For C#, keep the same `window` object and use `"kind": "csharp"` and your
`.cs` entry. Rebuild the Windows game with **Create a custom installer** enabled,
then launch the generated `install/setup.exe` to see the configured window.
No scene/script attachment is needed.

| Field | Default when `window` is present | Effect |
| --- | --- | --- |
| `titleBar` | `true` | Show the standard Windows title bar and frame; `false` makes the window borderless. |
| `width`, `height` | `900`, `650` | Initial outer window dimensions, including any native frame. |
| `minWidth`, `minHeight` | `320`, `240` | Smallest permitted outer window dimensions. |
| `maxWidth`, `maxHeight` | `0`, `0` | Largest permitted dimensions; `0` leaves that axis unlimited. |
| `resizable` | `true` | Allow interactive resizing. Fixed windows also disable maximizing. |
| `minimizeButton` | `true` | Enable the native minimize button and web `minimize` command. |
| `maximizeButton` | `true` | Enable maximizing when `resizable` is also true. |
| `startMaximized` | `false` | Start maximized; requires `resizable` and `maximizeButton`. |

Dimensions are Windows Forms pixels; OS minimum frame sizes, display scaling and
the available desktop can affect the visible bounds. Supply positive integers up
to 32767, with minimum ≤ initial ≤ maximum for each finite axis. A maximum of
zero means unlimited. Unknown fields, negative sizes and contradictory limits
stop the build with a window-settings error. Omitted fields take the defaults
above. Omit `window` entirely to preserve existing behavior: web uses the normal
900 × 650 window; C# keeps the form properties set in its constructor. An explicit
`window` object is applied **after** the C# constructor, so it overrides the
corresponding form properties. C# code can read the optional `context.Window`
settings and use ordinary Windows Forms APIs for its own controls.

##### Custom controls for a borderless web UI

Hiding the title bar removes its standard buttons and drag area. Add your own
controls to the HTML page, or keep `titleBar: true`. The `ready` response includes
`window.titleBar`, `window.resizable`, `window.minimizeButton` and
`window.maximizeButton` so your page can adapt its controls.

Add these elements to your existing page and attach their handlers before its
`bridge.postMessage({type: 'ready'})` call. This uses the `bridge` variable from
the web example above:

```html
<header id="window-bar">
  <span>My game setup</span>
  <button id="minimize" aria-label="Minimize">−</button>
  <button id="maximize" aria-label="Maximize or restore">□</button>
  <button id="window-close" aria-label="Close">×</button>
</header>
<button id="resize-corner" aria-label="Resize from bottom right">↘</button>
<script>
const bar = document.getElementById('window-bar');
const minimize = document.getElementById('minimize');
const maximize = document.getElementById('maximize');
const corner = document.getElementById('resize-corner');
bar.onpointerdown = event => {
  if (event.button === 0 && !event.target.closest('button')) {
    event.preventDefault();
    bridge.postMessage({type: 'drag'});
  }
};
minimize.onclick = () => bridge.postMessage({type: 'minimize'});
maximize.onclick = () => bridge.postMessage({type: 'toggleMaximize'});
document.getElementById('window-close').onclick = () =>
  bridge.postMessage({type: 'close'});
corner.onpointerdown = event => {
  if (event.button === 0) {
    event.preventDefault();
    bridge.postMessage({type: 'resize', edge: 'bottomRight'});
  }
};
bridge.addEventListener('message', ({data}) => {
  if (data.type !== 'ready') return;
  bar.hidden = data.window.titleBar;
  minimize.hidden = !data.window.minimizeButton;
  maximize.hidden = !data.window.maximizeButton;
  corner.hidden = data.window.titleBar || !data.window.resizable;
});
</script>
```

The native host enforces the minimize/maximize/resize settings; hiding a button
in HTML is not required to enforce them. `drag` moves a normal window.
`toggleMaximize` switches between normal and maximized states. For borderless
resizing, send `resize` on primary pointer-down with an `edge` of `left`, `right`,
`top`, `bottom`, `topLeft`, `topRight`, `bottomLeft` or `bottomRight`. Position and
style the resize handles yourself. Minimum and maximum sizes remain enforced.
Borderless maximization respects the monitor's taskbar area and finite limits.
Closing through custom controls or Alt+F4 stays blocked during installation.

These settings apply to the compiled installer front end, not the Inno Setup
fallback wizard, the game window or a normal browser tab. For the [companion HTTP
API](CUSTOM_INSTALLER.md), `window` remains layout metadata; the browser or native client owns
its window chrome and size. If resizing is unavailable, check `resizable`,
`titleBar` and your borderless resize handlers. If a window opens with the old
appearance, rebuild and launch the new `install/setup.exe` rather than editing
the source manifest beside an already-built executable.

#### Build output and limits

Distribute **`install/setup.exe`** from the `project-*` build folder. You can
move this file on its own. It opens your custom UI and bundles the .NET runtime,
your installer assets, and the game installer. Web UIs require Microsoft Edge
WebView2 Runtime on the player's machine.

The generated `installer.iss` remains at the build root. Installation uses
the configured game name, publisher, version, shortcuts and per-user uninstaller.
The custom UI calls the Inno Setup backend silently. If you require license
acceptance, implement it in your custom UI. Enable **Offer desktop shortcut**
in build settings before requesting it from your UI.

The manifest must use `web` with an existing `.html` entry or `csharp` with an
existing `.cs` entry, relative to `scripts/install`. Absolute paths, parent
components, escaping resources, unknown manifest fields and symbolic links in
copied inputs are rejected. A malformed manifest stops the build instead of
silently falling back. The directory is copied with `bin/` and `obj/` excluded;
keep credentials and unrelated files out of it. These are trusted author sources:
C# runs as native code with the player's account privileges. Installer sources
are independent of game behaviors; do not register them in `config/scripts.ron`.
Portable Windows builds and website/Android exports do not use this UI.

If publishing fails, check the .NET SDK and the reported NuGet/compiler output.
If the web page is blank, check relative asset paths and script errors in WebView2
developer tools. If installation fails, display the bridge error/exit code, check
that the chosen directory is writable. To diagnose with the standard wizard,
build a copy of the project without the compiled UI manifest. Test installation
and uninstallation from the standalone executable on a clean Windows machine.

### Custom uninstaller UI (Windows)

A Windows setup package can open your own **C# Windows Forms** or
**HTML/CSS/JavaScript** uninstaller from **Settings → Apps → Installed apps**.
You can pair it with the standard setup wizard or a custom setup UI. Without
a custom uninstaller manifest, Windows opens the standard Inno Setup uninstaller.

1. Create `scripts/uninstall/uninstaller.json` in the game project.
2. Add the UI entry and any assets under `scripts/uninstall/`. Paths in the
   manifest are relative to that directory. These files require no scene attachment.
3. On a Windows x64 build machine with Inno Setup and **.NET SDK 8 or newer**,
   use **File → Build Project… → Windows game (.exe)** with **Create a custom
   installer** enabled.
4. Distribute `setup.exe` for the standard installer or `install/setup.exe`
   for the custom installer. Setup embeds and registers the custom uninstaller.
5. Install the game, close it, then select **Uninstall** in Windows Installed
   Apps. Verify that closing your UI before confirming leaves the game
   installed and that confirming removes the game and its installer-managed
   shortcuts.

The optional `window` object uses the same settings as the custom setup UI.
Players do not need a .NET installation. The web UI requires Microsoft Edge
WebView2 Runtime. Inno Setup removes the files recorded during installation
from the actual installation folder, including when a player chose a different
folder during setup. Save files and other content created separately are outside
the removal contract. Silent uninstall commands still use Inno Setup directly.
Portable folders and packages copied by the Python companion installer do not
register a Windows uninstaller.

#### HTML/CSS/JavaScript example

Set `scripts/uninstall/uninstaller.json` to
`{"kind":"web","entry":"index.html"}`, then create
`scripts/uninstall/index.html`:

```html
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<title>Uninstall game</title>
<h1 id="title">Uninstall game</h1>
<p id="directory"></p>
<button id="remove" disabled>Uninstall</button>
<button id="close">Close</button>
<p id="status" role="status"></p>
<script>
const bridge = window.chrome.webview;
const remove = document.getElementById('remove');
const status = document.getElementById('status');
bridge.addEventListener('message', ({data}) => {
  if (data.type === 'ready') {
    document.getElementById('title').textContent = 'Uninstall ' + data.name;
    document.getElementById('directory').textContent = data.directory;
    remove.disabled = false;
  }
  if (data.type === 'uninstalling') {
    remove.disabled = true;
    status.textContent = 'Uninstalling…';
  }
  if (data.type === 'complete') status.textContent = 'Uninstallation finished.';
  if (data.type === 'error') {
    remove.disabled = false;
    status.textContent = data.message || 'Uninstall failed (exit ' + data.exitCode + ').';
  }
});
remove.onclick = () => bridge.postMessage({type: 'uninstall'});
document.getElementById('close').onclick = () => bridge.postMessage({type: 'close'});
bridge.postMessage({type: 'ready'});
</script>
</html>
```

The local WebView2 bridge accepts `ready`, `uninstall`, and `close`, plus
the same window controls as setup. It supplies the installed directory as
display data. The `uninstall` message takes no arguments. The host blocks
closing while removal is running. The bridge reports operation states without
percentage progress or cancellation after removal starts.

#### C# example

Set `scripts/uninstall/uninstaller.json` to
`{"kind":"csharp","entry":"UninstallerUi.cs"}`, then create
`scripts/uninstall/UninstallerUi.cs`:

```csharp
using System.Windows.Forms;

public sealed class UninstallerUi : Form
{
    public UninstallerUi(UninstallerContext context)
    {
        Text = "Uninstall " + context.GameName;
        var directory = new Label { Dock = DockStyle.Top, Text = context.InstallDirectory };
        var remove = new Button { Dock = DockStyle.Bottom, Text = "Uninstall" };
        Controls.Add(directory);
        Controls.Add(remove);
        remove.Click += async (_, _) =>
        {
            remove.Enabled = false;
            try
            {
                var code = await context.UninstallAsync();
                remove.Text = code == 0 ? "Uninstallation finished" : "Retry (exit " + code + ")";
                remove.Enabled = code != 0;
            }
            catch (System.Exception error)
            {
                MessageBox.Show(error.Message);
                remove.Enabled = true;
            }
        };
    }
}
```

The entry is one C# source file defining `UninstallerUi(UninstallerContext)`.
Read bundled files through `context.AssetsDirectory`. Use
`context.Uninstalling` and `context.Uninstalled` to reflect the removal state.
`UninstallAsync()` returns the native Inno Setup exit code. Zero indicates the
uninstall command succeeded.

If the build rejects the manifest, check its `kind` and the entry file's
extension and path. If publishing fails, check the .NET SDK and NuGet access.
If the web UI cannot open, install WebView2 Runtime or open the native
`unins*.exe` under the installed game's `uninstall` folder.

## Playable website

Select **Website (playable game)** in **File → Build Project…**. Choose the website mode:

| Mode | Languages | Hosting |
| --- | --- | --- |
| Hosted runtime (default for new build settings) | Lua 5.4, Luau, JavaScript, Python, C, C++, C#, Java, PHP, HTML/CSS | Native runtime on a matching OS/architecture with GPU and required language toolchains |
| Static WebAssembly | Lua 5.4, JavaScript, HTML/CSS | Any static HTTP/HTTPS host |

Existing saved build settings retain static mode until you select hosted mode.

### Hosted runtime: all scripting languages

Choose **Hosted runtime (all scripting languages)** and click **Build Project**.
The generated `website/` folder contains the native runtime, available sibling
runtime libraries and Luau host, a verified game snapshot in `data/`, player files,
launchers, game title and `readme.md`. It requires no browser-runtime resources.
Registered scripts are retained in their original language and use the same
native gameplay adapters as desktop play; no translation is performed.

1. Keep the complete folder together. Run `start-website.cmd` on Windows, or
   `sh start-website.sh` on Linux/macOS. Use a host matching the exported binary.
2. Install the external toolchains used by the game on that host: Luau, Python,
   C/C++ compiler, .NET SDK, JDK including `javac`, and/or PHP. The included Luau
   host is used when present. Lua 5.4 and JavaScript are bundled. Missing
   registered-script toolchains produce a startup error in the host terminal.
3. Open `http://127.0.0.1:8080`. Each connection starts an independent native game
   session and temporary writable game copy; disconnecting removes that copy.
4. For another port pass `--website-address 127.0.0.1:9090` to the launcher.

For remote players, run on a GPU-capable server with a compatible graphics driver.
Use an HTTPS reverse proxy at the origin root; forward WebSocket upgrades for
`/play` and preserve the public Host and Origin headers. The default listener is
loopback. To bind a server interface pass `--website-address 0.0.0.0:8080`.
Static hosting alone cannot run this mode. No player-side language installation
is needed.

Keyboard, mouse buttons and wheel, touch, scene-linked game UI,
and game audio use the native simulation. Click, tap, or press a key on the
canvas to enable sound. The host streams PNG-compressed frames at up to 30 fps
with stereo 48 kHz audio. Bandwidth varies with scene complexity. Network latency
adds input delay. Up to eight connections are accepted; inactive connections time
out after 30 seconds. Saves are connection-local and not persistent. Browser
microphone forwarding and player-side audio-device selection are unavailable;
native device APIs refer to the host. Run only trusted game packages under a
suitable host account, since native scripts have that account's privileges.

If the page fails, inspect both the browser error and host terminal. Restore
missing/corrupted game data, install reported toolchains, and check GPU drivers,
WebSocket forwarding, matching Host/Origin, proxy timeouts and bandwidth. Reload
after a disconnect to start a fresh session. Stop the launcher to stop hosting.

### Static WebAssembly

Choose **Static WebAssembly (Lua 5.4, JavaScript, HTML/CSS)** and click **Build Project**. The editor exports the current game automatically: its scene snapshot, registered scripts, assets, HTML/CSS game UI, browser player and compiled WebAssembly runtime. **Do not create a `web/` folder or prepare a separate website.** No game server is required.

The output's `website/` directory contains `index.html`, `player.js`, `rustic-browser.js`, `rustic-browser.wasm`, the game file manifest, `data/`, and a `readme.md` with local preview and publishing instructions. Publish the complete directory to any static web host, including a subdirectory. For a local preview:

```sh
python -m http.server 8080 --directory <output>/website
```

Open `http://localhost:8080`. The game starts automatically with no engine-added menu, Play button, or loading overlay; only startup failures display an error. The browser runs the shared Rustic game simulation, physics, scene loading, renderer, Lua/JavaScript behaviors and audio locally. Keyboard input goes to the focused game canvas. Mouse and touch input are mapped to the displayed game image. Click, tap, or press a key in the game to enable audio; browsers require a player interaction before sound can start. Opening `index.html` directly through `file://` does not work because browsers restrict file fetches.

Both players adjust the resolution to the visible game area and display pixel
density as you resize the window, resize an embedded frame or rotate your phone.
For example, an 800 × 450 game area on a 2× display renders at 1,600 × 900 in
static mode. Both website modes temporarily reduce resolution when playback stays slow and restore detail gradually as playback recovers. Screen coverage stays the same. Hosted games send the next input update as soon as a frame is drawn.
If the game still uses the old resolution, rebuild the website with the updated
editor and replace the published files.

Both website modes forward mouse buttons and wheel scrolling to `Input.mouseButton(button)` and `Input.mouseWheel()` during `Update`. For a scene-object click, use the primary button or touch and subscribe with `Input.onClick`. Press and release in the game image to register a mouse click. Wheel input is captured over the image, and changing tabs or losing focus releases held buttons. Re-export existing website builds with the updated editor to get this input support.

Use a recent browser with WebAssembly exception handling and WebGL 2. The generated player reports missing/corrupted files, unsupported graphics and runtime initialization failures. Game files are verified before scripts execute. Browser file writes use the runtime's in-memory filesystem and disappear on reload. Native microphone capture and native audio-device selection are unavailable; ordinary game audio uses Web Audio.

**Static script compatibility:** static web and Android exports currently support Lua 5.4, JavaScript and HTML/CSS behaviors. Scripts that need external desktop processes (including Luau, Python, C/C++, C#, Java and PHP) cause an explicit build error. They are not silently omitted or converted. Use supported behaviors for these targets, or choose the hosted website mode for all scripting languages.

Installed engine distributions bundle `browser-runtime/` beside the editor. Game authors do not need Emscripten to export when those resources are installed. Source developers must build that runtime once with the setup below.

## Android APK and AAB

Select **Android APK (debug)** or **Android App Bundle (release)**. The editor **generates the Android project itself** and packages the same compiled game as local app assets. Do not create an `android/` folder or supply an Android app template. The generated app plays locally in Android System WebView, without a game server or an Internet permission. Touch, mouse and hardware-keyboard input use the shared browser player.

The Android player follows the available screen aspect ratio. Rotate the device
or resize the app window to test portrait and landscape framing.

1. Install JDK 17 or newer and Android SDK **platform 36** plus **build-tools 36.0.0**. Accept SDK licenses with `sdkmanager --licenses`. `JAVA_HOME` can point to the JDK, or `java` can be on PATH. Set `ANDROID_HOME`/`ANDROID_SDK_ROOT` if the SDK is not in the standard Android Studio SDK directory.
2. Enter your own **Android package ID**, for example `com.mystudio.mygame`, a positive **version code**, and a numeric **version name** such as `1.0.0`. Increase the version code for each store update.
3. Build. The bundled Gradle 8.13 wrapper downloads its checksum-verified distribution and Android build dependencies on first use, so that first build requires network access unless those tools are already cached. No user Gradle template, Gradle installation or Android NDK is required.
4. Completed `.apk` or `.aab` files appear under `artifacts/`. The generated temporary Android project is removed after success. APK uses `assembleDebug` and Android's debug signing key. AAB uses `bundleRelease`.

For signed release bundles, set these environment variables before launching the editor:

```text
RUSTIC_ANDROID_KEYSTORE=<absolute path to your keystore>
RUSTIC_ANDROID_STORE_PASSWORD=<store password>
RUSTIC_ANDROID_KEY_ALIAS=<key alias>
RUSTIC_ANDROID_KEY_PASSWORD=<key password>
```

The generated build reads signing credentials from the environment rather than writing them into the project. Keep the keystore outside game assets. Without release signing configuration, an AAB can be produced unsigned; store publication still requires the appropriate signing and testing steps.

Install an APK with `adb install <output>/artifacts/app-0.apk`. An AAB is a publishing artifact, not directly installable with adb. The app requires Android 8.0/API 26 or newer and an updated Android System WebView supporting WebGL 2 and WebAssembly exception handling. The same script/API compatibility limits as static website builds apply.

## Build browser resources from engine source

This is an engine-development step, not a requirement to author a separate website or Android app. Install Python 3, Rust, **Emscripten SDK 6.0.13**, and libclang (for QuickJS bindings). Activate the SDK's `emsdk_env` script, then run from `Engine/`:

```sh
python tools/build-browser-runtime.py
```

The helper installs the Rust Emscripten target and compiles the shared runtime into `target/distribution/browser-runtime/`. For a development editor built with the `dev-fast` profile, use `python tools/build-browser-runtime.py --profile dev-fast`. Keep that directory beside the editor executable. The Windows installer build performs the browser-runtime build and includes its outputs.

The browser runtime uses the engine's single-threaded game session and GLES renderer, rather than recreating gameplay in an unrelated JavaScript engine. Portable snapshots use normalized path separators and fixed-width checksum lengths so Windows/64-bit builds can be verified in WebAssembly/32-bit execution. The desktop runtime still reads legacy version-1 snapshots on their originating architecture.

To run the browser export smoke test after building the development runtime:

```sh
npm ci --prefix tools/browser-tests
npx --prefix tools/browser-tests playwright install chromium
npm test --prefix tools/browser-tests
```

The test exports a real scene and checks rendering at different aspect ratios, Lua/JavaScript startup, keyboard movement, mouse buttons and wheel, touch and object clicks, and rejection of corrupted game data.

## Troubleshooting

- **Build is disabled:** check the Required messages. Read-only editors cannot build; close the other writable editor and reopen the project. Windows packaging requires a Windows host and its bundled runtime. Inno Setup is configured automatically only when creating setup; a missing default compiler does not disable the build. Static website and Android exports require the engine's compiled `browser-runtime/` resources; hosted websites require the native runtime.
- **Inno Setup configuration failed:** check the displayed error, internet access to GitHub releases, and permission to install in your local Programs folder and update your user PATH, then retry **Build Project**. A failed signature check stops installation. You can also install Inno Setup 6 manually and enter its existing absolute `ISCC.exe` path. Invalid custom paths are reported in **Required**; reset the field to `ISCC.exe` for automatic setup. If compilation fails, the build dialog shows the compiler path, exit status and output. Use the output to check your app version or installer images.
- **Browser runtime missing:** install a distribution that includes `browser-runtime/` or build those engine resources from source. There is no project `web/` source folder to configure.
- **Website fails to load:** serve the whole generated `website/` directory over HTTP/HTTPS, check browser WebGL 2/WebAssembly support, and inspect the displayed error and browser console.
- **Unsupported script:** select Hosted runtime for a website using external languages; static web/Android builds require Lua 5.4/JavaScript/HTML behaviors.
- **Resource path rejected:** use a path inside the project without `..` or absolute components. Remove symbolic links from packaged game inputs. Outputs cannot be nested in their input.
- **Gradle fails:** the dialog includes its exit status and output. Check JDK/SDK compatibility, required platform/build-tools packages, SDK licenses, network access for Gradle dependencies, and release signing environment variables.
- **Game fails to launch:** distribute the whole `game/` folder or run setup; do not move only the executable. Restore modified/missing data files, check game logs, graphics drivers, and external language toolchains.
