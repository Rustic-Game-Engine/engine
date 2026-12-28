use eframe::egui;
use engine_editor::AuthoringDocument;
use engine_play::{
    ControlAck, ControlRequest, LiveEntityProperties, PlayMode, PlaySnapshot, RuntimeChangeSet,
    RuntimeLaunch, RuntimeState, SnapshotBuilder, SnapshotInput, SupervisedRuntime,
};
use engine_project::VirtualDirectory;
use engine_scripting::{GAME_SETTINGS_FILE, GameSettings, load_manifest, validate_script};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct EditorPlaySession {
    pointers: crate::pointer_input::PointerCapture,
    pointer_view_seen: bool,
    runtime: SupervisedRuntime,
    snapshot: Option<PlaySnapshot>,
    mode: PlayMode,
    state: RuntimeState,
    fixed_tick: u64,
    last_frame_request: std::time::Instant,
    held_keys: BTreeSet<String>,
    agent_held_keys: BTreeSet<String>,
    agent_keys_until: std::time::Instant,
    viewport_extent: Option<[u32; 2]>,
    live_entity: Option<LiveEntityProperties>,
    last_entity_request: std::time::Instant,
}

impl EditorPlaySession {
    pub fn start(document: &AuthoringDocument, mode: PlayMode) -> Result<Self, String> {
        let temporary = document
            .project()
            .directory(VirtualDirectory::Temp)
            .map_err(|e| e.to_string())?;
        let logs = document
            .project()
            .directory(VirtualDirectory::Logs)
            .map_err(|e| e.to_string())?;
        let snapshot = stage_snapshot(document, mode, &temporary.join("play"))?;
        let executable = runtime_executable().ok_or_else(|| {
            "rustic-runtime executable is not beside the editor; run `cargo build --workspace`"
                .to_owned()
        })?;
        let launch = RuntimeLaunch::new(
            executable,
            snapshot.root(),
            logs,
            mode,
            temporary.join("ipc"),
        );
        let runtime = match SupervisedRuntime::spawn(&launch) {
            Ok(runtime) => runtime,
            Err(error) => {
                let _ = snapshot.remove();
                return Err(error.to_string());
            }
        };
        Ok(Self {
            pointers: crate::pointer_input::PointerCapture::default(),
            pointer_view_seen: false,
            runtime,
            snapshot: Some(snapshot),
            mode,
            state: RuntimeState::Running,
            fixed_tick: 0,
            last_frame_request: std::time::Instant::now(),
            held_keys: BTreeSet::new(),
            agent_held_keys: BTreeSet::new(),
            agent_keys_until: std::time::Instant::now(),
            viewport_extent: None,
            live_entity: None,
            last_entity_request: std::time::Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(std::time::Instant::now),
        })
    }

    pub const fn mode(&self) -> PlayMode {
        self.mode
    }

    pub const fn state(&self) -> RuntimeState {
        self.state
    }

    pub const fn fixed_tick(&self) -> u64 {
        self.fixed_tick
    }

    pub fn live_entity(&self) -> Option<&LiveEntityProperties> {
        self.live_entity.as_ref()
    }

