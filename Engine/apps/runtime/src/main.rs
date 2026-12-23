use engine_core::{
    ApplicationIdentity, ApplicationRole, headless_smoke_requested, run_headless_smoke,
};
use engine_play::{
    AuthenticationToken, LocalEndpoint, PlayMode, RuntimeServerConfig, record_runtime_crash,
    run_native_runtime_server, run_runtime_server_with_scene_ui_renderer,
};
use glam::Mat4;

use engine_play::native_windows::WindowExchange;
use renderer_wgpu::MeshVertex;
use renderer_wgpu::{BackendRequest, TexturedMesh};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use winit::event_loop::{ControlFlow, EventLoop};

mod game_ui;
mod native_windows;
mod standalone;
mod website;

const TOKEN_ENVIRONMENT_VARIABLE: &str = "RUSTIC_RUNTIME_IPC_TOKEN";

fn main() -> ExitCode {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if headless_smoke_requested(&arguments) {
        let identity = ApplicationIdentity::new("rustic-runtime", ApplicationRole::Runtime);
        return match run_headless_smoke(&identity) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Headless smoke failed: {error}");
                ExitCode::FAILURE
            }
        };
    }

    let logs_directory = option_value(&arguments, "--logs").map(PathBuf::from);
    let outcome = std::panic::catch_unwind(|| run(&arguments));
    match outcome {
        Ok(Ok(())) => ExitCode::SUCCESS,
        Ok(Err(error)) => {
            if let Some(directory) = logs_directory {
                record_runtime_crash(&directory, error.clone());
            }
            eprintln!("rustic-runtime: {error}");
            ExitCode::FAILURE
        }
        Err(payload) => {
            let message = payload
                .downcast_ref::<&str>()
                .map_or_else(
                    || {
                        payload
                            .downcast_ref::<String>()
                            .map_or("runtime panicked", String::as_str)
                    },
                    |message| *message,
                )
                .to_owned();
            if let Some(directory) = logs_directory {
                record_runtime_crash(&directory, &message);
            }
            eprintln!("rustic-runtime panic: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run(arguments: &[OsString]) -> Result<(), String> {
    if arguments.first().is_some_and(|value| value == "--website") {
        let address = match arguments {
            [_] => "127.0.0.1:8080",
            [_, option, address] if option == "--website-address" => address
                .to_str()
                .ok_or("Website address is not valid UTF-8")?,
            _ => {
                return Err("Usage: rustic-runtime --website [--website-address <IP:port>]".into());
            }
        };
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        return website::run(
            executable.parent().ok_or("Missing runtime directory")?,
            address,
        );
    }
    if arguments.is_empty() {
        let executable = std::env::current_exe().map_err(|e| e.to_string())?;
        return standalone::run(&executable);
    }
    if !arguments.iter().any(|argument| argument == "--ipc-server") {
        return Err(usage());
    }
    let endpoint_kind = required_utf8(arguments, "--ipc-kind")?;
    let endpoint_address = required_value(arguments, "--ipc-address")?;
    let endpoint = LocalEndpoint::from_arguments(endpoint_kind, endpoint_address)
        .map_err(|error| format!("invalid local IPC endpoint: {error}"))?;
    let snapshot_root = PathBuf::from(required_value(arguments, "--snapshot")?);
    let logs_directory = PathBuf::from(required_value(arguments, "--logs")?);
    let mode = required_utf8(arguments, "--mode")?
        .parse::<PlayMode>()
        .map_err(|error| error.to_string())?;
    let fixed_step_nanos = required_utf8(arguments, "--fixed-step-nanos")?
        .parse::<u64>()
        .map_err(|error| format!("invalid --fixed-step-nanos: {error}"))?;
    let token_text = std::env::var(TOKEN_ENVIRONMENT_VARIABLE)
        .map_err(|_| format!("missing {TOKEN_ENVIRONMENT_VARIABLE}"))?;
    let authentication_token =
        AuthenticationToken::from_hex(&token_text).map_err(|error| error.to_string())?;
    let crash_after_ready = arguments
        .iter()
        .any(|argument| argument == "--crash-after-ready");
    let ignore_stop = arguments.iter().any(|argument| argument == "--ignore-stop");
    let suppress_native_window = arguments
        .iter()
        .any(|argument| argument == "--no-native-window");
    let config = RuntimeServerConfig {
        endpoint,
        authentication_token,
        snapshot_root,
        logs_directory,
        mode,
        fixed_delta: Duration::from_nanos(fixed_step_nanos),
        crash_after_ready,
        ignore_stop,
    };
    if requires_native_window(mode, suppress_native_window) {
        run_windowed_runtime(
            config,
            option_value(arguments, "--game-title").and_then(OsStr::to_str),
            arguments
                .iter()
                .any(|arg| arg == "--native-presentation-only"),
        )
    } else {
        render_runtime(config, None)
    }
}

const fn requires_native_window(mode: PlayMode, suppress_native_window: bool) -> bool {
    !suppress_native_window && matches!(mode, PlayMode::NewWindow | PlayMode::Standalone)
}

fn run_windowed_runtime(
    config: RuntimeServerConfig,
    game_title: Option<&str>,
    native_presentation_only: bool,
) -> Result<(), String> {
    let (default_title, size) = match config.mode {
        PlayMode::Play => unreachable!("embedded play does not create a runtime window"),
        PlayMode::NewWindow => ("Rustic Runtime — New Window", [960.0, 540.0]),
        PlayMode::Standalone => ("Rustic Game — Standalone", [1_280.0, 720.0]),
    };
    let event_loop = EventLoop::new()
        .map_err(|error| format!("could not create native runtime event loop: {error}"))?;
    event_loop.set_control_flow(ControlFlow::Wait);
    let finished = Arc::new(AtomicBool::new(false));
    let server_finished = Arc::clone(&finished);
    let windows = Arc::new(Mutex::new(WindowExchange {
        native_presentation_only,
        ..Default::default()
    }));
    let server_windows = Arc::clone(&windows);
    let server = thread::Builder::new()
        .name("rustic-runtime-server".to_owned())
        .spawn(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                render_runtime(config, Some(server_windows))
            }))
            .unwrap_or_else(|payload| {
                Err(format!(
                    "runtime server panicked: {}",
                    panic_payload_message(payload.as_ref())
                ))
            });
            server_finished.store(true, Ordering::Release);
            outcome
        })
        .map_err(|error| format!("could not start runtime server thread: {error}"))?;
    let mut window_app = native_windows::DesktopGame::new(
        finished,
        windows,
        game_title.unwrap_or(default_title).to_owned(),
        size,
    );
    event_loop
        .run_app(&mut window_app)
        .map_err(|error| format!("native runtime event loop failed: {error}"))?;
    if let Some(error) = window_app.error.take() {
        return Err(error);
    }
    server.join().map_err(|payload| {
        format!(
            "runtime server thread panicked: {}",
            panic_payload_message(payload.as_ref())
        )
    })?
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "quad scale ratios are bounded between zero and one"
)]
fn frame_fit(window_aspect: f64, game_aspect: f64) -> [f32; 16] {
    let scale = if window_aspect > game_aspect {
        glam::Vec3::new((game_aspect / window_aspect) as f32, 1.0, 1.0)
    } else {
        glam::Vec3::new(1.0, (window_aspect / game_aspect) as f32, 1.0)
    };
    Mat4::from_scale(scale).to_cols_array()
}

