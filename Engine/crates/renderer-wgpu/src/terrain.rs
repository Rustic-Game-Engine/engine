mod detail;
use super::{ViewportGeometry, ViewportMesh, ViewportVertex};
use engine_world::terrain::Terrain;
use glam::Vec3;

#[expect(
    clippy::cast_possible_truncation,
    reason = "grid, subdivision and spray limits keep each mesh below 2^32 vertices"
)]
fn vertex_index(count: usize) -> u32 {
    count as u32
}

/// Batch cells by palette entry, sharing corner heights across material seams.
pub fn append_terrain(terrain: &Terrain, out: &mut Vec<ViewportMesh>) {
    append_terrain_at(terrain, out, None);
}
pub fn append_terrain_at(terrain: &Terrain, out: &mut Vec<ViewportMesh>, camera: Option<Vec3>) {
    append_with_motion(terrain, out, camera, WaterMotion::Running);
}

/// Draw authored water levels without simulating waves, even at nonzero scene time.
pub fn append_terrain_preview(
    terrain: &Terrain,
    out: &mut Vec<ViewportMesh>,
    camera: Option<Vec3>,
) {
    append_with_motion(terrain, out, camera, WaterMotion::Still);
}

#[derive(Clone, Copy)]
enum WaterMotion {
    Still,
    Running,
}

impl WaterMotion {
    fn phase(self, terrain: &Terrain) -> f32 {
        // The water shader reserves negative phase for editing. Zero is a live frame.
        match self {
            Self::Still => -1.,
            Self::Running => terrain.time * terrain.speed * 0.1,
        }
    }
}

