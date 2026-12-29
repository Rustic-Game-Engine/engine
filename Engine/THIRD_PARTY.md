# Third-party dependency record

This record highlights direct dependency boundaries used by the M0-M6 native slice. Exact
resolved versions are authoritative in `Cargo.lock`; `cargo-deny` enforces source and
license policy on the complete transitive graph.

| Dependency | Boundary and purpose | License family | Failure boundary |
|---|---|---|---|
| `mlua` / `semver` | Lua editor extensions and API compatibility | MIT / (MIT OR Apache-2.0) | Reject incompatible manifests and disable failing extensions |
| `eframe` / `egui` | Native launcher and editor shells | MIT OR Apache-2.0 | Window creation errors return a failing process status; the data and process models remain testable without a physical window |
| `winit` | Native New Window and Standalone runtime shells and `wgpu` surface ownership | MIT OR Apache-2.0 | Window/surface failures return a failing runtime status; process gates can suppress only the physical window while retaining IPC and simulation |
| `gilrs` | Digital controller buttons in embedded Play and native game executables | MIT OR Apache-2.0 | If initialization fails, controller keys remain inactive and keyboard input continues |
| `directories` | `engine-platform::PlatformPaths` user-directory discovery | MIT OR Apache-2.0 | Unavailable required paths are typed startup errors |
| `crossbeam-channel` | Bounded logger and job queues behind engine-owned APIs | MIT OR Apache-2.0 | Full queues use documented non-blocking overflow/rejection behavior |
| `parking_lot` | Private synchronization inside foundation services | MIT OR Apache-2.0 | No lock representation crosses a public/persistent boundary |
| `serde` / `ron` | Versioned project, catalog, settings, and diagnostics formats | MIT OR Apache-2.0 | Future versions are rejected; corruption is diagnosed/quarantined/recovered |
| `uuid` | Backing storage for engine-owned typed IDs | MIT OR Apache-2.0 | Domain-specific newtypes prevent cross-domain ID interchange |
| `thiserror` | Typed library error implementations | MIT OR Apache-2.0 | Application boundaries convert errors to diagnostics and nonzero exits |
| `time` | Human-readable structured-log timestamps | MIT OR Apache-2.0 | Invalid timestamps fall back to Unix epoch formatting |
| `rfd` | Native project/folder picker in the launcher | MIT OR Apache-2.0 | Cancellation is a no-op; manually entered paths remain validated |
| `zip` / `walkdir` | Compress the generated HTML5 site for upload | MIT / MIT OR Unlicense | File and compression errors fail the build and discard the staging folder |
| `wgpu` / `naga` | Private renderer adapter, native surface rendering, and WGSL validation/reflection | MIT OR Apache-2.0 | Backend types remain inside `renderer-wgpu`; surface/device/validation errors cross an engine-owned boundary |
| `bevy_ecs` / `glam` | World storage/schedules and engine math values | MIT OR Apache-2.0 | Stable IDs and serialized engine components remain independent of ECS runtime handles |
| `rusqlite` | Disposable asset index | MIT | `.rmeta` files remain authoritative and index corruption triggers rebuild/quarantine |
| `image`, `gltf`, `tobj`, `hound`, `lewton`, `skrifa` | Bounded baseline asset decoders behind engine-owned artifacts | MIT OR Apache-2.0 compatible | Validation, limits, placeholders, corpus tests, and the isolated worker contain decoder failures |
| `symphonia` | Bundled pure Rust MP3, AAC-LC (ADTS/M4A), and FLAC decoding | MPL-2.0 | Asset source limits, incremental PCM limits, validated mixer samples, corpus tests, and the isolated worker contain decoder failures |
| `ogg`, `opus-pure` | Ogg codec detection and bundled pure Rust mono/stereo Opus decoding with encoder-delay and end-padding trimming | BSD-3-Clause | Validated container packets, bounded decoded PCM, corpus tests, and the isolated worker contain decoder failures |
| `interprocess` | Local authenticated editor/runtime IPC transport | MIT OR Apache-2.0 | Versioned framing, one-use secrets, payload limits, deadlines, and process supervision wrap it |
| `transform-gizmo-egui` / `transform-gizmo` | Standard 3D viewport transform handles, picking, and snapping | MIT OR Apache-2.0 | Results are validated and converted from world to local transforms before authoring preview and undo |
| `egui-snarl` | Scene hierarchy graph nodes, pins, wires, and canvas interaction | MIT OR Apache-2.0 | Graph state is a disposable view of the authoring document; wires cannot mutate parent links |
| `kuchikiki` | HTML parsing, CSS selector matching, and serialization inside the opt-in native UI designer | MIT | Source reads are bounded to 1 MiB; scripts are never evaluated; edits remain in memory until atomic, conflict-checked save |
| `egui_tiles` | Dockable native editor layout | MIT OR Apache-2.0 | Only editor UI state depends on it; authoring state remains in testable engine models |
| Material Design Icons (Pictogrammers) | Embedded upstream SVG script-language icons | Apache-2.0 | Icons are compiled into the editor, so rendering never depends on network availability |
| Lucide Icons | Embedded SVG interface, file-type, transform, playback, and window-control icons | ISC AND MIT | Icons are compiled into the desktop applications and tinted locally; no runtime network access |

`tempfile` manages private build staging and standalone-session scratch directories,
as well as isolated persistence and corruption fixtures. Its handles are not part of
the public game API.
## Direct game export tools

- **Emscripten SDK 6.0.13** compiles the existing game session, Lua/QuickJS and GLES
  renderer to WebAssembly. The installer builder can provision it into `.tools`.
  Compiler tools are build dependencies; the generated runtime is bundled beside
  the editor. Browser initialization/graphics/script failures stop the player and
  display a diagnostic instead of silently substituting another runtime.
- **bindgen / libclang** generate QuickJS bindings for the Emscripten target. They
  do not run in exported games. Host bindings remain the upstream bundled bindings.
- **Gradle wrapper 8.13** is embedded for generated Android builds. Its JAR and
  distribution SHA-256 values are pinned and verified; its Apache-2.0 notice is
  retained in `LICENSES/Gradle-Apache-2.0.txt`. Build failures are reported and
  incomplete outputs are removed.
- **AndroidX WebKit 1.14.0** (Apache-2.0) provides a local HTTPS asset loader in the
  generated Android app. The app uses the compiled game assets and requires no
  Internet permission; external resources/navigation are blocked.
- **epaint_default_fonts** supplies the existing Ubuntu font for browser game UI
  where native system fonts are absent. The package already appears in the native
  UI dependency graph; its font license remains authoritative.

## Dependency maintenance exceptions

`cargo deny` continues to check vulnerabilities, yanked versions, sources, and
licenses. Two maintenance-only advisories are temporarily excepted by ID in
`deny.toml`: `RUSTSEC-2026-0206` (`rustybuzz`) and `RUSTSEC-2026-0192`
(`ttf-parser`). Both arrive through the `resvg`/`usvg`/`fontdb` SVG loaders used
by the editor and runtime. The current compatible upstream releases still use
them, and neither advisory has a fixed version. Remove these exceptions when
the SVG dependency chain migrates to maintained font parsing and shaping crates.
Other advisories for these packages remain enforced.
