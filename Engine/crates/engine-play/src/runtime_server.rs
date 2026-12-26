//! Runtime-side authenticated control server.

use crate::frame_ring::BgraFrame;
use crate::local_ipc::{AuthenticatedConnection, LocalEndpoint, LocalIpcListener};
use crate::native_windows::{GameWindowId, PRIMARY_WINDOW, RgbaFrame, WindowExchange};
use crate::protocol::{
    AuthenticationToken, ConsoleEvent, ConsoleRecord, ProcessDescriptor, ProcessRole,
    ProtocolError, ProtocolMessage,
};
use crate::script_runtime::RuntimeScripts;
use crate::simulation::{
    ControlAck, ControlRequest, PlayMode, RuntimeSimulation, RuntimeState, SimulationError,
};
use crate::snapshot::{PlaySnapshot, SnapshotError};
use engine_core::logging::{AsyncLogger, LogConfig, LogMetadata, LogRecord, LogStream, Severity};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

/// Complete runtime-server startup contract.
#[derive(Debug, Clone)]
pub struct RuntimeServerConfig {
    pub endpoint: LocalEndpoint,
    pub authentication_token: AuthenticationToken,
    pub snapshot_root: PathBuf,
    pub logs_directory: PathBuf,
    pub mode: PlayMode,
    pub fixed_delta: Duration,
    /// Deterministic failure injection used by supervision/recovery tests.
    pub crash_after_ready: bool,
    /// Deterministic unresponsive-stop fixture used to prove forced cleanup.
    pub ignore_stop: bool,
}

/// Runs one authenticated editor session until Stop/disconnect.
///
/// # Errors
///
/// Returns snapshot validation, listener/authentication/protocol, simulation, or
/// synchronization failures. Persistent log startup failure is non-fatal and falls
/// back to standard error.
///
/// # Panics
///
/// Panics only when the explicit `crash_after_ready` failure-injection flag is set.
#[allow(
    clippy::too_many_lines,
    reason = "the session loop keeps control ordering and shutdown cleanup auditable"
)]
pub fn run_runtime_server(config: RuntimeServerConfig) -> Result<(), RuntimeServerError> {
    let mode = config.mode;
    run_runtime_server_with_renderer(config, move |_, tick| Ok(runtime_frame(mode, tick)))
}

/// Runs the protocol with an application-owned renderer of the live simulation world.
///
/// # Errors
/// Returns snapshot, authentication, protocol, simulation, or synchronization errors.
///
/// # Panics
/// Panics when the explicit `crash_after_ready` failure-injection flag is set.
#[allow(
    clippy::needless_pass_by_value,
    reason = "preserve the owning startup API while deferring initialization until after authentication"
)]
pub fn run_runtime_server_with_renderer(
    config: RuntimeServerConfig,
    render: impl FnMut(&engine_world::SceneWorld, u64) -> Result<BgraFrame, String>,
) -> Result<(), RuntimeServerError> {
    let mut render = render;
    run_runtime_server_with_viewport_renderer(config, move |world, tick, _| render(world, tick))
}

/// Runs a renderer with the editor's requested physical game-view extent.
///
/// # Errors
/// Returns snapshot, authentication, protocol, simulation, or synchronization errors.
///
/// # Panics
/// Panics when the explicit `crash_after_ready` failure-injection flag is set.
pub fn run_runtime_server_with_viewport_renderer(
    config: RuntimeServerConfig,
    mut render: impl FnMut(&engine_world::SceneWorld, u64, [u32; 2]) -> Result<BgraFrame, String>,
) -> Result<(), RuntimeServerError> {
    run_runtime_server_with_scene_ui_renderer(config, move |world, tick, extent, _| {
        render(world, tick, extent)
    })
}

/// Runs the viewport renderer with the active scene's enabled HTML/CSS paths.
/// # Errors
/// Returns snapshot, authentication, protocol, simulation, or synchronization errors.
/// # Panics
/// Panics when the explicit `crash_after_ready` failure-injection flag is set.
#[allow(clippy::needless_pass_by_value)]
pub fn run_runtime_server_with_scene_ui_renderer(
    config: RuntimeServerConfig,
    render: impl FnMut(
        &engine_world::SceneWorld,
        u64,
        [u32; 2],
        &[PathBuf],
    ) -> Result<BgraFrame, String>,
) -> Result<(), RuntimeServerError> {
    let mut render = render;
    run_with_windows(
        &config,
        move |world, tick, extent, _, paths| render(world, tick, extent, paths),
        None,
    )
}

/// Runs the same control server with native window state and per-window rendering.
///
/// # Errors
/// Returns the same session errors as [`run_runtime_server_with_viewport_renderer`].
pub fn run_native_runtime_server<F: Into<RgbaFrame> + Into<BgraFrame>>(
    config: &RuntimeServerConfig,
    render: impl FnMut(&engine_world::SceneWorld, u64, [u32; 2], f64, &[PathBuf]) -> Result<F, String>,
    windows: Arc<Mutex<WindowExchange>>,
) -> Result<(), RuntimeServerError> {
    run_with_windows(config, render, Some(windows))
}

