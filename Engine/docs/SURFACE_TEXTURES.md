# Surface textures and PBR maps

Surface maps work on built-in primitives and imported mesh objects in the 3D editor and native Play renderer. Every map is optional. PNG, JPEG, TGA and Radiance HDR (`.hdr`) files are supported. A surface HDR map is sampled using the object's UVs; select **Sky** under **Environment** in **Scene Explorer** to set a panoramic sky.

## Keep object color independent

Set **Color** on the parent primitive or imported mesh. Material color factors and imported material tints no longer replace or multiply this color. Built-in patterns shade the selected color and add relief. A custom Base Color image supplies relief only. Use a **Texture** child for a colored image. Existing projects relying on material tints need to set the parent color or add an image overlay. Lighting, emission and reflections still affect the final pixels.

Select a Material child and open **PBR material**. Enable **PBR lighting for scalar overrides**, enable the Roughness and Metallic overrides, and compare roughness 0.15 and 0.85 under a bright light. A low value gives tighter highlights.

## Attach displacement

Select the parent, click **Properties → Add Displacement Map**, then browse for a grayscale Height image on the new child. Set **Displacement** to 0.1. Values above midgray push vertices outward. This child overrides the material height slot and scale while retaining the parent's UV controls. Use a subdivided mesh for detail. Displacement does not change collision geometry.

## Choose a built-in texture

Select a primitive or imported mesh in **Scene Explorer**. In **Properties → Texture preset**, choose **Brick** to see staggered brickwork on the object. Save the scene to keep the choice. Undo and redo work in edit mode. Each object has its own setting, including separate instances of the same asset.

The 20 options are Plastic, Wood, Brick, Concrete, Marble, Granite, Slate, Sand, Grass, Snow, Asphalt, Metal, Gold, Copper, Rust, Rubber, Leather, Fabric, Tile and Checkerboard. **Plastic** is the default for new objects and older scenes and has a fine grain.

All 20 presets generate a repeating grayscale pattern and a matching roughness map in the 3D editor and native Play. No image files are required. Try changing **Color** from red to blue on a **Brick** cube. The bricks and darker mortar change color together. Rotate the cube under a light to see the highlights vary across the surface. Color changes leave the roughness pattern in place.

A Roughness map, the green channel of a packed ORM map or a Roughness override takes priority over the generated finish. Clear those inputs to restore it. A custom Base Color image replaces only the preset pattern.

The preset stays on the mesh or primitive when you add a Material child. Select the parent to change the preset, even after adding maps. Choosing a preset preserves custom maps and Texture children. A Base Color map replaces the pattern, and an opaque Texture image can cover it. To see the pattern, clear the Base Color map and increase the Texture child's transparency. Use angled lighting to reveal relief. Imported meshes need usable UVs to show the pattern. Stop Play and open a writable scene if the dropdown is disabled.

## Add a Material for PBR maps

1. Select a primitive or imported mesh in **Scene Explorer**.
2. In Properties, click **Add Material child** or choose **+ Add → Material**.
3. Select the new **Material** child. Under **Surface material → Standard maps**, click **Browse…** or expand **Import from URL** on the map you want. Expand **Advanced maps** for the other slots.
4. Use **Clear** to empty a slot or delete the Material child to remove its effect. Map edits and child creation, movement and deletion support undo and redo.

The Material child applies to its immediate parent. Its supplied slots combine with other Material children in stable entity-ID order, and the last nonempty child's UV and intensity settings apply to the combined maps. Existing map children named **Texture** appear as **Material** when opened. Custom names and older direct maps are preserved. To edit older direct settings, add the corresponding child from **+ Add**. The editor moves those settings into the child in one undoable step.

## Add a Texture for one image

1. Select the mesh or primitive. In Properties, click **Add Texture child** or choose **+ Add → Texture**.
2. Select the new **Texture** child and click **Browse…** in the **Image** row. You can also drop one image onto the row or the child in Scene Explorer, or use **Import from URL**.
3. Use **Tint** to color the image. White preserves its original colors. **Transparency** ranges from 0 for full image coverage to 1 for the underlying material alone. The image's alpha channel also lets the underlying material show through. The parent mesh keeps its own opacity.
4. Set **UV scale** to change repetition and **UV offset** to move the image. Save the scene and check it in the viewport or Play.

