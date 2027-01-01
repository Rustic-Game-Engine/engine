# Terrain, water and lighting

## Make a lake

1. Stop Play in a writable 3D scene. Choose **Terrain** beside Scale. The toolbar switches to terrain tools. On narrow screens open **Tools**. Drag a terrain tab to an edge to split the dock. Resize the split or collapse its heading. Close a tab with × and keep sculpting. Reopen any tab from **Panels**. **Exit** restores the original dock.
2. Choose **Subtract**, set radius to 7 m and strength to 0.2. Click near the origin in the 3D viewport to lower the ground. The first stroke creates a square field centered at the origin. If the brush is missing, point the camera down toward the origin. Right-drag to look, middle-drag to orbit and scroll to zoom.
3. Choose **Water**, set radius to 5 m and depth to 1 m. Paint the basin. Choose **Source**, radius 1 m and rate 0.2 m/s. Click near the rim. Choose **Exit**, then **Terrain Test** to play the scene with a camera looking at the basin. Water flows downhill. Stop Play to return to the authored depths.
4. Reopen **Terrain**. Paint a zero-rate source to stop inflow. **Drain** continuously removes water at the chosen rate in Play. **Remove water** clears depth and rate immediately. Water density scales lift and water drag controls how fast objects follow the current.

Hold the primary button to repeat a brush. Brackets resize it. Hold Shift to smooth, Ctrl to reverse raising or lowering and Alt to sample ground material and elevation. Escape cancels a stroke or exits. Ctrl+Z and Ctrl+Y undo and redo completed strokes. Exit and save the scene to keep edits.

## Generate and paint

Choose **Select** and drag a rectangle to restrict editing. Choose **Move**, then click a destination in the viewport. To retain the original region, choose **Copy**, then **Paste** and click the new center. These operations include ground, water depth and source or drain rates. The editor keeps the rectangle inside the field. Copy again after changing resolution or material names.

Use **Generate** to set seed, frequency, amplitude and elevation. **Random seed** changes the noise pattern. Octaves control the number of detail layers and roughness scales each successive layer. Enable **Fill below sea level** to add water to low areas. Select a ground material, then click **Generate** in Terrain Generation. This resets water and ground in the rectangle or across the entire field without a selection. **Clear region** restores flat dry grass. Clear the selection to resume unrestricted editing.

**Paint** changes ground without changing height. **Replace** affects only the source material chosen in Brush Settings. New fields include 24 ground materials with embedded 512 px and 2K Poly Haven CC0 color, normal, roughness, occlusion and height maps, plus Water. Existing fields retain their saved palettes. **Duplicate material** creates a scene-local copy. In **Material Editor**, adjust friction, tint or tile scale and use **Browse** to import a texture. Changes affect all cells sharing the entry.

Use **Favorite** to mark the selected entry. **Recent** lists the last ten picks. Both lists last for this editor session and refer to palette slots. Categories and **Reset preset** follow the current default slot order, which can differ in old projects. To reuse a solid material, choose **Export material** and save a JSON file. **Import material** adds a copy. When changing projects, copy its referenced texture files to the same relative paths too. To keep existing layer indices stable, only the last unused custom entry beyond slot 25 can be deleted.

**Settings** changes span and fidelity. Span stretches the grid from 1 to 4,096 metres. Fidelity resamples it between 16² and 128² cells. Set these before painting because resizing can change pond volume and lose detail. The ground grid supports one height and one water depth per location.

## Sculpt an overhang or tunnel

1. Open **Terrain → Add** and enable **Volume layer** in Brush Settings. Choose **Cube**, radius 3 m, and set **Height offset** to 3 m. Pick Rock and click once near the origin. A solid appears above the ground. With the volume layer on you can also start on the horizontal plane beyond the ground grid.
2. Reset **Height offset** to zero. Choose **Subtract**, use **Sphere** with radius 1.5 m, then aim at the wall from the side. Hold the primary button to tunnel through the solid. The brush follows exposed surfaces. Release before you hit the far wall.
3. **Paint** and **Replace** change occupied samples. **Grow** expands the surface one sample at a time. **Erode** strips exposed samples. **Smooth** uses adjacent occupancy to fill gaps and remove small peaks. **Hollow** clears the enclosed interior while retaining a shell. Use **Subtract** to expose it.

Choose **Shape** to switch between Sphere, Cube, Cylinder, Capsule, Cone, Plane, Ellipsoid and Heightmap. For an image stamp, choose **Heightmap → Import stamp** and open a PNG or JPEG. White fills the entire column, gray fills part of it and black leaves it untouched. The brush resamples the image to 64 × 64. **Dimensions and rotation** scales each axis relative to the diameter and rotates around Y. **Stroke spacing** adjusts the maximum distance between interpolated dabs in units of brush radius, up to 128 dabs per frame. Enable **Snap to voxel centers** for thin shapes that miss the grid. Plane automatically snaps vertically.

