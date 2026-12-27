# Cameras and lights

Use **+ Add > Camera** or **+ Add > Light** in the hierarchy. Select the object to edit its component in the inspector. Component changes save with the scene and support Undo/Redo.

## Camera

Play, New Window, and Standalone render the live scene through its current active camera. The highest Priority wins; equal priorities use stable entity ID order. Scripts can select the current camera during startup or gameplay with `setCurrentCamera` (or the language-specific equivalent). This activates the selected camera and deactivates the others. Until a camera is active, the game view is empty.

**Align to editor view** copies the editor viewpoint into the selected camera. New cameras start aligned to the editor. Cameras look along local +Z with +Y up; parent transforms affect their position and orientation. Camera scale does not zoom the lens.

- Active: makes the camera eligible for the game view.
- Priority: selects the camera when more than one is active.
- Zoom: optical magnification. Values above 1 zoom in and values below 1 zoom out.
- Perspective field of view: changes how much of the scene is visible before zoom is applied.
- Orthographic vertical size: changes the visible world-space height without perspective foreshortening.
- Near/Far clip: limits visible depth.

A packaged desktop game fills its window. Its camera projection and object picking follow the window aspect ratio as you resize or maximise it. Embedded Play and editor-launched New Window retain a letterboxed 16:9 view. All views render at the physical pixel size of the visible game area. Resizing requests a new render target instead of enlarging a fixed 640 by 360 image. Game frames are limited to 4096 pixels on either axis; larger views scale the bounded frame. Editor navigation and gizmos are separate from the game camera. Stop restores the editor view. Simulation changes to camera or parent transforms are reflected in subsequent game frames.

Selecting a camera displays a cyan frustum and center trajectory in the editor viewport. The guide follows the camera transform, projection, aspect ratio, clipping settings, and zoom. Very long far clipping distances are shortened in the editor guide so the scene remains usable; this does not change rendering.

## Light

Scene lights illuminate primitives in both the editor and game view. A small ambient term keeps unlit surfaces visible by default. An enabled [scene environment](SCENE_ENVIRONMENT.md) replaces that term with configurable ambient light and adds sun lighting and haze. The renderer uses up to 32 lights in stable entity order.

- Directional: shines along local +Z throughout the scene; rotate it to change illumination.
- Point: emits from its world position with inverse-square distance falloff, fading smoothly to zero at Range.
- Spot: combines point-light range with a cone along local +Z. Cone half-angle controls coverage, with a soft edge.
- Light color and Intensity affect illumination. Intensity zero turns the light off.

This display conversion applies to scene lights and the environment sun in both the Scene viewport and all game views. No material or script changes are required. Open a scene, select a cube, and orbit it: each flat face should shade consistently, and highlights should change smoothly as a point light moves.

Point and spot Intensity is a relative source strength: away from the range boundary, doubling the source-to-surface distance gives approximately one quarter of the direct illumination. Range is a cutoff, not a brightness control; keep it well beyond the surfaces you want to illuminate. Falloff is capped within 0.1 world units to avoid a singularity at the source. Directional intensity is independent of distance. All lights use diffuse surface-angle shading; surfaces facing away receive no direct contribution. These are relative engine units, not calibrated lumens or lux.

To check distance falloff, add a point light in front of a flat surface, set Range to `100` and Intensity to `0.5`, and compare distances of `1` and `2` world units from the surface. The direct contribution should fall to roughly one quarter; ambient light remains, so the displayed pixel will not become exactly four times darker. Material colors from the inspector and imported models are already linear. The renderer accumulates light in that space, applies Reinhard highlight compression, blends the linear haze color, and encodes to sRGB for display. Dark faces retain ambient detail and increasing Intensity remains visible through bright highlights instead of immediately clipping to white. Selection outlines and editor guides retain their authored colors. Very high intensities can still approach white in the 8-bit image; lower Intensity when needed. Older scenes may need higher point/spot intensity after the distance-falloff correction, especially for lights several world units away. Pixel brightness is display encoded and compressed, so measure falloff in linear light rather than dividing screenshot byte values. If rectangular patches flicker while orbiting, check for two meshes occupying the same space: overlapping faces can fight for depth, and changing lighting will not resolve that geometry issue.

