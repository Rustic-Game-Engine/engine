//! Child runtime launch, control, crash observation, and deterministic cleanup.

use crate::changes::RuntimeChangeSet;
use crate::frame_ring::{BgraFrame, FrameRingError};
use crate::local_ipc::{AuthenticatedConnection, LocalEndpoint, connect_authenticated_with_retry};
use crate::protocol::{
    AuthenticationToken, ConsoleEvent, LiveEntityProperties, ProtocolError, ProtocolMessage,
};
use crate::simulation::{ControlAck, ControlRequest, PlayMode};
use engine_core::ScriptId;
use sha2::{Digest, Sha256};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use thiserror::Error;

const TOKEN_ENVIRONMENT_VARIABLE: &str = "RUSTIC_RUNTIME_IPC_TOKEN";

/// Shell-free child launch contract for `rustic-runtime`.
#[derive(Debug, Clone)]
pub struct RuntimeLaunch {
    pub executable: PathBuf,
    pub snapshot_root: PathBuf,
    pub logs_directory: PathBuf,
    pub endpoint: LocalEndpoint,
    pub mode: PlayMode,
    pub fixed_delta: Duration,
    /// Budget for connecting/authenticating, and again for receiving the first Ready.
    pub connect_timeout: Duration,
    pub stop_grace_period: Duration,
    pub extra_arguments: Vec<OsString>,
}

impl RuntimeLaunch {
    pub fn new(
        executable: impl Into<PathBuf>,
        snapshot_root: impl Into<PathBuf>,
        logs_directory: impl Into<PathBuf>,
        mode: PlayMode,
        ipc_filesystem_parent: impl AsRef<Path>,
    ) -> Self {
        Self {
            executable: executable.into(),
            snapshot_root: snapshot_root.into(),
            logs_directory: logs_directory.into(),
            endpoint: LocalEndpoint::unique(ipc_filesystem_parent),
            mode,
            fixed_delta: Duration::from_nanos(1_000_000_000 / 60),
            connect_timeout: Duration::from_secs(30),
            stop_grace_period: Duration::from_secs(2),
            extra_arguments: Vec::new(),
        }
    }
}

/// Observed child termination.
#[derive(Debug)]
pub enum SupervisorExit {
    /// Runtime exited within the graceful stop window.
    Graceful(ExitStatus),
    /// Runtime required forced process-tree termination.
    Forced(ExitStatus),
    /// Runtime exited independently (including a crash).
    Exited(ExitStatus),
}

impl SupervisorExit {
    pub fn status(&self) -> ExitStatus {
        match self {
            Self::Graceful(status) | Self::Forced(status) | Self::Exited(status) => *status,
        }
    }
}

/// Editor-owned child and authenticated control channel.
#[derive(Debug)]
pub struct SupervisedRuntime {
    child: Child,
    connection: Option<AuthenticatedConnection>,
    stop_grace_period: Duration,
    next_request_id: u64,
    console_events: VecDeque<ConsoleEvent>,
    frames: LatestFrame,
    runtime_changes: Option<RuntimeChangeSet>,
    terminal: bool,
}