fn append_with_motion(
    terrain: &Terrain,
    out: &mut Vec<ViewportMesh>,
    camera: Option<Vec3>,
    motion: WaterMotion,
) {
    if !terrain.valid() {
        return;
    }
    let size = terrain.size;
    let dx = terrain.spacing();
    let mut batches = terrain_batches(terrain);
    let mut damp = std::collections::BTreeMap::new();
    let mut bed = vec![];
    for water in [false, true] {
        let mut heights = vec![0.; (size + 1) * (size + 1)];
        for z in 0..=size {
            for x in 0..=size {
                let mut sum = 0.;
                let mut count = 0_u8;
                for row in z.saturating_sub(1)..=(size - 1).min(z) {
                    for col in x.saturating_sub(1)..=(size - 1).min(x) {
                        let i = row * size + col;
                        if water && terrain.cells[i].depth < 0.001 {
                            continue;
                        }
                        sum += if water {
                            terrain.level(i)
                        } else {
                            terrain.cells[i].height
                        };
                        count += 1;
                    }
                }
                heights[z * (size + 1) + x] = sum / f32::from(count.max(1));
            }
        }
        if !water {
            bed.clone_from(&heights);
        }
        let height = |x: usize, z: usize| heights[z * (size + 1) + x];
        if water {
            build_water(
                terrain,
                &heights,
                &bed,
                motion,
                std::sync::Arc::make_mut(&mut batches[19].geometry),
            );
            continue;
        }
        for (i, c) in terrain.cells.iter().enumerate() {
            let layer = c.ground as usize;
            let wet = terrain.palette[layer].behavior.wetness;
            let target = if wet > 0. && shore(terrain, i) {
                *damp.entry(layer).or_insert_with(|| {
                    let mut variant = batches[layer].clone();
                    variant.geometry = ViewportGeometry::new(vec![], vec![]);
                    variant.mesh_key = u64::MAX / 2 - layer as u64;
                    variant.instance_key = variant.mesh_key;
                    variant.reflection = wet * 0.65;
                    for component in &mut variant.color[..3] {
                        *component *= 1. - 0.32 * wet;
                    }
                    batches.push(variant);
                    batches.len() - 1
                })
            } else {
                layer
            };
            let batch = &mut batches[target];
            let batch = std::sync::Arc::make_mut(&mut batch.geometry);
            let base = vertex_index(batch.vertices.len());
            for (a, b) in [(0, 0), (0, 1), (1, 1), (1, 0)] {
                let x = i % size + a;
                let z = i / size + b;
                let normal = Vec3::new(
                    height(x.saturating_sub(1), z) - height((x + 1).min(size), z),
                    2. * dx,
                    height(x, z.saturating_sub(1)) - height(x, (z + 1).min(size)),
                )
                .normalize();
                let px = terrain.cell_edge(x);
                let pz = terrain.cell_edge(z);
                batch.vertices.push(ViewportVertex {
                    position: [px, height(x, z), pz],
                    normal: normal.to_array(),
                    uv: [px, pz],
                });
            }
            batch
                .indices
                .extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
    append_cave_water(terrain, &mut batches[19], camera, motion);
    append_volume(terrain, &mut batches, camera);
    append_spray(terrain, &mut batches);
    detail::append(terrain, &bed, camera, &mut batches);
    out.extend(
        batches
            .into_iter()
            .filter(|m| !m.geometry.indices.is_empty()),
    );
}

fn shore(t: &Terrain, i: usize) -> bool {
    let x = i % t.size;
    let z = i / t.size;
    let wet = |index: usize| t.cells[index].depth > 0.01;
    wet(i)
        || (x > 0 && wet(i - 1))
        || (x + 1 < t.size && wet(i + 1))
        || (z > 0 && wet(i - t.size))
        || (z + 1 < t.size && wet(i + t.size))
}

fn append_volume(terrain: &Terrain, batches: &mut [ViewportMesh], camera: Option<Vec3>) {
    for face in terrain
        .volume
        .stream(camera.map(|p| (p, &terrain.graphics)))
    {
        let batch = std::sync::Arc::make_mut(&mut batches[face.material as usize].geometry);
        let start = vertex_index(batch.vertices.len());
        let normal = face.normal.abs();
        for (point, smooth) in face.points.into_iter().zip(face.normals) {
            let uv = if normal.y >= normal.x.max(normal.z) {
                [point.x, point.z]
            } else if normal.x >= normal.z {
                [point.z, point.y]
            } else {
                [point.x, point.y]
            };
            batch.vertices.push(ViewportVertex {
                position: point.to_array(),
                normal: smooth.to_array(),
                uv,
            });
        }
        batch
            .indices
            // ViewportPass::Solid uses clockwise front faces.
            .extend([start, start + 2, start + 1, start, start + 3, start + 2]);
    }
}

// Emit only exposed faces. Neighbouring cells share the same wave sample
// along a full edge and waterfalls expose a vertical sheet down to the pool.
fn append_cave_water(
    t: &Terrain,
    batch: &mut ViewportMesh,
    camera: Option<Vec3>,
    motion: WaterMotion,
) {
    use glam::IVec3;
    let mesh = std::sync::Arc::make_mut(&mut batch.geometry);
    for (cell, fluid) in t.water.cells() {
        let base = cell.as_vec3();
        if fluid.amount < 0.001
            || t.blocks_water(cell)
            || camera.is_some_and(|p| p.distance(base) > t.graphics.draw_distance)
        {
            continue;
        }
        let fill = fluid.amount.min(1.);
        for dir in [
            IVec3::Y,
            IVec3::X,
            IVec3::NEG_X,
            IVec3::Z,
            IVec3::NEG_Z,
            IVec3::NEG_Y,
        ] {
            let other = t.water.get(cell + dir).amount.min(1.);
            let normal = dir.as_vec3();
            let top = dir == IVec3::Y;
            let bottom = dir == IVec3::NEG_Y;
            if (top && fill >= 1. && other > 0.)
                || (bottom && other >= 1.)
                || (dir.y == 0 && other >= fill)
            {
                continue;
            }
            let (center, u, v) = if top || bottom {
                (
                    base + Vec3::new(0.5, if top { fill } else { 0. }, 0.5),
                    Vec3::Z * 0.5,
                    Vec3::X * normal.y * 0.5,
                )
            } else {
                (
                    base + Vec3::new(0.5, fill.midpoint(other), 0.5) + normal * 0.5,
                    Vec3::Y.cross(normal) * 0.5,
                    Vec3::Y * (fill - other) * 0.5,
                )
            };
            let i = vertex_index(mesh.vertices.len());
            for mut p in [
                center - u - v,
                center + u - v,
                center + u + v,
                center - u + v,
            ] {
                if matches!(motion, WaterMotion::Running)
                    && !bottom
                    && p.y >= base.y + fill - 0.0001
                    && t.water.get(cell + IVec3::Y).amount <= 0.
                {
                    p.y += t.wave(p.x, p.z, fill).y;
                }
                mesh.vertices.push(ViewportVertex {
                    position: p.to_array(),
                    normal: normal.to_array(),
                    uv: [motion.phase(t), fill],
                });
            }
            mesh.indices.extend([i, i + 2, i + 1, i, i + 3, i + 2]);
        }
    }
}
fn append_spray(terrain: &Terrain, batches: &mut Vec<ViewportMesh>) {
    if !terrain.particles.is_empty() {
        let mut spray = batches[19].clone();
        spray.mesh_key = u64::MAX - 99;
        spray.instance_key = spray.mesh_key;
        spray.color = [0.85, 0.95, 1., 0.78];
        spray.textures = engine_world::SurfaceTextures::default();
        spray.double_sided = true;
        let mut vertices = vec![];
        let mut indices = vec![];
        for p in &terrain.particles {
            let base = vertex_index(vertices.len());
            let radius = 0.025 * (1. - 0.5 * p.age).max(0.);
            for normal in [Vec3::Y, -Vec3::Y, Vec3::X, Vec3::Z, -Vec3::X, -Vec3::Z] {
                vertices.push(ViewportVertex {
                    position: (p.position + normal * radius).to_array(),
                    normal: normal.to_array(),
                    uv: [0.; 2],
                });
            }
            for i in 0..4 {
                let a = base + 2 + i;
                let b = base + 2 + (i + 1) % 4;
                indices.extend([base, b, a, base + 1, a, b]);
            }
        }
        spray.geometry = ViewportGeometry::new(vertices, indices);
        batches.push(spray);
    }
}
// Subdivide the water independently of the hydraulic grid. Edge vertices
// are shared, so waves and area-weighted normals stay continuous.
#[expect(
    clippy::cast_precision_loss,
    reason = "subdivided grid coordinates are bounded by 256"
)]
#[expect(
    clippy::many_single_char_names,
    reason = "local grid and UV coordinates and triangle indices"
)]
fn build_water(
    terrain: &Terrain,
    levels: &[f32],
    bed: &[f32],
    motion: WaterMotion,
    mesh: &mut ViewportGeometry,
) {
    if !terrain.cells.iter().any(|c| c.depth >= 0.001) {
        return;
    }
    let size = terrain.size;
    let div = terrain.subdivisions.min(256 / size);
    let stride = size * div + 1;
    let mut ids = vec![u32::MAX; stride * stride];
    for (i, c) in terrain.cells.iter().enumerate() {
        if c.depth < 0.001 {
            continue;
        }
        let x = i % size;
        let z = i / size;
        for b in 0..=div {
            for a in 0..=div {
                let ix = x * div + a;
                let iz = z * div + b;
                let index = iz * stride + ix;
                if ids[index] == u32::MAX {
                    let u = a as f32 / div as f32;
                    let v = b as f32 / div as f32;
                    let interpolate = |field: &[f32]| {
                        let at = |row| {
                            let j: usize = row * (size + 1) + x;
                            field[j] * (1. - u) + field[j + 1] * u
                        };
                        at(z) * (1. - v) + at(z + 1) * v
                    };
                    let y = interpolate(levels);
                    let depth = (y - interpolate(bed)).max(0.);
                    let px = (x as f32 + u) * terrain.spacing() - terrain.span * 0.5;
                    let pz = (z as f32 + v) * terrain.spacing() - terrain.span * 0.5;
                    let mut position = Vec3::new(px, y, pz);
                    if matches!(motion, WaterMotion::Running) {
                        position += terrain.wave(px, pz, depth);
                    }
                    ids[index] = vertex_index(mesh.vertices.len());
                    // Planar UVs are generated in the shader. Carry phase and optical depth.
                    mesh.vertices.push(ViewportVertex {
                        position: position.to_array(),
                        normal: [0.; 3],
                        uv: [motion.phase(terrain), depth],
                    });
                }
                if a > 0 && b > 0 {
                    let [a, b, c, d] =
                        [index - stride - 1, index - 1, index, index - stride].map(|k| ids[k]);
                    mesh.indices.extend([a, c, b, a, d, c]);
                }
            }
        }
    }
    for face in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] =
            [0, 1, 2].map(|k| Vec3::from_array(mesh.vertices[face[k] as usize].position));
        let normal = (c - a).cross(b - a);
        for &i in face {
            let v = &mut mesh.vertices[i as usize];
            v.normal = (Vec3::from_array(v.normal) + normal).to_array();
        }
    }
    for vertex in &mut mesh.vertices {
        vertex.normal = Vec3::from_array(vertex.normal)
            .try_normalize()
            .unwrap_or(Vec3::Y)
            .to_array();
    }
}