Parent transforms move and rotate lights. Range and cone controls appear only for the light types that use them. Enable **Cast shadows** on the light. Select a Material child to adjust **PBR material → Cast shadows** and **Receive shadows**. The renderer filters nine depth comparisons with subpixel weights for smoother edges. The shadow atlas has eight faces. An active sun, directional light or spot light uses one face each. A point light needs six. If a light has no shadow, disable shadow casting on another light to free space.

Selecting a light displays an amber editor guide: an arrow for directional lights, the range sphere for point lights, or the complete range cone and center trajectory for spot lights. Guides are editor-only and do not appear in the game view.

## Move and scale handles

Select an object in the Scene viewport and choose **Move** or **Scale** in the
editor toolbar. Drag a colored axis handle to change that axis. **World** uses
scene axes; **Local** uses the selected object's rotation. Enable **Snap** in the
viewport toolbar to use the displayed increment. Each completed drag creates one
Undo entry. Read-only projects show handles but do not allow dragging.

As you orbit, handles shorten when their axes point toward the camera. An almost
end-on handle is hidden because it has no useful screen direction; orbit slightly
to reveal it, or edit that component in the inspector. Move and Scale keep the
screen direction captured at the start of a drag so moving the pivot does not
reverse the drag. No component or script setup is required.

## Scene selection outline

In the editor Scene viewport, select a mesh to display its orange outline, then
orbit the camera around it. The outline should remain a narrow border when the
camera lines up with any object axis. No material or script setup is required.
The mesh keeps its shaded surface colors while selected; orange appears around
its visible silhouette, including holes, rather than filling its faces. Geometry
in front of the selection still hides the outline.

The current renderer expands a back-face mesh shell using camera depth and viewport
resolution, targeting roughly three pixels of padding along each object axis.
Nonuniform object scale is accounted for in world space. This is an approximate
outline: corners, perspective across large meshes, and irregular mesh shapes can
vary in thickness. Visible selected surfaces are masked before the shell is drawn
so concave or overlapping parts cannot paint orange across the selected faces.
If a selection fills the viewport with orange at a particular
orbit angle, that is a rendering fault; it is not an outline or material setting.

## Authored Highlights

1. Click a mesh or primitive in the Scene viewport. You can select objects while **Move**, **Rotate**, or **Scale** is active. Dragging a handle edits the current object.
2. In **Scene Explorer**, choose **+ Add → Highlight**. The editor adds and selects a child named **Highlight**.
3. In **Properties**, turn **Outline** and **Fill** on or off independently. Set each effect's color and transparency. Transparency goes from `0` (opaque) to `1` (invisible). **Thickness** is the outline's approximate width in viewport pixels, from `0` to `32`.
4. Save the scene. The effect appears in the Scene viewport and in Play. Undo and Redo work for creating the child and changing its properties.

By default, foreground geometry hides both the fill and the outline. Enable **Always on Top** in the Highlight's **Properties** to draw both over foreground objects, even when they fully hide the parent. For example, place a wall between the camera and a highlighted cube, then toggle **Always on Top** to compare the two modes. The editor's orange selection outline can appear alongside it. If the effect is missing, check that the Highlight is directly under a mesh or primitive and that the effect is enabled with transparency below `1`. For an outline, also check that thickness is above `0`. Use one Highlight child per object. When several are present, the renderer uses the first one in stable entity order.

## Verification

GPU tests compare actual rendered pixels for camera projection/clipping and light intensity, color, range, and direction. World tests cover component persistence, validation, and undo/redo. Runtime process tests transport the rendered scene through authenticated IPC in all three play modes and check pause, step, resume, and shutdown.

IPC generation 3 transports bounded binary pixel frames and viewport resize requests. Editor and runtime must come from the same build.