impl SupervisedRuntime {
    /// Spawns the runtime in a new process group and waits for authenticated Ready.
    ///
    /// # Errors
    ///
    /// On launch/handshake/readiness failure the child tree is killed and reaped before
    /// the error is returned.
    pub fn spawn(launch: &RuntimeLaunch) -> Result<Self, SupervisorError> {
        let token = AuthenticationToken::generate();
        let mut command = Command::new(&launch.executable);
        command
            .arg("--ipc-server")
            .arg("--ipc-kind")
            .arg(launch.endpoint.kind_argument())
            .arg("--ipc-address")
            .arg(launch.endpoint.address_argument())
            .arg("--snapshot")
            .arg(&launch.snapshot_root)
            .arg("--logs")
            .arg(&launch.logs_directory)
            .arg("--mode")
            .arg(launch.mode.as_str())
            .arg("--fixed-step-nanos")
            .arg(launch.fixed_delta.as_nanos().to_string())
            .args(&launch.extra_arguments)
            .env(TOKEN_ENVIRONMENT_VARIABLE, token.to_secret_hex())
            .stdin(Stdio::null())
            // Runtime diagnostics are transported over the authenticated IPC
            // channel. The editor is a GUI process, so inheriting its standard
            // handles can pass invalid handles to a console child on Windows.
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_process_group(&mut command);
        let mut child = command.spawn().map_err(|source| SupervisorError::Spawn {
            executable: launch.executable.clone(),
            source,
        })?;
        let connection = match connect_authenticated_with_retry(
            &launch.endpoint,
            token,
            launch.connect_timeout,
            || {
                if let Some(status) = child.try_wait()? {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        format!("runtime exited before IPC authentication with {status}"),
                    ));
                }
                Ok(())
            },
        ) {
            Ok(connection) => connection,
            Err(error) => {
                let _ = terminate_tree_and_reap(&mut child);
                return Err(SupervisorError::Startup {
                    executable: launch.executable.clone(),
                    logs_directory: launch.logs_directory.clone(),
                    source: error,
                });
            }
        };
        let mut runtime = Self {
            child,
            connection: Some(connection),
            stop_grace_period: launch.stop_grace_period,
            next_request_id: 2,
            console_events: VecDeque::new(),
            frames: LatestFrame::default(),
            runtime_changes: None,
            terminal: false,
        };
        runtime.wait_until_ready(launch.connect_timeout)?;
        Ok(runtime)
    }

    pub fn process_id(&self) -> u32 {
        self.child.id()
    }

    /// Sends the keys currently held by the focused play viewport.
    /// # Errors
    /// Returns an error if the runtime terminated or the protocol send fails.
    pub fn set_input_keys(&mut self, keys: Vec<String>) -> Result<(), SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        self.connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?
            .send(request_id, &ProtocolMessage::InputKeys(keys))?;
        Ok(())
    }

    /// Sends ordered game-view pointer events.
    ///
    /// # Errors
    /// Returns an error if the runtime terminated or the IPC send fails.
    pub fn send_pointer_input(
        &mut self,
        events: Vec<crate::pointer_input::PointerEvent>,
    ) -> Result<(), SupervisorError> {
        self.send_input_message(&ProtocolMessage::PointerInput(events))
    }

    /// Cancels captured pointers without generating clicks.
    ///
    /// # Errors
    /// Returns an error if the runtime terminated or the IPC send fails.
    pub fn reset_pointer_input(&mut self) -> Result<(), SupervisorError> {
        self.send_input_message(&ProtocolMessage::ResetPointerInput)
    }

    /// Forwards a focused game window's keyboard or mouse event to compatible runtimes.
    ///
    /// # Errors
    /// Returns an error if the runtime terminated or the IPC send fails.
    pub fn send_window_input(
        &mut self,
        event: crate::window_input::WindowInputEvent,
    ) -> Result<(), SupervisorError> {
        if self.connection.as_ref().is_some_and(|connection| {
            connection.negotiated_version().minor < crate::protocol::WINDOW_INPUT_MINOR
        }) {
            return Ok(());
        }
        self.send_input_message(&ProtocolMessage::WindowInput(event))
    }

    fn send_input_message(&mut self, message: &ProtocolMessage) -> Result<(), SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        self.connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?
            .send(request_id, message)?;
        Ok(())
    }

    /// Requests a physical pixel extent for embedded game rendering.
    ///
    /// # Errors
    /// Returns an error if the runtime terminated or the protocol send fails.
    pub fn set_viewport_extent(&mut self, extent: [u32; 2]) -> Result<(), SupervisorError> {
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        self.connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?
            .send(request_id, &ProtocolMessage::ResizeViewport(extent))?;
        Ok(())
    }

    /// Sends a pause/resume/step/query request and waits for its barrier acknowledgement.
    ///
    /// # Errors
    ///
    /// Returns protocol, timeout, runtime diagnostic, or premature-exit failures.
    pub fn control(
        &mut self,
        request: ControlRequest,
        timeout: Duration,
    ) -> Result<ControlAck, SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let connection = self
            .connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?;
        connection.set_receive_timeout(Some(timeout))?;
        connection.send(request_id, &ProtocolMessage::Control(request))?;
        loop {
            let received = connection.receive()?;
            match received.message {
                ProtocolMessage::ControlAck(ack) if received.request_id == request_id => {
                    return Ok(ack);
                }
                ProtocolMessage::Console(event) => self.console_events.push_back(*event),
                ProtocolMessage::Frame(frame) => self.frames.publish(frame)?,
                ProtocolMessage::RuntimeChanges(changes) => self.runtime_changes = Some(changes),
                ProtocolMessage::Error { code, message } => {
                    return Err(SupervisorError::Runtime { code, message });
                }
                _ => {}
            }
        }
    }

    /// Reads the selected entity's current runtime properties.
    /// # Errors
    /// Returns an error for a terminated runtime, protocol failure, or timeout.
    pub fn query_entity(
        &mut self,
        id: String,
        timeout: Duration,
    ) -> Result<Option<LiveEntityProperties>, SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let connection = self
            .connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?;
        connection.set_receive_timeout(Some(timeout))?;
        connection.send(request_id, &ProtocolMessage::QueryEntity(id))?;
        loop {
            let received = connection.receive()?;
            match received.message {
                ProtocolMessage::LiveEntity(entity) if received.request_id == request_id => {
                    return Ok(entity.map(|entity| *entity));
                }
                ProtocolMessage::Console(event) => self.console_events.push_back(*event),
                ProtocolMessage::Frame(frame) => self.frames.publish(frame)?,
                ProtocolMessage::RuntimeChanges(changes) => self.runtime_changes = Some(changes),
                ProtocolMessage::Error { code, message } => {
                    return Err(SupervisorError::Runtime { code, message });
                }
                _ => {}
            }
        }
    }

    /// Cancels a previously issued request identifier.
    ///
    /// # Errors
    ///
    /// Returns protocol, timeout, runtime diagnostic, or premature-exit failures.
    pub fn cancel_request(
        &mut self,
        cancelled_request_id: u64,
        timeout: Duration,
    ) -> Result<(), SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let connection = self
            .connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?;
        connection.set_receive_timeout(Some(timeout))?;
        connection.send(
            request_id,
            &ProtocolMessage::Cancel {
                request_id: cancelled_request_id,
            },
        )?;
        loop {
            let received = connection.receive()?;
            match received.message {
                ProtocolMessage::Cancelled {
                    request_id: cancelled,
                } if received.request_id == request_id && cancelled == cancelled_request_id => {
                    return Ok(());
                }
                ProtocolMessage::Console(event) => self.console_events.push_back(*event),
                ProtocolMessage::Error { code, message } => {
                    return Err(SupervisorError::Runtime { code, message });
                }
                _ => {}
            }
        }
    }

    /// Sends validated source to the authenticated runtime and waits for a safe-boundary result.
    ///
    /// # Errors
    /// Returns protocol, timeout, runtime rejection, frame, or terminated-process failures.
    pub fn reload_script(
        &mut self,
        script_id: ScriptId,
        source: Vec<u8>,
        timeout: Duration,
    ) -> Result<String, SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        let source_sha256 = format!("{:x}", Sha256::digest(&source));
        let connection = self
            .connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?;
        connection.set_receive_timeout(Some(timeout))?;
        connection.send(
            request_id,
            &ProtocolMessage::ReloadScript {
                format_version: 1,
                script_id,
                api_major: 1,
                source_sha256,
                source,
            },
        )?;
        loop {
            let received = connection.receive()?;
            match received.message {
                ProtocolMessage::ReloadResult {
                    accepted: true,
                    message,
                } if received.request_id == request_id => return Ok(message),
                ProtocolMessage::ReloadResult {
                    accepted: false,
                    message,
                } if received.request_id == request_id => {
                    return Err(SupervisorError::Runtime {
                        code: "reload_rejected".into(),
                        message,
                    });
                }
                ProtocolMessage::Console(event) => self.console_events.push_back(*event),
                ProtocolMessage::Frame(frame) => self.frames.publish(frame)?,
                ProtocolMessage::Error { code, message } => {
                    return Err(SupervisorError::Runtime { code, message });
                }
                _ => {}
            }
        }
    }

    /// Takes all live structured console records received while servicing controls.
    pub fn drain_console_events(&mut self) -> impl Iterator<Item = ConsoleEvent> + '_ {
        self.console_events.drain(..)
    }

    /// Takes the reviewed runtime-change proposal, if the runtime supplied one.
    pub fn take_runtime_changes(&mut self) -> Option<RuntimeChangeSet> {
        self.runtime_changes.take()
    }

    /// Consumes the newest complete runtime frame and drops older queued frames.
    ///
    /// # Errors
    ///
    /// Returns an error if the frame lock was poisoned.
    pub fn take_latest_frame(&self) -> Result<Option<BgraFrame>, SupervisorError> {
        self.frames.take().map_err(Into::into)
    }

    /// Returns an independently observed exit without blocking.
    ///
    /// # Errors
    ///
    /// Returns child-process observation errors.
    pub fn try_wait(&mut self) -> Result<Option<SupervisorExit>, SupervisorError> {
        let status = self.child.try_wait()?;
        if let Some(status) = status {
            self.terminal = true;
            self.connection = None;
            return Ok(Some(SupervisorExit::Exited(status)));
        }
        Ok(None)
    }

    /// Requests Stop, then forcibly terminates and reaps the process group after grace.
    ///
    /// # Errors
    ///
    /// Returns process observation/termination errors. A broken control connection still
    /// proceeds to forced cleanup.
    pub fn stop(&mut self) -> Result<SupervisorExit, SupervisorError> {
        if self.terminal {
            return Err(SupervisorError::AlreadyTerminated);
        }
        let control_result = self.control(ControlRequest::Stop, self.stop_grace_period);
        if control_result.is_ok()
            && let Some(status) = wait_for_exit(&mut self.child, self.stop_grace_period)?
        {
            self.connection = None;
            self.terminal = true;
            return Ok(SupervisorExit::Graceful(status));
        }
        self.connection = None;
        let status = terminate_tree_and_reap(&mut self.child)?;
        self.terminal = true;
        Ok(SupervisorExit::Forced(status))
    }

    fn wait_until_ready(&mut self, timeout: Duration) -> Result<(), SupervisorError> {
        with_readiness_deadline(self.child.id(), timeout, || {
            self.receive_until_ready(timeout)
        })
    }

    fn receive_until_ready(&mut self, timeout: Duration) -> Result<(), SupervisorError> {
        let connection = self
            .connection
            .as_mut()
            .ok_or(SupervisorError::AlreadyTerminated)?;
        connection.set_receive_timeout(Some(timeout))?;
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match connection.receive()?.message {
                ProtocolMessage::Ready { .. } => return Ok(()),
                ProtocolMessage::Console(event) => self.console_events.push_back(*event),
                ProtocolMessage::Frame(frame) => self.frames.publish(frame)?,
                ProtocolMessage::Error { code, message } => {
                    return Err(SupervisorError::Runtime { code, message });
                }
                _ => {}
            }
        }
        Err(SupervisorError::ReadyTimedOut)
    }
}

