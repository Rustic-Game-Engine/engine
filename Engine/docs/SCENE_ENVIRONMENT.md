# Scene sky and atmosphere

3D scenes use a built-in daylight sky by default. Each scene can save a custom sky, ambient light, sun light, haze and volumetric clouds. The settings affect the 3D editor viewport and the game renderer in Play, Play Solo and Run. Select the sun-icon **Environment** row in **Scene Explorer** to edit ambient light, sun and time settings in **Properties**. **Sky** and **Fog** are separate entries under **Environment**. Add **Clouds** or **Wind** from the **+ Add** menu. Inserted scene instances use the containing scene's environment.

## Change scenes

1. Keep your scene files in the project's scenes folder: `scene/` for new projects, or the configured `scenes/` folder in older projects. Both `.scene` and legacy `.rscene` files are supported, including files in subfolders. To try a second scene, save the current scene, then copy `scene/main.scene` to `scene/night.scene` using your file manager.
2. In the **Project** panel, click the **settings gear** at the top right, open **Change scene**, and select a scene. The list shows paths relative to the scenes folder and highlights the current scene. New files appear after the background project scan, normally within a few seconds.
3. The editor saves pending changes to the scene you are leaving, even when autosave is off. It then replaces the hierarchy and viewport with the selected scene's objects, cameras, lights, script attachments and environment. Selection and undo history start fresh. Check Console for `Loaded scene`.
4. Select **Environment** in **Scene Explorer**, edit its settings in **Properties**, and save. Switch back and forth to verify that each scene retains its own sky, ambient light, sun, haze and cloud settings. Play, Play Solo and Run use the scene currently selected in the editor.

Stop play and resolve **Review runtime changes** before switching; **Change scene** is disabled until then. Read-only projects can switch scenes for inspection, but cannot save edits. Scene switching keeps the project writer lock. A valid external text edit with a stale checksum opens for editing with a `scene.load` warning, rather than becoming read-only or loading an older backup. Save refreshes the checksum and preserves the prior file as `.bak`. A valid scene with a stale checksum is now marked as needing a save even when you have made no local edits. Autosave repairs it when enabled; starting Play, New Window, or Standalone also saves the pending repair before launching, including when autosave is off. A successful save clears the resolved load diagnostic and keeps the externally edited file as `.bak`. If saving fails, the editor reports the write failure and keeps the repair pending; fix the destination or permissions and try again. Read-only projects do not rewrite the source scene; their play snapshots still receive a fresh checksum. Invalid components/environment settings and unsupported future formats are not repaired this way. If invalid scene data still requires read-only access, Console shows the file path and validation diagnostics. If loading the target or saving local edits fails, the current scene stays open with its edits intact; inspect Console for `Could not change scene` and fix the reported path, scene data or write-permission issue. Scene files outside the configured scenes folder are not listed. Reopening the project loads its saved start scene. Projects without an explicit choice use `main.scene`, then legacy `main.rscene`. If neither exists, the top scene in the sorted **Change scene** list opens, including scenes in subfolders. If the project has no scenes, an editable empty Main scene opens; its first save creates `main.scene`.

## Rename a scene or set the start scene

1. Open **Project → settings gear → Change scene**, then right-click a scene's filename (or two-finger click on a trackpad). This opens a second menu with **Rename**, **Set as start scene**, and **Set as loading screen**. Right-clicking does not load the scene.
2. Choose **Rename**, enter a new filename, then click **Rename** or press **Enter**. You may omit the extension; the original `.scene` or `.rscene` extension is retained. **Cancel** or **Escape** leaves it unchanged. Names cannot contain directory separators or overwrite another scene or its recovery/metadata files. Errors stay visible in the dialog so you can correct the name.
3. Renaming the active scene saves pending edits first and keeps its selection and undo history. Later saves use the new filename. Recovery backups and asset metadata move with the file. Renaming a different scene leaves your current edits untouched. If the renamed scene was the start scene, its saved reference follows the rename automatically, including the default main scene.
4. Choose **Set as start scene** to save that scene as the project default. The list marks it **Start**. This choice does not switch the scene you are editing; close and reopen the project to verify that its objects and environment load first. Play uses the chosen start scene after the optional loading screen finishes.

