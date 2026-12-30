//! Near-field vegetation, soft-ground tracks and contact debris. Seed each
//! patch in world space so camera motion never rearranges its blades.
use super::{Terrain, Vec3, ViewportGeometry, ViewportMesh, ViewportVertex, vertex_index};
use std::sync::Arc;

fn triangle(mesh: &mut ViewportGeometry, points: [Vec3; 3]) {
    let base = vertex_index(mesh.vertices.len());
    for p in points {
        mesh.vertices.push(ViewportVertex {
            position: p.to_array(),
            normal: Vec3::Y.to_array(),
            uv: [p.x, p.z],
        });
    }
    mesh.indices.extend([base, base + 1, base + 2]);
}
fn patch(mesh: &mut ViewportGeometry, p: Vec3, width: Vec3, length: Vec3) {
    triangle(mesh, [p - width, p + length, p + width]);
    triangle(mesh, [p + width, p - length, p - width]);
}
fn random(seed: f32) -> f32 {
    (seed.sin() * 43758.547).fract().abs()
}
fn detail_mesh(template: &ViewportMesh, key: u64, color: [f32; 4]) -> ViewportMesh {
    let mut copy = template.clone();
    copy.mesh_key = u64::MAX - key;
    copy.instance_key = copy.mesh_key;
    copy.color = color;
    copy.double_sided = true;
    copy.textures = engine_world::SurfaceTextures::default();
    copy.geometry = ViewportGeometry::new(vec![], vec![]);
    copy
}

fn tracks(t: &Terrain, details: &mut [ViewportMesh]) {
    for track in &t.tracks {
        let Some(layer) = t.palette.get(track.layer) else {
            continue;
        };
        let response = layer.behavior;
        let age = t.time - track.time;
        let p = track.position + Vec3::Y * 0.02;
        if response.footprints {
            patch(
                Arc::make_mut(&mut details[3].geometry),
                p,
                track.direction.cross(Vec3::Y) * 0.09,
                track.direction * 0.22,
            );
        }
        if age > 0.55 {
            continue;
        }
        for k in 0..response.particles {
            let angle = f32::from(k) * 2.4;
            let (x, z) = angle.sin_cos();
            let position = p + Vec3::new(x, 2.8 - 4.9 * age, z) * age * (0.6 + random(angle));
            let radius = (0.55 - age) * 0.06;
            let index = if response.leaves {
                1
            } else if layer.friction < 0.6 && response.wetness == 0. {
                4
            } else {
                2
            };
            patch(
                Arc::make_mut(&mut details[index].geometry),
                position,
                Vec3::X * radius,
                Vec3::Y * radius,
            );
        }
    }
}
pub(super) fn append(
    terrain: &Terrain,
    bed: &[f32],
    camera: Option<Vec3>,
    batches: &mut Vec<ViewportMesh>,
) {
    let mut details = [
        detail_mesh(&batches[0], 90, [0.28, 0.46, 0.12, 1.]),
        detail_mesh(&batches[0], 91, [0.52, 0.59, 0.19, 1.]),
        detail_mesh(&batches[0], 92, [0.47, 0.32, 0.18, 0.85]),
        detail_mesh(&batches[0], 93, [0.09, 0.07, 0.05, 0.34]),
        detail_mesh(&batches[0], 94, [0.95, 0.98, 1., 0.8]),
        detail_mesh(&batches[0], 95, [1., 0.3, 0.01, 1.]),
        detail_mesh(&batches[0], 96, [0.13, 0.12, 0.11, 0.2]),
    ];
    tracks(terrain, &mut details);
    let spacing = terrain.spacing();
    for (cell_id, cell) in terrain.cells.iter().enumerate() {
        let response = terrain.palette[cell.ground as usize].behavior;
        if cell.depth > 0.05 || (response.blades == 0 && response.heat <= 0.) {
            continue;
        }
        let x = cell_id % terrain.size;
        let z = cell_id / terrain.size;
        let corner = Vec3::new(terrain.cell_edge(x), cell.height, terrain.cell_edge(z));
        if camera.is_some_and(|p| p.distance_squared(corner) > 32. * 32.) {
            continue;
        }
        let seed = corner.x * 13.9 + corner.z * 49.71;
        if response.heat > 0. {
            let age = (terrain.time * 0.7 + random(seed)).fract();
            let pos = corner
                + Vec3::new(
                    random(seed + 1.) * spacing,
                    age * 1.6,
                    random(seed + 2.) * spacing,
                );
            let r = 0.025 * response.heat;
            patch(
                Arc::make_mut(&mut details[5].geometry),
                pos,
                Vec3::X * r,
                Vec3::Y * r * 2.,
            );
            patch(
                Arc::make_mut(&mut details[6].geometry),
                pos + Vec3::Y * 0.15,
                Vec3::X * r * age * 8.,
                Vec3::Y * r * age * 10.,
            );
        }
        if response.blades == 0 {
            continue;
        }
        let deflection = terrain
            .tracks
            .iter()
            .rev()
            .take_while(|a| terrain.time - a.time < 1.)
            .find(|a| {
                a.position
                    .distance(corner + Vec3::new(0.5, 0., 0.5) * spacing)
                    < spacing
            })
            .map_or(Vec3::ZERO, |a| {
                a.direction * (1. - (terrain.time - a.time)) * 0.18
            });
        for blade in 0..response.blades {
            let phase = seed + f32::from(blade) * 1.175;
            let (across, along) = (random(phase + 1.), random(phase + 2.));
            let index = z * (terrain.size + 1) + x;
            let row = |j| bed[j] * (1. - across) + bed[j + 1] * across;
            let pos = Vec3::new(
                corner.x + spacing * across,
                row(index) * (1. - along) + row(index + terrain.size + 1) * along - 0.015,
                corner.z + spacing * along,
            );
            let height = (0.10 + 0.16 * random(phase + 4.)) * (1. - deflection.length() * 3.);
            let wind =
                response.wind * (terrain.time * 2.5 + pos.x * 0.97 + pos.z * 0.6).sin() * 0.08;
            let tip = pos + Vec3::new(wind, height, wind * 0.35) + deflection;
            let width = Vec3::new(phase.cos(), 0., phase.sin())
                * if response.leaves { 0.055 } else { 0.014 };
            let mesh = Arc::make_mut(&mut details[usize::from(blade % 2)].geometry);
            if response.leaves {
                patch(mesh, (tip + pos) * 0.5, width, (tip - pos) * 0.5);
            } else {
                triangle(mesh, [pos - width, pos + width, tip]);
            }
        }
    }
    batches.extend(details);
}
