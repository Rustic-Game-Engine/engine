# Load, unload and switch scenes

Use `game.scene` to manage scenes from Lua 5.4, Luau, JavaScript, Python, C++,
C#, Java, PHP and HTML with inline JavaScript. C uses `Game.scene`.

## Startup loading screen

New projects created from a scene template include `main.scene` and `loading.scene`. The Blank
template leaves scene creation to you. Creating an individual scene adds only that scene.

1. In the editor, open the project settings gear and choose **Change scene**. Right-click the scene
   that should open after loading and choose **Set as start scene**. Right-click a different scene
   and choose **Set as loading screen**.
2. Open the loading scene. Give it a camera and any objects you want players to see. Create or
   attach a **Scene Startup Script** through the Programming menu. The template already attaches
   `scripts/loading_screen.lua`, which calls `Game.loading.finish(0.25)`.
3. Save the scenes and press **Play**. The loading scene appears first. When its script calls
   `finish` and any requested delay expires, the engine unloads the loading scene, loads the start
   scene and runs global and start-scene startup scripts.
4. To skip the loading screen, choose **Clear loading screen** from its scene menu or delete its
   file from the Project Explorer. The start scene opens directly on the next launch.

The startup sequence also runs in packaged games. A configured start scene takes priority over
the scene open in the editor. Local Play and New Window use the open scene when neither startup
role is configured. Runtime change review targets the start scene, so open it in the editor before
testing changes you intend to apply there.

### Loading script calls

| Call | Result |
| --- | --- |
| `Game.loading.timeLeft()` | Seconds until a scheduled handoff. Returns nil, null or None until `finish` is called and outside startup loading. C returns a nullable `RusticValue`. |
| `Game.loading.loadScene(path)` | Loads another saved scene into memory and returns its document name. It stays inactive until you switch to it after startup. |
| `Game.loading.loadScript(path)` | Reads and caches the source of a registered script and returns true. The script runs when a scene or object attaches and activates it. |
| `Game.loading.loadAsset(path)` | Imports and caches a supported model, audio clip, texture or font and returns true. Pass a path under `assets/`. Gameplay asset imports reuse the cache. |
| `Game.loading.finish(delay)` | Schedules the change to the start scene and returns true. Later calls return false while a change is pending or when there is no active startup loading scene. The delay is optional and defaults to zero. In C, pass `0.0` for an immediate handoff. |

Preload calls take project-relative paths such as `scene/level.scene`, `scripts/player.lua`, and
`assets/music/theme.wav`. They run synchronously, so a large import can pause rendering. The
countdown measures the optional delay in game frame time and provides no estimate for file I/O,
imports, or renderer initialization. The start scene is reserved for the handoff.

For example, save a second scene at `scene/level.scene` and use this Lua or Luau source on the
loading scene:

```lua
return {
    Start = function()
        Game.loading.loadScene("scene/level.scene")
        Game.loading.finish(0.5)
    end,
}
```

If the game stays on the loading scene, check the Console for a disabled or missing script, a bad
resource path, or a failed start-scene load. Check that the script reaches `finish` and that the
start scene has a camera. A failing preload raises a script error, so handle expected failures
before calling `finish`.

## Switch scenes during gameplay

1. Save two scenes with unique document names, such as **Menu** and **Level**.
   Save Level as `scene/level.scene` (legacy `scenes/*.rscene` also works).
   Scene names and scene IDs must both be unique among loaded scenes.
2. Set Menu as the start scene. Create a **Global Startup Script** through the Programming menu
   and select a language. Paste the matching example into its Start/on_start
   callback, keeping the generated imports and callback registration.
   Object component and scene startup scripts can call these APIs too; they
   belong to their scene and end when that scene is unloaded. Global scripts
   remain alive and can load a scene even when none is active.
3. Save all target scenes before pressing **Play**. Play snapshots include scene
   files from the configured scenes folder and the standard `scene/` and `scenes/` folders. A
   saved file gains a live world only when the engine loads it. Restart Play to pick up disk edits.
   The scene open in the editor is staged with its current editor state.
4. Run the example. Level becomes the active scene on the next scene transition
   boundary. Menu is unloaded, its scene/object scripts are destroyed, and its
   world, physics, decoded audio, capture state and script runtimes are released.
   Level must contain a camera to produce a camera view.

```lua
return {
    Start = function()
        local level = game.scene.load('scene/level.scene')
        assert(game.scene.isLoaded(level))
        game.scene.switchTo(level)
        game.scene.unload('Menu')
        assert(not game.scene.isLoaded('Menu'))
    end,
}
```

```javascript
// JavaScript, or inside a <script> in a ui/ HTML asset.
globalThis.behavior = {
  Start() {
    const level = game.scene.load('scene/level.scene');
    game.scene.switchTo(level);
    game.scene.unload('Menu');
  }
};
```

Use the same Lua example for Luau. Other language callback bodies:

```python
# from rustic import game, run
# Register with run(globals()) after defining callbacks.
def on_start():
    level = game.scene.load('scene/level.scene')
    game.scene.switchTo(level)
    game.scene.unload('Menu')
```

```cpp
// #include "rustic.hpp"; register start with RusticBehavior.on_start.
void start() {
    auto level = game.scene.load("scene/level.scene");
    game.scene.switchTo(level);
    game.scene.unload("Menu");
}
```

```csharp
// using static Rustic; inside the generated on_start callback:
var level = game.scene.load("scene/level.scene");
game.scene.switchTo(level);
game.scene.unload("Menu");
```