Editing startup roles requires writable access and are unavailable during play or runtime-change review. The start choice is stored in `project.engine` as `start_scene: Some("night.scene")`, relative to the configured scenes folder. If a start scene is removed outside the editor, restore it at that path or correct the field in `project.engine`; removing the optional `start_scene` field restores automatic selection: main scene first, then the top scene in the list. The editor reports a missing explicit start scene instead of silently creating an empty replacement. File renames are filesystem operations and are not reverted by scene Undo.

## Set up a sky

1. Copy a **2:1 equirectangular panorama** into your project, for example `assets/sky/sunset.hdr`. Supported formats are Radiance HDR (`.hdr`), PNG, JPEG and TGA. A 4096 × 2048 image is a typical choice; each dimension must be at most 8192 pixels. Six separate cubemap faces, EXR and model files are not supported.
2. Select **Environment** in **Scene Explorer** and turn on **Enable custom environment** in **Properties**.
3. Select **Sky** under **Environment**, then click **Choose image…** under **Sky image (day)**. Select a file inside the project folder. The scene stores its project-relative path. Keep the file at that path when moving the project.
4. Adjust **Sky rotation** to turn the panorama and **Sky exposure (stops)** to brighten or darken it. HDR images use simple Reinhard tone mapping after exposure, then sRGB display encoding. PNG, JPEG and TGA colors are decoded before filtering and exposure, then encoded for display; at zero exposure their image colors are preserved. With no image selected, **Sky color** supplies a solid background. Select **Use daylight sky without an image** to use daylight with custom lighting and haze.
5. Save the scene. Undo and redo work for environment changes. The image is included in the immutable snapshot when starting Play, including unsaved environment changes.

The panorama surrounds the camera at infinity: rotating the camera changes the view of the sky; moving it does not move the sky closer. **Clear image** switches to the selected solid or daylight background. **Reset environment** restores the built-in 3D sky and removes the Clouds entry. Turning off the custom environment restores the built-in sky and default object lighting. Use **Show sky** to hide the sky and clouds.

## Add volumetric clouds

1. In **Scene Explorer**, choose **+ Add → Clouds**. The editor adds and selects **Clouds** under **Environment** with the cloud layer enabled.
2. Keep **Show sky** enabled in **Sky** properties. Look slightly above the horizon. A cloud layer appears over the daylight sky, the solid color, or your panorama. Clouds work with the built-in sky without enabling the custom environment.
3. Start with **Coverage** for the amount of sky filled and **Density** for opacity. **Base altitude** sets the bottom of the layer on the world Y axis, **Thickness** sets its depth, and **Cloud size** sets the size of its features. The last three controls use world units.
4. Save the scene. Turn off **Enable clouds** in **Clouds** properties to hide the layer while keeping the entry and its settings. Undo and redo apply to adding Clouds and editing its settings. Start Play with an active camera to see the same settings in game.

For a scripted weather change, attach a Lua script as a **Scene Startup Script** or as an object component, then start Play.

```lua
return {
  Start = function()
    Game.scene.setEnvironment({
      clouds_enabled = true,
      cloud_coverage = 0.65,
      cloud_density = 1.2
    })
  end
}
```

Use `Game.scene.getEnvironment()` to read the live settings. To make the sky clear during a later callback, call `Game.scene.setEnvironment({clouds_enabled = false})`. Runtime changes last for the play session. Save changes from the Inspector if you want them to persist.