// IPC has already validated and allocated each frame. Only the newest one
// is observable, so transfer its buffer instead of copying through a ring.
#[derive(Debug, Default)]
struct LatestFrame {
    extent: [u32; 2],
    sequence: u64,
    frame: Mutex<Option<BgraFrame>>,
}

impl LatestFrame {
    fn publish(&mut self, mut frame: BgraFrame) -> Result<(), FrameRingError> {
        let extent = [frame.width, frame.height];
        if self.extent != extent {
            self.extent = extent;
            self.sequence = 0;
        }
        // Preserve the supervisor's per-extent numbering, even when paused.
        self.sequence = self.sequence.saturating_add(1);
        frame.sequence = self.sequence;
        *self.frame.get_mut().map_err(|_| FrameRingError::Poisoned)? = Some(frame);
        Ok(())
    }

    fn take(&self) -> Result<Option<BgraFrame>, FrameRingError> {
        Ok(self
            .frame
            .lock()
            .map_err(|_| FrameRingError::Poisoned)?
            .take())
    }
}

impl Drop for SupervisedRuntime {
    fn drop(&mut self) {
        if self.terminal {
            return;
        }
        // Drop never leaves a known child behind. Avoid a second long protocol grace
        // during unwinding; the editor's explicit shutdown path calls `stop` first.
        self.connection = None;
        let _ = terminate_tree_and_reap(&mut self.child);
        self.terminal = true;
    }
}

