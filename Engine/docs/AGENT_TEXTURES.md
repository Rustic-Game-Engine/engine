# Author HDR/PBR textures with an AI agent

The Rustic agent plugin can inspect and edit all 17 optional surface map slots, create Material children and configure a sky and volumetric clouds in the open editor. These are scene-authoring tools with validation, undo/redo and save support. For reflection, pass a number from 0 to 1 as `properties.part_attributes.reflection` to `object_update`. For runtime mesh changes see the editable mesh API in the surface guide.

Use the editor's **+ Add → Texture** for a single image with tint, transparency and independent UV controls. The editor accepts direct image URLs for both Texture images and Material maps. The agent editing tools take local project paths for Material maps. `texture_inspect` can also read a Texture child's `image_texture` settings. [Surface textures and PBR maps](SURFACE_TEXTURES.md)

## Choose a built-in texture

For a built-in texture, call `texture_update` with just `{"entity_id":"<mesh-or-primitive-id>","preset":"Brick"}`. Use the exact preset name from the tool schema. Check `resolved_textures.preset` with `texture_inspect`, then call `scene_save`. Use `Plastic` to restore the default. All 20 presets generate a pattern tinted by the parent object color and a matching roughness map. Change the parent color to recolor the pattern. Generated maps have no file paths in `maps`. Base Color maps and opaque Texture images can hide the pattern. Check for a Roughness map, packed ORM or scalar roughness override if the preset finish is missing.

## Setup

1. Install the updated engine, open the project in its writable editor, and reload the Rustic MCP connection in Codex or Claude. Opening the editor installs the `rustic-textures` skill alongside `rustic-workspace`; existing customized stored skills are preserved.
2. Invoke `rustic-textures` in Codex or `/rustic-textures` in Claude, or call `texture_guide` with `{}` to read the current built-in guidance. The guide tool works even when older installed skills were customized.
3. Call `workspace_info` for the selected project, read its agent instructions, then call `editor_status`. Use actual returned object IDs. Stop Play and resolve any pending runtime-change review before editing.
4. Put final PNG, JPEG, TGA or Radiance HDR files inside the project. Paths passed to texture tools must be project-relative and use `/`; absolute paths, traversal and symlinks are rejected. Images outside `assets` are copied into `assets/textures`. Keep asset generators and intermediate files outside the game directory.

The tools execute on the editor thread. Read-only projects reject edits; texture inspection remains available. `texture_guide` needs no live editor, but scene tools require the selected project's writable editor to be open. Use authorized host asset tools to create or obtain images, then copy the final assets into the project before assignment.

## Tools

| Tool | Arguments | Result |
| --- | --- | --- |
| `texture_guide` | `{}` | Current PBR/HDR workflow, exact slot names, conventions, examples and limitations. |
| `texture_inspect` | `{"entity_id":"<object-id>"}` | Direct `textures`, effective `resolved_textures`, and immediate `texture_children` in override order. |
| `texture_update` | `entity_id`, optional `maps`, `clear_maps`, `uv_scale`, `uv_offset`, `height_scale`, `emissive_strength` | One undoable material edit on an existing Material child. For a mesh or primitive, send only `entity_id` and `preset`. |
| `texture_create_child` | Parent object's `entity_id`, optional `name`, and the same map/control arguments | Creates the child and initial material in one undoable edit; returns the child's `entity_id`. |
| `environment_update` | `{"settings":{...}}` | Patches sky/atmosphere fields in one undoable edit. Read existing fields in `editor_status.environment`. |

`editor_status.objects` includes direct and resolved texture data. `scene_summary` reports saved texture components; it does not include unsaved changes.

## Assign surface maps

Call `texture_create_child` with the mesh or primitive's ID, then use the returned Material child's ID for `texture_update`:

```json
{
  "entity_id": "<material-child-id>",
  "maps": {
    "BaseColor": "assets/stone_albedo.png",
    "Normal": "assets/stone_normal.png",
    "Roughness": "assets/stone_roughness.png"
  },
  "uv_scale": [2, 2],
  "uv_offset": [0, 0]
}
```

`maps` patches only supplied slots; unmentioned slots and controls remain unchanged. `null` clears one slot. `clear_maps:true` clears all previous slots before applying any supplied maps and retains the texture component and controls. For example:

```json
{"entity_id":"<material-child-id>","maps":{"Normal":null},"emissive_strength":2}
```

Use the exact case-sensitive keys `BaseColor`, `Normal`, `Roughness`, `Metallic`, `AmbientOcclusion`, `Height`, `Emissive`, `Clearcoat`, `ClearcoatRoughness`, `ClearcoatNormal`, `Transmission`, `Thickness`, `SheenColor`, `SheenRoughness`, `Specular`, `SpecularColor`, and `Anisotropy`. Every slot is optional. Tools use explicit slot keys rather than filename inference; packed ORM images are not automatically split. See [Surface textures and PBR maps](SURFACE_TEXTURES.md) for channels, color spaces and rendering limits.

Images are decoded before assignment. Unknown slots, invalid controls, missing/corrupt images and invalid targets fail without partially changing the scene. A failed multi-image import can leave an unused copied asset; do not remove existing user assets to clean it up.

## Attach a Material child

Call `texture_create_child` with the parent mesh/primitive's ID:

```json
{
  "entity_id": "<mesh-id>",
  "name": "Stone surface",
  "maps": {
    "BaseColor": "assets/stone_albedo.png",
    "Emissive": "assets/glow.hdr"
  },
  "emissive_strength": 2
}
```

