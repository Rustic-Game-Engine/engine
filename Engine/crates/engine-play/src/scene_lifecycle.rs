//! Script-visible scene ownership, shared by every language adapter.
use super::reload_behaviors;
use super::{
    Arc, BTreeMap, BTreeSet, Component, EntityId, GameplayContext, LiveEntityProperties, Mutex,
    Path, PathBuf, RuntimeBehavior, RuntimeChangeSet, SceneRuntime, SceneWorld, ScriptId,
    ScriptReference, VecDeque, load_scene, push_log,
};
use crate::native_windows::{GameWindowId, PRIMARY_WINDOW, WindowState};
use engine_world::{SceneDocument, SceneId};

#[derive(Clone, Default)]
pub(super) struct SceneIo {
    pub logs: Arc<Mutex<VecDeque<(String, String)>>>,
    pub dropped_logs: Arc<Mutex<u64>>,
}

#[derive(Clone)]
pub(super) struct LoadedScene {
    pub id: SceneId,
    pub name: String,
    pub world: Arc<Mutex<SceneWorld>>,
    pub gameplay: Arc<Mutex<GameplayContext>>,
    pub startup_scripts: Vec<ScriptReference>,
    pub valid: bool,
    pub input_keys: Arc<Mutex<BTreeSet<String>>>,
    auto_loaded: bool,
    source_path: Option<PathBuf>,
}

impl LoadedScene {
    fn from_document(document: SceneDocument) -> Result<Self, String> {
        let world = document.create_world().map_err(|e| e.to_string())?;
        Ok(Self {
            id: document.id,
            name: document.name,
            world: Arc::new(Mutex::new(world)),
            gameplay: Arc::default(),
            startup_scripts: document.startup_scripts,
            valid: true,
            input_keys: Arc::default(),
            auto_loaded: false,
            source_path: None,
        })
    }

    fn empty() -> Self {
        Self {
            id: SceneId::new(),
            name: String::new(),
            world: Arc::default(),
            gameplay: Arc::default(),
            startup_scripts: Vec::new(),
            valid: false,
            input_keys: Arc::default(),
            auto_loaded: false,
            source_path: None,
        }
    }
}

struct StartupLoading {
    start_scene: PathBuf,
    remaining: Option<f64>,
    initial_frame_pending: bool,
}

#[derive(Default)]
pub(super) struct SceneRegistry {
    pub loaded: BTreeMap<String, LoadedScene>,
    pub active: Option<String>,
    closing: bool,
    windows: Option<WindowState>,
    startup_loading: Option<StartupLoading>,
    pub preloaded_scripts: BTreeMap<PathBuf, Arc<[u8]>>,
    pub preloaded_assets: BTreeMap<String, Arc<engine_assets::DerivedArtifact>>,
    pub empty_world: Arc<Mutex<SceneWorld>>,
    pub empty_gameplay: Arc<Mutex<GameplayContext>>,
}

impl SceneRegistry {
    fn insert_saved(
        &mut self,
        document: SceneDocument,
        path: PathBuf,
        auto_loaded: bool,
    ) -> Result<String, String> {
        if self.loaded.contains_key(&document.name)
            || self.loaded.values().any(|loaded| loaded.id == document.id)
        {
            return Err("scene is already loaded (scene names and IDs must be unique)".into());
        }
        let mut loaded = LoadedScene::from_document(document)?;
        loaded.auto_loaded = auto_loaded;
        loaded.source_path = Some(path);
        let name = loaded.name.clone();
        self.loaded.insert(name.clone(), loaded);
        Ok(name)
    }

    pub fn is_startup_loading(&self, scene: &str) -> bool {
        !self.closing && self.startup_loading.is_some() && self.active.as_deref() == Some(scene)
    }

    pub fn loading_query(
        &mut self,
        root: &Path,
        owner: &str,
        query: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let active = self.is_startup_loading(owner);
        match query["op"].as_str() {
            Some("loading_time_left") => Ok(serde_json::json!(
                active
                    .then(|| self
                        .startup_loading
                        .as_ref()
                        .and_then(|loading| loading.remaining))
                    .flatten()
            )),
            Some("loading_finish") if !active => Ok(serde_json::json!(false)),
            Some("loading_finish") => {
                let delay = if query["delay"].is_null() {
                    0.0
                } else {
                    query["delay"]
                        .as_f64()
                        .filter(|delay| delay.is_finite() && *delay >= 0.0)
                        .ok_or("delay must be a finite, nonnegative number of seconds")?
                };
                let loading = self.startup_loading.as_mut().expect("active loading scene");
                Ok(serde_json::json!(if loading.remaining.is_none() {
                    loading.remaining = Some(delay);
                    true
                } else {
                    false
                }))
            }
            Some("loading_load_scene") if active => self.query(
                root,
                &serde_json::json!({"op":"scene_load","scene":query["path"]}),
            ),
            _ => Err("loading tools require the active startup loading scene".into()),
        }
    }

    fn finish_loading(&mut self, root: &Path, delta: f64) -> Result<(), String> {
        let Some(loading) = &mut self.startup_loading else {
            return Ok(());
        };
        // Embedded players step before rendering their first frame.
        if std::mem::take(&mut loading.initial_frame_pending) {
            return Ok(());
        }
        let Some(remaining) = &mut loading.remaining else {
            return Ok(());
        };
        *remaining = (*remaining - delta).max(0.0);
        if *remaining > 0.0 {
            return Ok(());
        }
        loading.remaining = None;
        let (document, path) = read_saved_scene(root, &loading.start_scene.to_string_lossy())?;
        if self.loaded.values().any(|loaded| {
            Some(&loaded.name) != self.active.as_ref()
                && (loaded.id == document.id || loaded.name == document.name)
        }) {
            return Err("the start scene conflicts with a preloaded scene name or ID".into());
        }
        let mut loaded = LoadedScene::from_document(document)?;
        loaded.source_path = Some(path);
        if let Some(name) = self.active.take() {
            self.loaded.remove(&name);
        }
        self.active = Some(loaded.name.clone());
        self.loaded.insert(loaded.name.clone(), loaded);
        self.startup_loading = None;
        Ok(())
    }