fn frame_quad() -> TexturedMesh {
    TexturedMesh {
        vertices: vec![
            MeshVertex {
                position: [-1.0, -1.0, 0.0],
                uv: [0.0, 1.0],
            },
            MeshVertex {
                position: [1.0, -1.0, 0.0],
                uv: [1.0, 1.0],
            },
            MeshVertex {
                position: [1.0, 1.0, 0.0],
                uv: [1.0, 0.0],
            },
            MeshVertex {
                position: [-1.0, 1.0, 0.0],
                uv: [0.0, 0.0],
            },
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
        texture_width: 1,
        texture_height: 1,
        texture_rgba8: vec![12, 16, 22, 255],
        model_view_projection: Mat4::IDENTITY.to_cols_array(),
    }
}

fn render_runtime(
    config: RuntimeServerConfig,
    windows: Option<Arc<Mutex<WindowExchange>>>,
) -> Result<(), String> {
    let snapshot_root = config.snapshot_root.clone();
    let fixed_seconds = config.fixed_delta.as_secs_f64();
    let mut scene_builder = renderer_wgpu::GameSceneBuilder::default();
    let mut resources = None;
    let mut game_uis = std::collections::BTreeMap::<Vec<PathBuf>, game_ui::GameUi>::new();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "game aspects fit within the renderer's f32 range"
    )]
    let mut render = move |world: &engine_world::SceneWorld,
                           tick,
                           [width, height]: [u32; 2],
                           aspect: f64,
                           web_ui_paths: &[PathBuf]| {
        // The first render happens after IPC authentication. Keep asset/UI/GPU
        // initialization here so its delays and failures use the readiness path.
        if resources.is_none() {
            let models = engine_assets::load_model_library(&snapshot_root)
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|(id, (_, model))| (id, model))
                .collect();
            let mut renderer = renderer_wgpu::SceneViewportRenderer::new(BackendRequest::Auto)
                .map_err(|e| e.to_string())?;
            renderer.set_environment_root(snapshot_root.clone());
            resources = Some((models, renderer));
        }
        let (models, renderer) = resources
            .as_mut()
            .ok_or("runtime renderer was not initialized")?;
        world.submit_gpu_particle_feedback(renderer.gpu_particle_context(), &[]);
        let scene = scene_builder.build(world, aspect as f32, models);
        #[allow(
            clippy::cast_precision_loss,
            reason = "gameplay ticks fit within f64 precision"
        )]
        let elapsed_seconds = tick as f64 * fixed_seconds;
        renderer
            .set_effect_frame(world.effect_frame())
            .map_err(|error| error.to_string())?;
        let frame = renderer
            .render_at_time(width, height, &scene, elapsed_seconds)
            .map_err(|e| e.to_string())?
            .ok_or("empty game frame")?;
        world.submit_gpu_particle_feedback(
            renderer.gpu_particle_context(),
            &renderer.take_gpu_particle_acknowledgements(),
        );
        let mut pixels = frame.rgba8;
        // Reuse linked UI between frames even when several scenes render in turn.
        if game_uis.len() >= 16 && !game_uis.contains_key(web_ui_paths) {
            game_uis.clear();
        }
        let game_ui = match game_uis.entry(web_ui_paths.to_vec()) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(game_ui::GameUi::load(&snapshot_root)?)
            }
        };
        game_ui.update(&snapshot_root, web_ui_paths)?;
        let ui_frame = game_ui.frame(
            &snapshot_root,
            world,
            scene.view_projection,
            [width, height],
        )?;
        ui_frame.composite_rgba(&mut pixels)?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Ok(engine_play::BgraFrame {
            sequence: tick,
            width,
            height,
            stride_bytes: width * 4,
            pixels,
        })
    };
    match windows {
        Some(windows) => run_native_runtime_server(&config, render, windows),
        None => run_runtime_server_with_scene_ui_renderer(
            config,
            move |world, tick, extent, web_ui_paths| {
                let [width, height] = extent;
                render(
                    world,
                    tick,
                    extent,
                    f64::from(width) / f64::from(height),
                    web_ui_paths,
                )
            },
        ),
    }
    .map_err(|error| error.to_string())
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> &str {
    payload.downcast_ref::<&str>().map_or_else(
        || {
            payload
                .downcast_ref::<String>()
                .map_or("runtime panicked", String::as_str)
        },
        |message| *message,
    )
}