Volume edits use one-metre samples in 8 m chunks. Surface nets round the visible exterior. Moving bodies collide with the underlying occupied cubes, so corners can differ from the rendered surface. Terrain color maps use world-space triplanar projection. The volume and ground layers share a palette. Switching off **Volume layer** edits ground heights again. Lower the ground separately if it blocks a tunnel. Generation and rectangular clipboard operations use the ground grid. Select the volume layer for three-dimensional water.

## Fill a cave

1. In a writable 3D scene, lower the ground with **Subtract** and the volume option off. The ground is a solid bed. To build a lake below zero, lower the bed below the lake floor first.
2. Build a rock volume above the bed. Cut a tunnel and leave a wall across its middle. Aim through an opening so the brush reaches the floor. Use **Water** and enable **Volume layer**. Select **Cube**, radius 1 m and **Cell fill** 0.75. Click inside the upstream chamber. For a one-cell sample, use radius 0.87 m and snap to voxel centers.
3. Choose **Source**, set the rate to 0.5 m³/s per cell, and set **Budget** to 2 m³ per cell. Zero budget in the brush means continuous operation. A drain removes water under the same limit. **Remove water** erases both the water and emitter at the sample.
4. Save, then enter Play with a camera looking through the tunnel. The source runs for four seconds. Water falls into empty cells and spreads across the floor. Stop Play, cut an opening in the wall and run again. The other chamber should now fill. Place a drain there to empty it.

The volume solver uses one-metre cells and exchanges water through open faces. Closed cavities retain excess volume under pressure. A cell can hold more than one cubic metre under pressure. The ground solver and volume solver are independent. Ground water remains on the height field. Use volume water for voxel dams, roofs, shafts and stacked pools. Runtime bodies sample lift and current in both systems. The volume solver uses a lower simulation boundary at −512 m.

## Tune terrain rendering

Choose **Panels → Terrain Rendering Settings**. Low, Medium, High and Ultra set texture resolution to 256, 512, 1,024 and 2,048 pixels respectively. Choose **Custom** values for individual controls. Start with Medium on integrated graphics. Ultra uses the original-resolution maps and needs more graphics memory. **Full detail** sets the first mesh simplification distance. The second step starts at twice this distance. The outer ring stays at full precision at shared edges. **Volume draw** limits visible volume geometry. **Preload** keeps additional chunk meshes ready outside that range. Samples stay available for physics, saves and edits.

In **Materials**, select a solid, then **Edit selected material → Surface behavior**. On the ground grid, Grass and Leafy Grass grow animated blades and broad leaves within 32 m of the camera. Moving boxes bend them. Dirt, sand, mud and snow leave short-lived tracks and debris. **Compression** lowers a contacted cell in Play. Adjust **Shore wetness** to darken and reflect near ground water. Ice and Glacier use translucency and low friction. Cracked Lava pulses and emits sparks and smoke. Turn a response down to zero or clear its checkbox to disable it. Effects added during Play disappear when Play stops. Old projects keep their existing materials. Use **Reset preset** to load the current behavior for a slot after checking its name.

## Change a region during Play

Attach a JavaScript scene startup script. Run the following inside its Start callback. Look at the origin in Play. The call creates a sandy pool and returns the center cell.

```js
const result = Game.scene.setEnvironment({
  terrain_edit: {x: 0, z: 0, radius: 3, height: -1, material: "Sand", depth: 1, source: 0.1}
});
print(result.terrain_sample.material);
```

Use world X and Z in metres. An omitted radius targets one cell. Use `raise` for relative height changes, `replace` to restrict changes to a named ground material and negative `source` for a drain. Optional `density` and `drag` affect all water. Passing only coordinates samples height, material, water depth, source rate and velocity. This creates a default field if none exists. An out-of-bounds center or an unknown ground name rejects the update. Changes in Play end when you stop.

To build a floating rock, supply Y as well as X and Z. This selects the volume layer. The same startup script can then read its center.

```js
Game.scene.setEnvironment({
  terrain_edit: {x: 1, y: 8, z: 1, action: "add", radius: 3, material: "Rock"}
});
const voxel = Game.scene.setEnvironment({terrain_edit: {x: 1, y: 8, z: 1}});
print(voxel.terrain_sample.solid);
```

Volume actions are `add`, `subtract`, `paint`, `replace`, `grow`, `erode`, `smooth` and `hollow`. Set `cube: true` for a box. The API accepts radii through 32 m. To add a finite source inside an empty voxel, omit the solid action and include a rate. The example emits 2 m³ at 0.5 m³/s.