The renderer samples a world-space cloud volume with regional coverage, eroded edges, and sunlight filtered through the layer. Moving the camera changes the view through the volume. Scene geometry renders in front of the layer, and the clouds cast no shadows on objects. If you cannot see them, check **Show sky**, **Enable clouds**, and that both coverage and density are above zero. Aim toward the altitude of the layer or choose **Reset environment**, then add **Clouds** again.

## Add wind

1. In **Scene Explorer**, choose **+ Add → Wind**. The new entry appears under **Environment**. New scenes start with Sky and Fog.
2. In **Wind** properties, set the two **Strength** values in metres per second. Equal values give a steady speed. Enter a lower and upper value from 0 to 100 for smoothly varying gusts.
3. Set the two **Direction** bearings from 0° to 360°. Bearings describe where the air travels. 0° points toward world −Z and 90° toward +X. Equal bearings give a fixed direction. A range of 350° to 10° crosses north.
4. Add **Clouds** to see the layer move during Play. To move a primitive, give it **Wind drag** above zero in **Properties** and clear **Anchored**. Start with a drag coefficient of 1 and a wind speed of 20 m/s for a simple test. Play should show the primitive drifting downwind.

Wind applies quadratic drag based on the air velocity relative to the body, its projected area, and a mass estimate from its collision bounds. The engine assumes one world unit is one metre and uses a uniform material density for that estimate. It simulates translational drag for unanchored primitives with a positive coefficient. Imported meshes can read and react to wind using scripts. Cloud lighting uses sunward density samples so bright edges and shadowed interiors change with sun direction.

### Read and change wind from scripts

Attach an object component script to a primitive. This Lua example configures a gusting wind, enables drag on the attached primitive, and reads the current world-space velocity in metres per second.

```lua
return {
  Start = function()
    Game.scene.setEnvironment({
      wind = { enabled = true, strength = { 5, 12 }, direction = { 350, 10 } }
    })
    rustic.EditAttribute("WindDrag", 1)
  end,
  FixedUpdate = function()
    local velocity = Game.scene.getEnvironment("wind_velocity")
    -- velocity[1], velocity[2], velocity[3] are world X, Y, and Z.
  end
}
```

Use `Game.scene.getEnvironment("wind")` to read the configured wind or get a null value when there is no Wind entry. Use `Game.scene.setEnvironment({wind: {strength: [8, 8]}})` in JavaScript to update just the speed. `Game.scene.getEnvironment("wind_velocity")` returns zero when wind is absent or disabled. Use `wind: null` in a settings object to remove Wind. In C, configure wind with `Game.scene.setWind(true, 5, 12, 350, 10)` and read the velocity with `Game.scene.getEnvironment("wind_velocity")`. Apply settings in the editor and save to persist them across Play sessions.

## Set up a day/night cycle

1. Select **Environment** in **Scene Explorer**. In **Properties**, expand **Time Settings** and turn on **Enable day/night cycle**. This also enables the custom environment.
2. Select **Sky** under **Environment**. Assign your noon panorama under **Sky image (day)** and choose panoramas for **Night sky (00:00)**, **Sunrise sky (06:00)** and **Sunset sky (18:00)**. Each slot accepts a 2:1 HDR, PNG, JPEG or TGA panorama. Keep the panoramas in your project's `assets` folder so they're available when switching scenes during Play and in exported builds.
3. Return to **Environment → Time Settings** and drag **Start hour** to preview any point in the cycle in the 3D viewport. Set **Full day duration** to the number of gameplay seconds in 24 in-game hours. For a quick check, start at 18 and set a duration of 24 seconds. The sunset sky reaches the night sky after six seconds.
4. In **Sky** properties, adjust **Sky turns per day** for the panorama's motion. The default is one full turn per day. Zero holds the panorama orientation and negative values reverse the direction. Use **Sky rotation** to align all panoramas together.
5. Save and start Play. The sky fades between the four panoramas and wraps at midnight. Pausing native Play freezes the cycle. Starting a new session uses the saved start hour.

