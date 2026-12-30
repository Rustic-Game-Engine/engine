use serde_json::{Value, json};

pub fn tools() -> Vec<Value> {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let mut tools = texture_tools();
    tools.extend(scene_tools().map(|(name, description, schema)| {
        json!({"name":name,"description":description,"inputSchema":schema})
    }));
    for (name, description, schema) in [
        (
            "editor_status",
            "Read active scene, unsaved status, scene explorer objects (IDs, parent and folder flags), full properties, script scopes and play state from the open editor.",
            empty.clone(),
        ),
        (
            "object_update",
            "Atomically update scene object properties through editor undo. Use editor_status for IDs and values. Rotation is quaternion xyzw; vectors are xyz. Components use the returned JSON structure.",
            json!({"type": "object", "required": ["entity_id", "properties"], "properties": {"entity_id": {"type": "string"}, "properties": {"type": "object", "additionalProperties": false, "properties": {"name": {"type": "string"}, "parent": {"type": ["string", "null"]}, "part_attributes": {"type": "object"}, "camera": {"type": ["object", "null"]}, "light": {"type": ["object", "null"]}, "mechanical":{"type":"object","description":"Patch mechanical settings including enabled and target UUID."},"highlight": {"type": "object"}, "effect": {"type": ["object", "null"], "description":"Serialized EffectComponent: common plus kind with exactly one named variant, e.g. {kind:{Particle:{rate:30}}}; null removes. Read existing structure from editor_status."}, "effect_group": {"type":["object","null"],"description":"Validated composite group settings, sound cues, parameters and bindings. Inspect editor_status first."}, "material_asset":{"type":["string","null"],"description":"Existing project .material source asset UUID; null clears assignment."}, "scripts": {"type": "array", "items": {"type": "object"}}, "translation": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}, "rotation": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4}, "scale": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3}}}}}),
        ),
        (
            "object_create",
            "Create an authored folder, empty object, camera or light, optionally inside parent (null means scene root). A Highlight requires a mesh or primitive parent. Use folders and nested subfolders to organize growing scenes by purpose/area; parent is the immediate live UUID, not a path. Folders do not create separate scenes or transform children. For finished meshes use model_create; primitives are for deliberate blockouts/colliders.",
            json!({"type":"object","required":["name"],"properties":{"name":{"type":"string"},"kind":{"type":"string","enum":["empty","folder","camera","light","highlight","blockout","mechanical"]},"mechanical_kind":{"type":"string","description":"Required for mechanical objects. Parent to a primitive or attachment.","enum":engine_world::MechanicalKind::GROUPS.iter().flat_map(|(_,kinds)|kinds.iter()).collect::<Vec<_>>()},"parent":{"type":["string","null"],"description":"Existing destination object/folder UUID, or null for scene root; defaults to root."},"effect":{"type":["object","null"],"description":"Optional typed EffectComponent: {kind:{Particle:{rate:30}}}; missing fields use validated defaults."},"effect_group":{"type":["object","null"]},"material_asset":{"type":["string","null"],"description":"Existing project .material source asset UUID."}}}),
        ),
        (
            "object_duplicate",
            "Duplicate an object or folder and all descendants as one undoable edit, with fresh IDs. Defaults to the original parent; parent:null places the copy at scene root. Optional name renames the copy root. Local transforms, folder flags, assets and script attachments are retained.",
            json!({"type":"object","required":["entity_id"],"properties":{"entity_id":{"type":"string"},"parent":{"type":["string","null"]},"name":{"type":"string"}},"additionalProperties":false}),
        ),
        (
            "object_delete",
            "Delete an object or folder and every descendant from the active scene as one undoable edit. Inspect editor_status first to understand the subtree. Asset and source files remain available. Save with scene_save; editor_undo restores the subtree.",
            json!({"type":"object","required":["entity_id"],"properties":{"entity_id":{"type":"string"}},"additionalProperties":false}),
        ),
        (
            "script_attach",
            "Attach or detach a registered source script at global, scene or object scope. PHP, HTML/CSS, and scripts in ui/ require scene scope. Global persists across scenes; scene follows scene lifetime; object is a component on entity_id. Set enabled/order for startup references or properties for an object attachment.",
            json!({"type":"object","required":["path","scope"],"properties":{"path":{"type":"string"},"scope":{"type":"string","enum":["global","scene","object"]},"entity_id":{"type":"string"},"enabled":{"type":"boolean"},"execution_order":{"type":"integer"},"properties":{"type":"object"},"detach":{"type":"boolean"}}}),
        ),
        (
            "model_create",
            "Import a Blender-exported model via path, or run an agent-only Lua mesh script via source and save its OBJ at path. Creates a real mesh object in the authored scene. Preview first with model_preview. Never attach mesh recipes to gameplay.",
            json!({"type":"object","required":["path","name"],"properties":{"path":{"type":"string"},"name":{"type":"string"},"source":{"type":"string"}}}),
        ),
        (
            "model_preview",
            "Return a PNG of a model BEFORE placing it. Supply project asset path or bounded Lua mesh source. Orbit about the bounds center using yaw_degrees, pitch_degrees and distance (zoom); optional center overrides the target. Does not change the scene.",
            json!({"type":"object","properties":{"path":{"type":"string"},"source":{"type":"string"},"yaw_degrees":{"type":"number"},"pitch_degrees":{"type":"number"},"distance":{"type":"number","exclusiveMinimum":0},"center":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3}}}),
        ),
        (
            "playtest_control",
            "Start, pause, resume, step or stop the real editor playtest. Start saves the authored scene. Runtime changes are never silently applied to authoring.",
            json!({"type":"object","required":["action"],"properties":{"action":{"type":"string","enum":["start","pause","resume","step","stop"]}}}),
        ),
        (
            "playtest_keys",
            "Hold keyboard keys or controller buttons through the plugin for duration_ms (1..5000, default 100). Use keys such as KeyW, Space, ArrowLeft, GamepadSouth. Empty keys releases all. Input targets only the playtest, releases automatically, and never types into desktop applications.",
            json!({"type":"object","required":["keys"],"properties":{"keys":{"type":"array","items":{"type":"string"},"maxItems":32},"duration_ms":{"type":"integer","minimum":1,"maximum":5000}}}),
        ),
        (
            "viewport_capture",
            "Return the latest actual editor/playtest PNG plus frame sequence and scene metadata. Retry if rendering is pending; does not generate a mock image.",
            empty.clone(),
        ),
        (
            "editor_undo",
            "Undo the most recent authored scene edit.",
            empty.clone(),
        ),
        (
            "editor_redo",
            "Redo the most recently undone scene edit.",
            empty,
        ),
    ] {
        tools.push(json!({"name":name,"description":description,"inputSchema":schema}));
    }
    tools
}