// One 64-byte record per triangle or box. Keep the entire lighting block
// under the portable 16 KiB uniform limit, including the 32×16 HDR sky.
pub(super) const RAY_RECORDS: usize = 88;
pub(super) fn reflection_geometry(scene: &super::ViewportScene, data: &mut Vec<f32>) {
    let header = data.len();
    data.extend([0.; 4]);
    if !scene
        .environment
        .terrain
        .as_ref()
        .is_some_and(|terrain| terrain.ray_tracing)
        || !scene.meshes.iter().any(|m| m.textures.terrain_layer == 20)
    {
        return;
    }
    let mut remaining = RAY_RECORDS;
    for mesh in &scene.meshes {
        if remaining == 0 {
            break;
        }
        if mesh.textures.terrain_layer != 0
            || mesh.color[3] <= 0.
            || mesh.geometry.indices.is_empty()
        {
            continue;
        }
        let transform = glam::Mat4::from_cols_array(&mesh.model);
        let project = |v: &ViewportVertex| transform.transform_point3(Vec3::from_array(v.position));
        let triangles = mesh.geometry.indices.len() / 3;
        if triangles <= remaining.min(24) {
            for face in mesh.geometry.indices.as_chunks::<3>().0 {
                for &index in face {
                    let Some(vertex) = mesh.geometry.vertices.get(index as usize) else {
                        return;
                    };
                    data.extend(project(vertex).extend(0.).to_array());
                }
                data.extend(mesh.color);
                remaining -= 1;
            }
        } else {
            // Large or skinned meshes get a conservative world-space box.
            let mut low = Vec3::splat(f32::INFINITY);
            let mut high = -low;
            for vertex in &mesh.geometry.vertices {
                let p = project(vertex);
                low = low.min(p);
                high = high.max(p);
            }
            data.extend(low.extend(1.).to_array());
            data.extend(high.extend(0.).to_array());
            data.extend([0.; 4]);
            data.extend(mesh.color);
            remaining -= 1;
        }
    }
    data[header] = f32::from(u16::try_from(RAY_RECORDS - remaining).unwrap_or_default());
}