A Texture overlays the immediate parent's base color and uses the parent's surface lighting. If several Texture children have an image, the last one in stable entity-ID order supplies the overlay. Move a Material or Texture child to another object in Scene Explorer or drop it onto the object's visible surface in the viewport to move its effect.

## Import from a URL

Expand **Import from URL** in the Texture's **Image** row or in a Material map row. Paste a direct HTTP or HTTPS image address such as `https://example.com/images/brick.png`, replacing the example with the address of your image, and click **Import**. The editor downloads and validates the file, then assigns it as an undoable edit.

URL downloads support PNG, JPEG, TGA and Radiance HDR and are limited to 32 MiB. For TGA, use a URL whose path ends in `.tga`. If import fails, check the editor Console and make sure the address opens the image itself. A web page or sign-in screen will fail validation.

Downloaded images and local images from outside the project are copied to `assets/textures`. The scene references the local copy and renders offline. To update an image after the original URL changes, import it again. Keep `assets` with the project when moving or distributing it.

## Drop files onto an object

Drag supported files from Explorer or the operating system onto a visible mesh surface, a Scene Explorer row, or an individual map row. Dropping onto a mesh or primitive creates or updates its Material child and selects it. Dropping onto a Material child updates its map slots. Each drop validates the supplied files before making an undoable scene edit. Editing is disabled during Play and for read-only scenes.

Names containing `normal`, `rough`, `metal`, `occlusion` or `_ao`, `height` or `displacement`, `emiss`, `clearcoat`, `transmission`, `thickness`, `sheen`, `specular` or `anisotrop` select the matching map. Compound names such as `paint_clearcoat_roughness.png` select the advanced slot first. Unrecognized names use Base Color. Each slot holds one image. For ambiguous filenames, browse or drop directly onto the intended slot.

## Map slots

| Map | Input and effect |
| --- | --- |
| Base Color (Albedo) | Legacy slot. Luminance differences supply relief on objects. Terrain uses RGB. |
| Normal | Tangent-space RGB normal, OpenGL/+Y convention. |
| Roughness | Red: black is smooth, white is rough. |
| Metallic | Red: black is dielectric, white is metallic. |
| Ambient Occlusion (AO) | Red: attenuates ambient illumination. |
| Height / Displacement | Red: vertex displacement centered at 0.5, scaled by Displacement. |
| Emissive | RGB emission multiplied by Emissive strength. |
| Clearcoat | Red: secondary glossy coating amount. |
| Clearcoat Roughness | Red: coating roughness. |
| Clearcoat Normal | RGB independent tangent-space coating normal. |
| Transmission | Red: thin-surface light transmission amount. |
| Thickness | Red: absorption thickness for transmitted light. |
| Sheen Color | RGB fabric-like grazing sheen. |
| Sheen Roughness | Red: sheen falloff. |
| Specular | Red: dielectric reflection intensity. |
| Specular Color | RGB dielectric reflection tint. |
| Anisotropy | Red/green: tangent-space direction encoded from -1..1 into 0..1; blue: strength. |

Color maps (albedo, emissive, sheen color, specular color) in PNG/JPEG/TGA decode from sRGB to linear. Scalar and normal maps remain raw data. HDR maps remain linear and preserve values above one in half-float GPU storage. HDR identifies a file's dynamic range; it does not turn an image into a complete PBR material.

**UV scale** controls repetition; **UV offset** moves the maps. All maps in a material share these settings. Imported meshes use their first UV set; primitives use generated UVs. Meshes without UVs cannot show a useful mapped surface.

## Limits and troubleshooting

