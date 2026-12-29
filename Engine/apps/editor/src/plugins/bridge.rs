//! Route every language through the same scoped scene operations and undo transaction.
use super::{Error, Function, Lua, Plugin, Runtime, Table};
use engine_scripting::{PluginProgram, ScriptLanguage};
use mlua::LuaSerdeExt as _;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    message: Option<String>,
    #[serde(default)]
    edits: Vec<Edit>,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Edit {
    Update { id: String, fields: Value },
    Create { kind: String, fields: Value },
    Select { id: Option<String> },
}

impl Plugin {
    pub(super) fn start(&self) -> mlua::Result<Runtime> {
        if self.language == ScriptLanguage::Lua54 {
            return Runtime::start(&self.source);
        }
        let program =
            Arc::new(PluginProgram::build(self.language, &self.source).map_err(Error::runtime)?);
        let lua = Lua::new();
        lua.set_memory_limit(32 * 1024 * 1024)?;
        let mut commands = BTreeMap::new();
        let mut hooks = BTreeMap::new();
        for (event, labels, target) in [
            ("command", &self.manifest.commands, &mut commands),
            ("hook", &self.manifest.hooks, &mut hooks),
        ] {
            for label in labels {
                let program = Arc::clone(&program);
                let name = label.clone();
                target.insert(
                    label.clone(),
                    lua.create_function(move |lua, ctx: Table| {
                        let request = request(lua, &ctx, event, &name)?;
                        let result = program.invoke(&request).map_err(Error::runtime)?;
                        let reply: Reply =
                            serde_json::from_value(result).map_err(Error::external)?;
                        if !reply.edits.is_empty() && !ctx.get::<bool>("can_edit")? {
                            return Err(Error::runtime(
                                "Plugin callback has no scene write access",
                            ));
                        }
                        for edit in reply.edits {
                            match edit {
                                Edit::Select { id } => {
                                    ctx.get::<Function>("select")?.call::<()>(id)?;
                                }
                                Edit::Update { id, fields } => ctx
                                    .get::<Function>("update")?
                                    .call::<()>((id, lua.to_value(&fields)?))?,
                                Edit::Create { kind, fields } => ctx
                                    .get::<Function>("create")?
                                    .call::<()>((kind, lua.to_value(&fields)?))?,
                            }
                        }
                        Ok(reply.message)
                    })?,
                );
            }
        }
        Ok(Runtime {
            lua,
            commands,
            hooks,
        })
    }
}

fn request(lua: &Lua, ctx: &Table, event: &str, name: &str) -> mlua::Result<Value> {
    let ids: Vec<String> = ctx.get::<Function>("entities")?.call(())?;
    let get = ctx.get::<Function>("get")?;
    let mut entities = Vec::with_capacity(ids.len());
    for id in ids {
        let mut entity: Value = lua.from_value(get.call(id.as_str())?)?;
        entity["id"] = Value::String(id);
        entities.push(entity);
    }
    Ok(json!({
        "api":ctx.get::<String>("api")?, "project":ctx.get::<String>("project")?,
        "scene":ctx.get::<String>("scene")?, "selected":ctx.get::<Option<String>>("selected")?,
        "can_edit":ctx.get::<bool>("can_edit")?, "event":event,"name":name,"entities":entities
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_editor::AuthoringDocument;
    use engine_project::{Project, ProjectTemplate};

    #[test]
    fn javascript_and_web_plugins_share_permissions_and_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let mut doc = AuthoringDocument::open(
            Project::create(tmp.path().join("game"), "Game", ProjectTemplate::Blank).unwrap(),
            false,
        )
        .unwrap();
        let id = doc.add_folder(None).unwrap();
        let js = r#"function plugin(ctx) {
            if (!ctx.entities.some(e => e.id === ctx.selected)) throw Error("no selection");
            return {message:ctx.name, edits:[{op:"update",id:ctx.selected,fields:{name:"Changed"}}]};
        }"#;
        for (entry, source) in [
            ("main.js", js.to_owned()),
            ("main.html", format!("<html><script>{js}</script></html>")),
        ] {
            let manifest = json!({"id":"test","name":"Test","version":"1.0.0","api":"1","write_scene":true,"entry":entry,"commands":["Change"],"hooks":["activate"]});
            std::fs::write(tmp.path().join("plugin.json"), manifest.to_string()).unwrap();
            std::fs::write(tmp.path().join(entry), source).unwrap();
            let runtime = Plugin::load(tmp.path()).unwrap().start().unwrap();
            assert!(runtime.call(&mut doc, "activate", false, true).is_err());
            assert!(runtime.call(&mut doc, "Change", true, false).is_err());
            assert_eq!(
                runtime
                    .call(&mut doc, "Change", true, true)
                    .unwrap()
                    .as_deref(),
                Some("Change")
            );
            assert_eq!(
                doc.world().snapshot(id).unwrap().name.as_deref(),
                Some("Changed")
            );
            doc.undo().unwrap();
            assert_eq!(
                doc.world().snapshot(id).unwrap().name.as_deref(),
                Some("New Folder")
            );
        }
    }
}