type RenderFrame<'a, F> =
    dyn FnMut(&engine_world::SceneWorld, u64, [u32; 2], f64, &[PathBuf]) -> Result<F, String> + 'a;

fn run_with_windows<F: Into<RgbaFrame> + Into<BgraFrame>>(
    config: &RuntimeServerConfig,
    mut render: impl FnMut(
        &engine_world::SceneWorld,
        u64,
        [u32; 2],
        f64,
        &[PathBuf],
    ) -> Result<F, String>,
    windows: Option<Arc<Mutex<WindowExchange>>>,
) -> Result<(), RuntimeServerError> {
    let process = ProcessDescriptor {
        role: ProcessRole::Runtime,
        process_id: std::process::id(),
        name: "rustic-runtime".to_owned(),
    };
    // Authenticate before loading the snapshot or running project code. Otherwise
    // slow or failed initialization looks like a missing pipe to the editor.
    let mut listener =
        LocalIpcListener::bind(&config.endpoint, config.authentication_token.clone())?;
    let mut connection = listener.accept_authenticated(process.clone())?;
    let logger = start_logger(&config.logs_directory, LogStream::Runtime);
    let result = run_authenticated_session(
        config,
        &mut render,
        windows,
        &mut connection,
        &process,
        logger.as_ref(),
    );
    if let Err(error) = &result {
        let _ = connection.send(
            0,
            &ProtocolMessage::Error {
                code: "runtime_failed".to_owned(),
                message: error.to_string(),
            },
        );
    }
    if let Some(logger) = &logger {
        let _ = logger.shutdown();
    }
    result
}

