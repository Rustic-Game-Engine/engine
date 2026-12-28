//! Project-local editor tools. Discovery never evaluates project code.
use super::{EditorApp, EntityId, Severity, VirtualDirectory, egui};
mod bridge;
mod install;
use engine_editor::AuthoringDocument;
use engine_scripting::ScriptLanguage;
use engine_world::SceneEdit;
use mlua::{ChunkMode, Error, Function, HookTriggers, Lua, LuaOptions, StdLib, Table, VmState};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    name: String,
    version: String,
    api: String,
    write_scene: bool,
    #[serde(default = "default_entry")]
    entry: String,
    #[serde(default)]
    commands: Vec<String>,
    #[serde(default)]
    hooks: Vec<String>,
}

fn default_entry() -> String {
    "main.lua".into()
}

impl Manifest {
    fn language(&self) -> Result<ScriptLanguage, String> {
        let entry = &self.entry;
        if !entry.starts_with("main.")
            || entry.matches('.').count() != 1
            || !entry[5..].bytes().all(|b| b.is_ascii_alphanumeric())
            || entry[5..].eq_ignore_ascii_case("css")
        {
            return Err("Expected main.<language extension> at repository root".into());
        }
        let language =
            ScriptLanguage::from_path(Path::new(entry)).ok_or("Unsupported plugin extension")?;
        if language == ScriptLanguage::Lua54 {
            if !self.commands.is_empty() || !self.hooks.is_empty() {
                return Err("Declare Lua callbacks in main.lua".into());
            }
        } else if self.commands.len() > 64
            || self
                .commands
                .iter()
                .any(|label| label.trim().is_empty() || label.len() > 80)
            || self.hooks.iter().any(|h| {
                !matches!(
                    h.as_str(),
                    "activate" | "deactivate" | "scene_changed" | "selection_changed"
                )
            })
            || (self.commands.is_empty() && self.hooks.is_empty())
        {
            return Err("Declare valid commands or hooks in plugin.json".into());
        }
        Ok(language)
    }
}

struct Plugin {
    manifest: Manifest,
    language: ScriptLanguage,
    source: String,
    running: Option<Runtime>,
}

#[derive(Default)]
pub(super) struct Plugins {
    installer: install::Installer,
    tools: Vec<Plugin>,
    errors: Vec<String>,
    scanned: bool,
    previous: Option<(PathBuf, Option<EntityId>)>,
}

fn read(path: &Path, limit: u64) -> Result<String, String> {
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err(format!("Expected a regular file of at most {limit} bytes"));
    }
    let mut content = String::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_string(&mut content))
        .map_err(|e| e.to_string())?;
    if content.len() as u64 > limit {
        return Err("File too large".into());
    }
    Ok(content)
}

impl Plugin {
    fn load(dir: &Path) -> Result<Self, String> {
        let manifest: Manifest = serde_json::from_str(&read(&dir.join("plugin.json"), 16 * 1024)?)
            .map_err(|e| format!("plugin.json: {e}"))?;
        if manifest.id.is_empty()
            || manifest.id.len() > 80
            || !manifest
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            || manifest.name.trim().is_empty()
            || manifest.name.len() > 80
        {
            return Err("Invalid id or name".into());
        }
        semver::Version::parse(&manifest.version).map_err(|e| e.to_string())?;
        let range = semver::VersionReq::parse(&manifest.api).map_err(|e| e.to_string())?;
        if !range.matches(&semver::Version::new(1, 0, 0)) {
            return Err("Requires a different plugin API (editor provides 1.0.0)".into());
        }
        let language = manifest.language()?;
        let source = read(&dir.join(&manifest.entry), 256 * 1024)
            .map_err(|e| format!("{}: {e}", manifest.entry))?;
        Ok(Self {
            manifest,
            language,
            source,
            running: None,
        })
    }
}