    pub fn query(
        &mut self,
        root: &Path,
        query: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if self.closing {
            return Err("scene lifecycle is unavailable during teardown".into());
        }
        let op = query["op"].as_str().ok_or("scene operation is missing")?;
        if op == "scene_active" {
            return Ok(serde_json::json!(self.active));
        }
        if op == "scene_loaded" {
            return Ok(serde_json::json!(self.loaded.keys().collect::<Vec<_>>()));
        }
        let scene = query["scene"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("scene must be a nonempty string")?;
        if let Some(loading) = &self.startup_loading {
            if op == "scene_switch"
                || (op == "scene_unload" && self.active.as_deref() == Some(scene))
            {
                return Err("use loading_finish to leave the startup loading scene".into());
            }
            if op == "scene_load" && Path::new(scene) == loading.start_scene {
                return Err("the engine loads the start scene after loading_finish".into());
            }
        }
        match op {
            "scene_load" => {
                let (document, path) = read_saved_scene(root, scene)?;
                let name = self.insert_saved(document, path, false)?;
                Ok(serde_json::json!(name))
            }
            "scene_is_loaded" => Ok(serde_json::json!(self.loaded.contains_key(scene))),
            "scene_switch" => {
                let (target, document) = self.resolve_target(root, scene)?;
                if self
                    .windows
                    .as_ref()
                    .is_some_and(|windows| windows.secondary_id(&target).is_some())
                {
                    return Err("close the scene's secondary window before switching to it".into());
                }
                if let Some((document, path)) = document {
                    self.insert_saved(document, path, true)?;
                }
                // Resolve and validate the destination before releasing the current scene.
                if self.active.as_ref() != Some(&target)
                    && let Some(previous) = self.active.as_ref()
                    && self
                        .loaded
                        .get(previous)
                        .is_some_and(|loaded| loaded.auto_loaded)
                {
                    self.loaded.remove(previous);
                }
                self.active = Some(target);
                Ok(serde_json::Value::Null)
            }
            "scene_unload" => {
                if let Some(windows) = &mut self.windows
                    && let Some(id) = windows.secondary_id(scene)
                {
                    windows.close(id);
                }
                self.loaded
                    .remove(scene)
                    .ok_or_else(|| format!("scene `{scene}` is not loaded"))?;
                if self.active.as_deref() == Some(scene) {
                    self.active = None;
                }
                Ok(serde_json::Value::Null)
            }
            _ => Err(format!("unknown scene operation `{op}`")),
        }
    }

    fn resolve_target(
        &self,
        root: &Path,
        source: &str,
    ) -> Result<(String, Option<(SceneDocument, PathBuf)>), String> {
        if let Some(loaded) = self.loaded.get(source).or_else(|| {
            self.loaded
                .values()
                .find(|loaded| loaded.source_path.as_deref() == Some(Path::new(source)))
        }) {
            return Ok((loaded.name.clone(), None));
        }
        let (document, path) = resolve_saved_scene(root, source)?;
        let name = document.name.clone();
        if let Some(existing) = self.loaded.get(&name) {
            if existing.id != document.id {
                return Err("a different scene with this name is already loaded".into());
            }
            return Ok((name, None));
        }
        Ok((name, Some((document, path))))
    }

    fn close_window(&mut self, id: GameWindowId) {
        if let Some(scene) = self.windows.as_mut().and_then(|windows| windows.close(id))
            && let Some(loaded) = self.loaded.get(&scene)
        {
            if loaded.auto_loaded {
                self.loaded.remove(&scene);
            } else {
                if let Ok(mut keys) = loaded.input_keys.lock() {
                    keys.clear();
                }
                if let Ok(mut context) = loaded.gameplay.lock() {
                    context.pointer_input = crate::pointer_input::PointerInput::default();
                    context.window_input = crate::window_input::WindowInput::default();
                }
            }
        }
    }

    pub fn window_query(
        &mut self,
        root: &Path,
        owner_scene: Option<&str>,
        query: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let op = query["op"].as_str().ok_or("window operation is missing")?;
        if op == "window_supported" {
            return Ok(serde_json::json!(self.windows.is_some()));
        }
        if self.closing {
            return Err("window operations are unavailable during teardown".into());
        }
        let windows = self
            .windows
            .as_ref()
            .ok_or("window operations require native game play")?;
        if windows.close_game {
            return Err("the game is closing".into());
        }
        if matches!(op, "window_open" | "window_scene_options") {
            return self.configure_scene_window(root, op, query);
        }
        let id = match query.get("window").filter(|value| !value.is_null()) {
            Some(value) => serde_json::from_value::<GameWindowId>(value.clone())
                .map_err(|_| "window must be a nonnegative integer ID")?,
            None => match owner_scene {
                Some(scene) if self.active.as_deref() != Some(scene) => windows
                    .secondary_id(scene)
                    .ok_or("the calling scene has no open window; pass a window ID")?,
                _ => PRIMARY_WINDOW,
            },
        };
        let windows = self
            .windows
            .as_mut()
            .ok_or("window operations require native game play")?;
        let scene = if id == PRIMARY_WINDOW {
            self.active.clone().unwrap_or_default()
        } else {
            windows
                .secondary
                .get(&id)
                .cloned()
                .ok_or("unknown or closed window ID")?
        };
        let scene_id = self.loaded.get(&scene).map(|loaded| loaded.id);
        match op {
            "window_current" => return Ok(serde_json::json!(id)),
            "window_configure" => {
                let options = windows
                    .settings
                    .get(&scene_id)
                    .copied()
                    .unwrap_or_default()
                    .updated(&query["options"])?;
                windows.settings.insert(scene_id, options);
            }
            "window_minimize" | "window_restore" => windows.minimize(id, op == "window_minimize"),
            "window_close" => self.close_window(id),
            _ => return Err(format!("unknown window operation `{op}`")),
        }
        Ok(serde_json::Value::Null)
    }

    fn configure_scene_window(
        &mut self,
        root: &Path,
        op: &str,
        query: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let windows = self
            .windows
            .as_ref()
            .ok_or("window operations require native game play")?;
        let source = query["scene"]
            .as_str()
            .filter(|name| !name.is_empty())
            .ok_or("scene must be a nonempty name or relative project path")?;
        let (scene, document) = self.resolve_target(root, source)?;
        let scene_id = document
            .as_ref()
            .map(|(document, _)| document.id)
            .or_else(|| self.loaded.get(&scene).map(|loaded| loaded.id));
        let mut options = windows.settings.get(&scene_id).copied().unwrap_or_default();
        if let Some(value) = query.get("options").filter(|value| !value.is_null()) {
            options = options.updated(value)?;
        } else if op == "window_scene_options" {
            return Err("window options are required".into());
        }
        if op == "window_scene_options" {
            if let Some(windows) = &mut self.windows {
                windows.settings.insert(scene_id, options);
            }
            return Ok(serde_json::Value::Null);
        }
        if let Some(loading) = &self.startup_loading
            && document
                .as_ref()
                .is_some_and(|(_, path)| path == &loading.start_scene)
        {
            return Err(
                "the engine opens the start scene in the main window after loading_finish".into(),
            );
        }
        if self.active.as_deref() == Some(&scene) || windows.secondary_id(&scene).is_some() {
            return Err("the scene is already displayed in a window".into());
        }
        // Reserve the ID before loading. Roll it back if the saved scene cannot be loaded.
        let windows = self
            .windows
            .as_mut()
            .ok_or("window operations require native game play")?;
        let id = windows.open(scene.clone())?;
        if let Some((document, path)) = document
            && let Err(error) = self.insert_saved(document, path, true)
        {
            self.close_window(id);
            return Err(error);
        }
        if let Some(windows) = &mut self.windows {
            windows.settings.insert(scene_id, options);
        }
        Ok(serde_json::json!(id))
    }
}

/// Reads only a relative project file; neither documents nor bytes are cached.
fn read_saved_scene(root: &Path, source: &str) -> Result<(SceneDocument, PathBuf), String> {
    let path = Path::new(source);
    if path
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
        || source.contains('\\')
    {
        return Err("scene load requires a relative project path".into());
    }
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = root.join(path).canonicalize().map_err(|e| e.to_string())?;
    let relative = path
        .strip_prefix(&root)
        .map_err(|_| "scene path escapes the project")?
        .to_owned();
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let parsed = load_scene(&bytes).map_err(|e| e.to_string())?;
    if parsed.read_only || parsed.has_errors() {
        return Err("scene is damaged or incompatible".into());
    }
    if parsed.document.name.is_empty() {
        return Err("scene name must not be empty".into());
    }
    Ok((parsed.document, relative))
}

fn resolve_saved_scene(root: &Path, source: &str) -> Result<(SceneDocument, PathBuf), String> {
    if source.contains('/')
        || source.contains('\\')
        || Path::new(source)
            .extension()
            .is_some_and(|ext| ext == "scene" || ext == "rscene")
    {
        return read_saved_scene(root, source);
    }
    // Discover document names on demand, including files whose names differ.
    // Only the matching document survives the search; no unloaded-world cache is built.
    let mut pending = [root.join("scene"), root.join("scenes")]
        .into_iter()
        .filter(|path| {
            path.symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink())
        })
        .collect::<Vec<_>>();
    let mut found = None;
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
                && matches!(
                    path.extension().and_then(|ext| ext.to_str()),
                    Some("scene" | "rscene")
                )
            {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .iter()
                    .map(|component| component.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/");
                if let Ok((document, relative)) = read_saved_scene(root, &relative)
                    && document.name == source
                {
                    if found.is_some() {
                        return Err(format!(
                            "multiple saved scenes are named `{source}`; use a scene file path"
                        ));
                    }
                    found = Some((document, relative));
                }
            }
        }
    }
    found.ok_or_else(|| {
        format!("no valid saved scene named `{source}` was found; pass a relative scene file path")
    })
}