pub fn contains(name: &str) -> bool {
    tools().iter().any(|tool| tool["name"] == name)
}

fn scene_tools() -> [(&'static str, &'static str, Value); 6] {
    let empty = json!({"type":"object","properties":{},"additionalProperties":false});
    let scene = json!({"type":"object","required":["path"],"properties":{"path":{"type":"string","description":"Relative to the configured scenes folder, e.g. levels/forest.scene"}},"additionalProperties":false});
    [
        (
            "scene_list",
            "List all project scenes and the active, start, and optional loading roles, including nested scene folders.",
            empty.clone(),
        ),
        (
            "scene_create",
            "Create an empty persisted scene for an independent screen/map or lifetime boundary; read authoring_guide for menu/loading/map decisions. Inspect scene_list first. Does not switch or overwrite. Path is relative to the scenes folder, e.g. maps/map1.scene.",
            json!({"type":"object","required":["path","name"],"properties":{"path":{"type":"string"},"name":{"type":"string"}}}),
        ),
        (
            "scene_switch",
            "Save pending edits and switch the editor to an existing scene. Stop playtesting first.",
            scene.clone(),
        ),
        (
            "scene_set_start",
            "Set the project start scene without switching the editor; it follows the loading screen if one is assigned.",
            scene,
        ),
        (
            "scene_set_loading",
            "Assign a different saved scene as the optional loading screen, or clear the role by supplying path:null.",
            json!({"type":"object","required":["path"],"properties":{"path":{"type":["string","null"]}},"additionalProperties":false}),
        ),
        (
            "scene_save",
            "Save the complete authored scene before playtesting.",
            empty,
        ),
    ]
}