Clear any phase image to use its solid fallback color. For the day slot, **Use daylight sky without an image** selects the built-in daylight sky. Otherwise the day slot uses **Sky color**. The cycle also moves the scene sun and dims ambient light to 20% of its daytime value at night. **Sun intensity** sets the peak at noon. The horizontal X/Z components of **Direction towards sun** set the sunrise direction. A vertical direction uses +X for sunrise.

## Lighting and fog

Use **Environment** properties for ambient light and sun. Use the **Fog** entry for distance fog.

- **Ambient color / intensity** illuminate every surface uniformly. A value of zero removes ambient light.
- **Sun color / intensity** add directional light independently of entity lights. The **Direction towards sun (X, Y, Z)** vector points from a surface towards the sun; it must be nonzero. For example, `(0.3, 0.8, 0.4)` lights upward-facing surfaces. Raising sun intensity from `0` to `1` makes it visible on geometry. Sky rotation does not rotate this direction.
- **Fog color / density** blend distant geometry towards the haze color. **Fog starts at** sets the distance from the camera before that blend begins, in world units. Density zero disables haze. The factor is `1 - exp(-density * max(distance - start, 0))`.
- Haze also tints the sky near the horizon. This horizon tint depends on density; the start distance controls geometry only.

Inspector color values and imported material factors are linear. Lighting stays linear, lit highlights are compressed with Reinhard tone mapping, and the sky, lit surfaces and haze are encoded to sRGB for display. This preserves ambient detail and avoids immediate white clipping when ambient or sun intensity is high.

For a simple daytime setup, choose a panorama, leave ambient intensity at `0.12`, set sun intensity to `1`, set haze density to `0.01` and haze start to `20`. Distant objects should gradually blend into the haze while close objects stay clear. Entity lights continue to contribute alongside the scene ambient and sun.

The image is a visible background; it does not automatically produce image-based lighting or reflections. Set ambient and sun values to match it. The built-in daylight sky includes a sun disc positioned by the sun direction. The sky and clouds are rendered in the background. Geometry appears in front of them. Editor grid, selection outlines and object guides remain unlit. The game needs an active camera to show the scene and its sky. The 2D viewport does not render the sky. Environment controls are disabled during play and in read-only documents.

## Diagnose problems

If the 3D viewport stops drawing and the log says `rustic-viewport-grid-pipeline` expects a bind group at index 3, update the editor. The fixed renderer draws the grid even in an empty scene, with or without the scene environment enabled.

If the image cannot be selected, copy it into the project folder first; files outside the project are rejected. If the viewport reports a sky-image error, check that the file still exists, is readable, has a supported format, and is exactly twice as wide as it is tall. Invalid or oversized images stop that frame and show the renderer error; clear the image to return to the configured solid or daylight sky. Changes to an image are picked up on the next rendered frame. Restart Play to include changed image bytes in its snapshot.

If the sky is visible but objects are dark, increase ambient or sun intensity; the panorama itself does not illuminate objects. If haze is invisible, increase density or reduce the start distance. Older scenes with a custom environment keep their authored sky. 3D scenes without a custom environment use daylight. Damaged environment settings open read-only with a scene diagnostic.

## Change the environment from scripts

All ten scripting adapters expose `Game.scene.getEnvironment()`,
`Game.scene.setEnvironment(settings)` and `Game.scene.setSkyTexture(path)`.
These calls target the loaded scene, including from global startup scripts, scene
startup scripts, and object component scripts. They work in Play, Play Solo and Run.
CSS-only assets have no executable callbacks; HTML uses inline JavaScript.

1. Copy both daytime and nighttime 2:1 panoramas into your project, for example
   `assets/skies/day.hdr` and `assets/skies/night.hdr`, **before starting Play**.
   Runtime scripts use the immutable play snapshot; they cannot download an image
   or select a file outside it.
2. Create a Lua script using Explorer's scripting commands. Attach it as a
   **Scene Startup Script** for the scene, or select an object and use
   **+ Add Component** to attach the script. See the
   [language guides](Scripting/README.md) for other languages and their toolchains.
