# Editor plugins and the add-on API

Editor plugins add commands to the native editor's **Plugins** menu. They start
disabled every session and do not run in exported games.

## Install from a public Git repository

1. Install Git on your PATH, restart the editor and open a writable project.
2. Open **Plugins**. Paste the public HTTPS clone URL, for example
   `https://github.com/OWNER/REPO.git` with the actual owner and repository.
   Choose **Install from Git**. Git must be able to clone the URL anonymously
   without a redirect. SSH, local paths and credential-bearing URLs are unsupported.
3. Check **Plugins** or the console for the result. Rustic fetches the default
   branch tip in the background and installs its root `plugin.json` and one source
   file in `plugins/git-ID/` under the configured plugin directory. Review those
   files and the URL and commit in `ORIGIN.txt`. The editor skips other repository
   files, submodules and installation scripts.
4. Only enable trusted code. Open the plugin submenu, check the language and scene
   access, then click **Enable**. Reopen that submenu to run a command.

**Trust boundary.** Python, C, C++, C#, Java and PHP plugins compile or run as
local programs with your account's privileges, including file and network access.
Scene permissions restrict the editor API only. Installation does not compile or
execute the plugin. Enabling it can run a compiler or invoke an activation hook.

The installed snapshot works offline. To update, disable the plugin, move its
folder outside the plugins directory, choose **Disable all and rescan**, then
install from the URL again. Existing installations are never overwritten. For a
clone error check Git availability, the exact HTTPS clone URL, anonymous access
and your network. Clones time out after 90 seconds.

## Try Selection Tools

1. Open a writable project with no plugins. Choose **Plugins → Create Selection Tools example**.
2. Inspect the files in the directory shown in **Plugins**. Open the Selection Tools submenu, review its access and click **Enable**.
3. Select a cube in the scene hierarchy. Choose **Plugins → Selection Tools (example.selection-tools) → Lift selection**.
4. Check that local Y increased by one. Use **Edit → Undo** and **Redo** to reverse and repeat the change. Save the scene to keep it.

## Write a Lua plugin

Put these two UTF-8 files at the repository root. For local development,
copy them into a project subdirectory such as `plugins/selection-tools/`.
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

## Lua API 1.0.0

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

## Plugins in other editor languages

Use the same public repository layout with one source file. Specify `entry`
and declare at least one command or hook in the manifest. For example, commit
the following `plugin.json` and `main.js` to the root of a public repository.

```json
{
  "id": "example.rename",
  "name": "Rename Tool",
  "version": "1.0.0",
  "api": "^1.0",
  "write_scene": true,
  "entry": "main.js",
  "commands": ["Rename selection"],
  "hooks": ["activate"]
}
```

```javascript
function plugin(ctx) {
  if (ctx.event === "hook") return {message: "Ready in " + ctx.project};
  if (!ctx.selected) return {message: "Select an entity first"};
  return {edits: [{op: "update", id: ctx.selected, fields: {name: "Hero"}}]};
}
```

After installation, enable Rename Tool, select an entity and run **Rename
selection**. Its name changes to Hero. Use **Edit → Undo** to restore the name.

| Entry | Runtime and callback |
| --- | --- |
| `main.lua` | Bundled Lua 5.4. Use the Lua table API above and omit manifest commands and hooks. |
| `main.luau` | Bundled Rustic Luau host. Return a function, for example `return function(ctx) return {message = ctx.name} end`. |
| `main.js` | Bundled QuickJS calls the synchronous global function `plugin(ctx)`. |
| `main.html` | Put the JavaScript callback inside an inline script tag. HTML and CSS are not displayed. No DOM or external scripts. |
| `main.py` | Python 3 program using standard input and output. |
| `main.php` | PHP CLI program using standard input and output. |
| `main.c`, `main.cpp` | C17 or C++20 program with a main function. Install Clang, GCC or MSVC. |
| `main.cs` | .NET SDK 10 or newer. Use top-level statements or a Main method. |
| `main.java` | JDK 11 or newer with java and javac. Define `public class RusticBehavior` with a main method. |

For process languages read one JSON object from standard input, write one JSON
reply to standard output and exit successfully. Send diagnostics to standard
error. For example, change `entry` to `main.py` and use this file.

```python
import json, sys
ctx = json.load(sys.stdin)
reply = {"message": ctx["name"]}
if ctx["can_edit"] and ctx["selected"]:
    reply["edits"] = [{"op": "update", "id": ctx["selected"],
                       "fields": {"name": "Hero"}}]
print(json.dumps(reply))
```

### Request and reply

Each non-Lua-5.4 callback starts fresh. The request contains `event` (command or
hook), `name` (the exact command label or hook name), `api`, `project`, `scene`,
`selected` (ID or null), `can_edit` and `entities`. Each entity has `id`, `folder`,
local `x`, `y`, `z`, and optional `name` and `parent`. Hook names are `activate`,
`deactivate`, `scene_changed` and `selection_changed`.

Reply with an object containing an optional `message` string and optional
`edits` array. Only return edits when `can_edit` is true. The editor validates
the whole command before applying it. Examples of individual edits follow.
Replace ID with a string from the request.

```json
[
  {"op": "update", "id": "ID", "fields": {"x": 1, "y": 2, "z": 3}},
  {"op": "create", "kind": "cube", "fields": {"name": "Block", "parent": "ID"}},
  {"op": "select", "id": null}
]
```

Creation also accepts `folder`. Selection accepts an existing entity ID or null
to clear selection. Process callbacks have a three-second execution limit.
The request limit is 8 MiB and the reply limit is 1 MiB. If enabling fails,
check the console for missing language tools or compilation errors.

## Limits and troubleshooting

- If a tool is missing, check the Plugins menu for manifest errors, duplicate IDs and file locations. Use regular files up to 16 KiB for the manifest and 256 KiB for source.
- The editor accepts up to 64 commands per plugin with nonblank labels up to 80 bytes. Keep console messages within 4096 bytes.
- Lua 5.4 provides math, table, string, UTF-8 and a limited base library. File and OS access, module loading, protected calls and debug tools are unavailable.
- Each Lua 5.4 plugin has a 16 MiB Lua memory limit. The editor checks a 100 ms budget every 5000 Lua instructions. Long native library calls can still block the editor. Keep callbacks small.