    pub fn refresh_entity(
        &mut self,
        selected: Option<engine_core::EntityId>,
    ) -> Result<(), String> {
        let Some(id) = selected else {
            self.live_entity = None;
            return Ok(());
        };
        if self
            .live_entity
            .as_ref()
            .is_some_and(|entity| entity.entity_id != id.to_string())
        {
            self.live_entity = None;
        }
        if self.last_entity_request.elapsed() < Duration::from_millis(100) {
            return Ok(());
        }
        self.last_entity_request = std::time::Instant::now();
        self.live_entity = self
            .runtime
            .query_entity(id.to_string(), Duration::from_secs(2))
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn control(&mut self, request: ControlRequest) -> Result<ControlAck, String> {
        if self.mode == PlayMode::Play {
            self.runtime
                .reset_pointer_input()
                .map_err(|e| e.to_string())?;
            self.pointers.clear();
        }
        if request != ControlRequest::QueryState {
            self.agent_held_keys.clear();
            self.runtime
                .set_input_keys(Vec::new())
                .map_err(|e| e.to_string())?;
            self.held_keys.clear();
        }
        let ack = self
            .runtime
            .control(request, Duration::from_secs(2))
            .map_err(|error| error.to_string())?;
        self.state = ack.state;
        self.fixed_tick = ack.fixed_tick;
        Ok(ack)
    }

    pub fn set_viewport_extent(&mut self, extent: [u32; 2]) -> Result<(), String> {
        if self.mode == PlayMode::Play && self.viewport_extent != Some(extent) {
            self.runtime
                .set_viewport_extent(extent)
                .map_err(|error| error.to_string())?;
            self.viewport_extent = Some(extent);
        }
        Ok(())
    }

    pub fn agent_keys(&mut self, keys: BTreeSet<String>, duration: Duration) -> Result<(), String> {
        self.agent_held_keys = keys;
        self.agent_keys_until = std::time::Instant::now() + duration;
        self.set_input_keys(BTreeSet::new())
    }

    pub fn set_input_keys(&mut self, mut keys: BTreeSet<String>) -> Result<(), String> {
        if std::time::Instant::now() < self.agent_keys_until {
            keys.extend(self.agent_held_keys.iter().cloned());
        } else {
            self.agent_held_keys.clear();
        }

        if self.mode == PlayMode::Play && !self.pointer_view_seen {
            self.runtime
                .reset_pointer_input()
                .map_err(|e| e.to_string())?;
            self.pointers.clear();
        }
        self.pointer_view_seen = false;
        if keys != self.held_keys {
            self.runtime
                .set_input_keys(keys.iter().cloned().collect())
                .map_err(|error| error.to_string())?;
            self.held_keys = keys;
        }
        Ok(())
    }

    pub fn pointer_input(&mut self, ui: &egui::Ui, rect: egui::Rect) -> Result<(), String> {
        self.pointer_view_seen = true;
        if self.state != RuntimeState::Running {
            return Ok(());
        }
        let mut mouse = Vec::new();
        let events =
            self.pointers
                .collect(ui, crate::pointer_input::game_image_rect(rect), &mut mouse);
        for event in mouse {
            self.runtime
                .send_window_input(event)
                .map_err(|e| e.to_string())?;
        }
        if !events.is_empty() {
            self.runtime
                .send_pointer_input(events)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    pub fn reload_scripts(&mut self, project_root: &Path) -> Result<Vec<String>, String> {
        let bytes = std::fs::read(project_root.join("config/scripts.ron"))
            .map_err(|error| error.to_string())?;
        let manifest = load_manifest(&bytes).map_err(|error| error.to_string())?;
        let mut outcomes = Vec::new();
        for entry in manifest.manifest.scripts {
            let source = match std::fs::read(project_root.join(&entry.relative_path)) {
                Ok(source) => source,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    outcomes.push(format!(
                        "script {} source {} is missing; reload skipped",
                        entry.id,
                        entry.relative_path.display()
                    ));
                    continue;
                }
                Err(error) => return Err(error.to_string()),
            };
            validate_script(
                entry.language,
                &source,
                &entry.relative_path.to_string_lossy(),
                1024 * 1024,
            )?;
            outcomes.push(
                self.runtime
                    .reload_script(entry.id, source, Duration::from_secs(2))
                    .map_err(|error| error.to_string())?,
            );
        }
        Ok(outcomes)
    }

    pub fn stop(mut self) -> Result<Option<RuntimeChangeSet>, String> {
        if self.state != RuntimeState::Stopped {
            self.runtime.stop().map_err(|error| error.to_string())?;
        }
        let changes = self.runtime.take_runtime_changes();
        if let Some(snapshot) = self.snapshot.take() {
            snapshot.remove().map_err(|error| error.to_string())?;
        }
        Ok(changes)
    }

    pub fn drain_console(&mut self) -> impl Iterator<Item = engine_play::ConsoleEvent> + '_ {
        self.runtime.drain_console_events()
    }

    pub fn take_latest_frame(&mut self) -> Result<Option<engine_play::BgraFrame>, String> {
        if self.last_frame_request.elapsed() >= Duration::from_millis(33) {
            self.control(ControlRequest::QueryState)?;
            self.last_frame_request = std::time::Instant::now();
        }
        self.runtime
            .take_latest_frame()
            .map_err(|error| error.to_string())
    }

    pub fn stopped(&self) -> bool {
        self.state == RuntimeState::Stopped
    }

    pub fn has_exited(&mut self) -> Result<bool, String> {
        self.runtime
            .try_wait()
            .map(|exit| exit.is_some())
            .map_err(|error| error.to_string())
    }
}

fn collect_sky_images(
    root: &Path,
    env: &engine_world::SceneEnvironment,
    programming: &mut Vec<SnapshotInput>,
) -> Result<(), String> {
    if !env.enabled {
        return Ok(());
    }
    for image in env.sky_images().into_iter().filter(|path| !path.is_empty()) {
        if programming
            .iter()
            .any(|file| file.relative_path == Path::new(image))
        {
            continue;
        }
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let path = root
            .join(image)
            .canonicalize()
            .map_err(|e| format!("sky image {image}: {e}"))?;
        if !path.starts_with(&root) {
            return Err("sky image must stay inside the project".into());
        }
        let bytes = std::fs::read(path).map_err(|e| format!("sky image {image}: {e}"))?;
        programming.push(SnapshotInput::new(image, bytes));
    }
    Ok(())
}

fn collect_snapshot_scenes(
    root: &Path,
    scenes: &Path,
    excluded: &[&Path],
    output: &mut Vec<SnapshotInput>,
) -> Result<(), String> {
    let mut pending = [
        scenes.to_path_buf(),
        root.join("scene"),
        root.join("scenes"),
    ]
    .into_iter()
    .filter(|path| {
        path.symlink_metadata()
            .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
    })
    .collect::<Vec<_>>();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file()
                && !excluded.contains(&path.as_path())
                && path
                    .extension()
                    .and_then(|s| s.to_str())
                    .is_some_and(|extension| {
                        extension.eq_ignore_ascii_case("scene")
                            || extension.eq_ignore_ascii_case("rscene")
                    })
            {
                let relative = path.strip_prefix(root).map_err(|e| e.to_string())?;
                if !output.iter().any(|input| input.relative_path == relative) {
                    output.push(SnapshotInput::new(
                        relative,
                        std::fs::read(&path).map_err(|e| e.to_string())?,
                    ));
                }
            }
        }
    }
    Ok(())
}