#[allow(
    clippy::too_many_lines,
    reason = "keep session protocol, simulation worker, and shutdown ordering together"
)]
fn run_authenticated_session<F: Into<RgbaFrame> + Into<BgraFrame>>(
    config: &RuntimeServerConfig,
    render: &mut RenderFrame<'_, F>,
    windows: Option<Arc<Mutex<WindowExchange>>>,
    connection: &mut AuthenticatedConnection,
    process: &ProcessDescriptor,
    logger: Option<&AsyncLogger>,
) -> Result<(), RuntimeServerError> {
    let snapshot = PlaySnapshot::open(&config.snapshot_root)?;
    let scripts = Arc::new(Mutex::new(
        RuntimeScripts::load_snapshot(&snapshot, windows.is_some())
            .map_err(RuntimeServerError::Scripts)?,
    ));
    if snapshot.manifest().mode != config.mode {
        return Err(RuntimeServerError::SnapshotModeMismatch {
            snapshot: snapshot.manifest().mode,
            requested: config.mode,
        });
    }
    let simulation = Arc::new(Mutex::new(RuntimeSimulation::new(
        config.mode,
        config.fixed_delta,
    )?));
    let mut viewport_extent = [640, 360];
    // Finish renderer initialization before advancing simulation time.
    let mut desktop = windows.map(|exchange| DesktopFrames {
        exchange,
        extents: BTreeMap::new(),
    });
    let first_frame = render_session_frame(&scripts, render, desktop.as_mut(), 0, viewport_extent)?;
    let stopping = Arc::new(AtomicBool::new(false));
    let simulation_worker = start_simulation_worker(
        Arc::clone(&simulation),
        Arc::clone(&scripts),
        Arc::clone(&stopping),
    )?;

    let result = (|| {
        if let Some(frame) = first_frame {
            connection.send(0, &ProtocolMessage::Frame(frame))?;
        }
        connection.send(
            0,
            &ProtocolMessage::Ready {
                mode: config.mode,
                fixed_tick: 0,
            },
        )?;
        assert!(
            !config.crash_after_ready,
            "injected runtime crash after readiness"
        );
        emit_console(
            connection,
            logger,
            process,
            Severity::Info,
            "runtime",
            format!("{} runtime ready", config.mode.as_str()),
        )?;
        emit_script_logs(connection, logger, process, &scripts)?;

        loop {
            let received = match connection.receive() {
                Ok(message) => message,
                Err(ProtocolError::Io(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::UnexpectedEof
                            | io::ErrorKind::BrokenPipe
                            | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    break;
                }
                Err(error) => return Err(RuntimeServerError::Protocol(error)),
            };
            if received.sender != ProcessRole::Editor {
                return Err(RuntimeServerError::WrongPeerRole(received.sender));
            }
            let request = match received.message {
                ProtocolMessage::Control(request) => request,
                ProtocolMessage::ResizeViewport(extent) => {
                    viewport_extent = crate::game_view_extent(extent);
                    continue;
                }
                ProtocolMessage::WindowInput(event) => {
                    scripts
                        .lock()
                        .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                        .window_input(event);
                    continue;
                }
                ProtocolMessage::InputKeys(keys) => {
                    scripts
                        .lock()
                        .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                        .set_input_keys(keys);
                    continue;
                }
                ProtocolMessage::PointerInput(events) => {
                    scripts
                        .lock()
                        .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                        .pointer_input(events);
                    continue;
                }
                ProtocolMessage::ResetPointerInput => {
                    scripts
                        .lock()
                        .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                        .reset_pointer_input();
                    continue;
                }
                ProtocolMessage::QueryEntity(id) => {
                    let entity = id.parse().ok();
                    let live = match entity {
                        Some(entity) => scripts
                            .lock()
                            .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                            .live_entity(entity)
                            .map_err(RuntimeServerError::Scripts)?,
                        None => None,
                    };
                    connection.send(
                        received.request_id,
                        &ProtocolMessage::LiveEntity(live.map(Box::new)),
                    )?;
                    continue;
                }
                ProtocolMessage::ReloadScript {
                    format_version,
                    script_id,
                    api_major,
                    source_sha256,
                    source,
                } => {
                    let actual = format!("{:x}", Sha256::digest(&source));
                    let result = if format_version != 1 {
                        Err(format!("unsupported reload version {format_version}"))
                    } else if api_major != 1 {
                        Err(format!("incompatible gameplay API major {api_major}"))
                    } else if actual != source_sha256 {
                        Err("reload source hash mismatch".to_owned())
                    } else {
                        scripts
                            .lock()
                            .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                            .reload(script_id, &source)
                            .map(|count| format!("reloaded {count} running instance(s)"))
                    };
                    let (accepted, message) = match result {
                        Ok(message) => (true, message),
                        Err(message) => (
                            false,
                            format!(
                                "reload rejected; last-known-good behavior retained: {message}"
                            ),
                        ),
                    };
                    connection.send(
                        received.request_id,
                        &ProtocolMessage::ReloadResult { accepted, message },
                    )?;
                    continue;
                }
                ProtocolMessage::Cancel { request_id } => {
                    connection.send(
                        received.request_id,
                        &ProtocolMessage::Cancelled { request_id },
                    )?;
                    continue;
                }
                _ => {
                    connection.send(
                        received.request_id,
                        &ProtocolMessage::Error {
                            code: "unexpected_message".to_owned(),
                            message: "runtime accepts control, reload, and cancel requests after authentication"
                                .to_owned(),
                        },
                    )?;
                    continue;
                }
            };
            let closing = if let Some(desktop) = &mut desktop {
                let (close, errors) = desktop.update(&scripts)?;
                for error in errors {
                    emit_console(
                        connection,
                        logger,
                        process,
                        Severity::Warning,
                        "runtime.window",
                        error,
                    )?;
                }
                close
            } else {
                false
            };
            emit_script_logs(connection, logger, process, &scripts)?;
            let control = if closing {
                ControlRequest::Stop
            } else {
                request
            };
            let mut ack = if request == ControlRequest::Stop && config.ignore_stop {
                let simulation = simulation
                    .lock()
                    .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
                ControlAck {
                    request,
                    state: simulation.state(),
                    fixed_tick: simulation.fixed_tick(),
                }
            } else {
                simulation
                    .lock()
                    .map_err(|_| RuntimeServerError::SimulationPoisoned)?
                    .control(control)?
            };
            ack.request = request;
            if control == ControlRequest::FrameAdvance {
                let mut scripts = scripts
                    .lock()
                    .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
                scripts.begin_window_input_frame();
                scripts.fixed_update(config.fixed_delta.as_secs_f64());
            }
            if control == ControlRequest::Stop {
                let mut scripts = scripts
                    .lock()
                    .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
                scripts.stop();
                let changes = scripts
                    .runtime_changes(snapshot.source_scene_hash(), &snapshot.scene_bytes()?)
                    .map_err(RuntimeServerError::Scripts)?;
                connection.send(
                    received.request_id,
                    &ProtocolMessage::RuntimeChanges(changes),
                )?;
            } else if let Some(frame) = render_session_frame(
                &scripts,
                render,
                desktop.as_mut(),
                ack.fixed_tick,
                viewport_extent,
            )? {
                connection.send(received.request_id, &ProtocolMessage::Frame(frame))?;
            }
            if request != ControlRequest::QueryState {
                emit_console(
                    connection,
                    logger,
                    process,
                    Severity::Debug,
                    "runtime.control",
                    format!(
                        "control {request:?}: state={:?}, fixed_tick={}",
                        ack.state, ack.fixed_tick
                    ),
                )?;
            }
            connection.send(received.request_id, &ProtocolMessage::ControlAck(ack))?;
            if ack.state == RuntimeState::Stopped {
                break;
            }
        }
        Ok(())
    })();

    stopping.store(true, Ordering::Release);
    if simulation_worker.join().is_err() && result.is_ok() {
        return Err(RuntimeServerError::SimulationWorkerPanicked);
    }
    result
}

struct DesktopFrames {
    exchange: Arc<Mutex<WindowExchange>>,
    extents: BTreeMap<GameWindowId, [u32; 2]>,
}

impl DesktopFrames {
    fn update(
        &mut self,
        scripts: &Mutex<RuntimeScripts>,
    ) -> Result<(bool, Vec<String>), RuntimeServerError> {
        let mut scripts = scripts
            .lock()
            .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
        let mut exchange = self
            .exchange
            .lock()
            .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
        for (id, feedback) in std::mem::take(&mut exchange.feedback) {
            if !feedback.extent.contains(&0) {
                self.extents.insert(id, feedback.extent);
            }
            scripts.window_feedback(id, feedback);
        }
        let (close, views) = scripts.window_views(None);
        self.extents.retain(|id, _| views.contains_key(id));
        exchange.frames.retain(|id, _| views.contains_key(id));
        Ok((close, std::mem::take(&mut exchange.errors)))
    }

    fn render<F: Into<RgbaFrame>>(
        &self,
        scripts: &RuntimeScripts,
        render: &mut RenderFrame<'_, F>,
        tick: u64,
        fallback: [u32; 2],
    ) -> Result<Option<BgraFrame>, RuntimeServerError> {
        let (_, views) = scripts.window_views(None);
        let mut frames = BTreeMap::new();
        for (&id, view) in &views {
            let available = self.extents.get(&id).copied().unwrap_or(fallback);
            let extent = view.aspect_override().map_or_else(
                || crate::window_view_extent(available),
                |aspect| crate::viewport::aspect_view_extent(available, aspect),
            );
            let aspect = view.aspect(extent);
            let result = if id == PRIMARY_WINDOW {
                Some(scripts.render_world(|world| {
                    render(world, tick, extent, aspect, scripts.web_ui_paths())
                }))
                .transpose()
            } else if self.extents.contains_key(&id) {
                scripts.render_secondary(&view.scene, |world, paths| {
                    render(world, tick, extent, aspect, paths)
                })
            } else {
                continue;
            };
            let Some(frame) = result.map_err(RuntimeServerError::Scripts)? else {
                continue;
            };
            let frame = frame.map_err(RuntimeServerError::Render)?;
            frames.insert(id, frame.into());
        }
        let primary = frames
            .get(&PRIMARY_WINDOW)
            .ok_or_else(|| RuntimeServerError::Render("native primary view is missing".into()))?;
        // Keep the optional editor copy and conversion outside the event loop lock.
        let local_only = self
            .exchange
            .lock()
            .map_err(|_| RuntimeServerError::SimulationPoisoned)?
            .native_presentation_only;
        let preview = (!local_only).then(|| BgraFrame::from(primary.clone()));
        let mut exchange = self
            .exchange
            .lock()
            .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
        exchange.frames.retain(|id, _| views.contains_key(id));
        exchange.views = views;
        exchange.frames.extend(frames);
        Ok(preview)
    }
}

fn render_session_frame<F: Into<RgbaFrame> + Into<BgraFrame>>(
    scripts: &Mutex<RuntimeScripts>,
    render: &mut RenderFrame<'_, F>,
    desktop: Option<&mut DesktopFrames>,
    tick: u64,
    viewport_extent: [u32; 2],
) -> Result<Option<BgraFrame>, RuntimeServerError> {
    let scripts = scripts
        .lock()
        .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
    if let Some(desktop) = desktop {
        return desktop.render(&scripts, render, tick, viewport_extent);
    }
    scripts
        .render_world(|world| {
            render(
                world,
                tick,
                viewport_extent,
                f64::from(viewport_extent[0]) / f64::from(viewport_extent[1]),
                scripts.web_ui_paths(),
            )
        })
        .map_err(RuntimeServerError::Scripts)?
        .map(|frame| Some(frame.into()))
        .map_err(RuntimeServerError::Render)
}

fn runtime_frame(mode: PlayMode, fixed_tick: u64) -> BgraFrame {
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 64;
    const STRIDE: u32 = WIDTH * 4;
    let mode_color = match mode {
        PlayMode::Play => [48_u8, 140, 70],
        PlayMode::NewWindow => [150_u8, 92, 42],
        PlayMode::Standalone => [108_u8, 62, 156],
    };
    let pulse = u8::try_from(fixed_tick % 96).unwrap_or_default();
    let mut pixels = vec![0_u8; usize::try_from(STRIDE * HEIGHT).unwrap_or_default()];
    for (index, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let checker = ((index % usize::try_from(WIDTH).unwrap_or(1)) / 8
            + (index / usize::try_from(WIDTH).unwrap_or(1)) / 8)
            .is_multiple_of(2);
        let shade = if checker { pulse } else { 0 };
        pixel.copy_from_slice(&[
            mode_color[2].saturating_add(shade),
            mode_color[1].saturating_add(shade),
            mode_color[0].saturating_add(shade),
            255,
        ]);
    }
    BgraFrame {
        sequence: fixed_tick,
        width: WIDTH,
        height: HEIGHT,
        stride_bytes: STRIDE,
        pixels,
    }
}

/// Writes a best-effort crash-stream record without allowing sink failure to panic.
pub fn record_runtime_crash(logs_directory: &std::path::Path, message: impl Into<String>) {
    let message = message.into();
    if let Some(logger) = start_logger(logs_directory, LogStream::Crash) {
        let _ = logger.log(Severity::Fatal, "runtime.crash", None, message);
        let _ = logger.shutdown();
    } else {
        eprintln!("rustic-runtime crash: {message}");
    }
}

fn start_logger(directory: &std::path::Path, stream: LogStream) -> Option<AsyncLogger> {
    match AsyncLogger::start(LogConfig {
        directory: directory.to_path_buf(),
        stream,
        ..LogConfig::default()
    }) {
        Ok(logger) => Some(logger),
        Err(error) => {
            eprintln!("runtime log sink unavailable: {error}");
            None
        }
    }
}

fn emit_console(
    connection: &mut AuthenticatedConnection,
    logger: Option<&AsyncLogger>,
    process: &ProcessDescriptor,
    severity: Severity,
    subsystem: &str,
    message: String,
) -> Result<(), ProtocolError> {
    let record = LogRecord::new(severity, message, LogMetadata::new(subsystem));
    println!("[{}] [{}] {}", severity.as_str(), subsystem, record.message);
    if let Some(logger) = logger {
        let _ = logger.log_record(&record);
    }
    connection.send(
        0,
        &ProtocolMessage::Console(Box::new(ConsoleEvent {
            process: process.clone(),
            record: ConsoleRecord::from_log_record(&record),
            stack_frames: Vec::new(),
        })),
    )
}

fn emit_script_logs(
    connection: &mut AuthenticatedConnection,
    logger: Option<&AsyncLogger>,
    process: &ProcessDescriptor,
    scripts: &Arc<Mutex<RuntimeScripts>>,
) -> Result<(), RuntimeServerError> {
    let scripts = scripts
        .lock()
        .map_err(|_| RuntimeServerError::SimulationPoisoned)?;
    for (level, message) in scripts.drain_logs() {
        let severity = match level.as_str() {
            "error" => Severity::Error,
            "warning" | "warn" => Severity::Warning,
            "debug" => Severity::Debug,
            _ => Severity::Info,
        };
        emit_console(connection, logger, process, severity, "script", message)?;
    }
    Ok(())
}

fn start_simulation_worker(
    simulation: Arc<Mutex<RuntimeSimulation>>,
    scripts: Arc<Mutex<RuntimeScripts>>,
    stopping: Arc<AtomicBool>,
) -> Result<thread::JoinHandle<()>, io::Error> {
    thread::Builder::new()
        .name("rustic-fixed-simulation".to_owned())
        .spawn(move || {
            let mut previous = Instant::now();
            while !stopping.load(Ordering::Acquire) {
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(previous);
                previous = now;
                let Ok(mut simulation) = simulation.lock() else {
                    return;
                };
                let ticks = simulation.advance_elapsed(elapsed);
                let running = simulation.state() == RuntimeState::Running;
                let fixed_delta = simulation.fixed_delta().as_secs_f64();
                drop(simulation);
                if running && let Ok(mut scripts) = scripts.lock() {
                    scripts.begin_window_input_frame();
                    for _ in 0..ticks {
                        scripts.fixed_update(fixed_delta);
                    }
                    scripts.frame_update(elapsed.as_secs_f64());
                }
                thread::sleep(Duration::from_millis(1));
            }
        })
}

/// Runtime-server startup and session failures.
#[derive(Debug, Error)]
pub enum RuntimeServerError {
    #[error(transparent)]
    Snapshot(#[from] SnapshotError),
    #[error("snapshot mode {snapshot:?} does not match requested mode {requested:?}")]
    SnapshotModeMismatch {
        snapshot: PlayMode,
        requested: PlayMode,
    },
    #[error("runtime local IPC failed: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Simulation(#[from] SimulationError),
    #[error("runtime received a post-handshake frame from {0:?}")]
    WrongPeerRole(ProcessRole),
    #[error("runtime simulation synchronization was poisoned")]
    SimulationPoisoned,
    #[error("runtime simulation worker panicked")]
    SimulationWorkerPanicked,
    #[error("runtime script startup/execution failed: {0}")]
    Scripts(String),
    #[error("runtime rendering failed: {0}")]
    Render(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{RuntimeValue, SnapshotBuilder, SnapshotInput, connect_authenticated};
    use engine_scripting::{ScriptManifest, ScriptManifestEntry};
    use engine_world::{EntitySnapshot, LocalTransform, SceneDocument};

    fn startup_config(directory: &std::path::Path, snapshot_root: PathBuf) -> RuntimeServerConfig {
        RuntimeServerConfig {
            endpoint: LocalEndpoint::unique(directory),
            authentication_token: AuthenticationToken::generate(),
            snapshot_root,
            logs_directory: directory.join("logs"),
            mode: PlayMode::Play,
            fixed_delta: Duration::from_millis(16),
            crash_after_ready: false,
            ignore_stop: false,
        }
    }

    #[test]
    fn invalid_snapshot_reports_its_cause_after_authentication() {
        let directory = tempfile::tempdir().unwrap();
        let config = startup_config(directory.path(), directory.path().join("missing-snapshot"));
        let endpoint = config.endpoint.clone();
        let token = config.authentication_token.clone();
        let server = thread::spawn(move || run_runtime_server(config));
        let mut client = connect_authenticated(&endpoint, token, Duration::from_secs(5)).unwrap();
        client
            .set_receive_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let response = client.receive().unwrap();
        let error = server.join().unwrap().unwrap_err();
        assert!(matches!(error, RuntimeServerError::Snapshot(_)));
        assert_eq!(
            response.message,
            ProtocolMessage::Error {
                code: "runtime_failed".into(),
                message: error.to_string(),
            }
        );
    }

    #[test]
    fn packaged_windows_present_locally_without_mirroring_pixels() {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = SnapshotBuilder::new(directory.path().join("game"))
            .stage(
                PlayMode::Standalone,
                SnapshotInput::new("scene/main.scene", b"scene".to_vec()),
                &[],
            )
            .unwrap();
        let scripts = RuntimeScripts::load_snapshot(&snapshot, true).unwrap();
        let desktop = DesktopFrames {
            exchange: Arc::new(Mutex::new(WindowExchange::default())),
            extents: BTreeMap::from([(PRIMARY_WINDOW, [400, 800])]),
        };
        for local_only in [true, false] {
            desktop.exchange.lock().unwrap().native_presentation_only = local_only;
            let preview = desktop
                .render(
                    &scripts,
                    &mut |_, tick, extent, aspect, _| {
                        assert_eq!(extent, [400, 800]);
                        assert!((aspect - 0.5).abs() < f64::EPSILON);
                        Ok(RgbaFrame {
                            sequence: tick,
                            width: 1,
                            height: 1,
                            stride_bytes: 4,
                            pixels: vec![10, 20, 30, 40],
                        })
                    },
                    7,
                    [640, 360],
                )
                .unwrap();
            assert_eq!(preview.is_none(), local_only);
            if let Some(frame) = preview {
                assert_eq!(frame.pixels, [30, 20, 10, 40]);
            }
            let native = desktop
                .exchange
                .lock()
                .unwrap()
                .frames
                .remove(&PRIMARY_WINDOW)
                .unwrap();
            assert_eq!(native.sequence, 7);
            assert_eq!(native.pixels, [10, 20, 30, 40]);
        }
    }

    #[test]
    fn viewport_resizes_reach_the_renderer_without_advancing_paused_simulation() {
        verify_viewport_resizes(PlayMode::Play, crate::game_view_extent);
        verify_viewport_resizes(PlayMode::Standalone, crate::window_view_extent);
    }

    fn verify_viewport_resizes(mode: PlayMode, expected_extent: fn([u32; 2]) -> [u32; 2]) {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = SnapshotBuilder::new(directory.path().join("play"))
            .stage(
                mode,
                SnapshotInput::new("scene/main.scene", b"scene".to_vec()),
                &[],
            )
            .unwrap();
        let mut config = startup_config(directory.path(), snapshot.root().to_path_buf());
        config.mode = mode;
        let endpoint = config.endpoint.clone();
        let token = config.authentication_token.clone();
        let server = thread::spawn(move || {
            run_runtime_server_with_viewport_renderer(config, |_, tick, [width, height]| {
                Ok(BgraFrame {
                    sequence: tick,
                    width,
                    height,
                    stride_bytes: width * 4,
                    pixels: vec![127; (width * height * 4) as usize],
                })
            })
        });
        let mut client = connect_authenticated(&endpoint, token, Duration::from_secs(5)).unwrap();
        client
            .set_receive_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        while !matches!(
            client.receive().unwrap().message,
            ProtocolMessage::Ready { .. }
        ) {}
        client
            .send(1, &ProtocolMessage::Control(ControlRequest::Pause))
            .unwrap();
        let paused_tick = loop {
            if let ProtocolMessage::ControlAck(ack) = client.receive().unwrap().message {
                break ack.fixed_tick;
            }
        };
        for extent in [[1920, 1080], [1080, 1920], [2560, 1080], [0, 0]] {
            client
                .send(2, &ProtocolMessage::ResizeViewport(extent))
                .unwrap();
            client
                .send(3, &ProtocolMessage::Control(ControlRequest::QueryState))
                .unwrap();
            let mut rendered = false;
            loop {
                match client.receive().unwrap().message {
                    ProtocolMessage::Frame(frame) => {
                        assert_eq!([frame.width, frame.height], expected_extent(extent));
                        assert_eq!(frame.sequence, paused_tick);
                        rendered = true;
                    }
                    ProtocolMessage::ControlAck(ack) => {
                        assert!(rendered);
                        assert_eq!(ack.fixed_tick, paused_tick);
                        break;
                    }
                    ProtocolMessage::Error { message, .. } => panic!("Resize failed: {message}"),
                    _ => {}
                }
            }
        }
        client
            .send(4, &ProtocolMessage::Control(ControlRequest::Stop))
            .unwrap();
        while !matches!(
            client.receive().unwrap().message,
            ProtocolMessage::ControlAck(_)
        ) {}
        assert!(server.join().unwrap().is_ok());
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "exercise the packaged runtime input exchange across two simulation steps"
    )]
    #[allow(
        clippy::float_cmp,
        reason = "the fixture writes exact integer translations"
    )]
    fn standalone_window_input_reaches_the_script_over_ipc() {
        use crate::window_input::{MouseButton, WindowInputEvent};
        use engine_scripting::{KeyEvent, KeyEventState};

        let directory = tempfile::tempdir().unwrap();
        let script = ScriptManifestEntry {
            id: engine_scripting::ScriptId::new(),
            language: engine_scripting::ScriptLanguage::Lua54,
            relative_path: "scripts/input.lua".into(),
            api_version: engine_scripting::ScriptApiVersion::CURRENT,
            public_properties: Vec::new(),
        };
        let entity = EntitySnapshot {
            scripts: vec![engine_world::ScriptComponent::new(script.id)],
            ..EntitySnapshot::default()
        };
        let entity_id = entity.id.to_string();
        let mut scene = SceneDocument::new("Window input");
        scene.entities.push(entity);
        let manifest = ScriptManifest {
            format_version: engine_scripting::CURRENT_SCRIPT_MANIFEST_VERSION,
            scripts: vec![script],
        };
        let snapshot = SnapshotBuilder::new(directory.path().join("play"))
            .stage(
                PlayMode::Standalone,
                SnapshotInput::new("scene/main.scene", scene.to_bytes().unwrap()),
                &[
                    SnapshotInput::new(
                        "config/scripts.ron",
                        ron::ser::to_string(&manifest).unwrap().into_bytes(),
                    ),
                    SnapshotInput::new(
                        "scripts/input.lua",
                        br"return { FixedUpdate = function()
                        local key = rustic.key('KeyW')
                        rustic.set_translation(key.held and 1 or 0, Input.mouseWheel().y,
                            Input.mouseButton('middle').clicked and 1 or 0)
                    end }"
                            .to_vec(),
                    ),
                ],
            )
            .unwrap();
        let mut config = startup_config(directory.path(), snapshot.root().to_path_buf());
        config.mode = PlayMode::Standalone;
        let (endpoint, token) = (config.endpoint.clone(), config.authentication_token.clone());
        let server = thread::spawn(move || run_runtime_server(config));
        let mut client = connect_authenticated(&endpoint, token, Duration::from_secs(5)).unwrap();
        client
            .set_receive_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        while !matches!(
            client.receive().unwrap().message,
            ProtocolMessage::Ready { .. }
        ) {}
        let control = |client: &mut AuthenticatedConnection, id, request| {
            client.send(id, &ProtocolMessage::Control(request)).unwrap();
            loop {
                match client.receive().unwrap().message {
                    ProtocolMessage::ControlAck(ack) => {
                        assert_eq!(ack.request, request);
                        break;
                    }
                    ProtocolMessage::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
        };
        // Read each frame and acknowledgement before sending the next request.
        // A Windows named pipe can block while the peer's receive buffer is full.
        control(&mut client, 1, ControlRequest::Pause);
        for event in [
            WindowInputEvent::Key(KeyEvent {
                key: "KeyW".into(),
                state: KeyEventState::Pressed,
                repeat: false,
            }),
            WindowInputEvent::MouseButton {
                button: MouseButton::Middle,
                down: true,
                inside: true,
            },
            WindowInputEvent::MouseButton {
                button: MouseButton::Middle,
                down: false,
                inside: true,
            },
            WindowInputEvent::MouseWheel { x: 0.0, y: -2.0 },
        ] {
            client
                .send(2, &ProtocolMessage::WindowInput(event))
                .unwrap();
        }
        for (index, expected) in [[1.0, -2.0, 1.0], [0.0; 3]].into_iter().enumerate() {
            if index > 0 {
                client
                    .send(
                        2,
                        &ProtocolMessage::WindowInput(WindowInputEvent::FocusLost),
                    )
                    .unwrap();
            }
            control(&mut client, 3, ControlRequest::FrameAdvance);
            client
                .send(4, &ProtocolMessage::QueryEntity(entity_id.clone()))
                .unwrap();
            loop {
                match client.receive().unwrap().message {
                    ProtocolMessage::LiveEntity(Some(entity)) => {
                        assert_eq!(entity.translation, expected);
                        break;
                    }
                    ProtocolMessage::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
        }
        control(&mut client, 5, ControlRequest::Stop);
        assert!(server.join().unwrap().is_ok());
    }

    #[test]
    fn slow_failing_first_render_keeps_handshake_available_and_reports_its_cause() {
        let directory = tempfile::tempdir().unwrap();
        let snapshot = SnapshotBuilder::new(directory.path().join("play"))
            .stage(
                PlayMode::Play,
                SnapshotInput::new("scene/main.scene", b"scene".to_vec()),
                &[],
            )
            .unwrap();
        let config = startup_config(directory.path(), snapshot.root().to_path_buf());
        let endpoint = config.endpoint.clone();
        let token = config.authentication_token.clone();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let server = thread::spawn(move || {
            run_runtime_server_with_renderer(config, move |_, _| {
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Err("graphics adapter initialization failed".into())
            })
        });
        // Renderer startup remains blocked until the handshake has completed.
        let mut client = connect_authenticated(&endpoint, token, Duration::from_secs(5)).unwrap();
        client
            .set_receive_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        release_tx.send(()).unwrap();
        assert_eq!(
            client.receive().unwrap().message,
            ProtocolMessage::Error {
                code: "runtime_failed".into(),
                message: "runtime rendering failed: graphics adapter initialization failed".into(),
            }
        );
        assert!(server.join().unwrap().is_err());
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "exercise the complete authenticated Stop/change-review exchange"
    )]
    fn stop_acknowledges_after_scripts_destroy_and_reparent_authored_entities() {
        let temp = tempfile::tempdir().unwrap();
        let script_id = engine_scripting::ScriptId::new();
        let old_parent = EntitySnapshot {
            name: Some("OldParent".into()),
            local_transform: LocalTransform {
                translation: glam::Vec3::new(10., 0., 0.),
                ..LocalTransform::IDENTITY
            },
            ..EntitySnapshot::default()
        };
        let new_parent = EntitySnapshot {
            name: Some("NewParent".into()),
            local_transform: LocalTransform {
                translation: glam::Vec3::new(20., 0., 0.),
                ..LocalTransform::IDENTITY
            },
            ..EntitySnapshot::default()
        };
        let child = EntitySnapshot {
            name: Some("Child".into()),
            parent: Some(old_parent.id),
            local_transform: LocalTransform {
                translation: glam::Vec3::X,
                ..LocalTransform::IDENTITY
            },
            ..EntitySnapshot::default()
        };
        let deleted = EntitySnapshot {
            scripts: vec![engine_world::ScriptComponent::new(script_id)],
            name: Some("Deleted".into()),
            ..EntitySnapshot::default()
        };
        let moved = EntitySnapshot {
            name: Some("Moved".into()),
            ..EntitySnapshot::default()
        };
        let moved_id = moved.id;
        let mut scene = SceneDocument::new("Review");
        scene.entities = vec![old_parent, new_parent, child, deleted, moved];
        let scene_bytes = scene.to_bytes().unwrap();
        let manifest = ScriptManifest {
            format_version: engine_scripting::CURRENT_SCRIPT_MANIFEST_VERSION,
            scripts: vec![ScriptManifestEntry {
                id: script_id,
                language: engine_scripting::ScriptLanguage::Lua54,
                relative_path: "scripts/review.lua".into(),
                api_version: engine_scripting::ScriptApiVersion::CURRENT,
                public_properties: Vec::new(),
            }],
        };
        let snapshot = SnapshotBuilder::new(temp.path().join("play"))
            .stage(
                PlayMode::Play,
                SnapshotInput::new("scene/main.scene", scene_bytes.clone()),
                &[
                    SnapshotInput::new(
                        "config/scripts.ron",
                        ron::ser::to_string(&manifest).unwrap().into_bytes(),
                    ),
                    SnapshotInput::new(
                        "scripts/review.lua",
                        br"return {Start=function()
                    Entity.destroy('Deleted')
                    Hierarchy.set_parent('OldParent.Child','NewParent')
                    rustic.edit_object_attribute('Moved','Position',{4,0,0})
                end}"
                            .to_vec(),
                    ),
                ],
            )
            .unwrap();
        let endpoint = LocalEndpoint::unique(temp.path());
        let token = AuthenticationToken::generate();
        let config = RuntimeServerConfig {
            endpoint: endpoint.clone(),
            authentication_token: token.clone(),
            snapshot_root: snapshot.root().into(),
            logs_directory: temp.path().join("logs"),
            mode: PlayMode::Play,
            fixed_delta: Duration::from_millis(16),
            crash_after_ready: false,
            ignore_stop: false,
        };
        let server = thread::spawn(move || run_runtime_server(config));
        let mut client = connect_authenticated(&endpoint, token, Duration::from_secs(5)).unwrap();
        client
            .set_receive_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        while !matches!(
            client.receive().unwrap().message,
            ProtocolMessage::Ready { .. }
        ) {}
        client
            .send(42, &ProtocolMessage::Control(ControlRequest::Stop))
            .unwrap();
        let mut changes = None;
        loop {
            let received = client.receive().unwrap();
            match received.message {
                ProtocolMessage::RuntimeChanges(value) => {
                    assert_eq!(received.request_id, 42);
                    changes = Some(value);
                }
                ProtocolMessage::ControlAck(ack) => {
                    assert_eq!(received.request_id, 42);
                    assert_eq!(ack.request, ControlRequest::Stop);
                    assert_eq!(ack.state, RuntimeState::Stopped);
                    break;
                }
                ProtocolMessage::Error { message, .. } => panic!("Stop failed: {message}"),
                _ => {}
            }
        }
        assert!(server.join().unwrap().is_ok());
        let changes = changes.expect("Stop must deliver changes before its acknowledgement");
        assert_eq!(changes.changes.len(), 1);
        assert_eq!(changes.changes[0].target.entity_id, moved_id.to_string());
        assert_eq!(
            changes.changes[0].after,
            RuntimeValue::Vector3([4., 0., 0.])
        );
        assert_eq!(snapshot.scene_bytes().unwrap(), scene_bytes);
    }
}