```js
Game.scene.setEnvironment({
  terrain_edit: {x: 3, y: 2, z: 1, source: 0.5, budget: 2}
});
```

With Y present, depth sets the fill fraction from 0 to 1. A negative source drains the cell. Omit budget to run continuously. Set depth and source to zero to erase both. Query XYZ to read depth, velocity, source and remaining budget. Height edits require ground coordinates.

## Tune the water surface

Paint water on the ground or in the volume layer. The editor shows the depths and cell fills you set, with no procedural waves or ripples. Press **Play** or use **Terrain Test** to see the waves. Stop Play to return to still water. Differences in ground height or cell fill can still create slopes and steps.

To check the material, select **Water** in the material library and open **Edit selected material**. Tint and texture maps remain visible while editing. A custom normal map can make still water look rippled. Clear the normal map to isolate the procedural effect. Base color texture alpha controls how much of the depth-based opacity remains.

Under **Water waves**, try amplitude 0.15 m, wavelength 5 m, speed 1.5 m/s and **Gerstner steepness** 0.65. Three directional waves move vertices in orbits. Steepness changes the horizontal motion that sharpens crests. Shallow cells limit the displacement. **Subdivisions** refines the water surface independently of flow, up to 256 intervals per side. At 128² fidelity the 2× and 4× options both reach this cap.

Turn on **Splash particles** and drop a cube into the lake in Play. Fast changes in displaced water emit short-lived droplets, capped at 512. These particles are visual and do not add water. Currents drag floating objects. Wave crests also change the sampled buoyant lift.

Turn on **Ray-traced reflections** and place a bright anchored cube just above the lake. Look across the water at a low angle. One reflected ray per water pixel tests nearby scene geometry out to 200 m. The shader uses up to 88 triangle or bounding-box records in draw order. Meshes over 24 triangles or exceeding the remaining budget use boxes. Terrain is excluded. Hits use object color, ambient light and sun. HDR panorama lighting and reflection probes supply additional light. This is a bounded single-bounce effect with no hardware ray-tracing requirement. Disable it or reduce subdivisions if frames slow down.

## Float a cube

For a simple test, use a flat terrain. Paint a 2 m deep lake with a 12 m radius. Add a unit Cube at [0, 3, 0]. Leave **Anchored** off and **Can collide** on. Set **Weight (t)** to 0.45 and **Buoyancy** to 1. Press Play. The box drops into the water, displaces it, sends out waves and floats. Increase weight above 1 to sink it. Move an anchored box through the surface to make a wake.

Weight is the mass in metric tonnes used for impulses, collision response and flotation. One cubic metre of water supports one tonne at buoyancy 1. The buoyancy multiplier scales lift. From a Lua Object Component attached to the cube, call `rustic.EditAttribute("Weight", 0.45)` in `Start` and check `rustic.GetAttribute("Weight")`. The other attribute names are `Buoyancy`, `COG`, `COM` and `MeshProxy`. **Center of gravity (COG)** and **Center of mass (COM)** are local XYZ offsets from the box center. The solver uses their lever arms for gravity and lift while terrain is active. Start at zero. A horizontal offset can tip a body. For imported meshes enable **Terrain box proxy** to simulate a unit box scaled by the mesh transform in terrain scenes.

This is a real-time shallow-water approximation. Water exchanges volume between adjacent cells inside closed edges. Sources run continuously up to the 1,000 m depth cap. There are no overturning waves or open water boundaries. Pressure uses box footprints. Terrain contact uses the highest covered cell, so coarse steps can be visible and the smoothed render surface can differ from contact height. Terrain and mesh proxies are outside the primitive raycast and ground-query APIs. The terrain belongs to the containing scene.

## Light the scene

Select **Environment** and enable **Enable custom environment**. Under **Sky**, show the sky and choose a 2:1 Radiance HDR panorama. Return to **Environment**, set **HDRI lighting** to 1 and rotate the sky to move the highlights. This samples a reduced linear panorama for diffuse light and rough reflections. For comparison use low ambient light and disable the sun. A missing or hidden panorama supplies no image lighting.

Set **Volumetric scattering** to 0.02. Aim a bright spotlight across the view toward a wall or terrain. The renderer samples light and shadows along the view ray to visible geometry. Empty sky pixels do not receive this effect. Reduce scattering if the background disappears. Both new lighting controls default to zero.

In a Lua behavior on a scene object, this startup callback sets both controls. Put a valid panorama at the given project path before Play.

```lua
return { Start = function()
    Game.scene.setEnvironment({
        enabled = true, sky_image = "assets/studio.hdr",
        hdri_intensity = 1, scattering = 0.02
    })
end }
```