/// Keeps global scripts alive while swapping scene-owned worlds and behaviors.
pub(crate) struct RuntimeScripts {
    pub(super) active: SceneRuntime,
    pub(super) inactive: BTreeMap<String, SceneRuntime>,
    pub(super) globals: Vec<RuntimeBehavior>,
    pub(super) scenes: Arc<Mutex<SceneRegistry>>,
    root: PathBuf,
    io: SceneIo,
    pending_globals: bool,
}

impl RuntimeScripts {
    pub fn load_snapshot(snapshot: &crate::PlaySnapshot, native: bool) -> Result<Self, String> {
        let root = snapshot.root();
        let manifest = snapshot.manifest();
        if let Some(path) = &manifest.loading_scene {
            let (document, _) = read_saved_scene(root, &path.to_string_lossy())?;
            return Self::load_initial(
                root,
                &LoadedScene::from_document(document)?,
                Some(StartupLoading {
                    start_scene: manifest.source_scene.clone(),
                    remaining: None,
                    initial_frame_pending: true,
                }),
                native,
            );
        }
        Self::load_with_windows(
            root,
            &snapshot.scene_bytes().map_err(|e| e.to_string())?,
            native,
        )
    }

    #[cfg(test)]
    pub fn load(root: &Path, bytes: &[u8]) -> Result<Self, String> {
        Self::load_with_windows(root, bytes, false)
    }