3. Use the following script and start Play with an active camera and visible geometry:

```lua
return {
  Start = function()
    Game.scene.setEnvironment({
      enabled = true,
      sky_image = 'assets/skies/day.hdr',
      rotation_degrees = 45,
      exposure = 0,
      ambient_color = {1, 1, 1},
      ambient_intensity = 0.12,
      sun_color = {1, 0.95, 0.85},
      sun_intensity = 1,
      sun_direction = {0.3, 0.8, 0.4},
      haze_color = {0.6, 0.7, 0.8},
      haze_density = 0.01,
      haze_start = 20
    })
    print(Game.scene.getEnvironment().sky_image)
  end
}
```

The next game frame shows the daytime sky, sun lighting and distance haze. The
console prints `assets/skies/day.hdr`. To switch skies during a later callback:

```lua
Game.scene.setSkyTexture('assets/skies/night.hdr')
Game.scene.setEnvironment({sun_intensity = 0, ambient_intensity = 0.06})
```

`setEnvironment` applies a partial update: omitted fields keep their current values.
It validates the entire resulting environment and applies all supplied fields
atomically. Unknown fields, wrong types and invalid values raise a script error
without changing the environment. `getEnvironment` returns a fresh copy of the live
settings; editing that copy alone has no effect. Reads immediately see successful
updates, including earlier updates from other scripts. Nine adapters return all
settings from setters too; C setters return void.

`setSkyTexture` changes only `sky_image`; it does not enable a disabled environment
or change lighting. Use an empty string to clear the panorama and show the
configured solid or daylight sky. Set `enabled=false` to return to the built-in
3D sky and default lighting. Set `sky_hidden=true` to hide the sky and clouds. These runtime changes do
not save back to the editor scene or appear in Apply Runtime Changes. Stop and
restart Play to restore the editor's settings.

| Setting | Type and accepted values |
| --- | --- |
| `enabled` | Boolean. Enables the custom sky, scene ambient light, sun light and haze. |
| `sky_hidden` | Boolean, false by default. True hides the sky and clouds. |
| `sky_procedural` | Boolean, false by default. In a custom environment with an empty `sky_image`, true uses daylight and false uses `sky_color`. |
| `clouds_enabled` | Boolean, false by default. Enables the volumetric layer independently of `enabled`. |
| `cloud_coverage` | Number from 0 to 1, defaults to 0.55. Zero gives a clear sky. |
| `cloud_density` | Number from 0 to 4, defaults to 1. Controls opacity. Zero gives a clear sky. |
| `cloud_altitude` | Number from -100,000 to 100,000, defaults to 180. Layer base along world Y. |
| `cloud_thickness` | Number from 1 to 20,000, defaults to 90. Layer depth in world units. |
| `cloud_scale` | Number from 1 to 20,000, defaults to 240. Size of cloud features in world units. |
| `sky_image` | Project-relative HDR, PNG, JPEG or TGA path with `/` separators; empty clears it. Absolute paths, backslashes, drive prefixes, empty path segments, `.` and `..` are rejected. |
| `sky_color` | Three finite, non-negative RGB numbers. Used for a solid custom sky. |
| `rotation_degrees` | Finite panorama rotation in degrees. |
| `exposure` | Finite sky-image exposure in stops, from -20 to 20. |
| `ambient_color` | Three finite, non-negative RGB numbers. |
| `ambient_intensity` | Finite, non-negative ambient strength. |
| `sun_color` | Three finite, non-negative RGB numbers. |
| `sun_intensity` | Finite, non-negative directional light strength. |
| `sun_direction` | Three finite numbers pointing from a surface towards the sun; squared length must exceed 0.000001 and remain finite. |
| `haze_color` | Three finite, non-negative RGB numbers. |
| `haze_density` | Finite, non-negative density; zero disables haze. |
| `hdri_intensity` | Panorama lighting strength from 0 to 20. |
| `scattering` | Volumetric scattering from 0 to 1 on rays to visible surfaces. |
| `haze_start` | Finite, non-negative starting distance in world units. |
| `time` | Optional partial object when updating. Fields are `enabled` (default false), `start_hour` (0–24, default 12), `cycle_seconds` (1–86,400, default 120), `sky_turns_per_day` (integer from -8 to 8, default 1) and project-relative `night_image`, `sunrise_image` and `sunset_image` paths. Use an empty string to clear a phase image. |