fn terrain_batches(terrain: &Terrain) -> Vec<ViewportMesh> {
    terrain
        .palette
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let key = u64::MAX - 100 - i as u64;
            let mut textures = g.surface.clone();
            textures.terrain_resolution = terrain.graphics.texture_size;
            textures.terrain_layer = u8::try_from(i + 1).unwrap_or(1);
            ViewportMesh {
                mesh_key: key,
                instance_key: key,
                model: glam::Mat4::IDENTITY.to_cols_array(),
                selected: false,
                color: [
                    g.color[0],
                    g.color[1],
                    g.color[2],
                    if i == 19 {
                        0.82
                    } else {
                        1. - g.behavior.translucency
                    },
                ],
                textures,
                geometry: ViewportGeometry::new(vec![], vec![]),
                reflection: if i == 19 {
                    0.55
                } else {
                    g.behavior.translucency
                },
                double_sided: false,
                highlight: None,
            }
        })
        .collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_edits_render_on_their_own_layer_outside_ground() {
        let mut terrain = Terrain::default();
        let position = Vec3::new(-32., 10., 48.);
        terrain.volume.stamp(
            position,
            2.,
            false,
            engine_world::terrain::volume::Operation::Add(6),
        );
        let mut meshes = Vec::new();
        append_terrain(&terrain, &mut meshes);
        let rock = meshes
            .iter()
            .find(|m| m.textures.terrain_layer == 7)
            .unwrap();
        assert!(!rock.geometry.indices.is_empty());
        for triangle in rock.geometry.indices.as_chunks::<3>().0 {
            let point = |slot: usize| {
                Vec3::from_array(rock.geometry.vertices[triangle[slot] as usize].position)
            };
            let cross = (point(1) - point(0)).cross(point(2) - point(0));
            assert!(cross.dot(point(0) - position) < 0., "inward-facing volume");
        }
        assert!(
            rock.geometry
                .vertices
                .iter()
                .all(|v| Vec3::from_array(v.position).distance(position) < 3.)
        );
        assert_eq!(
            rock.geometry.indices.len(),
            terrain.volume.faces().count() * 6
        );
    }

    #[test]
    #[expect(
        clippy::float_cmp,
        reason = "still vertices must preserve exact authored values"
    )]
    fn editor_water_preserves_ground_and_volume_levels_until_play() {
        let mut t = Terrain::default();
        t.cells[0].depth = 1.;
        t.stamp_water(
            Vec3::new(0.5, 4., 1.),
            0.,
            engine_world::terrain::fluid::WaterEdit {
                amount: Some(0.75),
                ..Default::default()
            },
            |_| true,
        );
        for time in [0., 2.] {
            t.time = time;
            let mut preview = vec![];
            append_terrain_preview(&t, &mut preview, None);
            let mut play = vec![];
            append_terrain(&t, &mut play);
            let water = |meshes: Vec<ViewportMesh>| {
                meshes
                    .into_iter()
                    .find(|m| m.textures.terrain_layer == 20)
                    .unwrap()
            };
            let still = water(preview);
            let live = water(play);
            assert_eq!(still.textures, live.textures);
            assert_eq!(still.color, live.color);
            let (ground, volume) = still.geometry.vertices.split_at(9);
            assert_eq!(volume.len(), 24);
            assert!(
                ground
                    .iter()
                    .all(|v| v.position[1] == 1. && v.uv == [-1., 1.])
            );
            assert!(
                volume
                    .iter()
                    .all(|v| matches!(v.position[1], 4. | 4.75) && v.uv == [-1., 0.75])
            );
            let (surface, cells) = live.geometry.vertices.split_at(9);
            assert!(live.geometry.vertices.iter().all(|v| v.uv[0] >= 0.));
            assert!(surface.iter().any(|v| (v.position[1] - 1.).abs() > 0.0001));
            assert!(
                cells
                    .iter()
                    .any(|v| v.position[1] > 4. && (v.position[1] - 4.75).abs() > 0.0001)
            );
        }
    }

    #[test]
    fn adjacent_cave_cells_hide_shared_face() {
        let mut t = Terrain::default();
        for x in [0.5, 1.5] {
            t.stamp_water(
                Vec3::new(x, 4., 1.),
                0.,
                engine_world::terrain::fluid::WaterEdit {
                    amount: Some(1.),
                    ..Default::default()
                },
                |_| true,
            );
        }
        let mut meshes = Vec::new();
        append_terrain(&t, &mut meshes);
        let water = meshes
            .iter()
            .find(|m| m.textures.terrain_layer == 20)
            .unwrap();
        assert_eq!(water.geometry.indices.len(), 10 * 6);
    }

    #[test]
    fn water_subdivision_shares_vertices_and_preserves_normals() {
        let mut terrain = Terrain::default();
        terrain.cells[0].depth = 1.;
        terrain.cells[1].depth = 1.;
        let mut meshes = vec![];
        append_terrain(&terrain, &mut meshes);
        let water = &meshes[1].geometry;
        assert_eq!(water.vertices.len(), 15);
        assert_eq!(water.indices.len(), 48);
        assert!(water.vertices.iter().all(|v| v.normal[1] > 0.));
    }
}