    pub fn load_with_windows(root: &Path, bytes: &[u8], native: bool) -> Result<Self, String> {
        let loaded = match load_scene(bytes) {
            Ok(scene) => LoadedScene::from_document(scene.document)?,
            Err(error) if root.join("config/scripts.ron").is_file() => {
                return Err(error.to_string());
            }
            Err(_) => LoadedScene::empty(),
        };
        Self::load_initial(root, &loaded, None, native)
    }

    fn load_initial(
        root: &Path,
        loaded: &LoadedScene,
        startup_loading: Option<StartupLoading>,
        native: bool,
    ) -> Result<Self, String> {
        let pending_globals = startup_loading.is_some();
        let mut registry = SceneRegistry {
            active: Some(loaded.name.clone()),
            startup_loading,
            windows: native.then(WindowState::default),
            ..SceneRegistry::default()
        };
        registry.loaded.insert(loaded.name.clone(), loaded.clone());
        let scenes = Arc::new(Mutex::new(registry));
        let io = SceneIo::default();
        let mut active = SceneRuntime::load(root, loaded, &scenes, &io, !pending_globals)?;
        let globals = std::mem::take(&mut active.global_behaviors);
        let mut runtime = Self {
            active,
            inactive: BTreeMap::new(),
            globals,
            scenes,
            root: root.to_owned(),
            io,
            pending_globals,
        };
        runtime.sync_scenes();
        Ok(runtime)
    }

    fn empty_runtime(&self) -> SceneRuntime {
        let (world, gameplay) = self.scenes.lock().map_or_else(
            |_| (Arc::default(), Arc::default()),
            |registry| {
                (
                    Arc::clone(&registry.empty_world),
                    Arc::clone(&registry.empty_gameplay),
                )
            },
        );
        SceneRuntime {
            gameplay,
            behaviors: Vec::new(),
            world,
            input_keys: Arc::default(),
            logs: Arc::clone(&self.io.logs),
            dropped_logs: Arc::clone(&self.io.dropped_logs),
            valid_scene: false,
            name: String::new(),
            global_behaviors: Vec::new(),
            web_ui_paths: Vec::new(),
        }
    }

    fn sync_scenes(&mut self) {
        let (loaded, selected, displayed, loading) = match self.scenes.lock() {
            Ok(registry) => (
                registry.loaded.clone(),
                registry.active.clone(),
                registry.windows.as_ref().map_or_else(Vec::new, |windows| {
                    windows.secondary.values().cloned().collect()
                }),
                registry.startup_loading.is_some(),
            ),
            Err(_) => return,
        };
        // Destroy removed/reloaded instances before releasing their worlds and VMs.
        self.inactive.retain(|name, runtime| {
            if loaded
                .get(name)
                .is_some_and(|s| Arc::ptr_eq(&s.world, &runtime.world))
            {
                true
            } else {
                runtime.stop();
                false
            }
        });
        let active_kept = loaded
            .get(&self.active.name)
            .is_some_and(|s| Arc::ptr_eq(&s.world, &self.active.world));
        let empty_selected =
            selected.is_none() && self.active.name.is_empty() && !self.active.valid_scene;
        if !empty_selected && (!active_kept || selected.as_deref() != Some(&self.active.name)) {
            let empty = self.empty_runtime();
            let mut previous = std::mem::replace(&mut self.active, empty);
            let mut window_input = crate::window_input::WindowInput::default();
            if let Ok(mut context) = previous.gameplay.lock() {
                context.pointer_input = crate::pointer_input::PointerInput::default();
                window_input = std::mem::take(&mut context.window_input);
                for name in [
                    "Click",
                    "TouchStart",
                    "TouchMove",
                    "TouchEnd",
                    "TouchCancel",
                ] {
                    context.runtime.signals.discard_pending_signal(name);
                }
            }
            previous.set_input_keys(Vec::new());
            if active_kept {
                self.inactive.insert(previous.name.clone(), previous);
            } else {
                previous.stop();
            }
            if let Some(name) = selected
                && let Some(scene) = loaded.get(&name)
            {
                let start_globals = self.pending_globals && !loading;
                let runtime = self.inactive.remove(&name).map_or_else(
                    || SceneRuntime::load(&self.root, scene, &self.scenes, &self.io, start_globals),
                    Ok,
                );
                match runtime {
                    Ok(mut runtime) => {
                        if start_globals {
                            self.globals = std::mem::take(&mut runtime.global_behaviors);
                            self.pending_globals = false;
                        }
                        self.active = runtime;
                    }
                    Err(error) => {
                        push_log(
                            &self.io.logs,
                            &self.io.dropped_logs,
                            "error",
                            &format!("scene `{name}` startup failed: {error}"),
                        );
                        if let Ok(mut registry) = self.scenes.lock() {
                            registry.active = None;
                            registry.loaded.remove(&name);
                        }
                    }
                }
            }
            if let Ok(mut context) = self.active.gameplay.lock() {
                context.window_input = window_input;
            }
        }
        self.sync_secondary_scenes(&loaded, displayed);
        for behavior in &mut self.globals {
            if let Ok(mut host) = behavior.host().lock() {
                host.refresh_scene_context();
            }
        }
    }

    fn sync_secondary_scenes(
        &mut self,
        loaded: &BTreeMap<String, LoadedScene>,
        displayed: Vec<String>,
    ) {
        for name in displayed {
            if self.inactive.contains_key(&name) {
                continue;
            }
            if let Some(scene) = loaded.get(&name) {
                match SceneRuntime::load(&self.root, scene, &self.scenes, &self.io, false) {
                    Ok(runtime) => {
                        self.inactive.insert(name, runtime);
                    }
                    Err(error) => {
                        push_log(
                            &self.io.logs,
                            &self.io.dropped_logs,
                            "error",
                            &format!("scene `{name}` window startup failed: {error}"),
                        );
                        if let Ok(mut registry) = self.scenes.lock()
                            && let Some(id) = registry
                                .windows
                                .as_ref()
                                .and_then(|windows| windows.secondary_id(&name))
                        {
                            registry.close_window(id);
                        }
                    }
                }
            }
        }
    }