fn with_readiness_deadline<T>(
    process_id: u32,
    timeout: Duration,
    receive: impl FnOnce() -> Result<T, SupervisorError>,
) -> Result<T, SupervisorError> {
    let timed_out = AtomicBool::new(false);
    let (cancel, wait) = mpsc::channel();
    // Windows named pipes do not support receive timeouts. Terminate the child
    // on expiry to unblock the editor's read. Join/cancel before reaping it.
    let result = thread::scope(|scope| {
        let timed_out = &timed_out;
        scope.spawn(move || {
            if matches!(
                wait.recv_timeout(timeout),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                timed_out.store(true, Ordering::Release);
                terminate_process_group(process_id);
            }
        });
        let result = receive();
        let _ = cancel.send(());
        result
    });
    if timed_out.load(Ordering::Acquire) {
        Err(SupervisorError::ReadyTimedOut)
    } else {
        result
    }
}

fn wait_for_exit(
    child: &mut Child,
    timeout: Duration,
) -> Result<Option<ExitStatus>, std::io::Error> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(windows)]
fn configure_process_group(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
}

#[cfg(unix)]
fn configure_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(any(windows, unix)))]
fn configure_process_group(_command: &mut Command) {}

fn terminate_tree_and_reap(child: &mut Child) -> Result<ExitStatus, std::io::Error> {
    if let Some(status) = child.try_wait()? {
        return Ok(status);
    }
    terminate_process_group(child.id());
    let _ = child.kill();
    child.wait()
}