fn create_example(root: &Path) -> std::io::Result<()> {
    let dir = root.join("selection-tools");
    fs::create_dir(&dir)?;
    fs::write(
        dir.join("plugin.json"),
        include_str!("../../../examples/plugins/selection-tools/plugin.json"),
    )?;
    fs::write(
        dir.join("main.lua"),
        include_str!("../../../examples/plugins/selection-tools/main.lua"),
    )
}

impl Plugins {
    fn discover(&mut self, root: &Path) -> Result<(), String> {
        let mut dirs = Vec::new();
        for item in fs::read_dir(root).map_err(|e| e.to_string())? {
            let entry = item.map_err(|e| e.to_string())?;
            if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                dirs.push(entry.path());
            }
        }
        dirs.sort();
        for dir in dirs {
            match Plugin::load(&dir) {
                Ok(plugin)
                    if self
                        .tools
                        .iter()
                        .any(|p| p.manifest.id == plugin.manifest.id) =>
                {
                    self.errors
                        .push(format!("{}: duplicate plugin id", dir.display()));
                }
                Ok(plugin) => self.tools.push(plugin),
                Err(e) => self.errors.push(format!("{}: {e}", dir.display())),
            }
        }
        Ok(())
    }
}

struct Runtime {
    lua: Lua,
    commands: BTreeMap<String, Function>,
    hooks: BTreeMap<String, Function>,
}

fn budget(lua: &Lua) -> mlua::Result<()> {
    let start = Instant::now();
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(5000),
        move |_, _| {
            if start.elapsed() > Duration::from_millis(100) {
                return Err(Error::runtime("Plugin exceeded time limit"));
            }
            Ok(VmState::Continue)
        },
    )
}

fn name_field(patch: &Table) -> mlua::Result<Option<String>> {
    let name = patch.raw_get::<Option<String>>("name")?;
    if name
        .as_ref()
        .is_some_and(|s| s.trim().is_empty() || s.len() > 256)
    {
        return Err(Error::runtime("Invalid entity name"));
    }
    Ok(name)
}

fn position_field(patch: &Table) -> mlua::Result<Option<glam::Vec3>> {
    match (
        patch.raw_get::<Option<f32>>("x")?,
        patch.raw_get::<Option<f32>>("y")?,
        patch.raw_get::<Option<f32>>("z")?,
    ) {
        (None, None, None) => Ok(None),
        (Some(x), Some(y), Some(z)) if x.is_finite() && y.is_finite() && z.is_finite() => {
            Ok(Some(glam::Vec3::new(x, y, z)))
        }
        _ => Err(Error::runtime("Supply finite x, y and z together")),
    }
}

fn create_entity(kind: &str, patch: &Table, parent: Option<EntityId>) -> mlua::Result<SceneEdit> {
    let primitive = match kind {
        "folder" => None,
        "cube" => Some(engine_world::Primitive::Cube { size: 1.0 }),
        _ => return Err(Error::runtime("Expected cube or folder")),
    };
    let mut snapshot = engine_world::EntitySnapshot {
        name: name_field(patch)?.or_else(|| Some(kind.to_owned())),
        folder: primitive.is_none(),
        primitive,
        parent,
        ..Default::default()
    };
    if let Some(position) = position_field(patch)? {
        snapshot.local_transform.translation = position;
    }
    Ok(SceneEdit::Create { snapshot })
}

fn update_entity(
    edits: &mut Vec<SceneEdit>,
    before: engine_world::EntitySnapshot,
    patch: &Table,
) -> mlua::Result<()> {
    let entity = before.id;
    if let Some(name) = name_field(patch)? {
        edits.push(SceneEdit::Name {
            entity,
            before: before.name,
            after: Some(name),
        });
    }
    if let Some(translation) = position_field(patch)? {
        let mut after = before.local_transform;
        after.translation = translation;
        edits.push(SceneEdit::Transform {
            entity,
            before: before.local_transform,
            after,
        });
    }
    Ok(())
}