    fn tick(&mut self, delta: f64, fixed: bool) {
        self.sync_scenes();
        let mut behaviors = std::mem::take(&mut self.globals);
        behaviors.append(&mut self.active.behaviors);
        self.active.behaviors = behaviors;
        if fixed {
            self.active.fixed_update(delta);
        } else {
            self.active.frame_update(delta);
        }
        let mut scene_behaviors = Vec::new();
        for behavior in self.active.behaviors.drain(..) {
            let global = behavior
                .host()
                .lock()
                .is_ok_and(|host| host.persists_across_scenes());
            if global {
                self.globals.push(behavior);
            } else {
                scene_behaviors.push(behavior);
            }
        }
        self.active.behaviors = scene_behaviors;
        let secondary = self
            .scenes
            .lock()
            .ok()
            .and_then(|registry| {
                registry
                    .windows
                    .as_ref()
                    .map(|windows| windows.secondary.values().cloned().collect::<Vec<_>>())
            })
            .unwrap_or_default();
        for name in secondary {
            if let Some(runtime) = self.inactive.get_mut(&name) {
                if fixed {
                    runtime.fixed_update(delta);
                } else {
                    runtime.frame_update(delta);
                }
            }
        }
        if !fixed
            && let Ok(mut registry) = self.scenes.lock()
            && let Err(error) = registry.finish_loading(&self.root, delta)
        {
            push_log(
                &self.io.logs,
                &self.io.dropped_logs,
                "error",
                &format!("could not open start scene: {error}"),
            );
        }
        self.sync_scenes();
    }
    pub fn fixed_update(&mut self, delta: f64) {
        self.tick(delta, true);
    }
    pub fn frame_update(&mut self, delta: f64) {
        self.tick(delta, false);
    }
    pub fn stop(&mut self) {
        if let Ok(mut registry) = self.scenes.lock() {
            registry.closing = true;
        }
        for behavior in &mut self.globals {
            let _ = behavior.on_disable();
            let _ = behavior.on_destroy();
            let _ = behavior.on_stop();
            behavior.cleanup_gameplay();
        }
        self.globals.clear();
        self.active.stop();
        for runtime in self.inactive.values_mut() {
            runtime.stop();
        }
        self.active.behaviors.clear();
        for runtime in self.inactive.values_mut() {
            runtime.behaviors.clear();
        }
        // Keep still-loaded world data for the existing post-Stop change review.
        // Explicitly unloaded worlds have already been removed by sync_scenes.
    }
    pub fn render_world<T>(&self, render: impl FnOnce(&SceneWorld) -> T) -> Result<T, String> {
        self.active.render_world(render)
    }
    pub fn web_ui_paths(&self) -> &[PathBuf] {
        &self.active.web_ui_paths
    }
    pub fn live_entity(&self, id: EntityId) -> Result<Option<LiveEntityProperties>, String> {
        self.active.live_entity(id)
    }
    pub fn set_input_keys(&mut self, keys: Vec<String>) {
        self.active.set_input_keys(keys);
    }
    pub fn window_input(&mut self, event: crate::window_input::WindowInputEvent) {
        if let Ok(mut context) = self.active.gameplay.lock() {
            context.window_input.event(event);
        }
    }
    pub fn begin_window_input_frame(&mut self) {
        if let Ok(mut context) = self.active.gameplay.lock() {
            context.window_input.begin_frame();
        }
        if let Ok(registry) = self.scenes.lock()
            && let Some(windows) = &registry.windows
        {
            for scene in windows.secondary.values() {
                if let Some(runtime) = self.inactive.get(scene)
                    && let Ok(mut context) = runtime.gameplay.lock()
                {
                    context.window_input.begin_frame();
                }
            }
        }
    }
    pub fn pointer_input(&mut self, events: Vec<crate::pointer_input::PointerEvent>) {
        if let Ok(mut context) = self.active.gameplay.lock() {
            context.pointer_input.enqueue(events);
        }
    }
    pub fn reset_pointer_input(&mut self) {
        if let Ok(mut context) = self.active.gameplay.lock() {
            context.pointer_input.reset();
            context
                .window_input
                .event(crate::window_input::WindowInputEvent::CancelMouse);
        }
    }
    #[cfg(feature = "native")]
    pub fn window_views(
        &self,
        primary_aspect: Option<f64>,
    ) -> (
        bool,
        BTreeMap<GameWindowId, crate::native_windows::WindowView>,
    ) {
        self.scenes
            .lock()
            .ok()
            .and_then(|registry| {
                registry.windows.as_ref().map(|windows| {
                    (
                        windows.close_game,
                        windows.views(registry.active.as_deref(), primary_aspect, |scene| {
                            registry.loaded.get(scene).map(|loaded| loaded.id)
                        }),
                    )
                })
            })
            .unwrap_or_default()
    }

    #[cfg(feature = "native")]
    pub fn window_feedback(
        &mut self,
        id: GameWindowId,
        feedback: crate::native_windows::WindowFeedback,
    ) {
        if feedback.closed
            && let Ok(mut registry) = self.scenes.lock()
        {
            registry.close_window(id);
        }
        let runtime = if id == PRIMARY_WINDOW {
            (self.active.name == feedback.scene).then_some(&mut self.active)
        } else {
            self.inactive.get_mut(&feedback.scene)
        };
        if let Some(runtime) = runtime
            && let Ok(mut context) = runtime.gameplay.lock()
        {
            for event in feedback.input {
                context.window_input.event(event);
            }
            if feedback.reset_pointer || feedback.closed {
                context.pointer_input.reset();
            }
            if !feedback.closed {
                context.pointer_input.enqueue(feedback.pointer);
            }
        }
    }