fn collect_snapshot_assets(root: &Path, output: &mut Vec<SnapshotInput>) -> Result<(), String> {
    let mut pending = ["assets", "ui"]
        .into_iter()
        .map(|directory| root.join(directory))
        .filter(|directory| directory.is_dir())
        .collect::<Vec<_>>();
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let kind = entry.file_type().map_err(|error| error.to_string())?;
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() {
                let relative = entry
                    .path()
                    .strip_prefix(root)
                    .map_err(|error| error.to_string())?
                    .to_path_buf();
                let bytes = std::fs::read(entry.path()).map_err(|error| error.to_string())?;
                if !output.iter().any(|input| input.relative_path == relative) {
                    output.push(SnapshotInput::new(relative, bytes));
                }
            }
        }
    }
    Ok(())
}

impl Drop for EditorPlaySession {
    fn drop(&mut self) {
        if let Some(snapshot) = self.snapshot.take() {
            let _ = snapshot.remove();
        }
    }
}

fn runtime_executable() -> Option<PathBuf> {
    let current = std::env::current_exe().ok()?;
    let directory = current.parent()?;
    let candidate = directory.join(executable_name("rustic-runtime"));
    candidate.is_file().then_some(candidate)
}

fn executable_name(stem: &str) -> PathBuf {
    if cfg!(windows) {
        Path::new(&format!("{stem}.exe")).to_path_buf()
    } else {
        Path::new(stem).to_path_buf()
    }
}