impl Runtime {
    fn start(source: &str) -> mlua::Result<Self> {
        let lua = Lua::new_with(
            StdLib::MATH | StdLib::TABLE | StdLib::STRING | StdLib::UTF8,
            LuaOptions::default(),
        )?;
        // No dynamic loading, finalizers or protected calls that can swallow hook errors.
        for key in [
            "load",
            "loadfile",
            "dofile",
            "collectgarbage",
            "print",
            "warn",
            "pcall",
            "xpcall",
            "setmetatable",
            "getmetatable",
        ] {
            lua.globals().set(key, mlua::Value::Nil)?;
        }
        lua.set_memory_limit(16 * 1024 * 1024)?;
        budget(&lua)?;
        let exports: Table = lua
            .load(source)
            .set_name("main.lua")
            .set_mode(ChunkMode::Text)
            .eval()?;
        let mut commands = BTreeMap::new();
        if let Some(table) = exports.raw_get::<Option<Table>>("commands")? {
            for pair in table.pairs::<String, Function>() {
                let (label, function) = pair?;
                if label.trim().is_empty() || label.len() > 80 || commands.len() >= 64 {
                    return Err(Error::runtime("Invalid command label or too many commands"));
                }
                commands.insert(label, function);
            }
        }
        let mut hooks = BTreeMap::new();
        for event in [
            "activate",
            "deactivate",
            "scene_changed",
            "selection_changed",
        ] {
            if let Some(function) = exports.raw_get::<Option<Function>>(event)? {
                hooks.insert(event.to_owned(), function);
            }
        }
        if commands.is_empty() && hooks.is_empty() {
            return Err(Error::runtime("No commands or hooks exported"));
        }
        Ok(Self {
            lua,
            commands,
            hooks,
        })
    }

    fn call(
        &self,
        doc: &mut AuthoringDocument,
        label: &str,
        command: bool,
        writable: bool,
    ) -> mlua::Result<Option<String>> {
        let Some(function) = (if command { &self.commands } else { &self.hooks }).get(label) else {
            return Ok(None);
        };
        let lua = &self.lua;
        let ctx = lua.create_table()?;
        ctx.set("api", "1.0.0")?;
        ctx.set("project", doc.project().metadata().name.as_str())?;
        ctx.set("scene", doc.scene_path().to_string_lossy().as_ref())?;
        ctx.set("selected", doc.selected().map(|id| id.to_string()))?;
        let can_edit = command && writable && !doc.is_read_only();
        ctx.set("can_edit", can_edit)?;
        let mut edits = Vec::new();
        let mut creations = Vec::new();
        let mut selection = None;
        let world = doc.world();
        let mut ids = BTreeMap::new();
        for id in world.entity_ids() {
            ids.insert(id.to_string(), id);
        }
        let resolve = |id: &str| {
            ids.get(id)
                .copied()
                .ok_or_else(|| Error::runtime("Unknown entity ID"))
        };
        budget(lua)?;
        let message = lua.scope(|scope| {
            ctx.set(
                "entities",
                scope.create_function(|lua, ()| lua.create_sequence_from(ids.keys().cloned()))?,
            )?;
            ctx.set(
                "get",
                scope.create_function(|lua, id: String| {
                    let entity = world.snapshot(resolve(&id)?).map_err(Error::external)?;
                    let value = lua.create_table()?;
                    value.set("name", entity.name)?;
                    value.set("folder", entity.folder)?;
                    value.set("parent", entity.parent.map(|p| p.to_string()))?;
                    let pos = entity.local_transform.translation;
                    value.set("x", pos.x)?;
                    value.set("y", pos.y)?;
                    value.set("z", pos.z)?;
                    Ok(value)
                })?,
            )?;
            if can_edit {
                ctx.set(
                    "select",
                    scope.create_function_mut(|_, id: Option<String>| {
                        selection = Some(id.as_deref().map(resolve).transpose()?);
                        Ok(())
                    })?,
                )?;
                ctx.set(
                    "update",
                    scope.create_function_mut(|_, (id, patch): (String, Table)| {
                        if edits.len() >= 2048 {
                            return Err(Error::runtime("Too many edits"));
                        }
                        let entity = resolve(&id)?;
                        let before = world.snapshot(entity).map_err(Error::external)?;
                        update_entity(&mut edits, before, &patch)
                    })?,
                )?;
                ctx.set(
                    "create",
                    scope.create_function_mut(|_, (kind, patch): (String, Table)| {
                        if creations.len() >= 256 {
                            return Err(Error::runtime("Too many new entities"));
                        }
                        let parent = patch
                            .raw_get::<Option<String>>("parent")?
                            .as_deref()
                            .map(resolve)
                            .transpose()?;
                        creations.push(create_entity(&kind, &patch, parent)?);
                        Ok(())
                    })?,
                )?;
            }
            function.call::<Option<String>>(ctx)
        })?;
        if message.as_ref().is_some_and(|s| s.len() > 4096) {
            return Err(Error::runtime("Message exceeds 4096 bytes"));
        }
        edits.extend(creations);
        if !edits.is_empty() {
            doc.edit_transaction(label, edits)
                .map_err(Error::external)?;
        }
        if let Some(id) = selection {
            doc.select(id);
        }
        Ok(message)
    }
}

