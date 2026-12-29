use super::{ViewportGeometry, ViewportMesh, ViewportVertex};
use engine_world::terrain::Terrain;
use glam::Vec3;

/// Batch cells by palette entry, sharing corner heights across material seams.
pub fn append_terrain(t: &Terrain, out: &mut Vec<ViewportMesh>) {
    if !t.valid() {
        return;
    }
    let n = t.size;
    let dx = t.spacing();
    let mut batches: Vec<_> = t
        .palette
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let key = u64::MAX - 100 - i as u64;
            let mut textures = g.surface.clone();
            textures.terrain_layer = (i + 1) as u8;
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
        .collect();
    let mut bed = vec![];
    for water in [false, true] {
        let mut heights = vec![0.; (n + 1) * (n + 1)];
        for z in 0..=n {
            for x in 0..=n {
                let mut sum = 0.;
                let mut count = 0;
                for row in z.saturating_sub(1)..=(n - 1).min(z) {
                    for col in x.saturating_sub(1)..=(n - 1).min(x) {
                        let i = row * n + col;
                        if water && t.cells[i].depth < 0.001 {
                            continue;
                        }
                        sum += if water { t.level(i) } else { t.cells[i].height };
                        count += 1;
                    }
                }
                heights[z * (n + 1) + x] = sum / count.max(1) as f32;
            }
        }
        if !water {
            bed.clone_from(&heights);
        }
        let h = |x: usize, z: usize| heights[z * (n + 1) + x];
        if water {
            build_water(
                t,
                &heights,
                &bed,
                std::sync::Arc::make_mut(&mut batches[19].geometry),
            );
            continue;
        }
        for (i, c) in t.cells.iter().enumerate() {
            let batch = &mut batches[usize::from(c.ground)];
            let batch = std::sync::Arc::make_mut(&mut batch.geometry);
            let base = batch.vertices.len() as u32;
            for (a, b) in [(0, 0), (0, 1), (1, 1), (1, 0)] {
                let x = i % n + a;
                let z = i / n + b;
                let normal = Vec3::new(
                    h(x.saturating_sub(1), z) - h((x + 1).min(n), z),
                    2. * dx,
                    h(x, z.saturating_sub(1)) - h(x, (z + 1).min(n)),
                )
                .normalize();
                let px = x as f32 * dx - 16.;
                let pz = z as f32 * dx - 16.;
                batch.vertices.push(ViewportVertex {
                    position: [px, h(x, z), pz],
                    normal: normal.to_array(),
                    uv: [px, pz],
                });
            }
            batch
                .indices
                .extend([base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
    if !t.particles.is_empty() {
        let mut spray = batches[19].clone();
        spray.mesh_key -= 1;
        spray.instance_key -= 1;
        spray.color = [0.85, 0.95, 1., 0.78];
        spray.textures = Default::default();
        spray.double_sided = true;
        let mut vertices = vec![];
        let mut indices = vec![];
        for p in &t.particles {
            let base = vertices.len() as u32;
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
    out.extend(
        batches
            .into_iter()
            .filter(|m| !m.geometry.indices.is_empty()),
    );
}

// Subdivide the water independently of the hydraulic grid. Edge vertices
// are shared, so waves and area-weighted normals stay continuous.
fn build_water(t: &Terrain, levels: &[f32], bed: &[f32], mesh: &mut ViewportGeometry) {
    if !t.cells.iter().any(|c| c.depth >= 0.001) {
        return;
    }
    let n = t.size;
    let div = t.subdivisions.min(256 / n);
    let stride = n * div + 1;
    let mut ids = vec![u32::MAX; stride * stride];
    for (i, c) in t.cells.iter().enumerate() {
        if c.depth < 0.001 {
            continue;
        }
        let x = i % n;
        let z = i / n;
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
                            let j: usize = row * (n + 1) + x;
                            field[j] * (1. - u) + field[j + 1] * u
                        };
                        at(z) * (1. - v) + at(z + 1) * v
                    };
                    let y = interpolate(levels);
                    let depth = (y - interpolate(bed)).max(0.);
                    let px = (x as f32 + u) * t.spacing() - 16.;
                    let pz = (z as f32 + v) * t.spacing() - 16.;
                    let position = Vec3::new(px, y, pz) + t.wave(px, pz, depth);
                    ids[index] = mesh.vertices.len() as u32;
                    // Planar UVs are generated in the shader. Carry phase and optical depth.
                    mesh.vertices.push(ViewportVertex {
                        position: position.to_array(),
                        normal: [0.; 3],
                        uv: [t.time * t.speed * 0.1, depth],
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
    for face in mesh.indices.chunks_exact(3) {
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
        .is_some_and(|t| t.ray_tracing)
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
            for face in mesh.geometry.indices.chunks_exact(3) {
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
    data[header] = (RAY_RECORDS - remaining) as f32;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn water_subdivision_shares_vertices_and_preserves_normals() {
        let mut t = Terrain::default();
        t.cells[0].depth = 1.;
        t.cells[1].depth = 1.;
        let mut meshes = vec![];
        append_terrain(&t, &mut meshes);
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
        let mut cube = EntitySnapshot::default();
        cube.primitive = Some(Primitive::Cube { size: 2. });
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
                .chunks_exact(4)
                .zip(flat.rgba8.chunks_exact(4))
                .filter(|(a, b)| {
                    // A red reflection can darken green and blue without increasing red.
                    let redness = |p: &[u8]| i16::from(p[0]) - i16::from(p[1]);
                    redness(a) > redness(b) + 5 && a[2] < b[2]
                })
                .count()
                >= 4
        );
    }
}