fn required_value<'a>(arguments: &'a [OsString], name: &str) -> Result<&'a OsStr, String> {
    option_value(arguments, name).ok_or_else(|| format!("missing required {name}"))
}

fn required_utf8<'a>(arguments: &'a [OsString], name: &str) -> Result<&'a str, String> {
    required_value(arguments, name)?
        .to_str()
        .ok_or_else(|| format!("{name} is not valid UTF-8"))
}

fn option_value<'a>(arguments: &'a [OsString], name: &str) -> Option<&'a OsStr> {
    arguments
        .windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_os_str())
}

fn usage() -> String {
    "Usage: rustic-runtime --ipc-server --ipc-kind <namespaced|filesystem> \
     --ipc-address <name> --snapshot <path> --logs <path> \
     --mode <play|new-window|standalone> --fixed-step-nanos <n>"
        .to_owned()
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "tests compare exact round trips and deterministic values"
)]
mod tests {
    use super::*;

    #[test]
    fn native_argument_parser_preserves_paths() {
        let arguments = vec![
            OsString::from("--snapshot"),
            OsString::from(r"C:\Projects\My Game\temp\play"),
        ];
        assert_eq!(
            option_value(&arguments, "--snapshot"),
            Some(OsStr::new(r"C:\Projects\My Game\temp\play"))
        );
    }

    #[test]
    fn every_play_mode_has_a_stable_command_name() {
        for (text, mode) in [
            ("play", PlayMode::Play),
            ("new-window", PlayMode::NewWindow),
            ("standalone", PlayMode::Standalone),
        ] {
            assert_eq!(text.parse::<PlayMode>().unwrap(), mode);
        }
    }

    #[test]
    fn external_play_modes_require_native_windows_unless_explicitly_suppressed() {
        assert!(!requires_native_window(PlayMode::Play, false));
        assert!(requires_native_window(PlayMode::NewWindow, false));
        assert!(requires_native_window(PlayMode::Standalone, false));
        assert!(!requires_native_window(PlayMode::NewWindow, true));
        assert!(!requires_native_window(PlayMode::Standalone, true));
    }

    #[test]
    fn native_frame_preserves_game_aspect_ratio() {
        let mesh = frame_quad();
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.indices.len(), 6);
        assert_eq!(
            frame_fit(16.0 / 9.0, 16.0 / 9.0),
            Mat4::IDENTITY.to_cols_array()
        );
        assert_ne!(frame_fit(1.0, 2.0), frame_fit(2.0, 2.0));
    }
}