impl EditorApp {
    fn invoke_plugin(&mut self, index: usize, label: &str, command: bool) {
        let plugin = &mut self.plugins.tools[index];
        let id = plugin.manifest.id.clone();
        let result = (|| {
            if !command && label == "activate" {
                plugin.running = Some(plugin.start()?);
            }
            let Some(runtime) = &plugin.running else {
                return Ok(None);
            };
            runtime.call(
                &mut self.document,
                label,
                command,
                plugin.manifest.write_scene,
            )
        })();
        if result.is_err() || (!command && label == "deactivate") {
            plugin.running = None;
        }
        match result {
            Ok(Some(message)) => self.log(Severity::Info, "plugins", format!("{id}: {message}")),
            Err(e) => self.log(
                Severity::Error,
                "plugins",
                format!("{id} disabled during {label}: {e}"),
            ),
            Ok(None) => {}
        }
        if command {
            self.refresh_preview();
        }
    }

    pub(super) fn stop_plugins(&mut self) {
        for index in 0..self.plugins.tools.len() {
            self.invoke_plugin(index, "deactivate", false);
        }
    }

    pub(super) fn plugin_events(&mut self) {
        if self.plugins.tools.is_empty() {
            return;
        }
        let scene = self.document.scene_path();
        let selected = self.document.selected();
        let Some((previous, selection)) = &self.plugins.previous else {
            self.plugins.previous = Some((scene.to_owned(), selected));
            return;
        };
        let event = if previous != scene {
            "scene_changed"
        } else if *selection != selected {
            "selection_changed"
        } else {
            return;
        };
        self.plugins.previous = Some((scene.to_owned(), selected));
        for index in 0..self.plugins.tools.len() {
            self.invoke_plugin(index, event, false);
        }
    }

    fn scan_plugins(&mut self, ui: &mut egui::Ui, root: &Path) {
        if self.plugins.tools.is_empty()
            && !self.document.is_read_only()
            && !self.plugins.installer.busy()
            && ui.button("Create Selection Tools example").clicked()
        {
            match self
                .document
                .project()
                .validate()
                .map_err(|e| e.to_string())
                .and_then(|()| create_example(root).map_err(|e| e.to_string()))
            {
                Ok(()) => self.plugins = Plugins::default(),
                Err(error) => self.plugins.errors.push(error),
            }
        }
        if !self.plugins.scanned {
            self.plugins.scanned = true;
            if let Err(error) = self
                .document
                .project()
                .validate()
                .map_err(|e| e.to_string())
                .and_then(|()| self.plugins.discover(root))
            {
                self.plugins.errors.push(error);
            }
        }
    }