    #[cfg(feature = "native")]
    pub fn render_secondary<T>(
        &self,
        scene: &str,
        render: impl FnOnce(&SceneWorld, &[PathBuf]) -> T,
    ) -> Result<Option<T>, String> {
        self.inactive
            .get(scene)
            .map(|runtime| runtime.render_world(|world| render(world, &runtime.web_ui_paths)))
            .transpose()
    }

    pub fn drain_logs(&self) -> Vec<(String, String)> {
        self.active.drain_logs()
    }
    pub fn reload(&mut self, id: ScriptId, source: &[u8]) -> Result<usize, String> {
        reload_behaviors(
            self.globals
                .iter_mut()
                .chain(self.active.behaviors.iter_mut())
                .chain(
                    self.inactive
                        .values_mut()
                        .flat_map(|runtime| runtime.behaviors.iter_mut()),
                ),
            id,
            source,
        )
    }
    pub fn runtime_changes(&self, hash: &str, bytes: &[u8]) -> Result<RuntimeChangeSet, String> {
        let Ok(original) = load_scene(bytes) else {
            return Ok(RuntimeChangeSet::new(hash, Vec::new()));
        };
        let world = {
            let registry = self.scenes.lock().map_err(|_| "scene lock poisoned")?;
            registry
                .loaded
                .values()
                .find(|s| s.id == original.document.id)
                .map(|scene| Arc::clone(&scene.world))
        };
        if let Some(world) = world {
            let mut copy = self.empty_runtime();
            copy.world = world;
            copy.valid_scene = true;
            copy.runtime_changes(hash, bytes)
        } else {
            Ok(RuntimeChangeSet::new(hash, Vec::new()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_world::{EntitySnapshot, save_scene_atomic};

    fn scene_query(
        runtime: &RuntimeScripts,
        root: &Path,
        op: &str,
        scene: &str,
    ) -> Result<serde_json::Value, String> {
        runtime
            .scenes
            .lock()
            .unwrap()
            .query(root, &serde_json::json!({"op":op,"scene":scene}))
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "exercise startup scripts and scene-local window lifetime together"
    )]
    fn scene_windows_run_their_own_scripts_and_keep_individual_settings() {
        use engine_scripting::{
            ScriptApiVersion, ScriptLanguage, ScriptManifest, ScriptManifestEntry,
        };
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        for directory in ["scene", "config", "scripts", "ui"] {
            std::fs::create_dir(temp.path().join(directory)).unwrap();
        }
        let main_script = ScriptId::new();
        let panel_script = ScriptId::new();
        let panel_ui = ScriptId::new();
        let manifest = ScriptManifest {
            format_version: engine_scripting::CURRENT_SCRIPT_MANIFEST_VERSION,
            scripts: [(main_script, "main"), (panel_script, "panel")]
                .into_iter()
                .map(|(id, file)| ScriptManifestEntry {
                    id,
                    language: ScriptLanguage::Lua54,
                    relative_path: format!("scripts/{file}.lua").into(),
                    api_version: ScriptApiVersion::CURRENT,
                    public_properties: Vec::new(),
                })
                .chain(std::iter::once(ScriptManifestEntry {
                    id: panel_ui,
                    language: ScriptLanguage::Web,
                    relative_path: "ui/panel.html".into(),
                    api_version: ScriptApiVersion::CURRENT,
                    public_properties: Vec::new(),
                }))
                .collect(),
        };
        std::fs::write(
            temp.path().join("config/scripts.ron"),
            ron::to_string(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::write(
            temp.path().join("scripts/main.lua"),
            r#"
return { Start = function()
    assert(game.window.isSupported())
    assert(game.window.current() == 0)
    game.window.configure({aspectRatio={16, 10}, minSize={320, 200}, maxSize={960, 600}})
    local panel = game.scene.openInWindow("scene/panel.scene", {aspectRatio={1, 1}})
    game.window.configure({mode="borderlessWindowed", maxSize={640, 640}}, panel)
    assert(game.scene.getActive() == "Main")
end }
"#,
        )
        .unwrap();
        std::fs::write(
            temp.path().join("scripts/panel.lua"),
            r#"
return {
  Start = function()
    assert(game.window.current() > 0)
    game.window.minimize()
  end,
  Update = function(dt)
    print("panel updated")
    game.window.close()
    assert(not pcall(game.window.close))
  end
}
"#,
        )
        .unwrap();
        std::fs::write(
            temp.path().join("ui/panel.html"),
            "<!doctype html><html><body><p>Panel UI</p></body></html>",
        )
        .unwrap();
        let mut panel = SceneDocument::new("Panel");
        panel.startup_scripts.push(ScriptReference::new(panel_ui));
        panel
            .startup_scripts
            .push(ScriptReference::new(panel_script));
        save_scene_atomic(temp.path().join("scene/panel.scene"), &panel).unwrap();
        let mut main = SceneDocument::new("Main");
        main.startup_scripts.push(ScriptReference::new(main_script));

        let mut runtime =
            RuntimeScripts::load_with_windows(temp.path(), &main.to_bytes().unwrap(), true)
                .unwrap();
        {
            let logs = runtime.drain_logs();
            assert!(logs.iter().all(|(level, _)| level != "error"), "{logs:?}");
            let mut registry = runtime.scenes.lock().unwrap();
            let windows = registry.windows.as_ref().unwrap();
            assert_eq!(windows.settings[&Some(main.id)].min_size, Some([320, 200]));
            assert_eq!(windows.settings[&Some(main.id)].max_size, Some([960, 600]));
            assert_eq!(windows.settings[&Some(panel.id)].max_size, Some([640, 640]));
            assert_eq!(
                windows.settings[&Some(panel.id)].mode,
                crate::native_windows::WindowMode::BorderlessWindowed
            );
            assert_eq!(windows.secondary.get(&1).map(String::as_str), Some("Panel"));
            assert!(windows.minimize_requests[&1].1);
            assert!(
                registry
                    .query(temp.path(), &json!({"op":"scene_switch","scene":"Panel"}))
                    .is_err()
            );
        }
        #[cfg(feature = "native")]
        {
            assert!(runtime.web_ui_paths().is_empty());
            assert_eq!(
                runtime
                    .render_secondary("Panel", |_, paths| paths.to_vec())
                    .unwrap(),
                Some(vec![PathBuf::from("ui/panel.html")]),
            );
        }
        runtime.frame_update(0.016);
        assert!(
            runtime
                .drain_logs()
                .iter()
                .any(|(_, message)| message == "panel updated")
        );
        let mut registry = runtime.scenes.lock().unwrap();
        assert!(!registry.windows.as_ref().unwrap().close_game);
        assert_eq!(registry.active.as_deref(), Some("Main"));
        assert!(!registry.loaded.contains_key("Panel"));
        assert!(
            registry
                .window_query(
                    temp.path(),
                    Some("Main"),
                    &json!({"op":"window_restore","window":1})
                )
                .is_err()
        );
        assert_eq!(
            registry
                .window_query(
                    temp.path(),
                    Some("Main"),
                    &json!({"op":"window_open","scene":"Panel"})
                )
                .unwrap(),
            json!(2)
        );
        assert_eq!(
            registry.windows.as_ref().unwrap().settings[&Some(panel.id)].max_size,
            Some([640, 640])
        );
    }

    #[test]
    fn window_options_validate_atomically_and_require_native_play() {
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let mut registry = SceneRegistry::default();
        let configure = json!({"op":"window_configure", "options":{"minSize":[400,300]}});
        assert_eq!(
            registry
                .window_query(temp.path(), Some("Main"), &json!({"op":"window_supported"}))
                .unwrap(),
            false
        );
        assert!(
            registry
                .window_query(temp.path(), Some("Main"), &configure)
                .is_err()
        );
        registry.windows = Some(WindowState::default());
        registry.active = Some("Main".into());
        registry
            .window_query(temp.path(), Some("Main"), &configure)
            .unwrap();
        for options in [
            json!({"maxSize":[300, 300]}),
            json!({"aspectRatio":[0, 1]}),
            json!({"aspectRatio":[2, 1], "maxSize":[400, 300]}),
            json!({"minSize":[-1, 100]}),
            json!({"mode":"invalid"}),
        ] {
            assert!(
                registry
                    .window_query(
                        temp.path(),
                        Some("Main"),
                        &json!({"op":"window_configure","options":options})
                    )
                    .is_err()
            );
        }
        assert_eq!(
            registry.windows.as_ref().unwrap().settings[&None].min_size,
            Some([400, 300])
        );
        assert_eq!(
            registry.windows.as_ref().unwrap().settings[&None].max_size,
            None
        );
        registry
            .window_query(
                temp.path(),
                Some("Main"),
                &json!({"op":"window_configure","options":{"minSize":false}}),
            )
            .unwrap();
        assert_eq!(
            registry.windows.as_ref().unwrap().settings[&None].min_size,
            None
        );
    }

    #[test]
    fn autoloaded_scenes_release_on_switch_while_explicit_scenes_stay_loaded() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(temp.path().join("scene/nested")).unwrap();
        let mut level = SceneDocument::new("Level");
        let entity = EntitySnapshot::default();
        let id = entity.id;
        level.entities.push(entity);
        save_scene_atomic(
            temp.path().join("scene/nested/different-file.scene"),
            &level,
        )
        .unwrap();
        save_scene_atomic(
            temp.path().join("scene/other.scene"),
            &SceneDocument::new("Other"),
        )
        .unwrap();
        let mut runtime =
            RuntimeScripts::load(temp.path(), &SceneDocument::new("Menu").to_bytes().unwrap())
                .unwrap();
        scene_query(&runtime, temp.path(), "scene_switch", "Level").unwrap();
        runtime.sync_scenes();
        let old_world = Arc::downgrade(&runtime.active.world);
        let old_context = Arc::downgrade(&runtime.active.gameplay);
        runtime
            .active
            .world
            .lock()
            .unwrap()
            .destroy_entity(id)
            .unwrap();
        scene_query(
            &runtime,
            temp.path(),
            "scene_switch",
            "scene/nested/different-file.scene",
        )
        .unwrap();
        runtime.sync_scenes();
        assert!(!runtime.active.world.lock().unwrap().contains(id));
        assert!(scene_query(&runtime, temp.path(), "scene_switch", "Missing").is_err());
        assert!(scene_query(&runtime, temp.path(), "scene_switch", "../outside.scene").is_err());
        std::fs::write(temp.path().join("scene/broken.scene"), b"broken").unwrap();
        assert!(scene_query(&runtime, temp.path(), "scene_switch", "scene/broken.scene").is_err());
        assert_eq!(
            runtime.scenes.lock().unwrap().active.as_deref(),
            Some("Level")
        );
        scene_query(&runtime, temp.path(), "scene_switch", "scene/other.scene").unwrap();
        runtime.sync_scenes();
        assert!(old_world.upgrade().is_none());
        assert!(old_context.upgrade().is_none());
        assert!(!runtime.scenes.lock().unwrap().loaded.contains_key("Level"));
        assert!(runtime.scenes.lock().unwrap().loaded.contains_key("Menu"));
        scene_query(&runtime, temp.path(), "scene_switch", "Menu").unwrap();
        runtime.sync_scenes();
        assert!(!runtime.scenes.lock().unwrap().loaded.contains_key("Other"));
        scene_query(&runtime, temp.path(), "scene_switch", "Level").unwrap();
        runtime.sync_scenes();
        assert!(runtime.active.world.lock().unwrap().contains(id));
        scene_query(&runtime, temp.path(), "scene_switch", "Menu").unwrap();
        runtime.sync_scenes();
        scene_query(
            &runtime,
            temp.path(),
            "scene_load",
            "scene/nested/different-file.scene",
        )
        .unwrap();
        scene_query(&runtime, temp.path(), "scene_switch", "Level").unwrap();
        runtime.sync_scenes();
        let explicit_world = Arc::downgrade(&runtime.active.world);
        scene_query(&runtime, temp.path(), "scene_switch", "Menu").unwrap();
        runtime.sync_scenes();
        assert!(explicit_world.upgrade().is_some());
        assert!(runtime.scenes.lock().unwrap().loaded.contains_key("Level"));
    }

    #[test]
    fn duplicate_saved_names_require_a_path_and_fail_without_unloading_current() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::create_dir(temp.path().join("scene")).unwrap();
        save_scene_atomic(
            temp.path().join("scene/a.scene"),
            &SceneDocument::new("Duplicate"),
        )
        .unwrap();
        save_scene_atomic(
            temp.path().join("scene/b.scene"),
            &SceneDocument::new("Duplicate"),
        )
        .unwrap();
        let mut runtime =
            RuntimeScripts::load(temp.path(), &SceneDocument::new("Menu").to_bytes().unwrap())
                .unwrap();
        assert!(
            scene_query(&runtime, temp.path(), "scene_switch", "Duplicate")
                .unwrap_err()
                .contains("multiple")
        );
        assert_eq!(
            runtime.scenes.lock().unwrap().active.as_deref(),
            Some("Menu")
        );
        assert_eq!(runtime.scenes.lock().unwrap().loaded.len(), 1);
        scene_query(&runtime, temp.path(), "scene_switch", "scene/a.scene").unwrap();
        runtime.sync_scenes();
        assert_eq!(runtime.active.name, "Duplicate");
    }

    #[test]
    fn switching_retains_loaded_state_and_reloading_releases_previous_generation() {
        let temp = tempfile::tempdir().unwrap();
        let mut document = SceneDocument::new("Level");
        let entity = EntitySnapshot::default();
        let id = entity.id;
        document.entities.push(entity);
        let path = temp.path().join("level.scene");
        save_scene_atomic(&path, &document).unwrap();
        let mut runtime =
            RuntimeScripts::load(temp.path(), &SceneDocument::new("Menu").to_bytes().unwrap())
                .unwrap();
        let call = |op, scene: &str| {
            runtime
                .scenes
                .lock()
                .unwrap()
                .query(temp.path(), &serde_json::json!({"op":op,"scene":scene}))
        };
        assert!(call("scene_switch", "Level").is_err());
        assert!(call("scene_load", "level.scene").is_ok());
        assert!(call("scene_load", "level.scene").is_err());
        call("scene_switch", "Level").unwrap();
        runtime.sync_scenes();
        let old_world = Arc::downgrade(&runtime.active.world);
        runtime
            .active
            .world
            .lock()
            .unwrap()
            .destroy_entity(id)
            .unwrap();
        runtime
            .scenes
            .lock()
            .unwrap()
            .query(
                temp.path(),
                &serde_json::json!({"op":"scene_switch","scene":"Menu"}),
            )
            .unwrap();
        runtime.sync_scenes();
        assert!(old_world.upgrade().is_some());
        runtime
            .scenes
            .lock()
            .unwrap()
            .query(
                temp.path(),
                &serde_json::json!({"op":"scene_switch","scene":"Level"}),
            )
            .unwrap();
        runtime.sync_scenes();
        assert!(!runtime.active.world.lock().unwrap().contains(id));
        {
            let mut registry = runtime.scenes.lock().unwrap();
            registry
                .query(
                    temp.path(),
                    &serde_json::json!({"op":"scene_unload","scene":"Level"}),
                )
                .unwrap();
            assert!(
                registry
                    .query(
                        temp.path(),
                        &serde_json::json!({"op":"scene_switch","scene":"Level"})
                    )
                    .is_err()
            );
            registry
                .query(
                    temp.path(),
                    &serde_json::json!({"op":"scene_load","scene":"level.scene"}),
                )
                .unwrap();
            registry
                .query(
                    temp.path(),
                    &serde_json::json!({"op":"scene_switch","scene":"Level"}),
                )
                .unwrap();
        }
        runtime.sync_scenes();
        assert!(old_world.upgrade().is_none());
        assert!(runtime.active.world.lock().unwrap().contains(id));
    }

    #[test]
    fn invalid_loads_leave_selection_and_loaded_worlds_unchanged() {
        let temp = tempfile::tempdir().unwrap();
        let mut registry = SceneRegistry::default();
        let document = SceneDocument::new("First");
        registry.loaded.insert(
            "First".into(),
            LoadedScene::from_document(document).unwrap(),
        );
        registry.active = Some("First".into());
        for path in [
            "../outside.scene",
            "/outside.scene",
            "missing.scene",
            "scene\\bad.scene",
        ] {
            assert!(
                registry
                    .query(
                        temp.path(),
                        &serde_json::json!({"op":"scene_load","scene":path})
                    )
                    .is_err()
            );
        }
        let mut incompatible =
            String::from_utf8(SceneDocument::new("Bad").to_bytes().unwrap()).unwrap();
        incompatible = incompatible.replace("\"Bad\"", "\"Edited\"");
        std::fs::write(temp.path().join("bad.scene"), incompatible).unwrap();
        assert!(
            registry
                .query(
                    temp.path(),
                    &serde_json::json!({"op":"scene_load","scene":"bad.scene"})
                )
                .is_err()
        );
        assert!(
            registry
                .query(
                    temp.path(),
                    &serde_json::json!({"op":"scene_switch","scene":"Bad"})
                )
                .is_err()
        );
        assert_eq!(registry.active.as_deref(), Some("First"));
        assert_eq!(registry.loaded.len(), 1);
    }
}