Script adapters that accept settings objects can change the cycle using a partial `time` object. For example, from JavaScript:

```js
Game.scene.setEnvironment({
  enabled: true,
  time: { enabled: true, start_hour: 18, cycle_seconds: 24 }
});
```

`getEnvironment().time` returns the configured values. The rendered clock adds elapsed gameplay time to `start_hour`, so a change mid-session uses the time already elapsed. The C field API uses scalar values. Configure the cycle in the editor for C projects.

Colors may exceed 1 for HDR lighting. Values must fit the engine's 32-bit float
representation. Sky rotation does not rotate the sun. The sky remains a background,
so changing it does not generate reflections or image-based lighting.

### Other language calls

JavaScript and HTML inline JavaScript:

```javascript
globalThis.behavior = {
  Start() {
    Game.scene.setEnvironment({enabled: true, sun_intensity: 1});
    Game.scene.setSkyTexture('assets/skies/day.hdr');
    print(Game.scene.getEnvironment().sky_image);
  }
};
```

Python:

```python
from rustic import Game, run

def on_start():
    Game.scene.setEnvironment({"enabled": True, "sun_intensity": 1})
    Game.scene.setSkyTexture("assets/skies/day.hdr")
    print(Game.scene.getEnvironment()["sky_image"])

run(globals())
```

Luau uses the same calls and tables as Lua. In C++, pass a `RusticValue::Object`
(e.g. `{{"enabled",true},{"sun_intensity",1.0}}`); reads return a `RusticValue`
object. In C#, pass an anonymous object such as
`new {enabled=true,sun_intensity=1}`; reads return a `JsonElement`. In Java, pass
`Map.of("enabled",true,"sun_intensity",1)`; reads return an object containing a
map. PHP uses `$Game->scene->setEnvironment(["enabled"=>true])` and returns an
associative array. See the [environment API](/docs/api/environment) for copyable
calls for each language.

C reads and writes one named field per call, using `RusticValue`:

```c
Game.scene.setEnvironment("enabled", (RusticValue){.type=RUSTIC_BOOL,.boolean=true});
Game.scene.setEnvironment("sun_intensity", (RusticValue){.type=RUSTIC_NUMBER,.number=1});
Game.scene.setSkyTexture("assets/skies/day.hdr");
RusticValue intensity = Game.scene.getEnvironment("sun_intensity");
```

A C field update is atomic; several calls are separate updates. Returned C strings
last until the next callback. Other language calls accept a whole partial settings
object, so multiple fields can be changed in one atomic update.

### Diagnose script changes

If nothing changes, check `enabled`, the active camera, the callback name and the
script attachment. Read `getEnvironment()` to verify the live values. An invalid
update raises an error and an uncaught callback error disables that behavior;
inspect the game console for the diagnostic. Setting a texture validates the path
syntax; file existence, containment within the snapshot, supported format, 2:1
aspect ratio and image limits are checked by the renderer on the next frame.
Missing or invalid images show a renderer error. Clear `sky_image` or choose a
valid snapshot image, and restart Play after adding or changing image files.
If the sky is visible but objects are dark, increase ambient or sun intensity; the panorama itself does not illuminate objects. If haze is invisible, increase density or reduce the start distance. Older 3D scenes without a custom environment use the built-in daylight sky. Damaged environment settings open read-only with a scene diagnostic.