fn texture_tools() -> Vec<Value> {
    let slots = [
        "BaseColor",
        "Normal",
        "Roughness",
        "Metallic",
        "AmbientOcclusion",
        "Height",
        "Emissive",
        "Clearcoat",
        "ClearcoatRoughness",
        "ClearcoatNormal",
        "Transmission",
        "Thickness",
        "SheenColor",
        "SheenRoughness",
        "Specular",
        "SpecularColor",
        "Anisotropy",
    ];
    let maps: serde_json::Map<String, Value> = slots
        .into_iter()
        .map(|slot| (slot.into(), json!({"type":["string","null"]})))
        .collect();
    let pair = json!({"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2});
    let mut edit = json!({"type":"object","required":["entity_id"],"additionalProperties":false,"properties":{
        "entity_id":{"type":"string"},
        "maps":{"type":"object","properties":maps,"additionalProperties":false,"description":"Partial slot update. Project-relative PNG/JPEG/TGA/HDR paths; null clears a slot. Unspecified slots remain."},
        "clear_maps":{"type":"boolean","description":"Clear existing slots before applying maps; retains the texture component and controls."},
        "uv_scale":pair,"uv_offset":pair,
        "displacement_only":{"type":"boolean"},"height_scale":{"type":"number","minimum":-100,"maximum":100},
        "emissive_strength":{"type":"number","minimum":0,"maximum":10000}
    }});
    let mut child = edit.clone();
    edit["properties"]["preset"] = json!({"type":"string","enum":engine_world::TexturePreset::ALL,"description":"Mesh or primitive only. Send just entity_id and preset. Plastic is the default."});
    child["properties"]["name"] =
        json!({"type":"string","description":"Optional child name; defaults to Material."});
    let color =
        json!({"type":"array","items":{"type":"number","minimum":0},"minItems":3,"maxItems":3});
    let vector = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let positive = json!({"type":"number","minimum":0});
    let time = json!({"type":"object","additionalProperties":false,"properties":{
        "enabled":{"type":"boolean"},"start_hour":{"type":"number","minimum":0,"maximum":24},
        "cycle_seconds":{"type":"number","minimum":1,"maximum":86400},
        "sky_turns_per_day":{"type":"integer","minimum":-8,"maximum":8},
        "night_image":{"type":"string"},"sunrise_image":{"type":"string"},"sunset_image":{"type":"string"}
    }});
    vec![
        json!({"name":"environment_update","description":"Patch scene sky, lighting, haze and volumetric clouds through editor undo. Read editor_status.environment first. Use time for the day/night cycle and sky_image for noon. Enable clouds with clouds_enabled. Clear sky_image to use the configured solid color or daylight sky. Panorama changes validate and import a project-relative 2:1 image. Save with scene_save.","inputSchema":{"type":"object","required":["settings"],"additionalProperties":false,"properties":{"settings":{"type":"object","additionalProperties":false,"properties":{
            "enabled":{"type":"boolean"},"sky_image":{"type":"string"},"sky_color":color,"rotation_degrees":{"type":"number"},"exposure":{"type":"number","minimum":-20,"maximum":20},
            "ambient_color":color,"ambient_intensity":positive,"sun_color":color,"sun_intensity":positive,"sun_direction":vector,"haze_color":color,"haze_density":positive,"haze_start":positive,"hdri_intensity":{"type":"number","minimum":0,"maximum":20},"scattering":{"type":"number","minimum":0,"maximum":1},
            "sky_hidden":{"type":"boolean"},"sky_procedural":{"type":"boolean"},"clouds_enabled":{"type":"boolean"},
            "cloud_coverage":{"type":"number","minimum":0,"maximum":1},"cloud_density":{"type":"number","minimum":0,"maximum":4},
            "cloud_altitude":{"type":"number","minimum":-100_000,"maximum":100_000},
            "cloud_thickness":{"type":"number","minimum":1,"maximum":20_000},"cloud_scale":{"type":"number","minimum":1,"maximum":20_000},
            "time":time
        }}}}}),
        json!({"name":"texture_inspect","description":"Inspect direct texture maps, effective maps and image texture settings, and immediate Material and Texture children for an object in the live editor.","inputSchema":{"type":"object","required":["entity_id"],"properties":{"entity_id":{"type":"string"}},"additionalProperties":false}}),
        json!({"name":"texture_update","description":"Atomically edit optional HDR/PBR slots and UV/intensity controls on an existing Material child through editor undo. On meshes and primitives, set preset alone or use texture_create_child for maps. Paths must be existing project-relative images. Validates all images before attaching; use null to clear slots. Save with scene_save.","inputSchema":edit}),
        json!({"name":"texture_create_child","description":"Create a Material child of the mesh/primitive identified by entity_id, optionally with maps and controls, as one undoable scene edit. Child maps apply only to the immediate parent. Save with scene_save.","inputSchema":child}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn texture_schema_tracks_renderer_slots_and_exposes_partial_updates() {
        let tools = tools();
        let update = tools
            .iter()
            .find(|t| t["name"] == "texture_update")
            .unwrap();
        let properties = &update["inputSchema"]["properties"];
        assert_eq!(properties["preset"]["enum"].as_array().unwrap().len(), 20);
        let maps = properties["maps"]["properties"].as_object().unwrap();
        assert_eq!(maps.len(), engine_world::TextureMap::ALL.len());
        for map in engine_world::TextureMap::ALL {
            let name = serde_json::to_value(map).unwrap();
            assert_eq!(
                maps[name.as_str().unwrap()]["type"],
                json!(["string", "null"])
            );
        }
        assert_eq!(update["inputSchema"]["additionalProperties"], false);
        for name in [
            "texture_inspect",
            "texture_create_child",
            "environment_update",
        ] {
            assert!(contains(name));
        }
    }
}