#[cfg(test)]
mod pixels {
    use super::*;
    use engine_world::{
        Camera, EntitySnapshot, LocalTransform, Primitive, SceneWorld, WorldCommand,
    };
    fn lake_scene() -> crate::ViewportScene {
        let mut world = SceneWorld::new();
        let mut terrain = Terrain::default();
        terrain.amplitude = 0.;
        for cell in &mut terrain.cells {
            cell.depth = 1.;
        }
        let mut cube = EntitySnapshot {
            primitive: Some(Primitive::Cube { size: 2. }),
            ..Default::default()
        };
        cube.local_transform.translation = Vec3::new(0., 2.5, 3.);
        cube.part_attributes.color = [1., 0., 0., 1.];
        let camera = EntitySnapshot {
            camera: Some(Camera::default()),
            local_transform: LocalTransform {
                translation: Vec3::new(0., 3., -6.),
                rotation: glam::Quat::from_rotation_x(0.35),
                ..LocalTransform::IDENTITY
            },
            ..Default::default()
        };
        world
            .apply_commands(&[
                WorldCommand::Spawn(Box::new(cube)),
                WorldCommand::Spawn(Box::new(camera)),
                WorldCommand::SetEnvironment(engine_world::SceneEnvironment {
                    enabled: true,
                    ambient_intensity: 1.,
                    terrain: Some(terrain),
                    ..Default::default()
                }),
            ])
            .unwrap();
        world.propagate_transforms();
        crate::game_scene(&world, 1.)
    }