```c
// #include "rustic.h"; register start with RusticBehavior.on_start.
void start(void) {
    const char *level = Game.scene.load("scene/level.scene");
    Game.scene.switchTo(level);
    Game.scene.unload("Menu");
}
```

```java
// Inside a Rustic subclass's on_start callback:
String level = game.scene.load("scene/level.scene");
game.scene.switchTo(level);
game.scene.unload("Menu");
```

```php
// require rustic.php and register on_start with rustic_run.
function on_start(): void {
    global $game;
    $level = $game->scene->load("scene/level.scene");
    $game->scene->switchTo($level);
    $game->scene->unload("Menu");
}
```

See the [language guides](/docs/guides/api-languages) for complete SDK setup.
`Game.scene` also exposes these methods in each language. CSS alone has no
callbacks; HTML runs the JavaScript API. Attach PHP, HTML/CSS, and scripts under
`ui/` to the scene whose lifecycle they should follow.

## Automatic loading when switching

`switchTo` also accepts a saved scene that is not in memory. Use its document
name, or pass its relative file path directly:

```lua
game.scene.switchTo('Level') -- finds the saved document in scene/ or scenes/
assert(game.scene.isLoaded('Level'))
game.scene.switchTo('Menu') -- automatically unloads Level
assert(not game.scene.isLoaded('Level'))
```

The same calls work with native member syntax in the other languages. C uses
`Game.scene.switchTo("scene/level.scene")`. A document name can differ from its
filename; name lookup searches nested scene directories on demand. If multiple
valid saved scenes have the same document name, pass a path to choose one.

A scene loaded automatically by switching is temporary: switching away unloads
it and releases its state after the callback batch. Switching to it again reads
the saved file and starts fresh. Switching to the same scene keeps its state.
Scenes loaded explicitly with `load`, and the initial Play scene, stay loaded
when you switch away. Call `unload` to release those scenes yourself.

A scene displayed in a secondary native window runs alongside the selected main scene.
See [native game windows](game-windows.md) for opening, configuring and closing those windows.

## Calls and results

| Call | Result |
| --- | --- |
| `game.scene.load(path)` | Read a saved relative scene file, build its world, and return its document name. Does not activate it or run its startup callbacks. |
| `game.scene.switchTo(scene)` | Select a document name or relative scene file path. If needed, load it automatically. Automatically loaded scenes unload on switching away; scene/object startup callbacks run on first activation. |
| `game.scene.unload(scene)` | Remove that document name from the loaded set; discard its unsaved runtime state and release its world and scene-owned runtime resources. |
| `game.scene.isLoaded(scene)` | Return whether the document name is loaded. |
| `game.scene.getLoaded()` | Return loaded document names in deterministic name order. |
| `game.scene.getActive()` | Return the selected document name, or nil/null/None when no scene is selected. |

`load` returns a string in every language. Lua/Luau/JS/Python/C#/Java/PHP return
native lists from `getLoaded`; C returns `RusticList` (`count`, `items`), and
C++ returns a `RusticValue` array. C++ `getActive` returns a nullable `RusticValue`;
check `is_null()` before `string()`. C query strings and lists last until the end
of the callback; copy strings if keeping them across callbacks.

## Lifetime and transitions

Loading allocates only that scene's live world. Switching preserves explicitly
loaded worlds, edits and script state. Explicitly loaded scenes pause while undisplayed; switching back resumes them without rerunning Start. Unloading releases a scene
instead of caching it. Reloading reads the saved file and starts fresh.

Calls update the loaded set and selected name synchronously, so loading and then
switching in one callback works. Scene runtime activation, teardown callbacks and
final memory release happen at the runtime boundary after the current callback
batch. Code already running can finish; return after requesting a transition if
it should do no more work on the old scene. A scene selected from a newly started
scene's Start callback is activated at the following boundary.

Unloading the active scene clears selection without choosing a fallback.
Global scripts continue, but the view is empty until a loaded scene is selected.
Scene/object OnDestroy and OnStop run on unload. Global scripts end only when
Play ends or they are disabled. The engine owns shared renderer/asset caches;
those are separate from the scene world and its scene-owned runtime state.

Object-path lookup and rendering use the active scene. Apply Runtime Changes
still compares the originally opened scene if it remains loaded; it does not save
other scenes. Explicitly save authored changes before Play; runtime unload
never writes to scene files.

## Errors and diagnosis

Switching to an unloaded scene tries to load it first. If the destination cannot
be found, is ambiguous, or fails file/world validation, the current scene stays
selected and loaded, including when it was automatically loaded. Loading a duplicate name or scene ID, or unloading an unknown name,
also raises an error. Catch expected errors with `pcall`/try/catch as appropriate.

`load` takes a relative project file path. `switchTo` accepts a document name or
a relative file path; unload/query calls take the **document name returned by load**.
Use forward slashes in script file paths on Windows as well. Paths cannot escape
the Play snapshot.
Missing files, invalid RON, invalid world data, incompatible schema versions and
checksum mismatches raise errors without adding a loaded scene. The loader does
not silently use a backup. Open and save externally edited scene files in the
editor to refresh their checksums, then start Play again.

If a target's script source fails to load at first activation, the Console reports
its startup failure and clears the selection. Fix the source, then reload the
scene. Missing script attachments retain the existing warning-and-skip behavior.
Scene lifecycle mutations are rejected during final Play teardown.

## Rust host API

Rust hosts can also use `engine_world::SceneManager` with `load`, `load_file`,
`switch`, `unload`, `is_loaded`, `loaded_ids`, and active/world borrowing methods.
That lower-level manager owns ECS worlds only; the scripting runtime above also
coordinates callbacks, physics and audio lifetime.
