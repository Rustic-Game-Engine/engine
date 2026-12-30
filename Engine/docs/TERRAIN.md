# Terrain, water and lighting

## Make a lake

1. Stop Play in a writable 3D scene. In **Scene Explorer**, select **Environment**. Open **Properties → Terrain editor → Create terrain**. The square covers 32 metres centered at the world origin. It works independently of **Enable custom environment**.
2. Choose **Lower**, radius 7 m and amount 2 m. Click the center of the map. The ground slopes down into a basin. The map runs left to right along +X and top to bottom along +Z. Hover for height, depth and inflow.
3. Choose **Water**, radius 5 m and amount 1 m. Click the same center. The amount sets depth above each cell's ground. Choose **Source**, radius 1 m and inflow 0.2 m/s. Click near the rim. Press **Play** with a camera looking at the basin. The inflow travels downhill and accumulates in low spots. Stop Play to restore the authored depths.
4. Use **Source** with zero inflow to switch off a spring while keeping the water. **Drain** clears depth and inflow together. **Flatten** sets an absolute elevation. **Raise** and **Lower** use a soft circular brush. Save the scene to keep edits. Each click can be undone.

Under **Surface**, choose one of 19 ground types or Water. **Paint** changes the ground under the water. **Edit surface** changes that entry everywhere. Rename it, change its tint, roughness or tile scale, or browse for a base image, normal map and roughness map. The built-in surfaces use procedural patterns and tints. For photographic detail, supply seamless images. Imported images are copied into project assets as needed.

**Fidelity** resamples the whole grid between 16² and 128² cells. Set this before detailed painting because lowering it loses detail and can change the volume of small ponds. High resolution costs more CPU and GPU time. **Water waves** controls amplitude, wavelength and travel speed. Set amplitude to zero to isolate disturbances from objects. For short waves, increase fidelity so several cells cover one wavelength.

## Tune the water surface

Under **Water waves**, try amplitude 0.15 m, wavelength 5 m, speed 1.5 m/s and **Gerstner steepness** 0.65. Three directional waves move vertices in orbits. Steepness changes the horizontal motion that sharpens crests. Shallow cells limit the displacement. **Subdivisions** refines the water surface independently of flow, up to 256 intervals per side. At 128² fidelity the 2× and 4× options both reach this cap.

Turn on **Splash particles** and drop a cube into the lake in Play. Fast changes in displaced water emit short-lived droplets, capped at 512. These particles are visual and do not add water. Currents drag floating objects. Wave crests also change the sampled buoyant lift.

Turn on **Ray-traced reflections** and place a bright anchored cube just above the lake. Look across the water at a low angle. One reflected ray per water pixel tests nearby scene geometry out to 200 m. The shader uses up to 88 triangle or bounding-box records in draw order. Meshes over 24 triangles or exceeding the remaining budget use boxes. Terrain is excluded. Hits use object color, ambient light and sun. HDR panorama lighting and reflection probes supply additional light. This is a bounded single-bounce effect with no hardware ray-tracing requirement. Disable it or reduce subdivisions if frames slow down.

## Float a cube

For a simple test, use a flat terrain. Paint a 2 m deep lake with a 12 m radius. Add a unit Cube at [0, 3, 0]. Leave **Anchored** off and **Can collide** on. Set **Weight (t)** to 0.45 and **Buoyancy** to 1. Press Play. The box drops into the water, displaces it, sends out waves and floats. Increase weight above 1 to sink it. Move an anchored box through the surface to make a wake.

Weight is the mass in metric tonnes used for impulses, collision response and flotation. One cubic metre of water supports one tonne at buoyancy 1. The buoyancy multiplier scales lift. From a Lua Object Component attached to the cube, call `rustic.EditAttribute("Weight", 0.45)` in `Start` and check `rustic.GetAttribute("Weight")`. The other attribute names are `Buoyancy`, `COG`, `COM` and `MeshProxy`. **Center of gravity (COG)** and **Center of mass (COM)** are local XYZ offsets from the box center. The solver uses their lever arms for gravity and lift while terrain is active. Start at zero. A horizontal offset can tip a body. For imported meshes enable **Terrain box proxy** to simulate a unit box scaled by the mesh transform in terrain scenes.

This is a real-time shallow-water approximation. Water exchanges volume between adjacent cells inside closed edges. Sources run continuously up to the 1,000 m depth cap. There are no overturning waves, overhangs or open boundaries. Pressure uses box footprints. Terrain contact uses the highest covered cell, so coarse steps can be visible and the smoothed render surface can differ from contact height. Terrain and mesh proxies are outside the primitive raycast and ground-query APIs. The terrain belongs to the containing scene.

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