    #[test]
    fn still_water_uses_material_without_runtime_ripples() {
        let mut renderer = crate::SceneViewportRenderer::new(crate::BackendRequest::Auto).unwrap();
        let mut scene = lake_scene();
        let terrain = scene.environment.terrain.as_mut().unwrap();
        terrain.ray_tracing = false;
        // Zero wave amplitude isolates the fragment shader at the first frame of Play.
        let running = renderer.render(64, 64, &scene).unwrap().unwrap();
        scene.meshes.retain(|m| m.textures.terrain_layer == 0);
        append_terrain_preview(
            scene.environment.terrain.as_ref().unwrap(),
            &mut scene.meshes,
            None,
        );
        let still = renderer.render(64, 64, &scene).unwrap().unwrap();
        assert!(
            still.rgba8 != running.rgba8,
            "missing runtime ripple shading"
        );
        let water = scene
            .meshes
            .iter_mut()
            .find(|m| m.textures.terrain_layer == 20)
            .unwrap();
        water.textures.base_color[3] = 0.25;
        let transparent = renderer.render(64, 64, &scene).unwrap().unwrap();
        assert!(
            still.rgba8 != transparent.rgba8,
            "water ignored material alpha"
        );
    }

    #[test]
    fn water_rays_reflect_the_cube() {
        let mut renderer = crate::SceneViewportRenderer::new(crate::BackendRequest::Auto).unwrap();
        let mut scene = lake_scene();
        let reflected = renderer.render(64, 64, &scene).unwrap().unwrap();
        scene.environment.terrain.as_mut().unwrap().ray_tracing = false;
        let flat = renderer.render(64, 64, &scene).unwrap().unwrap();
        assert!(
            reflected
                .rgba8
                .as_chunks::<4>()
                .0
                .iter()
                .zip(flat.rgba8.as_chunks::<4>().0.iter())
                .filter(|(a, b)| {
                    // A red reflection can darken green and blue without increasing red.
                    let redness = |p: &[u8; 4]| i16::from(p[0]) - i16::from(p[1]);
                    redness(a) > redness(b) + 5 && a[2] < b[2]
                })
                .count()
                >= 4
        );
    }
}