/// Stage the same validated game data for play and distribution.
pub fn stage_snapshot(
    document: &AuthoringDocument,
    mode: PlayMode,
    destination: &Path,
) -> Result<PlaySnapshot, String> {
    // Startup scripts may create or select the current camera. Let the live
    // runtime choose it after those scripts run, rather than rejecting the
    // authoring snapshot before initialization.
    let project = document.project();
    let root = project.root();
    let active = document.scene_path();
    let loading = project.loading_scene_path().map_err(|e| e.to_string())?;
    let start = if loading.is_some()
        || project.descriptor().start_scene.is_some()
        || mode == PlayMode::Standalone
    {
        project.start_scene_path().map_err(|e| e.to_string())?
    } else {
        active.to_path_buf()
    };
    let active_bytes = document.snapshot_bytes().map_err(|e| e.to_string())?;
    let mut programming = Vec::new();
    let scene = if start == active {
        active_bytes
    } else {
        programming.push(SnapshotInput::new(
            active.strip_prefix(root).map_err(|e| e.to_string())?,
            active_bytes,
        ));
        std::fs::read(&start)
            .map_err(|error| format!("could not read start scene {}: {error}", start.display()))?
    };
    GameSettings::load(document.project().root())?;
    let settings_bytes = std::fs::read(document.project().root().join(GAME_SETTINGS_FILE))
        .map_err(|error| error.to_string())?;
    programming.push(SnapshotInput::new(GAME_SETTINGS_FILE, settings_bytes));
    let manifest_path = document.project().root().join("config/scripts.ron");
    if manifest_path.is_file() {
        let manifest_bytes = std::fs::read(&manifest_path).map_err(|error| error.to_string())?;
        let mut manifest = load_manifest(&manifest_bytes).map_err(|error| error.to_string())?;
        for entry in &mut manifest.manifest.scripts {
            entry.relative_path = entry
                .relative_path
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
                .into();
            let path = document.project().root().join(&entry.relative_path);
            let bytes = match std::fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(format!("could not read {}: {error}", path.display()));
                }
            };
            validate_script(
                entry.language,
                &bytes,
                &entry.relative_path.to_string_lossy(),
                1024 * 1024,
            )?;
            programming.push(SnapshotInput::new(entry.relative_path.clone(), bytes));
        }
        programming.push(SnapshotInput::new(
            "config/scripts.ron",
            ron::ser::to_string(&manifest.manifest)
                .map_err(|e| e.to_string())?
                .into_bytes(),
        ));
    }
    collect_snapshot_assets(root, &mut programming)?;
    let scenes = project
        .directory(VirtualDirectory::Scenes)
        .map_err(|e| e.to_string())?;
    collect_snapshot_scenes(root, &scenes, &[&start, active], &mut programming)?;
    let loading = loading
        .as_deref()
        .map(|path| path.strip_prefix(root))
        .transpose()
        .map_err(|e| e.to_string())?;
    collect_sky_images(root, document.world().environment(), &mut programming)?;
    if start != active
        && let Ok(loaded) = engine_world::load_scene(&scene)
    {
        collect_sky_images(root, &loaded.document.environment, &mut programming)?;
    }
    if let Some(path) = loading
        && root.join(path) != active
        && let Some(input) = programming.iter().find(|file| file.relative_path == path)
        && let Ok(loaded) = engine_world::load_scene(&input.bytes)
    {
        collect_sky_images(root, &loaded.document.environment, &mut programming)?;
    }
    SnapshotBuilder::new(destination)
        .stage_with_loading_scene(
            mode,
            SnapshotInput::new(start.strip_prefix(root).map_err(|e| e.to_string())?, scene),
            &programming,
            loading,
        )
        .map_err(|error| error.to_string())
}
