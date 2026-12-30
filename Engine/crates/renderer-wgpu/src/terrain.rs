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
    if !terrain.valid() {
        return;
    }
    let size = terrain.size;
    let dx = terrain.spacing();
    let mut batches = terrain_batches(terrain);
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
                std::sync::Arc::make_mut(&mut batches[19].geometry),
            );
            continue;
        }
        for (i, c) in terrain.cells.iter().enumerate() {
            let batch = &mut batches[c.ground as usize];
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
    append_volume(terrain, &mut batches);
    append_spray(terrain, &mut batches);
    out.extend(
        batches
            .into_iter()
            .filter(|m| !m.geometry.indices.is_empty()),
    );
}

fn append_volume(terrain: &Terrain, batches: &mut [ViewportMesh]) {
    for face in terrain.volume.faces() {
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
fn build_water(terrain: &Terrain, levels: &[f32], bed: &[f32], mesh: &mut ViewportGeometry) {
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
                    let position = Vec3::new(px, y, pz) + terrain.wave(px, pz, depth);
                    ids[index] = vertex_index(mesh.vertices.len());
                    // Planar UVs are generated in the shader. Carry phase and optical depth.
                    mesh.vertices.push(ViewportVertex {
                        position: position.to_array(),
                        normal: [0.; 3],
                        uv: [terrain.time * terrain.speed * 0.1, depth],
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
                    if i == 19 { 0.82 } else { 1. },
                ],
                textures,
                geometry: ViewportGeometry::new(vec![], vec![]),
                reflection: if i == 19 { 0.55 } else { 0. },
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
    #[test]
    fn water_rays_reflect_the_cube() {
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
        let mut renderer = crate::SceneViewportRenderer::new(crate::BackendRequest::Auto).unwrap();
        let mut scene = crate::game_scene(&world, 1.);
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
