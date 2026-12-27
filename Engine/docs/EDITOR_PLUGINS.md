# Editor plugins and the Lua add-on API

Editor plugins add commands to the native editor's **Plugins** menu. They run
in the editor process and can read the open scene. Only enable code you trust.
Plugins start disabled every session. They do not run in exported games.

## Try Selection Tools

1. Open a writable project with no plugins. Choose **Plugins → Create Selection Tools example**.
2. Inspect the files in the directory shown in **Plugins**. Open the Selection Tools submenu, review its access and click **Enable**.
3. Select a cube in the scene hierarchy. Choose **Plugins → Selection Tools (example.selection-tools) → Lift selection**.
4. Check that local Y increased by one. Use **Edit → Undo** and **Redo** to reverse and repeat the change. Save the scene to keep it.

## Install or write a plugin

Create a subdirectory under the configured plugins directory, normally
`plugins/selection-tools/`. Put these two UTF-8 files directly inside it.
No script attachment or separate Lua installation is required.

### plugin.json

```json
{
  "id": "example.selection-tools",
  "name": "Selection Tools",
  "version": "1.0.0",
  "api": "^1.0",
  "write_scene": true
}
```

Use a unique ID of up to 80 ASCII letters, digits, dots, underscores or hyphens.
Give the plugin a nonempty name of up to 80 bytes, a semantic version and a
Cargo-style API version requirement compatible with 1.0.0. All five fields are
required. Set `write_scene` to `false` for inspection tools.

### main.lua

```lua
return {
  activate = function(ctx)
    return "Ready in " .. ctx.project
  end,
  commands = {
    ["Lift selection"] = function(ctx)
      local id = ctx.selected
      if not id then return "Select an entity first" end
      local item = ctx.get(id)
      ctx.update(id, {x = item.x, y = item.y + 1, z = item.z})
      return "Lifted " .. (item.name or id)
    end
  }
}
```

Choose **Plugins → Disable all and rescan** after installing or editing files,
then enable each desired plugin. Rescanning discards plugin state. Use
**Disable** in the plugin submenu to unload one tool. To uninstall, disable it,
move its folder outside the plugins directory and rescan.

## API 1.0.0

Return a table with one or more of the following entries. Lua locals captured by
callbacks last until the plugin unloads. Each callback receives a fresh context.
Return a short string to log it in the console, or return nothing.

| Entry | When it runs |
| --- | --- |
| `commands` | Maps menu labels to functions. Commands are unavailable during Play and gizmo drags. Write commands also require a writable project. |
| `activate(ctx)` | Once on enable. |
| `deactivate(ctx)` | On normal disable, rescan or editor shutdown. Failure unloads the plugin without cleanup. |
| `scene_changed(ctx)` | When the active scene path changes between frames. |
| `selection_changed(ctx)` | When the primary selection changes within the same scene between frames. |

All hooks are read-only. Use dot syntax to call context functions during the
current callback. Reads reflect the scene at the start of the callback.

| Context | Meaning |
| --- | --- |
| `ctx.api`, `ctx.project`, `ctx.scene` | API version, project name and scene path strings. |
| `ctx.selected` | Primary entity ID string or nil. |
| `ctx.entities()` | Array of entity ID strings for use with ipairs. |
| `ctx.get(id)` | Table with optional name and parent ID, folder boolean and local x, y, z coordinates. |
| `ctx.can_edit` | True when the following three functions are available. |
| `ctx.create(kind, fields)` | Stage a unit `"cube"` or a `"folder"` with optional name, existing parent ID and local x, y, z. For example, `ctx.create("cube", {name = "Block", parent = ctx.selected})`. Up to 256 creations per command. |
| `ctx.update(id, patch)` | Stage a name (1–256 bytes, not blank), all three finite local coordinates, or both. |
| `ctx.select(id)` | Stage a selection. Pass nil to clear it. Selection is separate from undo history. |

Only successful commands commit edits. One command produces one undo step
for all its scene changes. A callback error discards pending changes and
disables that plugin. See the console for the plugin ID and error.

## Limits and troubleshooting

- If a tool is missing, check the Plugins menu for manifest errors, duplicate IDs and file locations. Use regular files up to 16 KiB for the manifest and 256 KiB for Lua.
- The editor accepts up to 64 commands per plugin with nonblank labels up to 80 bytes. Keep console messages within 4096 bytes.
- Lua 5.4 provides math, table, string, UTF-8 and a limited base library. File and OS access, module loading, protected calls and debug tools are unavailable.
- Each plugin has a 16 MiB Lua memory limit. The editor checks a 100 ms budget every 5000 Lua instructions. Long native library calls can still block the editor. Keep callbacks small.