    pub(super) fn plugin_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("Plugins", |ui| {
            let root = match self.document.project().directory(VirtualDirectory::Plugins) {
                Ok(path) => path,
                Err(error) => {
                    ui.label(error.to_string());
                    return;
                }
            };
            ui.label("Enable only trusted plugins for this session.");
            ui.label(root.display().to_string());
            if !self.document.is_read_only() {
                self.plugins.installer.show(ui);
                ui.separator();
            }
            if ui
                .add_enabled(
                    !self.plugins.installer.busy(),
                    egui::Button::new("Disable all and rescan"),
                )
                .clicked()
            {
                self.stop_plugins();
                self.plugins = Plugins::default();
            }
            self.scan_plugins(ui, &root);
            for error in &self.plugins.errors {
                ui.label(error);
            }
            if self.plugins.tools.is_empty() {
                ui.label("No plugins installed.");
            }
            for index in 0..self.plugins.tools.len() {
                let plugin = &self.plugins.tools[index];
                let m = &plugin.manifest;
                let mut action = None;
                ui.menu_button(format!("{} ({})", m.name, m.id), |ui| {
                    ui.label(format!(
                        "v{} · {}",
                        m.version,
                        if m.write_scene {
                            "Read and edit scene"
                        } else {
                            "Read scene"
                        }
                    ));
                    ui.label(plugin.language.display_name());
                    if !matches!(
                        plugin.language,
                        ScriptLanguage::Lua54
                            | ScriptLanguage::JavaScript
                            | ScriptLanguage::Web
                            | ScriptLanguage::Luau
                    ) {
                        ui.label("External code runs with your account’s file and network access.");
                    }
                    if let Some(runtime) = &plugin.running {
                        if ui.button("Disable").clicked() {
                            action = Some(("deactivate".to_owned(), false));
                        }
                        ui.separator();
                        for label in runtime.commands.keys() {
                            if ui
                                .add_enabled(
                                    self.play.is_none()
                                        && self.gizmo_drag.is_none()
                                        && (!m.write_scene || !self.document.is_read_only()),
                                    egui::Button::new(label),
                                )
                                .clicked()
                            {
                                action = Some((label.clone(), true));
                            }
                        }
                    } else if ui.button("Enable").clicked() {
                        action = Some(("activate".to_owned(), false));
                    }
                });
                if let Some((label, command)) = action {
                    self.invoke_plugin(index, &label, command);
                    ui.close();
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_project::{Project, ProjectTemplate};

    fn document(dir: &Path) -> AuthoringDocument {
        let project = Project::create(dir.join("game"), "Game", ProjectTemplate::Blank).unwrap();
        AuthoringDocument::open(project, false).unwrap()
    }

    #[test]
    fn sample_is_disabled_until_started_and_undoable() {
        let tmp = tempfile::tempdir().unwrap();
        let mut doc = document(tmp.path());
        let id = doc.add_folder(None).unwrap();
        let mut plugins = Plugins::default();
        let root = doc.project().directory(VirtualDirectory::Plugins).unwrap();
        create_example(&root).unwrap();
        assert!(create_example(&root).is_err());
        plugins.discover(&root).unwrap();
        assert!(plugins.errors.is_empty());
        let sample = &plugins.tools[0];
        assert!(sample.running.is_none());
        let runtime = Runtime::start(&sample.source).unwrap();
        assert_eq!(
            runtime
                .call(&mut doc, "activate", false, true)
                .unwrap()
                .as_deref(),
            Some("Ready in Game")
        );
        runtime
            .call(
                &mut doc,
                "Lift selection",
                true,
                sample.manifest.write_scene,
            )
            .unwrap();
        let y = |doc: &AuthoringDocument| doc.world().local_transform(id).unwrap().translation.y;
        assert!((y(&doc) - 1.0).abs() < f32::EPSILON);
        doc.undo().unwrap();
        assert!(y(&doc).abs() < f32::EPSILON);
        doc.redo().unwrap();
        assert!((y(&doc) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn discovery_isolates_bad_manifests_and_never_executes_source() {
        let tmp = tempfile::tempdir().unwrap();
        for (folder, api) in [("old", "^0.1"), ("one", "^1"), ("two", "1.0")] {
            let dir = tmp.path().join(folder);
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("plugin.json"),serde_json::json!({"id":"test","name":"Test","version":"1.0.0","api":api,"write_scene":false}).to_string()).unwrap();
            fs::write(dir.join("main.lua"), "error('unused')").unwrap();
        }
        let mut plugins = Plugins::default();
        plugins.discover(tmp.path()).unwrap();
        assert_eq!(plugins.tools.len(), 1);
        assert_eq!(plugins.errors.len(), 2);
    }

    #[test]
    fn errors_discard_edits_and_hooks_have_no_write_access() {
        let tmp = tempfile::tempdir().unwrap();
        let mut doc = document(tmp.path());
        let id = doc.add_folder(None).unwrap();
        let runtime = Runtime::start(
            r#"
            assert(not io and not os and not require and not load and not debug)
            local count = 0
            local function inspect(ctx)
                assert(not ctx.can_edit and not ctx.update and not ctx.select)
                count = count + 1
                return tostring(count)
            end
            return {selection_changed=inspect,commands={inspect=inspect, fail=function(ctx)
                assert(#ctx.entities() >= 1)
                ctx.select(nil)
                ctx.update(ctx.selected,{name="Lost"})
                ctx.update(ctx.selected,{x=0/0,y=0,z=0})
            end}}"#,
        )
        .unwrap();
        assert_eq!(
            runtime
                .call(&mut doc, "selection_changed", false, true)
                .unwrap()
                .as_deref(),
            Some("1")
        );
        assert_eq!(
            runtime
                .call(&mut doc, "inspect", true, false)
                .unwrap()
                .as_deref(),
            Some("2")
        );
        assert!(
            runtime
                .call(&mut doc, "fail", true, true)
                .unwrap_err()
                .to_string()
                .contains("finite")
        );
        assert_eq!(doc.selected(), Some(id));
        assert_eq!(
            doc.world().snapshot(id).unwrap().name.as_deref(),
            Some("New Folder")
        );
    }

    #[test]
    fn create_and_rename_commit_together() {
        let tmp = tempfile::tempdir().unwrap();
        let mut doc = document(tmp.path());
        let id = doc.add_folder(None).unwrap();
        let runtime = Runtime::start(
            r#"return {commands={build=function(ctx)
            ctx.update(ctx.selected,{name="Blocks"})
            ctx.create("cube",{parent=ctx.selected,name="Child",x=2,y=0,z=1})
        end}}"#,
        )
        .unwrap();
        runtime.call(&mut doc, "build", true, true).unwrap();
        let child = doc
            .entity_snapshots()
            .unwrap()
            .into_iter()
            .find(|s| s.name.as_deref() == Some("Child"))
            .unwrap();
        assert_eq!(child.parent, Some(id));
        assert_eq!(
            doc.world().snapshot(id).unwrap().name.as_deref(),
            Some("Blocks")
        );
        doc.undo().unwrap();
        assert!(!doc.world().contains(child.id));
        assert_eq!(
            doc.world().snapshot(id).unwrap().name.as_deref(),
            Some("New Folder")
        );
    }

    #[test]
    fn limits_bad_startup() {
        assert!(Runtime::start("while true do end").is_err());
        assert!(Runtime::start("return {commands={test=123}}").is_err());
        assert!(Runtime::start("return string.rep('x',20000000)").is_err());
    }
}