#[cfg(windows)]
fn terminate_process_group(process_id: u32) {
    let mut command = Command::new("taskkill");
    // Cleanup is also invoked from the GUI editor's readiness watcher.
    configure_process_group(&mut command);
    let _ = command
        .args(["/PID", &process_id.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(unix)]
fn terminate_process_group(process_id: u32) {
    let group = format!("-{process_id}");
    let _ = Command::new("kill")
        .args(["-TERM", "--", &group])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    thread::sleep(Duration::from_millis(50));
    let _ = Command::new("kill")
        .args(["-KILL", "--", &group])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(windows, unix)))]
fn terminate_process_group(_process_id: u32) {}

/// Child launch, protocol, supervision, and cleanup failures.
#[derive(Debug, Error)]
pub enum SupervisorError {
    #[error("could not spawn runtime {executable}: {source}")]
    Spawn {
        executable: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("runtime {executable} failed to start: {source}; check crash logs in {logs_directory}")]
    Startup {
        executable: PathBuf,
        logs_directory: PathBuf,
        #[source]
        source: ProtocolError,
    },
    #[error("runtime process operation failed: {0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error(transparent)]
    Frame(#[from] FrameRingError),
    #[error("runtime did not report ready before the deadline")]
    ReadyTimedOut,
    #[error("runtime reported {code}: {message}")]
    Runtime { code: String, message: String },
    #[error("runtime has already terminated")]
    AlreadyTerminated,
}

#[cfg(all(test, any(windows, unix)))]
mod tests {
    use super::*;

    #[test]
    fn latest_frame_moves_the_decoded_buffer_and_restarts_numbering_on_resize() {
        let mut frames = LatestFrame::default();
        for width in [4, 8] {
            let frame = BgraFrame {
                sequence: 99,
                width,
                height: 1,
                stride_bytes: width * 4,
                pixels: vec![42; width as usize * 4],
            };
            frames.publish(frame.clone()).unwrap();
            let original = frame.pixels.as_ptr();
            frames.publish(frame).unwrap();
            let latest = frames.take().unwrap().unwrap();
            assert_eq!(latest.pixels.as_ptr(), original);
            assert_eq!(latest.sequence, 2);
            assert!(frames.take().unwrap().is_none());
        }
    }

    fn sleeping_child() -> Child {
        #[cfg(windows)]
        let mut command = {
            let mut command = Command::new("powershell");
            command.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"]);
            command
        };
        #[cfg(unix)]
        let mut command = {
            let mut command = Command::new("sh");
            command.args(["-c", "exec sleep 30"]);
            command
        };
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_process_group(&mut command);
        command.spawn().unwrap()
    }

    #[test]
    fn readiness_deadline_terminates_a_stalled_child() {
        let mut child = sleeping_child();
        let result = with_readiness_deadline(child.id(), Duration::from_millis(20), || {
            thread::sleep(Duration::from_millis(200));
            Ok(())
        });
        // Windows forced termination is asynchronous: taskkill can return
        // before the process handle is signaled. Observe exit with a bounded
        // wait, and always clean up even if the watcher failed to terminate it.
        let status = wait_for_exit(&mut child, Duration::from_secs(5)).unwrap();
        terminate_tree_and_reap(&mut child).unwrap();
        assert!(matches!(result, Err(SupervisorError::ReadyTimedOut)));
        assert!(
            status.is_some(),
            "readiness deadline must terminate the child"
        );
    }

    #[test]
    fn successful_readiness_cancels_process_termination() {
        let mut child = sleeping_child();
        with_readiness_deadline(child.id(), Duration::from_millis(20), || Ok(())).unwrap();
        thread::sleep(Duration::from_millis(100));
        let status = child.try_wait().unwrap();
        terminate_tree_and_reap(&mut child).unwrap();
        assert!(
            status.is_none(),
            "successful startup must cancel its deadline"
        );
    }
}