- Source images are limited to 8192 × 8192 and bounded decode memory. GPU maps are resized to at most 1024 × 1024 per layer and use bilinear repeat sampling. Originals remain untouched. Mipmaps and texture streaming are not implemented.
- Height displaces existing vertices without tessellation. Use a sufficiently subdivided mesh for detail. Picking, colliders and selection outlines use the original geometry.
- Transmission and thickness approximate thin-surface transmitted lighting. They do not render refracted views of objects behind glass. Sheen, clearcoat and anisotropy are direct-light shading approximations. Emissive maps do not light other objects.
- Map edits request a new preview. To reload an image overwritten on disk, clear its slot, let the viewport refresh, and browse it again.
- If a map is missing, inspect the Inspector path and texture/preview diagnostic. Restore the file in the project or browse a replacement. Decode errors are reported before a new map is attached; renderer load failures appear in the preview diagnostic.
- If colors appear tinted, set the object's color to white. If normals look inverted, export an OpenGL/+Y normal map. For a featureless image, check the mesh's UVs and use a subdivided mesh for height maps.
- This workflow authors scene texture components. It does not add a scripting `Material.set_texture()` API, a material graph, or automatic extraction of embedded imported-model texture images.

## Reflection and shadows

Select a primitive or imported mesh and adjust **Properties → Part attributes → Reflection**. Zero preserves the existing material response. Higher values increase specular reflection up to 1. Look at the object from an angle with a light in front of it. A reflection probe provides local scenery. Outside probe coverage, the renderer approximates the surroundings with the sky color and ambient light. The slider does not create a live mirror.

For a smoother surface, select its **Material** child, open **PBR material**, enable **Override** for **Roughness** and lower the value. This section also holds the shared material source, metallic, cast and receive shadow controls. Select a light and enable **Cast shadows**. Put a cube above a plane to see its shadow. Ambient and emissive light remain visible in shadow.

## Editable mesh and texture APIs

In a scene with an active camera and a light, add a cube in view and enable **Anchored**. Copy an image to `assets/stone.png`. In **Programming**, create a JavaScript **Object Component Script**. Paste this code, save, select the cube and attach the script with **+ Add Component**. Press **Play**. The cube becomes a textured quad with two repeats on each axis.

```javascript
globalThis.behavior = {
  Start() {
    rustic.EditAttribute("DoubleSided", true);
    rustic.setEditableMesh({
      positions: [[-1,-1,0], [1,-1,0], [1,1,0], [-1,1,0]],
      tex_coords: [[0,1], [1,1], [1,0], [0,0]],
      indices: [0,1,2, 0,2,3]
    });
    const surface = rustic.getEditableMeshTextures();
    surface.maps.BaseColor = "assets/stone.png";
    surface.uv_scale = [2, 2];
    rustic.setEditableMeshTextures(surface);
    rustic.EditAttribute("Reflection", 0.35);
  }
};
```

To reshape an existing object, read a copy with `const mesh = rustic.getEditableMesh()`, change a coordinate such as `mesh.positions[0][1] += 0.2`, then call `rustic.setEditableMesh(mesh)`. Clear `mesh.normals` to `[]` to regenerate smooth normals. Use separate vertices at sharp edges or UV seams.

- Supply 3 to 65,536 finite local positions and 1 to 131,072 triangles. Each triangle uses three zero-based indices. Supply one normal and one UV per vertex or omit either array. Missing UVs default to zero. Invalid layouts leave the old mesh intact.
- Imported parts are combined in source coordinates. Writing replaces this instance with static geometry and box collision bounds. Skinning, node poses and separate part materials do not carry over. The source asset stays unchanged.
- Texture reads return the target's direct settings. A write replaces those settings. Use project-relative paths and delete a key such as `delete surface.maps.Normal` to clear a slot. Child maps take precedence. For a child override, target that child with its scene path.
- The shared attribute API uses JSON strings for `EditableMesh` and `EditableMeshTextures` and a number for `Reflection`. For example, in a Lua component's `Start` function, use `rustic.EditAttribute("EditableMeshTextures", '{"maps":{"BaseColor":"assets/stone.png"}}')`. Changes apply during Play. Check the Console for malformed geometry, invalid map names or missing files. Large meshes can exceed a script runtime's memory or execution budget.

## Agent tools

Agents can use `texture_inspect`, `texture_update` and `texture_create_child` for maps, or `environment_update` for an HDR sky. Invoke `rustic-textures` or call `texture_guide` for current instructions. See [Author HDR/PBR textures](AGENT_TEXTURES.md) for setup and complete examples.