The returned child ID is the target for later `texture_update` calls. To move its effect, call `object_update` with the child's `entity_id` and `{"parent":"<other-mesh-id>"}` in `properties`.

A Material child applies only to its immediate parent. Its supplied maps combine with the other Material children; empty slots leave other supplied maps intact. Older scenes can still resolve legacy direct maps, but author new maps on Material children. With several children, stable entity-ID order resolves duplicate slots, and the last nonempty child's controls apply to the combined material. Prefer one Material child per object for predictable editing. `texture_inspect` shows the resulting maps and children.

## Set an HDR sky

A surface map follows object UVs. A 2:1 equirectangular panorama belongs in the scene environment. Call `environment_update`:

```json
{
  "settings": {
    "enabled": true,
    "sky_image": "assets/studio.hdr",
    "exposure": 1,
    "ambient_intensity": 0.2
  }
}
```

Other fields include `sky_color`, `rotation_degrees`, `ambient_color`, `sun_color`, `sun_intensity`, `sun_direction`, `haze_color`, `haze_density` and `haze_start`. Unspecified fields stay unchanged. Set `sky_image` to `""` to show the configured solid color or daylight sky. Set `sky_procedural` to `true` to use daylight with custom lighting, or set `sky_hidden` to `true` to hide the background and clouds. Environment validation rejects invalid directions, energy, exposure, colors and paths.

To enable clouds, call `environment_update` with `{"settings":{"clouds_enabled":true,"cloud_coverage":0.65,"cloud_density":1.2}}`. Adjust `cloud_altitude`, `cloud_thickness` and `cloud_scale` in world units. Look above the horizon in a fresh 3D viewport capture, then call `scene_save`.

HDR preserves linear image values above one; it does not make one image into a complete PBR material. The sky currently does not supply image-based reflections on materials. Transmission/thickness approximate thin-surface lighting rather than refracted scene rendering; emissive maps do not light other objects. Height displaces existing vertices without tessellation or collider/picking changes.


For a day/night cycle, use the existing `sky_image` for noon and pass the cycle settings under `time`:

```json
{
  "settings": {
    "enabled": true,
    "time": {
      "enabled": true,
      "start_hour": 18,
      "cycle_seconds": 24,
      "night_image": "assets/sky/night.hdr",
      "sunrise_image": "assets/sky/sunrise.hdr",
      "sunset_image": "assets/sky/sunset.hdr"
    }
  }
}
```

Every path must exist in the project and use a 2:1 panorama. Omitted time fields retain their values. Use `sky_turns_per_day` to set the rotation speed and direction. Capture the viewport at the selected start hour, then start Play and compare frames as the sky moves from sunset to night.

## Inspect, save and verify

Texture and environment edits return `saved:false`. Request a fresh `viewport_capture`, inspect `editor_status` logs, and call `scene_save` to persist them. Set the object color on the parent. Add a Texture child for a colored overlay. Start a real playtest with `playtest_control`, capture frames and inspect logs, then stop before further edits. Use `editor_undo` and `editor_redo` to reverse edits or child creation/movement.

If a tool fails, check the project-relative filename, extension, decode diagnostic, target ID and edit state. Imported models need authored UVs; the agent-only Lua mesh recipe exports positions/triangles and cannot provide useful UV mapping. Source images are limited to 8192 pixels per axis and bounded decode memory; GPU maps are resized to at most 1024 pixels per axis. Maps share one UV transform and use bilinear repeat sampling without mipmaps or streaming. To reload an overwritten image, clear its slot, wait for a fresh viewport frame, then reassign it.

Stored skill files can be read or edited through `read_agent_file`/`write_agent_file`, scope `user`, using `.agents/skills/rustic-textures/SKILL.md` for Codex or `.claude/skills/rustic-textures/SKILL.md` for Claude. Reopening the editor preserves these edits; `texture_guide` always returns the bundled guidance.

## Terrain, lighting and displacement

Use `environment_update` with `{"settings":{"enabled":true,"sky_image":"assets/studio.hdr","hdri_intensity":1,"scattering":0.02}}`. HDRI intensity accepts 0–20 and volumetric scattering accepts 0–1. Use **Terrain** beside Scale and the 3D viewport in the editor to paint height, water and sources. For an undoable region edit call `environment_update` with `{"settings":{"terrain_edit":{"x":0,"z":0,"radius":3,"height":-1,"material":"Sand","depth":1,"source":0.1}}}`. Inspect `environment.terrain_sample` in the result. Use a negative source for a drain. For volume geometry, supply Y and an action, for example `{"settings":{"terrain_edit":{"x":0,"y":5,"z":0,"action":"add","radius":3,"material":"Rock"}}}`. Use `subtract` for excavation. Query XYZ alone to read solid occupancy. Water uses the separate ground grid. Under Terrain → Settings → Water waves, adjust Gerstner steepness, subdivisions, splash particles and ray-traced reflections. Use Play to verify motion and impacts. For `object_update`, set `properties.part_attributes` with `{"weight":0.45,"buoyancy":1,"cog":[0,0,0],"com":[0,0,0]}` for a floating unit cube. Imported meshes need `mesh_proxy:true` in terrain scenes.

For `texture_create_child`, use `{"entity_id":"<mesh-id>","name":"Displacement Map","displacement_only":true,"maps":{"Height":"assets/height.png"},"height_scale":0.1}`. Only Height is accepted. The parent supplies UVs. Use a dense mesh and verify in Play.
