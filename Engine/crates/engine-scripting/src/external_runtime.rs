use crate::{
    EngineValue, GameplayHost, JavaScriptBehavior, JavaScriptRuntimeError, ScriptId,
    ScriptLanguage, validate_javascript,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use tempfile::TempDir;
use thiserror::Error;

mod c;
mod cpp;
mod csharp;
mod java;
mod luau;
mod php;
mod plugin;
pub use plugin::PluginProgram;
mod python;
mod toolchain;

pub use csharp::find_dotnet_sdk;
use toolchain::find_executable;

const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LanguageAvailability {
    pub language: ScriptLanguage,
    pub available: bool,
    pub executable: Option<PathBuf>,
    pub version: Option<String>,
    pub detail: String,
}

#[derive(Debug, Error)]
pub enum ExternalRuntimeError {
    #[error("{0} source exceeds the {1} byte limit")]
    SourceTooLarge(&'static str, usize),
    #[error("{0} source is not valid UTF-8: {1}")]
    InvalidUtf8(&'static str, String),
    #[error("{0} toolchain is unavailable; install {1} and ensure it is on PATH")]
    ToolchainUnavailable(&'static str, &'static str),
    #[error("{0} validation/build failed: {1}")]
    Build(&'static str, String),
    #[error("{0} runtime failed: {1}")]
    Runtime(&'static str, String),
    #[error("{0} callback exceeded the {1:?} limit")]
    Timeout(&'static str, Duration),
    #[error("{0} returned more than {1} bytes")]
    OversizedResponse(&'static str, u64),
    #[error("HTML/CSS validation failed: {0}")]
    Web(String),
}

/// Locates an optional external toolchain and records its version without executing project code.
pub fn probe_language_toolchain(language: ScriptLanguage) -> LanguageAvailability {
    if matches!(
        language,
        ScriptLanguage::Lua54 | ScriptLanguage::JavaScript | ScriptLanguage::Web
    ) {
        return LanguageAvailability {
            language,
            available: true,
            executable: None,
            version: Some(env!("CARGO_PKG_VERSION").into()),
            detail: "runtime is bundled with Rustic".into(),
        };
    }
    if language == ScriptLanguage::CSharp {
        return csharp::probe();
    }
    let specification = toolchain_spec(language);
    let executable = if language == ScriptLanguage::Luau {
        std::env::current_exe()
            .ok()
            .and_then(|path| {
                let candidate = path.parent()?.join(if cfg!(windows) {
                    "rustic-luau-host.exe"
                } else {
                    "rustic-luau-host"
                });
                candidate.is_file().then_some(candidate)
            })
            .or_else(|| specification.and_then(|spec| find_executable(spec.candidates)))
    } else {
        specification.and_then(|spec| find_executable(spec.candidates))
    };
    let version = executable.as_ref().and_then(|path| {
        let spec = specification?;
        let output = Command::new(path)
            .args(spec.version_arguments)
            .output()
            .ok()?;
        let text = if output.stdout.is_empty() {
            String::from_utf8_lossy(&output.stderr)
        } else {
            String::from_utf8_lossy(&output.stdout)
        };
        text.lines().next().map(str::trim).map(str::to_owned)
    });
    LanguageAvailability {
        language,
        available: executable.is_some()
            && (language != ScriptLanguage::Java || find_executable(&["javac"]).is_some()),
        executable,
        version,
        detail: specification.map_or_else(
            || "no external toolchain is defined".into(),
            |spec| format!("expected {}", spec.install_hint),
        ),
    }
}

/// Performs compile-only validation for an external language or structural Web validation.
///
/// # Errors
/// Returns bounded diagnostics for invalid source, failed compilation, or a missing toolchain.
pub fn validate_external(
    language: ScriptLanguage,
    source: &[u8],
    source_name: &str,
    maximum_bytes: usize,
) -> Result<(), ExternalRuntimeError> {
    validate_source_bytes(language, source, maximum_bytes)?;
    if language == ScriptLanguage::Web {
        return validate_web(source, source_name);
    }
    PreparedProgram::build(language, source, source_name).map(|_| ())
}

/// A bounded, out-of-process behavior for toolchain-hosted languages.
pub struct ExternalBehavior {
    script_id: ScriptId,
    language: ScriptLanguage,
    session: ProcessSession,
    _program: PreparedProgram,
    host: Arc<Mutex<Box<dyn GameplayHost>>>,
    enabled: bool,
}

impl std::fmt::Debug for ExternalBehavior {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExternalBehavior")
            .field("script_id", &self.script_id)
            .field("language", &self.language)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl ExternalBehavior {
    /// Builds or prepares one isolated external behavior.
    ///
    /// # Errors
    /// Returns a source, toolchain, or build diagnostic.
    pub fn load(
        script_id: ScriptId,
        language: ScriptLanguage,
        source: &[u8],
        source_name: &str,
        host: Box<dyn GameplayHost>,
    ) -> Result<Self, ExternalRuntimeError> {
        Self::load_shared(
            script_id,
            language,
            source,
            source_name,
            Arc::new(Mutex::new(host)),
        )
    }

    /// Builds a replacement while retaining engine-owned world/property state.
    ///
    /// # Errors
    /// Returns a source, toolchain, or build diagnostic without altering the old generation.
    pub fn load_shared(
        script_id: ScriptId,
        language: ScriptLanguage,
        source: &[u8],
        source_name: &str,
        host: Arc<Mutex<Box<dyn GameplayHost>>>,
    ) -> Result<Self, ExternalRuntimeError> {
        validate_source_bytes(language, source, 1024 * 1024)?;
        let program = PreparedProgram::build(language, source, source_name)?;
        let session = ProcessSession::start(&program)?;
        Ok(Self {
            script_id,
            language,
            session,
            _program: program,
            host,
            enabled: true,
        })
    }

    pub const fn script_id(&self) -> ScriptId {
        self.script_id
    }

    pub const fn language(&self) -> ScriptLanguage {
        self.language
    }

    pub const fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn host(&self) -> Arc<Mutex<Box<dyn GameplayHost>>> {
        Arc::clone(&self.host)
    }

    /// # Errors
    /// Returns and contains a callback process/protocol failure.
    pub fn on_create(&mut self) -> Result<(), ExternalRuntimeError> {
        self.call("on_create", None)
    }
    /// # Errors
    /// Returns and contains a callback process/protocol failure.
    pub fn on_start(&mut self) -> Result<(), ExternalRuntimeError> {
        self.call("on_start", None)
    }
    /// # Errors
    /// Returns and contains an enable callback protocol failure.
    pub fn on_enable(&mut self) -> Result<(), ExternalRuntimeError> {
        self.call("on_enable", None)
    }
    /// # Errors
    /// Returns and contains a disable callback protocol failure.
    pub fn on_disable(&mut self) -> Result<(), ExternalRuntimeError> {
        self.call("on_disable", None)
    }
    /// # Errors
    /// Returns and contains a callback process/protocol failure.
    pub fn fixed_update(&mut self, delta: f64) -> Result<(), ExternalRuntimeError> {
        self.call("fixed_update", Some(delta))
    }
    /// # Errors
    /// Returns and contains a callback process/protocol failure.
    pub fn update(&mut self, delta: f64) -> Result<(), ExternalRuntimeError> {
        self.call("update", Some(delta))
    }
    /// # Errors
    /// Returns and contains a callback process/protocol failure.
    pub fn on_destroy(&mut self) -> Result<(), ExternalRuntimeError> {
        self.call("on_destroy", None)
    }
    /// # Errors
    /// Returns and contains a callback process/protocol failure.
    pub fn on_stop(&mut self) -> Result<(), ExternalRuntimeError> {
        self.call("on_stop", None)
    }

    fn invocation(
        &mut self,
        callback: &str,
        delta: Option<f64>,
    ) -> Result<Invocation, ExternalRuntimeError> {
        let mut host = self.host.lock().map_err(|_| {
            ExternalRuntimeError::Runtime(
                self.language.display_name(),
                "gameplay host lock poisoned".into(),
            )
        })?;
        let input = host.input_frame();
        let keys = input
            .keys
            .iter()
            .chain(input.keys_pressed.iter())
            .chain(input.keys_released.iter())
            .map(|key| {
                (
                    key.clone(),
                    serde_json::to_value(input.key(key)).unwrap_or(Value::Null),
                )
            })
            .collect();
        let any_key_pressed = input.any_key_pressed();
        let attributes = [
            "Name",
            "Position",
            "Size",
            "Color",
            "CanTouch",
            "CanCollide",
            "Anchored",
            "Friction",
            "Reflection",
            "Parent",
        ]
        .into_iter()
        .filter_map(|name| {
            host.attribute(name)
                .ok()
                .flatten()
                .map(|value| (name.to_owned(), engine_to_json(&value)))
        })
        .collect();
        let scene_paths = host
            .scene_paths()
            .into_iter()
            .map(|(path, id)| (path, Value::String(id.to_string())))
            .collect();
        Ok(Invocation {
            gameplay_connections: host.gameplay_connections(),
            gameplay_states: host.gameplay_states(),
            gameplay_callbacks: if callback == "update" {
                host.gameplay_callbacks()
            } else {
                Vec::new()
            },
            format_version: 1,
            callback: callback.into(),
            delta,
            entity_id: host.entity_id().to_string(),
            delta_time: host.delta_time(),
            fixed_delta_time: host.fixed_delta_time(),
            translation: host.translation(),
            properties: host
                .properties()
                .into_iter()
                .map(|(key, value)| (key, engine_to_json(&value)))
                .collect(),
            actions: Map::new(),
            attributes,
            scene_paths,
            keys,
            key_events: input.key_events,
            any_key_pressed,
        })
    }

    fn call(&mut self, callback: &str, delta: Option<f64>) -> Result<(), ExternalRuntimeError> {
        if !self.enabled {
            return Ok(());
        }
        let request = self.invocation(callback, delta)?;
        let result = self
            .session
            .invoke(self.language, &request, Some(&self.host))
            .and_then(|response| {
                if response.format_version != 1 {
                    return Err(ExternalRuntimeError::Runtime(
                        self.language.display_name(),
                        format!("unsupported response version {}", response.format_version),
                    ));
                }
                if let Some(message) = response.error {
                    return Err(ExternalRuntimeError::Runtime(
                        self.language.display_name(),
                        message,
                    ));
                }
                let mut host = self.host.lock().map_err(|_| {
                    ExternalRuntimeError::Runtime(
                        self.language.display_name(),
                        "gameplay host lock poisoned".into(),
                    )
                })?;
                for command in response.commands {
                    apply_command(self.language, host.as_mut(), command)?;
                }
                Ok(())
            });
        if result.is_err() {
            self.enabled = false;
        }
        result
    }
}

/// UI content with sandboxed standalone or inline JavaScript lifecycle callbacks.
pub struct WebBehavior {
    inner: JavaScriptBehavior,
    source_name: String,
}

impl WebBehavior {
    /// Validates UI content and creates its sandboxed JavaScript behavior.
    ///
    /// # Errors
    /// Returns structural HTML/CSS or JavaScript diagnostics.
    pub fn load(
        script_id: ScriptId,
        source: &[u8],
        source_name: &str,
        host: Box<dyn GameplayHost>,
        instruction_budget: u64,
    ) -> Result<Self, ExternalRuntimeError> {
        Self::load_shared(
            script_id,
            source,
            source_name,
            Arc::new(Mutex::new(host)),
            instruction_budget,
        )
    }

    /// Creates a replacement document while retaining engine-owned state.
    ///
    /// # Errors
    /// Returns structural HTML/CSS or JavaScript diagnostics.
    pub fn load_shared(
        script_id: ScriptId,
        source: &[u8],
        source_name: &str,
        host: Arc<Mutex<Box<dyn GameplayHost>>>,
        instruction_budget: u64,
    ) -> Result<Self, ExternalRuntimeError> {
        validate_web(source, source_name)?;
        let text = std::str::from_utf8(source)
            .map_err(|error| ExternalRuntimeError::InvalidUtf8("HTML/CSS", error.to_string()))?;
        let script = if std::path::Path::new(source_name)
            .extension()
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("js") || extension.eq_ignore_ascii_case("mjs")
            }) {
            text.to_owned()
        } else {
            extract_inline_scripts(text)?
        };
        let script = if script.trim().is_empty() {
            "globalThis.behavior = {};".to_owned()
        } else {
            script
        };
        let inner = JavaScriptBehavior::load_shared(
            script_id,
            script.as_bytes(),
            source_name,
            host,
            instruction_budget,
        )
        .map_err(web_javascript_error)?;
        Ok(Self {
            inner,
            source_name: source_name.to_owned(),
        })
    }

    pub fn source_name(&self) -> &str {
        &self.source_name
    }

    pub const fn script_id(&self) -> ScriptId {
        self.inner.script_id()
    }
    pub fn host(&self) -> Arc<Mutex<Box<dyn GameplayHost>>> {
        self.inner.host()
    }

    pub const fn enabled(&self) -> bool {
        self.inner.enabled()
    }
    /// # Errors
    /// Returns a contained inline-script callback failure.
    pub fn on_create(&mut self) -> Result<(), ExternalRuntimeError> {
        self.inner.on_create().map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns a contained inline-script callback failure.
    pub fn on_start(&mut self) -> Result<(), ExternalRuntimeError> {
        self.inner.on_start().map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns and contains an inline-script enable callback failure.
    pub fn on_enable(&mut self) -> Result<(), ExternalRuntimeError> {
        self.inner.on_enable().map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns and contains an inline-script disable callback failure.
    pub fn on_disable(&mut self) -> Result<(), ExternalRuntimeError> {
        self.inner.on_disable().map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns a contained inline-script callback failure.
    pub fn fixed_update(&mut self, delta: f64) -> Result<(), ExternalRuntimeError> {
        self.inner.fixed_update(delta).map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns a contained inline-script callback failure.
    pub fn update(&mut self, delta: f64) -> Result<(), ExternalRuntimeError> {
        self.inner.update(delta).map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns a contained inline-script callback failure.
    pub fn on_destroy(&mut self) -> Result<(), ExternalRuntimeError> {
        self.inner.on_destroy().map_err(web_javascript_error)
    }
    /// # Errors
    /// Returns a contained inline-script callback failure.
    pub fn on_stop(&mut self) -> Result<(), ExternalRuntimeError> {
        self.inner.on_stop().map_err(web_javascript_error)
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "map_err transfers the owned JavaScript error into a bounded Web diagnostic"
)]
fn web_javascript_error(error: JavaScriptRuntimeError) -> ExternalRuntimeError {
    ExternalRuntimeError::Web(error.to_string())
}

#[derive(Clone, Copy)]
pub(super) struct ToolchainSpec {
    candidates: &'static [&'static str],
    version_arguments: &'static [&'static str],
    install_hint: &'static str,
}

fn toolchain_spec(language: ScriptLanguage) -> Option<ToolchainSpec> {
    match language {
        ScriptLanguage::Luau => Some(luau::SPEC),
        ScriptLanguage::Python => Some(python::SPEC),
        ScriptLanguage::C => Some(c::SPEC),
        ScriptLanguage::Cpp => Some(cpp::SPEC),
        ScriptLanguage::CSharp => Some(csharp::SPEC),
        ScriptLanguage::Java => Some(java::SPEC),
        ScriptLanguage::Php => Some(php::SPEC),
        _ => None,
    }
}

pub(super) struct PreparedProgram {
    directory: TempDir,
    executable: PathBuf,
    arguments: Vec<OsString>,
    language: ScriptLanguage,
}

impl PreparedProgram {
    fn build(
        language: ScriptLanguage,
        source: &[u8],
        source_name: &str,
    ) -> Result<Self, ExternalRuntimeError> {
        let directory = tempfile::tempdir().map_err(|error| runtime_io(language, error))?;
        let extension = match language {
            ScriptLanguage::Luau => "luau",
            ScriptLanguage::Python => "py",
            ScriptLanguage::C => "c",
            ScriptLanguage::Cpp => "cpp",
            ScriptLanguage::CSharp => "cs",
            ScriptLanguage::Java => "java",
            ScriptLanguage::Php => "php",
            _ => Path::new(source_name)
                .extension()
                .and_then(OsStr::to_str)
                .unwrap_or("txt"),
        };
        let filename = if language == ScriptLanguage::Java {
            "RusticBehavior.java".into()
        } else {
            format!("behavior.{extension}")
        };
        let source_path = directory.path().join(filename);
        std::fs::write(&source_path, source).map_err(|error| runtime_io(language, error))?;
        if language == ScriptLanguage::Cpp {
            std::fs::write(directory.path().join("rustic.hpp"), crate::cpp_sdk::HEADER)
                .map_err(|error| runtime_io(language, error))?;
        }
        for (name, content) in crate::external_sdk::files(language) {
            std::fs::write(directory.path().join(name), content)
                .map_err(|error| runtime_io(language, error))?;
        }
        let availability = probe_language_toolchain(language);
        let executable = availability.executable.ok_or_else(|| {
            let spec = toolchain_spec(language).expect("external language has toolchain spec");
            ExternalRuntimeError::ToolchainUnavailable(language.display_name(), spec.install_hint)
        })?;
        let mut program = Self {
            directory,
            executable,
            arguments: Vec::new(),
            language,
        };
        match language {
            ScriptLanguage::Python => python::prepare(&mut program, &source_path)?,
            ScriptLanguage::Php => php::prepare(&mut program, &source_path)?,
            ScriptLanguage::C => c::prepare(&mut program, &source_path)?,
            ScriptLanguage::Cpp => cpp::prepare(&mut program, &source_path)?,
            ScriptLanguage::CSharp => {
                csharp::prepare(&mut program, &source_path, availability.version)?;
            }
            ScriptLanguage::Java => java::prepare(&mut program, &source_path)?,
            ScriptLanguage::Luau => luau::prepare(&mut program, &source_path, source)?,
            _ => {
                return Err(ExternalRuntimeError::Runtime(
                    language.display_name(),
                    "language is not an external process adapter".into(),
                ));
            }
        }
        Ok(program)
    }
}

struct ProcessSession {
    child: Child,
    stdin: ChildStdin,
    responses: Receiver<Result<Vec<u8>, String>>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stdout_worker: Option<JoinHandle<()>>,
    stderr_worker: Option<JoinHandle<()>>,
}

impl ProcessSession {
    fn start(program: &PreparedProgram) -> Result<Self, ExternalRuntimeError> {
        let mut command = Command::new(&program.executable);
        command
            .args(&program.arguments)
            .current_dir(program.directory.path())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        copy_safe_environment(&mut command);
        let mut child = command
            .spawn()
            .map_err(|error| runtime_io(program.language, error))?;
        let stdin = child.stdin.take().ok_or_else(|| {
            ExternalRuntimeError::Runtime(
                program.language.display_name(),
                "child stdin unavailable".into(),
            )
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            ExternalRuntimeError::Runtime(
                program.language.display_name(),
                "child stdout unavailable".into(),
            )
        })?;
        let child_stderr = child.stderr.take().ok_or_else(|| {
            ExternalRuntimeError::Runtime(
                program.language.display_name(),
                "child stderr unavailable".into(),
            )
        })?;
        let (sender, responses) = mpsc::sync_channel(8);
        let stdout_worker = std::thread::Builder::new()
            .name(format!("rustic-{}-stdout", program.language.display_name()))
            .spawn(move || read_response_lines(stdout, sender))
            .map_err(|error| runtime_io(program.language, error))?;
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let stderr_output = Arc::clone(&stderr);
        let stderr_worker = std::thread::Builder::new()
            .name(format!("rustic-{}-stderr", program.language.display_name()))
            .spawn(move || {
                let mut reader = child_stderr.take(MAX_DIAGNOSTIC_BYTES as u64);
                let mut bytes = Vec::new();
                let _ = reader.read_to_end(&mut bytes);
                if let Ok(mut output) = stderr_output.lock() {
                    *output = bytes;
                }
            })
            .map_err(|error| runtime_io(program.language, error))?;
        Ok(Self {
            child,
            stdin,
            responses,
            stderr,
            stdout_worker: Some(stdout_worker),
            stderr_worker: Some(stderr_worker),
        })
    }

    fn invoke(
        &mut self,
        language: ScriptLanguage,
        request: &Invocation,
        host: Option<&Arc<Mutex<Box<dyn GameplayHost>>>>,
    ) -> Result<InvocationResponse, ExternalRuntimeError> {
        self.invoke_with_timeout(language, request, host, CALLBACK_TIMEOUT)
    }

    fn invoke_with_timeout(
        &mut self,
        language: ScriptLanguage,
        request: &Invocation,
        host: Option<&Arc<Mutex<Box<dyn GameplayHost>>>>,
        timeout: Duration,
    ) -> Result<InvocationResponse, ExternalRuntimeError> {
        let bytes = serde_json::to_vec(request).map_err(|error| {
            ExternalRuntimeError::Runtime(language.display_name(), error.to_string())
        })?;
        self.stdin
            .write_all(&bytes)
            .and_then(|()| self.stdin.write_all(b"\n"))
            .and_then(|()| self.stdin.flush())
            .map_err(|error| runtime_io(language, error))?;
        let mut deadline = std::time::Instant::now() + timeout;
        for _ in 0..4096 {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let response = if remaining.is_zero() {
                Err(mpsc::RecvTimeoutError::Timeout)
            } else {
                self.responses.recv_timeout(remaining)
            };
            let stdout_bytes = match response {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(message)) => {
                    return Err(ExternalRuntimeError::Runtime(
                        language.display_name(),
                        message,
                    ));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return Err(ExternalRuntimeError::Timeout(
                        language.display_name(),
                        timeout,
                    ));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let detail = self
                        .stderr
                        .lock()
                        .map_or_else(|_| "host exited".into(), |bytes| diagnostic_text(&bytes));
                    return Err(ExternalRuntimeError::Runtime(
                        language.display_name(),
                        detail,
                    ));
                }
            };
            let response_received = std::time::Instant::now();
            let mut message: Value = serde_json::from_slice(&stdout_bytes).map_err(|e| {
                ExternalRuntimeError::Runtime(language.display_name(), e.to_string())
            })?;
            crate::lua::normalize_query(&mut message);
            if let Some(query) = message.get("query") {
                let result = (|| -> Result<Value, String> {
                    let host = host.ok_or("query host unavailable")?;
                    let mut host = host.lock().map_err(|_| "gameplay lock poisoned")?;
                    if let Some(commands) = message.get("commands") {
                        let commands: Vec<ExternalCommand> =
                            serde_json::from_value(commands.clone()).map_err(|e| e.to_string())?;
                        for command in commands {
                            apply_command(language, host.as_mut(), command)
                                .map_err(|e| e.to_string())?;
                        }
                    }
                    host.gameplay_query(query.clone())
                })();
                let response = match result {
                    Ok(value) => json!({"result":value}),
                    Err(error) => json!({"error":error}),
                };
                let bytes = serde_json::to_vec(&response)
                    .map_err(|e| runtime_io(language, std::io::Error::other(e)))?;
                self.stdin
                    .write_all(&bytes)
                    .and_then(|()| self.stdin.write_all(b"\n"))
                    .and_then(|()| self.stdin.flush())
                    .map_err(|e| runtime_io(language, e))?;
                // The child waits for Rust's reply. Decoding, host locking,
                // engine work and delivering the reply are not script time.
                // Preserve the unused budget rather than resetting it per query.
                deadline += response_received.elapsed();
                continue;
            }
            return serde_json::from_value(message).map_err(|e| {
                ExternalRuntimeError::Runtime(language.display_name(), e.to_string())
            });
        }
        Err(ExternalRuntimeError::Runtime(
            language.display_name(),
            "query budget exceeded".into(),
        ))
    }
}

impl Drop for ProcessSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(worker) = self.stdout_worker.take() {
            let _ = worker.join();
        }
        if let Some(worker) = self.stderr_worker.take() {
            let _ = worker.join();
        }
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the worker owns the sender so channel disconnection signals process exit"
)]
fn read_response_lines(
    stdout: std::process::ChildStdout,
    sender: SyncSender<Result<Vec<u8>, String>>,
) {
    let mut reader = BufReader::new(stdout);
    loop {
        let mut bytes = Vec::new();
        let result = reader
            .by_ref()
            .take(MAX_RESPONSE_BYTES + 1)
            .read_until(b'\n', &mut bytes);
        match result {
            Ok(0) => break,
            Ok(_) if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_RESPONSE_BYTES => {
                let _ = sender.send(Err(format!("response exceeds {MAX_RESPONSE_BYTES} bytes")));
                break;
            }
            Ok(_) => {
                while bytes
                    .last()
                    .is_some_and(|byte| matches!(byte, b'\n' | b'\r'))
                {
                    bytes.pop();
                }
                if sender.send(Ok(bytes)).is_err() {
                    break;
                }
            }
            Err(error) => {
                let _ = sender.send(Err(error.to_string()));
                break;
            }
        }
    }
}

#[derive(Serialize)]
struct Invocation {
    gameplay_connections: Vec<String>,
    gameplay_states: Vec<engine_core::gameplay::OperationState>,
    gameplay_callbacks: Vec<engine_core::gameplay::Delivery>,
    format_version: u32,
    callback: String,
    delta: Option<f64>,
    entity_id: String,
    delta_time: f64,
    fixed_delta_time: f64,
    translation: [f64; 3],
    properties: Map<String, Value>,
    actions: Map<String, Value>,
    attributes: Map<String, Value>,
    scene_paths: Map<String, Value>,
    keys: Map<String, Value>,
    key_events: Vec<crate::KeyEvent>,
    any_key_pressed: bool,
}

#[derive(Deserialize)]
struct InvocationResponse {
    format_version: u32,
    #[serde(default)]
    commands: Vec<ExternalCommand>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum ExternalCommand {
    Gameplay {
        request: Box<engine_core::gameplay::Request>,
    },
    SetCurrentCamera {
        source: String,
    },
    SetTranslation {
        value: [f64; 3],
    },
    SetProperty {
        name: String,
        value: Value,
    },
    EditAttribute {
        #[serde(default)]
        source: Option<String>,
        name: String,
        value: Value,
    },
    Log {
        level: String,
        message: String,
    },
    SetEnabled {
        enabled: bool,
    },
    AddInstance {
        source: String,
        parent: Option<String>,
    },
    CloneInstance {
        source: String,
        parent: Option<String>,
    },
}

fn apply_command(
    language: ScriptLanguage,
    host: &mut dyn GameplayHost,
    command: ExternalCommand,
) -> Result<(), ExternalRuntimeError> {
    let result = match command {
        ExternalCommand::Gameplay { request } => host.gameplay_request(*request),
        ExternalCommand::SetTranslation { value } => host.set_translation(value),
        ExternalCommand::SetProperty { name, value } => host.property(&name).map_or_else(
            || Err(format!("property `{name}` is not declared")),
            |current| {
                json_to_engine(value, &current)
                    .and_then(|converted| host.set_property(&name, converted))
            },
        ),
        ExternalCommand::EditAttribute {
            source,
            name,
            value,
        } => source
            .as_ref()
            .map_or_else(
                || host.attribute(&name),
                |source| host.object_attribute(source, &name),
            )
            .and_then(|current| {
                current.map_or_else(
                    || Err(format!("attribute `{name}` is unavailable")),
                    |current| {
                        json_to_engine(value, &current).and_then(|converted| match &source {
                            Some(source) => host.edit_object_attribute(source, &name, converted),
                            None => host.edit_attribute(&name, converted),
                        })
                    },
                )
            }),
        ExternalCommand::Log { level, message } => host.log(&level, &message),
        ExternalCommand::SetEnabled { enabled } => {
            host.set_enabled(enabled);
            Ok(())
        }
        ExternalCommand::AddInstance { source, parent } => parse_parent(parent)
            .and_then(|parent| host.add_instance(&source, parent))
            .map(|_| ()),
        ExternalCommand::SetCurrentCamera { source } => host.set_current_camera(&source),
        ExternalCommand::CloneInstance { source, parent } => parse_parent(parent)
            .and_then(|parent| host.clone_instance(&source, parent))
            .map(|_| ()),
    };
    result.map_err(|message| ExternalRuntimeError::Runtime(language.display_name(), message))
}

fn parse_parent(parent: Option<String>) -> Result<Option<crate::EntityId>, String> {
    parent
        .map(|value| {
            value
                .parse::<crate::EntityId>()
                .map_err(|_| format!("invalid parent entity id `{value}`"))
        })
        .transpose()
}

fn validate_source_bytes(
    language: ScriptLanguage,
    source: &[u8],
    maximum_bytes: usize,
) -> Result<(), ExternalRuntimeError> {
    if source.len() > maximum_bytes {
        return Err(ExternalRuntimeError::SourceTooLarge(
            language.display_name(),
            maximum_bytes,
        ));
    }
    std::str::from_utf8(source).map(|_| ()).map_err(|error| {
        ExternalRuntimeError::InvalidUtf8(language.display_name(), error.to_string())
    })
}

fn validate_web(source: &[u8], source_name: &str) -> Result<(), ExternalRuntimeError> {
    if std::path::Path::new(source_name)
        .extension()
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("js") || extension.eq_ignore_ascii_case("mjs")
        })
    {
        return validate_javascript(source, source_name, 1024 * 1024).map_err(web_javascript_error);
    }
    let text = std::str::from_utf8(source)
        .map_err(|error| ExternalRuntimeError::InvalidUtf8("HTML/CSS", error.to_string()))?;
    let lower = text.to_ascii_lowercase();
    let css_only = std::path::Path::new(source_name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("css"));
    if !css_only && !lower.trim_start().starts_with("<!doctype html>") {
        return Err(ExternalRuntimeError::Web(
            "visible UI entries must start with <!doctype html>".into(),
        ));
    }
    if !css_only
        && (!lower.contains("<html")
            || !lower.contains("</html>")
            || !lower.contains("<body")
            || !lower.contains("</body>"))
    {
        return Err(ExternalRuntimeError::Web(
            "entry document must contain matching <html> and <body> tags".into(),
        ));
    }
    let scripts = extract_inline_scripts(text)?;
    if !scripts.trim().is_empty() {
        validate_javascript(scripts.as_bytes(), "inline-script.js", 1024 * 1024)
            .map_err(|error| ExternalRuntimeError::Web(error.to_string()))?;
    }
    let opens = text.chars().filter(|character| *character == '{').count();
    let closes = text.chars().filter(|character| *character == '}').count();
    if opens != closes {
        return Err(ExternalRuntimeError::Web(
            "CSS declaration braces are unbalanced".into(),
        ));
    }
    Ok(())
}

pub(crate) fn extract_inline_scripts(text: &str) -> Result<String, ExternalRuntimeError> {
    let mut remaining = text;
    let mut output = String::new();
    loop {
        let lower = remaining.to_ascii_lowercase();
        let Some(open) = lower.find("<script") else {
            break;
        };
        let after_open = lower[open..]
            .find('>')
            .ok_or_else(|| ExternalRuntimeError::Web("unterminated <script> tag".into()))?
            + open
            + 1;
        let tail_lower = remaining[after_open..].to_ascii_lowercase();
        let close = tail_lower
            .find("</script>")
            .ok_or_else(|| ExternalRuntimeError::Web("missing </script> tag".into()))?;
        output.push_str(&remaining[after_open..after_open + close]);
        output.push('\n');
        remaining = &remaining[after_open + close + "</script>".len()..];
    }
    Ok(output)
}

fn run_checked(
    language: ScriptLanguage,
    command: &mut Command,
) -> Result<(), ExternalRuntimeError> {
    let output = command
        .output()
        .map_err(|error| runtime_io(language, error))?;
    if output.status.success() {
        Ok(())
    } else {
        let bytes = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        Err(ExternalRuntimeError::Build(
            language.display_name(),
            diagnostic_text(bytes),
        ))
    }
}

fn copy_safe_environment(command: &mut Command) {
    for name in [
        "PATH",
        "PATHEXT",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "DOTNET_ROOT",
        "JAVA_HOME",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
}

fn diagnostic_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(&bytes[..bytes.len().min(MAX_DIAGNOSTIC_BYTES)])
        .trim()
        .to_owned()
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "map_err transfers owned I/O errors into language-scoped diagnostics"
)]
fn runtime_io(language: ScriptLanguage, error: std::io::Error) -> ExternalRuntimeError {
    ExternalRuntimeError::Runtime(language.display_name(), error.to_string())
}

fn engine_to_json(value: &EngineValue) -> Value {
    match value {
        EngineValue::Boolean(value) => Value::Bool(*value),
        EngineValue::Integer(value) => Value::Number((*value).into()),
        EngineValue::Number(value) => json!(value),
        EngineValue::String(value) => Value::String(value.clone()),
        EngineValue::Vec2(value) => json!(value),
        EngineValue::Vec3(value) => json!(value),
        EngineValue::Entity(value) => value.map_or(Value::Null, |id| Value::String(id.to_string())),
    }
}

fn json_to_engine(value: Value, current: &EngineValue) -> Result<EngineValue, String> {
    match current {
        EngineValue::Boolean(_) => value.as_bool().map(EngineValue::Boolean),
        EngineValue::Integer(_) => value.as_i64().map(EngineValue::Integer),
        EngineValue::Number(_) => value.as_f64().map(EngineValue::Number),
        EngineValue::String(_) => value.as_str().map(|text| EngineValue::String(text.into())),
        EngineValue::Vec2(_) => serde_json::from_value(value).ok().map(EngineValue::Vec2),
        EngineValue::Vec3(_) => serde_json::from_value(value).ok().map(EngineValue::Vec3),
        EngineValue::Entity(_) if value.is_null() => Some(EngineValue::Entity(None)),
        EngineValue::Entity(_) => value
            .as_str()
            .and_then(|text| text.parse().ok())
            .map(|id| EngineValue::Entity(Some(id))),
    }
    .ok_or_else(|| "public property type mismatch".into())
}

#[cfg(test)]
#[allow(
    clippy::float_cmp,
    reason = "tests compare exact round trips and deterministic values"
)]
mod tests {
    use super::*;
    use crate::ActionState;
    use engine_core::EntityId;
    use std::collections::BTreeMap;

    struct Host {
        entity: EntityId,
        translation: [f64; 3],
    }

    impl GameplayHost for Host {
        fn set_current_camera(&mut self, source: &str) -> Result<(), String> {
            if source != "Room.Camera" {
                return Err("camera not found".into());
            }
            self.translation = [42.0; 3];
            Ok(())
        }
        fn entity_id(&self) -> EntityId {
            self.entity
        }
        fn delta_time(&self) -> f64 {
            1.0 / 60.0
        }
        fn fixed_delta_time(&self) -> f64 {
            1.0 / 60.0
        }
        fn translation(&self) -> [f64; 3] {
            self.translation
        }
        fn set_translation(&mut self, value: [f64; 3]) -> Result<(), String> {
            self.translation = value;
            Ok(())
        }
        fn find_entity(&self, _query: &str) -> Result<Option<EntityId>, String> {
            Ok(None)
        }
        fn add_instance(
            &mut self,
            _source: &str,
            _parent: Option<EntityId>,
        ) -> Result<EntityId, String> {
            Ok(EntityId::new())
        }
        fn clone_instance(
            &mut self,
            _source: &str,
            _parent: Option<EntityId>,
        ) -> Result<EntityId, String> {
            Ok(EntityId::new())
        }
        fn object_attribute(
            &self,
            source: &str,
            name: &str,
        ) -> Result<Option<EngineValue>, String> {
            if source != "rustic.game.Demo.Player" {
                return Err("target missing".into());
            }
            Ok((name == "Position").then_some(EngineValue::Vec3(self.translation)))
        }
        fn edit_object_attribute(
            &mut self,
            source: &str,
            name: &str,
            value: EngineValue,
        ) -> Result<(), String> {
            if source != "rustic.game.Demo.Player" || name != "Position" {
                return Err("target missing".into());
            }
            if let EngineValue::Vec3(value) = value {
                self.translation = value;
                Ok(())
            } else {
                Err("type mismatch".into())
            }
        }
        fn input_action(&self, _name: &str) -> ActionState {
            ActionState::default()
        }
        fn log(&mut self, _level: &str, _message: &str) -> Result<(), String> {
            Ok(())
        }
        fn property(&self, _name: &str) -> Option<EngineValue> {
            None
        }
        fn properties(&self) -> BTreeMap<String, EngineValue> {
            BTreeMap::new()
        }
        fn set_property(&mut self, _name: &str, _value: EngineValue) -> Result<(), String> {
            Err("not declared".into())
        }
        fn set_enabled(&mut self, _enabled: bool) {}
        #[allow(
            clippy::too_many_lines,
            reason = "shared conformance host validates complete native service request shapes"
        )]
        fn gameplay_query(&mut self, query: Value) -> Result<Value, String> {
            match query["op"].as_str().unwrap_or("") {
                op if op.starts_with("effect_") => {
                    let result = match op {
                        "effect_types" => json!(["ReflectionProbe"]),
                        "effect_create" | "effect_get" | "effect_configure" => {
                            assert_eq!(query["entity"], self.entity.to_string());
                            if op == "effect_create" {
                                assert_eq!(query["kind"], "ReflectionProbe");
                            }
                            if op == "effect_configure" {
                                assert_eq!(
                                    query["settings"]["common"]["parameters"]["power"]["Scalar"],
                                    3
                                );
                            }
                            json!({"kind":{"ReflectionProbe":{}},"common":{"enabled":true}})
                        }
                        "effect_group_get" | "effect_group_configure" => {
                            assert_eq!(query["entity"], self.entity.to_string());
                            if op == "effect_group_configure" {
                                assert_eq!(query["settings"]["duration"], 2);
                            }
                            json!({"duration":2})
                        }
                        "effect_refresh_probe" => json!(7),
                        "effect_state" => json!("Playing"),
                        "effect_instantiate" | "effect_spawn" => {
                            assert_eq!(
                                query["position"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .map(|value| value.as_f64().unwrap())
                                    .collect::<Vec<_>>(),
                                vec![1., 2., 3.]
                            );
                            assert!(query["parent"].is_null());
                            if op == "effect_spawn" {
                                assert_eq!(query["lifetime"].as_f64(), Some(1.));
                            }
                            json!(self.entity.to_string())
                        }
                        "effect_wind" => {
                            assert_eq!(query["layers"], 4);
                            assert_eq!(query["time"].as_f64(), Some(2.));
                            json!([1, 2, 3])
                        }
                        "effect_control" => {
                            assert_eq!(query["entity"], self.entity.to_string());
                            assert!(
                                [
                                    "play", "pause", "resume", "stop", "restart", "reset",
                                    "dispose"
                                ]
                                .contains(&query["action"].as_str().unwrap())
                            );
                            Value::Null
                        }
                        _ => return Err("unknown effect query".into()),
                    };
                    self.translation[0] += 1.0;
                    Ok(result)
                }
                "test_delay" => {
                    std::thread::sleep(Duration::from_millis(
                        query["milliseconds"].as_u64().unwrap(),
                    ));
                    Ok(Value::Null)
                }
                "capture_mic_start" => Ok(json!("mic-1")),
                "capture_read" => {
                    assert_eq!(query["id"], "mic-1");
                    Ok(
                        json!({"samples":[0.25,-0.5],"sampleRate":48000,"channels":1,
                        "active":true,"droppedSamples":7}),
                    )
                }
                "capture_mic_stop" | "capture_unload" => {
                    assert_eq!(query["id"], "mic-1");
                    self.translation[0] += 1.0;
                    Ok(Value::Null)
                }
                "audio_get_output_devices" => Ok(json!([
                    {"id":"output:1","name":"USB \"speaker\" \\ 雪"},
                    {"id":"output:2","name":"USB \"speaker\" \\ 雪"}
                ])),
                "audio_get_input_devices" => Ok(json!([])),
                "audio_set_output_device" => {
                    if !query["device"].is_null() && query["device"] != "output:1" {
                        return Err("unknown output device".into());
                    }
                    self.translation[0] += 1.0;
                    Ok(Value::Null)
                }
                "audio_set_input_device" => {
                    if !query["device"].is_null() {
                        return Err("unknown input device".into());
                    }
                    self.translation[0] += 1.0;
                    Ok(Value::Null)
                }
                _ => Err("unsupported gameplay query".into()),
            }
        }
    }

    #[test]
    fn scene_effect_native_facades_preserve_queries_json_and_owned_results() {
        let fixtures: &[(ScriptLanguage, &str, &[u8])] = &[
            (ScriptLanguage::C,"effects.c",br#"#include "rustic.h"
#include <assert.h>
void start(void){assert(strstr(Effects.types(),"ReflectionProbe"));Effects.create(NULL,"ReflectionProbe");const char *retained=Effects.get(NULL);Effects.configure(NULL,"{\"common\":{\"parameters\":{\"power\":{\"Scalar\":3}}}}");assert(strstr(retained,"ReflectionProbe"));assert(strstr(Effects.group(NULL),"duration"));Effects.configureGroup(NULL,"{\"duration\":2}");assert(Effects.refreshProbe(NULL)==7);assert(!strcmp(Effects.state(NULL),"Playing"));Effects.instantiate("asset",NULL,(RusticVector3){1,2,3});Effects.spawn("asset",(RusticVector3){1,2,3},1,NULL);assert(Effects.sampleWind((RusticVector3){1,2,3},2,4).z==3);Effects.play(NULL);Effects.pause(NULL);Effects.resume(NULL);Effects.stop(NULL);Effects.restart(NULL);Effects.reset(NULL);Effects.dispose(NULL);}
int main(void){return rustic_run((RusticBehavior){.on_start=start});}"#),
            (ScriptLanguage::Cpp,"effects.cpp",br#"#include "rustic.hpp"
#include <cassert>
void start(){assert(Effects::types().array().size()==1);Effects::create("","ReflectionProbe");auto retained=Effects::get();Effects::configure("",rustic_detail::object({{"common",rustic_detail::object({{"parameters",rustic_detail::object({{"power",rustic_detail::object({{"Scalar",3}})}})}})}}));assert(retained.at("common").at("enabled").boolean());Effects::group();Effects::configureGroup("",rustic_detail::object({{"duration",2}}));assert(Effects::refreshProbe().number()==7);assert(Effects::state()=="Playing");Effects::instantiate("asset","",{1,2,3});Effects::spawn("asset",{1,2,3},1);assert(Effects::sampleWind({1,2,3},2,4).z==3);Effects::play();Effects::pause();Effects::resume();Effects::stop();Effects::restart();Effects::reset();Effects::dispose();}
int main(){return rustic_run(RusticBehavior{.on_start=start});}"#),
            (ScriptLanguage::CSharp,"effects.cs",br#"using static Rustic;
class Program{static void Main()=>Rustic.Run((c,dt)=>{if(c!="on_start")return;Effects.types();Effects.create(null,"ReflectionProbe");var retained=Effects.get(null);Effects.configure(null,new{common=new{parameters=new{power=new{Scalar=3}}}});if(!retained.GetProperty("common").GetProperty("enabled").GetBoolean())throw new System.Exception("owned result");Effects.group(null);Effects.configureGroup(null,new{duration=2});if(Effects.refreshProbe(null)!=7||Effects.state(null)!="Playing")throw new System.Exception("state");Effects.instantiate("asset",position:new double[]{1,2,3});Effects.spawn("asset",new double[]{1,2,3},1);Effects.sampleWind(new double[]{1,2,3},2,4);Effects.play(null);Effects.pause(null);Effects.resume(null);Effects.stop(null);Effects.restart(null);Effects.reset(null);Effects.dispose(null);});}"#),
            (ScriptLanguage::Java,"effects.java",br#"class RusticBehavior extends Rustic{public static void main(String[]args)throws Exception{run((c,dt)->{if(!c.equals("on_start"))return;Effects.types();Effects.create(null,"ReflectionProbe");var retained=(java.util.Map<?,?>)Effects.get(null);Effects.configure(null,java.util.Map.of("common",java.util.Map.of("parameters",java.util.Map.of("power",java.util.Map.of("Scalar",3)))));if(!((java.util.Map<?,?>)retained.get("common")).get("enabled").equals(true))throw new AssertionError("owned result");Effects.group(null);Effects.configureGroup(null,java.util.Map.of("duration",2));if(Effects.refreshProbe(null)!=7||!Effects.state(null).equals("Playing"))throw new AssertionError("state");Effects.instantiate("asset",null,new double[]{1,2,3});Effects.spawn("asset",new double[]{1,2,3},1,null);Effects.sampleWind(new double[]{1,2,3},2,4);Effects.play(null);Effects.pause(null);Effects.resume(null);Effects.stop(null);Effects.restart(null);Effects.reset(null);Effects.dispose(null);});}}"#),
            (ScriptLanguage::Php,"effects.php",br"<?php require_once 'rustic.php';
rustic_run(['on_start'=>function(){Effects::types();Effects::create(null,'ReflectionProbe');$retained=Effects::get(null);Effects::configure(null,['common'=>['parameters'=>['power'=>['Scalar'=>3]]]]);if(!$retained['common']['enabled'])throw new Exception('owned result');Effects::group(null);Effects::configureGroup(null,['duration'=>2]);if(Effects::refreshProbe(null)!==7||Effects::state(null)!=='Playing')throw new Exception('state');Effects::instantiate('asset',null,[1,2,3]);Effects::spawn('asset',[1,2,3],1);Effects::sampleWind([1,2,3],2,4);Effects::play(null);Effects::pause(null);Effects::resume(null);Effects::stop(null);Effects::restart(null);Effects::reset(null);Effects::dispose(null);}]);"),
        ];
        let mut available = 0;
        for &(language, name, source) in fixtures {
            if !probe_language_toolchain(language).available {
                assert!(
                    std::env::var_os("RUSTIC_REQUIRE_ALL_API_ADAPTERS").is_none(),
                    "{} toolchain required for scene effects conformance",
                    language.display_name()
                );
                continue;
            }
            available += 1;
            let host: Box<dyn GameplayHost> = Box::new(Host {
                entity: EntityId::new(),
                translation: [0.; 3],
            });
            let mut behavior =
                ExternalBehavior::load(ScriptId::new(), language, source, name, host).unwrap();
            behavior.on_start().unwrap();
            assert_eq!(
                behavior.host().lock().unwrap().translation(),
                [18., 0., 0.],
                "{}",
                language.display_name()
            );
        }
        assert!(available > 0, "at least one native SDK adapter must run");
    }

    #[test]
    fn microphone_sdks_preserve_pcm_packets_and_route_handle_controls() {
        let fixtures: &[(ScriptLanguage, &str, &[u8])] = &[
            (ScriptLanguage::Python, "mic.py", br"from rustic import Game,run
def on_start():
    mic=Game.startHotMic()
    p=mic.read()
    assert p['samples']==[0.25,-0.5] and p['sampleRate']==48000 and p['channels']==1 and p['active'] and p['droppedSamples']==7
    Game.stopHotMic(mic)
    mic.unload()
run(globals())
"),
            (ScriptLanguage::Luau, "mic.luau", br"return {Start=function()
    local mic=Game.startHotMic()
    local p=mic:read()
    assert(#p.samples==2 and p.samples[1]==0.25 and p.samples[2]==-0.5 and p.sampleRate==48000 and p.channels==1 and p.active and p.droppedSamples==7)
    Game.stopHotMic(mic)
    mic:unload()
end}
"),
            (ScriptLanguage::JavaScript, "mic.js", br"globalThis.behavior={Start(){
    const mic=rustic.game.startHotMic();
    const p=mic.read();
    if(p.samples.length!==2||p.samples[0]!==0.25||p.samples[1]!==-0.5||p.sampleRate!==48000||p.channels!==1||!p.active||p.droppedSamples!==7)throw Error('PCM');
    Game.stopHotMic(mic);mic.unload();
}};
"),
            (ScriptLanguage::C, "mic.c", br#"#include "rustic.h"
#include <assert.h>
void start(void){RusticCaptureHandle mic=rustic.game.startHotMic();RusticCaptureData p=Capture.read(mic);assert(p.count==2&&p.samples[0]==0.25&&p.samples[1]==-0.5&&p.sampleRate==48000&&p.channels==1&&p.active&&p.droppedSamples==7);Game.stopHotMic(&mic);Capture.unload(mic);}
int main(void){return rustic_run((RusticBehavior){.on_start=start});}
"#),
            (ScriptLanguage::Cpp, "mic.cpp", br#"#include "rustic.hpp"
#include <cassert>
void start(){auto mic=rustic.game.startHotMic();auto p=mic.read();assert(p.at("samples").array().size()==2&&p.at("samples").array()[0].number()==0.25&&p.at("samples").array()[1].number()==-0.5&&p.at("sampleRate").number()==48000&&p.at("channels").number()==1&&p.at("active").boolean()&&p.at("droppedSamples").number()==7);Game.stopHotMic(&mic);mic.unload();}
int main(){return rustic_run(RusticBehavior{.on_start=start});}
"#),
            (ScriptLanguage::CSharp, "mic.cs", br#"using static Rustic;
class Program{static void Main()=>Rustic.Run((c,dt)=>{if(c!="on_start")return;var mic=rustic.game.startHotMic();var p=mic.read();var samples=p.GetProperty("samples");if(samples.GetArrayLength()!=2||samples[0].GetDouble()!=0.25||samples[1].GetDouble()!=-0.5||p.GetProperty("sampleRate").GetInt32()!=48000||p.GetProperty("channels").GetInt32()!=1||!p.GetProperty("active").GetBoolean()||p.GetProperty("droppedSamples").GetInt32()!=7)throw new System.Exception("PCM");Game.stopHotMic(mic);mic.unload();});}
"#),
            (ScriptLanguage::Java, "mic.java", br#"class RusticBehavior extends Rustic{public static void main(String[] args)throws Exception{run((c,dt)->{if(!c.equals("on_start"))return;var mic=rustic.game.startHotMic();var p=(java.util.Map<?,?>)mic.read();var samples=(java.util.List<?>)p.get("samples");if(samples.size()!=2||((Number)samples.get(0)).doubleValue()!=0.25||((Number)samples.get(1)).doubleValue()!=-0.5||((Number)p.get("sampleRate")).intValue()!=48000||((Number)p.get("channels")).intValue()!=1||!(Boolean)p.get("active")||((Number)p.get("droppedSamples")).intValue()!=7)throw new AssertionError("PCM");Game.stopHotMic(mic);mic.unload();});}}
"#),
            (ScriptLanguage::Php, "mic.php", br"<?php
require_once 'rustic.php';
rustic_run(['on_start'=>function(){global $rustic,$Game;$mic=$rustic->game->startHotMic();$p=$mic->read();if($p['samples']!==[0.25,-0.5]||$p['sampleRate']!==48000||$p['channels']!==1||!$p['active']||$p['droppedSamples']!==7)throw new Exception('PCM');$Game->stopHotMic($mic);$mic->unload();}]);
"),
        ];
        for &(language, name, source) in fixtures {
            if language != ScriptLanguage::JavaScript
                && !probe_language_toolchain(language).available
            {
                assert!(
                    std::env::var_os("RUSTIC_REQUIRE_ALL_API_ADAPTERS").is_none(),
                    "{} toolchain required for capture conformance",
                    language.display_name()
                );
                continue;
            }
            let host: Box<dyn GameplayHost> = Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            });
            let host = if language == ScriptLanguage::JavaScript {
                let mut behavior =
                    JavaScriptBehavior::load(ScriptId::new(), source, name, host, 100_000).unwrap();
                behavior.on_start().unwrap();
                behavior.host()
            } else {
                let mut behavior =
                    ExternalBehavior::load(ScriptId::new(), language, source, name, host).unwrap();
                behavior.on_start().unwrap();
                behavior.host()
            };
            assert_eq!(
                host.lock().unwrap().translation(),
                [2.0, 0.0, 0.0],
                "{}",
                language.display_name()
            );
        }
    }

    #[test]
    fn audio_device_sdks_preserve_records_across_queries_and_select_defaults() {
        let fixtures: &[(ScriptLanguage, &str, &[u8])] = &[
            (ScriptLanguage::Python, "devices.py", br"from rustic import Audio, run
def on_start():
    outputs = Audio.get_output_devices()
    assert len(outputs) == 2 and outputs[0]['name'] == outputs[1]['name']
    assert Audio.get_input_devices() == []
    Audio.set_output_device(outputs[0]['id'])
    Audio.set_output_device(None)
    Audio.set_input_device(None)
run(globals())
"),
            (ScriptLanguage::C, "devices.c", br#"#include "rustic.h"
#include <assert.h>
void start(void){
    RusticAudioDevices outputs=Audio.get_output_devices();
    assert(outputs.count==2 && strcmp(outputs.items[0].name,outputs.items[1].name)==0);
    assert(Audio.get_input_devices().count==0);
    assert(strcmp(outputs.items[0].name,"USB \"speaker\" \\ \xe9\x9b\xaa")==0);
    Audio.set_output_device(outputs.items[0].id);
    Audio.set_output_device(NULL);
    Audio.set_input_device(NULL);
}
int main(void){return rustic_run((RusticBehavior){.on_start=start});}"#),
            (ScriptLanguage::Cpp, "devices.cpp", br#"#include "rustic.hpp"
#include <cassert>
void start(){
    auto outputs=Audio::get_output_devices();
    assert(outputs.array().size()==2 && outputs.array()[0].at("name").string()==outputs.array()[1].at("name").string());
    assert(Audio::get_input_devices().array().empty());
    Audio::set_output_device(outputs.array()[0].at("id"));
    Audio::set_output_device();
    Audio::set_input_device();
}
int main(){return rustic_run(RusticBehavior{.on_start=start});}"#),
        ];
        for (language, name, source) in fixtures {
            if !probe_language_toolchain(*language).available {
                continue;
            }
            let mut behavior = ExternalBehavior::load(
                ScriptId::new(),
                *language,
                source,
                name,
                Box::new(Host {
                    entity: EntityId::new(),
                    translation: [0.0; 3],
                }),
            )
            .unwrap();
            behavior.on_start().unwrap();
            assert_eq!(
                behavior.host().lock().unwrap().translation(),
                [3.0, 0.0, 0.0]
            );
        }
    }

    #[test]
    fn builtin_sdks_dispatch_persistent_callbacks_without_user_protocol_code() {
        let fixtures: &[(ScriptLanguage, &str, &[u8])] = &[
            (ScriptLanguage::Python, "test.py", br#"from rustic import rustic, run
count = 0
def on_start():
    rustic.log('info', 'quote " slash \\ snow unicode')
def on_enable():
    rustic.set_translation(10, 0, 0)
def on_disable():
    rustic.set_translation(20, 0, 0)
def fixed_update(dt):
    global count
    count += 1
    x,y,z = rustic.get_translation()
    rustic.set_translation(x + count, y, z)
    rustic.log('info', str(count))
run(globals())
"#),
            (ScriptLanguage::CSharp, "test.cs", br#"using static Rustic;
int count=0;
Run((cb,dt)=>{
    if(cb=="on_start") rustic.log("info", "quote \" slash \\ snow unicode");
    if(cb=="on_enable") rustic.set_translation(10,0,0);
    if(cb=="on_disable") rustic.set_translation(20,0,0);
    if(cb=="fixed_update"){var p=rustic.get_translation();rustic.set_translation(p[0]+ ++count,p[1],p[2]);rustic.log("info",count.ToString());}
});"#),
            (ScriptLanguage::Java, "test.java", br#"class RusticBehavior extends Rustic {
public static void main(String[] args)throws Exception{int[] count={0};run((cb,dt)->{
if(cb.equals("on_start"))rustic.log("info","quote \" slash \\ snow unicode");
if(cb.equals("on_enable"))rustic.set_translation(10,0,0);
if(cb.equals("on_disable"))rustic.set_translation(20,0,0);
if(cb.equals("fixed_update")){double[] p=rustic.get_translation();rustic.set_translation(p[0]+ ++count[0],p[1],p[2]);rustic.log("info","tick");}
});}}"#),
            (ScriptLanguage::C, "test.c", br#"#include "rustic.h"
static int count=0;
void start(void){rustic.log("info","quote \" slash \\ snow");}
void enable(void){rustic.set_translation(10,0,0);}
void disable(void){rustic.set_translation(20,0,0);}
void fixed(double dt){(void)dt;RusticVector3 p=rustic.get_translation();rustic.set_translation(p.x+ ++count,p.y,p.z);rustic.log("info","tick");}
int main(void){return rustic_run((RusticBehavior){.on_start=start,.on_enable=enable,.on_disable=disable,.fixed_update=fixed});}"#),
            (ScriptLanguage::Cpp, "test.cpp", br#"#include "rustic.hpp"
int count=0;
void start(){rustic.log("info","quote \" slash \\ snow");}
void enable(){rustic.set_translation(10,0,0);}
void disable(){rustic.set_translation(20,0,0);}
void fixed(double dt){(void)dt;auto p=rustic.get_translation();rustic.set_translation(p.x+ ++count,p.y,p.z);rustic.log("info","tick");}
int main(){return rustic_run(RusticBehavior{.on_start=start,.on_enable=enable,.on_disable=disable,.fixed_update=fixed});}"#),
            (ScriptLanguage::Php, "test.php", br#"<?php
require __DIR__.'/rustic.php';
$count=0;
rustic_run([
'on_start'=>function()use($rustic){$rustic->log('info','quote " slash \\ snow unicode');},
'on_enable'=>function()use($rustic){$rustic->set_translation(10,0,0);},
'on_disable'=>function()use($rustic){$rustic->set_translation(20,0,0);},
'fixed_update'=>function($dt)use($rustic,&$count){[$x,$y,$z]=$rustic->get_translation();$rustic->set_translation($x+ ++$count,$y,$z);$rustic->log('info','tick');}
]);"#),
            (ScriptLanguage::Luau, "test.luau", br#"local count: number = 0
return {
on_start=function() rustic.log('info','quote " slash \\ snow unicode') end,
on_enable=function() rustic.set_translation(10,0,0) end,
on_disable=function() rustic.set_translation(20,0,0) end,
fixed_update=function(dt) count+=1;local x,y,z=rustic.get_translation();rustic.set_translation(x+count,y,z);rustic.log('info','tick') end,
}"#),
        ];
        for (language, name, source) in fixtures {
            if !probe_language_toolchain(*language).available {
                eprintln!("skipped {}: unavailable", language.display_name());
                continue;
            }
            let mut behavior = ExternalBehavior::load(
                ScriptId::new(),
                *language,
                source,
                name,
                Box::new(Host {
                    entity: EntityId::new(),
                    translation: [0.0; 3],
                }),
            )
            .unwrap_or_else(|e| panic!("{} build: {e}", language.display_name()));
            behavior.on_create().unwrap();
            behavior.on_start().unwrap();
            behavior.on_enable().unwrap();
            behavior.fixed_update(0.5).unwrap();
            behavior.fixed_update(0.5).unwrap();
            assert_eq!(
                behavior.host().lock().unwrap().translation(),
                [13.0, 0.0, 0.0],
                "{}",
                language.display_name()
            );
            behavior.on_disable().unwrap();
            assert_eq!(
                behavior.host().lock().unwrap().translation(),
                [20.0, 0.0, 0.0]
            );
            behavior.on_destroy().unwrap();
            behavior.on_stop().unwrap();
        }
    }

    #[test]
    fn targeted_attribute_command_is_shared_by_all_external_languages() {
        for language in [
            ScriptLanguage::Luau,
            ScriptLanguage::Python,
            ScriptLanguage::C,
            ScriptLanguage::Cpp,
            ScriptLanguage::CSharp,
            ScriptLanguage::Java,
            ScriptLanguage::Php,
        ] {
            let mut host = Host {
                entity: EntityId::new(),
                translation: [0.; 3],
            };
            let command=serde_json::from_str(r#"{"op":"edit_attribute","source":"rustic.game.Demo.Player","name":"Position","value":[1,2,3]}"#).unwrap();
            apply_command(language, &mut host, command).unwrap();
            assert_eq!(host.translation, [1., 2., 3.]);
            for bad in [
                r#"{"op":"edit_attribute","source":"Missing","name":"Position","value":[4,5,6]}"#,
                r#"{"op":"edit_attribute","source":"rustic.game.Demo.Player","name":"Position","value":true}"#,
            ] {
                assert!(
                    apply_command(language, &mut host, serde_json::from_str(bad).unwrap()).is_err()
                );
                assert_eq!(host.translation, [1., 2., 3.]);
            }
        }
    }

    #[test]
    fn native_sdks_preserve_integer_precision_and_escaped_strings() {
        for (language, source) in [
            (ScriptLanguage::C, br#"#include "rustic.h"
void start(void){rustic.set_property("count",rustic.get_property("count"));rustic.log("info",rustic.get_attribute("Name").string);}
int main(void){return rustic_run((RusticBehavior){.on_start=start});}"#.as_slice()),
            (ScriptLanguage::Cpp, br#"#include "rustic.hpp"
void start(){rustic.set_property("count",rustic.get_property("count"));rustic.log("info",rustic.GetAttribute("Name").string());}
int main(){return rustic_run(RusticBehavior{.on_start=start});}"#.as_slice()),
        ] {
            if !probe_language_toolchain(language).available { continue; }
            let program=PreparedProgram::build(language, source, "native").unwrap();
            let mut session=ProcessSession::start(&program).unwrap();
            let count=9_007_199_254_740_993_i64;
            let name = "Unicode \u{96ea} \u{1} quote \" slash \\ newline\n";
            let request=Invocation {gameplay_connections:vec![],gameplay_states:vec![],gameplay_callbacks:vec![],format_version:1,callback:"on_start".into(),delta:None,
                entity_id:EntityId::new().to_string(),delta_time:0.5,fixed_delta_time:0.5,
                translation:[0.0;3],properties:Map::from_iter([("count".into(), json!(count))]),
                attributes:Map::from_iter([("Name".into(), json!(name))]),
                actions:Map::new(),scene_paths:Map::new(),keys:Map::new(),key_events:vec![],any_key_pressed:false};
            let response=session.invoke(language,&request,None).unwrap();
            assert_eq!(response.commands.len(),2);
            assert!(matches!(&response.commands[0],ExternalCommand::SetProperty{value,..} if value.as_i64()==Some(count)));
            assert!(matches!(&response.commands[1],ExternalCommand::Log{message,..} if message==name));
        }
    }

    #[test]
    fn luau_validation_and_callback_errors_are_contained() {
        if !probe_language_toolchain(ScriptLanguage::Luau).available {
            return;
        }
        validate_external(
            ScriptLanguage::Luau,
            b"error('validation must not execute source')",
            "test.luau",
            1024,
        )
        .unwrap();
        assert!(
            validate_external(ScriptLanguage::Luau, b"return {broken=", "test.luau", 1024).is_err()
        );
        let mut behavior = ExternalBehavior::load(
            ScriptId::new(),
            ScriptLanguage::Luau,
            b"return {on_start=function() error('expected callback error') end}",
            "test.luau",
            Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            }),
        )
        .unwrap();
        behavior.on_create().unwrap();
        let error = behavior.on_start().unwrap_err();
        assert!(error.to_string().contains("expected callback error"));
        assert!(!behavior.enabled());
    }

    #[test]
    fn camera_command_is_shared_by_all_external_languages() {
        for language in [
            ScriptLanguage::Luau,
            ScriptLanguage::Python,
            ScriptLanguage::C,
            ScriptLanguage::Cpp,
            ScriptLanguage::CSharp,
            ScriptLanguage::Java,
            ScriptLanguage::Php,
        ] {
            let mut host = Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            };
            let command =
                serde_json::from_str(r#"{"op":"set_current_camera","source":"Room.Camera"}"#)
                    .unwrap();
            apply_command(language, &mut host, command).unwrap();
            assert_eq!(host.translation, [42.0; 3]);
            let command =
                serde_json::from_str(r#"{"op":"set_current_camera","source":"Missing"}"#).unwrap();
            assert!(apply_command(language, &mut host, command).is_err());
        }
    }

    #[test]
    fn cpp_camera_helper_executes_when_available() {
        if !probe_language_toolchain(ScriptLanguage::Cpp).available {
            return;
        }
        let mut behavior = ExternalBehavior::load(
            ScriptId::new(),
            ScriptLanguage::Cpp,
            br#"#include "rustic.hpp"
void start(){Game.setCurrentCamera("Room.Camera");}
int main(){return rustic_run(RusticBehavior{.on_start=start});}"#,
            "camera.cpp",
            Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            }),
        )
        .unwrap();
        behavior.on_start().unwrap();
        assert_eq!(behavior.host().lock().unwrap().translation(), [42.0; 3]);
    }

    #[test]
    fn external_protocol_accepts_instance_commands() {
        let response: InvocationResponse = serde_json::from_str(
            r#"{"format_version":1,"commands":[{"op":"add_instance","source":"assets/models/chair.obj","parent":null},{"op":"clone_instance","source":"Game.scene.Chair","parent":null}]}"#,
        ).unwrap();
        let mut host = Host {
            entity: EntityId::new(),
            translation: [0.0; 3],
        };
        for command in response.commands {
            apply_command(ScriptLanguage::Python, &mut host, command).unwrap();
        }
    }

    #[test]
    fn web_validation_compiles_inline_javascript_and_rejects_structure_errors() {
        validate_web(b"<!doctype html><html><body><style>body { color: red; }</style><script>globalThis.behavior={update(){}};</script></body></html>", "hud.html").unwrap();
        assert!(validate_web(b"<html><body></body></html>", "hud.html").is_err());
        assert!(
            validate_web(
                b"<!doctype html><html><body><style>body {</style></body></html>",
                "hud.html"
            )
            .is_err()
        );
        assert!(
            validate_web(
                b"<!doctype html><html><body><script>function (</script></body></html>",
                "hud.html"
            )
            .is_err()
        );
        validate_web(b"body { color: red; }", "theme.css").unwrap();
    }

    #[test]
    fn engine_queries_pause_the_budget_but_stalled_scripts_are_reaped() {
        if !probe_language_toolchain(ScriptLanguage::Python).available {
            return;
        }
        let source = br"import json, sys, time
for line in sys.stdin:
    request = json.loads(line)
    if request['callback'] != 'on_create':
        print(json.dumps({'query': {'op': 'test_delay', 'milliseconds': 1200}}), flush=True)
        json.loads(sys.stdin.readline())
        if request['callback'] == 'update':
            while True:
                time.sleep(0.1)
        time.sleep(0.1)
    print(json.dumps({'format_version': 1, 'commands': []}), flush=True)
";
        let mut behavior = ExternalBehavior::load(
            ScriptId::new(),
            ScriptLanguage::Python,
            source,
            "query-budget.py",
            Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            }),
        )
        .unwrap();
        behavior.on_create().unwrap();
        let request = behavior.invocation("on_start", None).unwrap();
        let result = behavior.session.invoke_with_timeout(
            ScriptLanguage::Python,
            &request,
            Some(&behavior.host),
            Duration::from_secs(1),
        );
        result.expect("engine query time must not consume script time");
        let request = behavior.invocation("update", Some(0.01)).unwrap();
        let result = behavior.session.invoke_with_timeout(
            ScriptLanguage::Python,
            &request,
            Some(&behavior.host),
            Duration::from_secs(1),
        );
        assert!(matches!(
            result,
            Err(ExternalRuntimeError::Timeout("Python", _))
        ));
        assert!(behavior.session.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn script_response_budget_is_cumulative_and_stalled_children_are_reaped() {
        if !probe_language_toolchain(ScriptLanguage::Python).available {
            return;
        }
        let source = br"import json, sys, time
for line in sys.stdin:
    request = json.loads(line)
    if request['callback'] != 'on_create':
        for i in range(30):
            time.sleep(0.1)
            print(json.dumps({'query': {'op': 'test_delay', 'milliseconds': 10}}), flush=True)
            json.loads(sys.stdin.readline())
    print(json.dumps({'format_version': 1, 'commands': []}), flush=True)
";
        let mut behavior = ExternalBehavior::load(
            ScriptId::new(),
            ScriptLanguage::Python,
            source,
            "cumulative-budget.py",
            Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            }),
        )
        .unwrap();
        behavior.on_create().unwrap();
        let request = behavior.invocation("on_start", None).unwrap();
        let result = behavior.session.invoke_with_timeout(
            ScriptLanguage::Python,
            &request,
            Some(&behavior.host),
            Duration::from_secs(1),
        );
        assert!(
            matches!(result, Err(ExternalRuntimeError::Timeout("Python", duration)) if duration == Duration::from_secs(1))
        );
        assert!(behavior.session.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn every_external_language_has_a_probe_contract() {
        for language in [
            ScriptLanguage::Luau,
            ScriptLanguage::Python,
            ScriptLanguage::C,
            ScriptLanguage::Cpp,
            ScriptLanguage::CSharp,
            ScriptLanguage::Java,
            ScriptLanguage::Php,
        ] {
            let probe = probe_language_toolchain(language);
            assert_eq!(probe.language, language);
            assert!(!probe.detail.is_empty());
        }
    }

    #[test]
    fn python_adapter_executes_the_versioned_lifecycle_protocol_when_available() {
        if !probe_language_toolchain(ScriptLanguage::Python).available {
            return;
        }
        let source = br#"import json, sys
for line in sys.stdin:
    request = json.loads(line)
    commands = []
    if request["callback"] == "fixed_update":
        value = request["translation"]
        value[0] += 3
        commands.append({"op":"set_translation", "value":value})
    print(json.dumps({"format_version":1, "commands":commands}), flush=True)
"#;
        let mut behavior = ExternalBehavior::load(
            ScriptId::new(),
            ScriptLanguage::Python,
            source,
            "behavior.py",
            Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            }),
        )
        .unwrap();
        behavior.on_create().unwrap();
        behavior.on_start().unwrap();
        behavior.fixed_update(1.0 / 60.0).unwrap();
        let translation = behavior.host().lock().unwrap().translation();
        assert!((translation[0] - 3.0).abs() < f64::EPSILON);
    }

    #[test]
    fn every_available_process_adapter_builds_and_executes() {
        for language in [
            ScriptLanguage::Python,
            ScriptLanguage::CSharp,
            ScriptLanguage::C,
            ScriptLanguage::Cpp,
            ScriptLanguage::Java,
            ScriptLanguage::Php,
        ] {
            if !probe_language_toolchain(language).available {
                continue;
            }
            let (name, source) = protocol_fixture(language);
            let mut behavior = ExternalBehavior::load(
                ScriptId::new(),
                language,
                source,
                name,
                Box::new(Host {
                    entity: EntityId::new(),
                    translation: [0.0; 3],
                }),
            )
            .unwrap_or_else(|error| panic!("{} fixture failed: {error}", language.display_name()));
            behavior.on_create().unwrap_or_else(|error| {
                panic!(
                    "{} first invocation failed: {error}",
                    language.display_name()
                )
            });
            behavior.on_start().unwrap_or_else(|error| {
                panic!("{} invocation failed: {error}", language.display_name())
            });
        }
    }

    #[test]
    fn standalone_ui_javascript_is_validated_without_html_parsing() {
        validate_external(
            ScriptLanguage::Web,
            b"globalThis.behavior={Start(){print('</script>');}};",
            "ui/hud.js",
            1024,
        )
        .unwrap();
        assert!(
            validate_external(
                ScriptLanguage::Web,
                b"globalThis.behavior={",
                "ui/hud.mjs",
                1024
            )
            .is_err()
        );
    }

    #[test]
    fn web_behavior_executes_inline_lifecycle() {
        let source = br"<!doctype html><html><body><script>globalThis.behavior={fixed_update(){const [x,y,z]=rustic.get_translation();rustic.set_translation(x+5,y,z);}};</script></body></html>";
        let mut behavior = WebBehavior::load(
            ScriptId::new(),
            source,
            "behavior.html",
            Box::new(Host {
                entity: EntityId::new(),
                translation: [0.0; 3],
            }),
            10_000,
        )
        .unwrap();
        behavior.fixed_update(1.0 / 60.0).unwrap();
        let translation = behavior.host().lock().unwrap().translation();
        assert!((translation[0] - 5.0).abs() < f64::EPSILON);
    }

    fn protocol_fixture(language: ScriptLanguage) -> (&'static str, &'static [u8]) {
        match language {
            ScriptLanguage::Python => ("behavior.py", b"import json,sys\nfor line in sys.stdin:\n print(json.dumps({'format_version':1,'commands':[]}),flush=True)\n"),
            ScriptLanguage::CSharp => ("behavior.cs", b"using System; string? line; while ((line = Console.ReadLine()) is not null) Console.WriteLine(\"{\\\"format_version\\\":1,\\\"commands\\\":[]}\");"),
            ScriptLanguage::C => ("behavior.c", b"#include <stdio.h>\nint main(void){static char line[1048577];while(fgets(line,sizeof line,stdin)){puts(\"{\\\"format_version\\\":1,\\\"commands\\\":[]}\");fflush(stdout);}return 0;}\n"),
            ScriptLanguage::Cpp => ("behavior.cpp", br#"#include "rustic.hpp"
void start(){rustic.log("info", "C++ SDK started");}
void fixed(double dt){auto p=rustic.get_translation();rustic.set_translation(p.x+dt,p.y,p.z);auto key=rustic.key("KeyW");(void)key;auto found=Game.scene.Find("Room.Table");(void)found;rustic.EditAttribute("Position",RusticValue::Array{1.0,2.0,3.0});}
int main(){return rustic_run(RusticBehavior{.on_start=start,.fixed_update=fixed});}
"#),
            ScriptLanguage::Java => ("RusticBehavior.java", b"import java.io.*;class RusticBehavior{public static void main(String[]a)throws Exception{var r=new BufferedReader(new InputStreamReader(System.in));while(r.readLine()!=null){System.out.println(\"{\\\"format_version\\\":1,\\\"commands\\\":[]}\");System.out.flush();}}}\n"),
            ScriptLanguage::Php => ("behavior.php", b"<?php while (($line=fgets(STDIN))!==false){json_decode($line,true,flags:JSON_THROW_ON_ERROR);echo json_encode(['format_version'=>1,'commands'=>[]],JSON_THROW_ON_ERROR),PHP_EOL;flush();}\n"),
            _ => unreachable!("fixture requested only for process adapters"),
        }
    }
}
