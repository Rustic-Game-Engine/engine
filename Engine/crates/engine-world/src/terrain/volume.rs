//! Sparse one-metre samples. Each solid sample owns its exposed edges.
//! Chunks share immutable storage between scene snapshots and cache their surface nets.
use glam::{IVec3, Vec3};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, OnceLock},
};

const SIDE: i32 = 8;
const COUNT: usize = 512;
type Key = [i32; 3];
const AXES: [IVec3; 3] = [IVec3::X, IVec3::Y, IVec3::Z];

#[derive(Debug, Clone, Copy)]
pub struct Face {
    pub points: [Vec3; 4],
    pub normal: Vec3,
    pub normals: [Vec3; 4],
    pub material: u32,
}
#[derive(Debug)]
struct Chunk {
    layers: [u32; COUNT],
    mesh: OnceLock<Vec<Face>>,
}
impl Default for Chunk {
    fn default() -> Self {
        Self {
            layers: [0; COUNT],
            mesh: OnceLock::new(),
        }
    }
}
impl Clone for Chunk {
    fn clone(&self) -> Self {
        Self {
            layers: self.layers,
            mesh: OnceLock::new(),
        }
    }
}
impl PartialEq for Chunk {
    fn eq(&self, other: &Self) -> bool {
        self.layers == other.layers
    }
}
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Volume(BTreeMap<Key, Arc<Chunk>>);

type Rows = Vec<(Key, Vec<(u16, u32)>)>;
impl Serialize for Volume {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let rows: Rows = self
            .0
            .iter()
            .map(|(key, chunk)| {
                let cells = (0..512_u16)
                    .filter_map(|slot| {
                        let layer = chunk.layers[usize::from(slot)];
                        (layer != 0).then_some((slot, layer))
                    })
                    .collect();
                (*key, cells)
            })
            .collect();
        rows.serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for Volume {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let mut volume = Self::default();
        for (key, cells) in Rows::deserialize(deserializer)? {
            if key.iter().any(|coord| coord.unsigned_abs() > 100_000)
                || cells.is_empty()
                || volume.0.contains_key(&key)
            {
                return Err(D::Error::custom("invalid terrain chunk"));
            }
            let mut chunk = Chunk::default();
            for (index, layer) in cells {
                let Some(slot) = chunk.layers.get_mut(usize::from(index)) else {
                    return Err(D::Error::custom("invalid voxel index"));
                };
                if layer == 0 || *slot != 0 {
                    return Err(D::Error::custom("invalid terrain sample"));
                }
                *slot = layer;
            }
            volume.0.insert(key, Arc::new(chunk));
        }
        Ok(volume)
    }
}

fn address(point: IVec3) -> (Key, usize) {
    let key = point.div_euclid(IVec3::splat(SIDE));
    let local = point - key * SIDE;
    (
        key.to_array(),
        usize::try_from(local.x + SIDE * (local.y + SIDE * local.z)).unwrap_or_default(),
    )
}

#[derive(Clone, Copy)]
pub enum Operation {
    Add(u32),
    Subtract,
    Paint(u32),
    Replace(u32, u32),
    Smooth,
    Grow,
    Erode,
    Hollow,
}

impl Volume {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn chunk_count(&self) -> usize {
        self.0.len()
    }
    pub(super) fn valid(&self, count: usize) -> bool {
        self.0
            .values()
            .all(|chunk| chunk.layers.iter().all(|&v| v != 20 && v as usize <= count))
    }
    fn layer(&self, point: IVec3) -> u32 {
        let (key, index) = address(point);
        self.0.get(&key).map_or(0, |chunk| chunk.layers[index])
    }
    pub fn material(&self, position: Vec3) -> Option<u32> {
        self.layer(position.floor().as_ivec3()).checked_sub(1)
    }
    fn edited(&self, point: IVec3, op: Operation) -> u32 {
        let old = self.layer(point);
        match op {
            Operation::Add(layer) => layer.saturating_add(1),
            Operation::Subtract => 0,
            Operation::Paint(layer) if old != 0 => layer.saturating_add(1),
            Operation::Replace(from, to) if old.checked_sub(1) == Some(from) => {
                to.saturating_add(1)
            }
            Operation::Grow | Operation::Erode | Operation::Smooth | Operation::Hollow => {
                let mut count = 0;
                let mut adjacent = 0;
                for axis in AXES {
                    for neighbor in [point + axis, point - axis] {
                        let value = self.layer(neighbor);
                        if value != 0 {
                            count += 1;
                            adjacent = value;
                        }
                    }
                }
                match op {
                    Operation::Grow if old == 0 => adjacent,
                    Operation::Erode if count < 6 => 0,
                    Operation::Hollow if count == 6 => 0,
                    Operation::Smooth if count < 3 => 0,
                    Operation::Smooth if count > 3 && old == 0 => adjacent,
                    _ => old,
                }
            }
            _ => old,
        }
    }
    /// Stamp a bounded brush. Evaluate neighbours against a single pre-stroke snapshot.
    pub fn stamp(&mut self, center: Vec3, radius: f32, cube: bool, op: Operation) {
        self.stamp_filtered(center, radius, op, |delta| {
            cube || delta.length() <= radius.max(0.87)
        });
    }

    /// Apply a user-defined shape inside a bounded box. Coordinates are relative to its center.
    pub fn stamp_filtered(
        &mut self,
        center: Vec3,
        radius: f32,
        op: Operation,
        contains: impl Fn(Vec3) -> bool,
    ) {
        if !center.is_finite()
            || center.abs().max_element() > 799_900.
            || !(0.0..=32.).contains(&radius)
        {
            return;
        }
        let radius = radius.max(0.87);
        let lo = (center - radius).floor().as_ivec3();
        let hi = (center + radius).floor().as_ivec3();
        let mut changes = Vec::new();
        for z in lo.z..=hi.z {
            for y in lo.y..=hi.y {
                for x in lo.x..=hi.x {
                    let point = IVec3::new(x, y, z);
                    let delta = point.as_vec3() + 0.5 - center;
                    if delta.abs().max_element() > radius || !contains(delta) {
                        continue;
                    }
                    let value = self.edited(point, op);
                    if value != self.layer(point) {
                        changes.push((point, value));
                    }
                }
            }
        }
        let mut dirty = BTreeSet::new();
        for (point, value) in changes {
            let (key, index) = address(point);
            Arc::make_mut(self.0.entry(key).or_default()).layers[index] = value;
            let min = address(point - IVec3::ONE).0;
            let max = address(point + IVec3::ONE).0;
            for z in min[2]..=max[2] {
                for y in min[1]..=max[1] {
                    for x in min[0]..=max[0] {
                        dirty.insert([x, y, z]);
                    }
                }
            }
        }
        for key in dirty {
            if let Some(chunk) = self.0.get_mut(&key) {
                if chunk.layers.iter().all(|&v| v == 0) {
                    self.0.remove(&key);
                } else {
                    Arc::make_mut(chunk).mesh.take();
                }
            }
        }
    }
    // Dual vertex at the centroid of sign-changing lattice edges.
    fn vertex(&self, base: IVec3) -> (Vec3, Vec3) {
        let mut gradient = Vec3::ZERO;
        let mut sum = Vec3::ZERO;
        let mut count = 0_u8;
        for (i, axis) in AXES.into_iter().enumerate() {
            let first = AXES[(i + 1) % 3];
            let second = AXES[(i + 2) % 3];
            for offset in [IVec3::ZERO, first, second, first + second] {
                let start = base + offset;
                let inside = self.layer(start) != 0;
                if inside != (self.layer(start + axis) != 0) {
                    gradient += if inside {
                        axis.as_vec3()
                    } else {
                        -axis.as_vec3()
                    };
                    sum += offset.as_vec3() + axis.as_vec3() * 0.5;
                    count += 1;
                }
            }
        }
        (
            base.as_vec3() + 0.5 + sum / f32::from(count.max(1)),
            gradient.normalize_or_zero(),
        )
    }
    fn extract(&self, key: Key, chunk: &Chunk) -> Vec<Face> {
        let mut result = Vec::new();
        let mut vertices = BTreeMap::new();
        for slot in 0..512_u16 {
            let Some(material) = chunk.layers[usize::from(slot)].checked_sub(1) else {
                continue;
            };
            let index = i32::from(slot);
            let point = IVec3::from_array(key) * SIDE
                + IVec3::new(index % SIDE, index / SIDE % SIDE, index / (SIDE * SIDE));
            for (i, axis) in AXES.into_iter().enumerate() {
                for direction in [1, -1] {
                    if self.layer(point + direction * axis) != 0 {
                        continue;
                    }
                    let base = if direction > 0 { point } else { point - axis };
                    let first = AXES[(i + 1) % 3];
                    let second = AXES[(i + 2) % 3];
                    let mut corners = [base, base - first, base - first - second, base - second]
                        .map(|p| {
                            *vertices
                                .entry(p.to_array())
                                .or_insert_with(|| self.vertex(p))
                        });
                    if direction < 0 {
                        corners.swap(1, 3);
                    }
                    let points = corners.map(|corner| corner.0);
                    let normal = (points[2] - points[0])
                        .cross(points[3] - points[1])
                        .normalize_or_zero();
                    result.push(Face {
                        points,
                        normal,
                        normals: corners.map(|(_, n)| if n.dot(normal) > 0. { n } else { normal }),
                        material,
                    });
                }
            }
        }
        result
    }
    /// Visit only occupied samples in chunks intersecting a world-space box.
    pub fn visit(&self, low: Vec3, high: Vec3, mut visit: impl FnMut(Vec3, u32)) {
        for (&key, chunk) in &self.0 {
            let base = IVec3::from_array(key) * SIDE;
            let origin = base.as_vec3();
            if origin.cmpge(high).any() || (origin + 8.).cmple(low).any() {
                continue;
            }
            let start = (low - origin).max(Vec3::ZERO).floor().as_ivec3();
            let end = (high - origin).min(Vec3::splat(8.)).ceil().as_ivec3();
            for z in start.z..end.z {
                for y in start.y..end.y {
                    for x in start.x..end.x {
                        let point = base + IVec3::new(x, y, z);
                        if let Some(layer) = chunk.layers[address(point).1].checked_sub(1) {
                            visit(point.as_vec3(), layer);
                        }
                    }
                }
            }
        }
    }
    pub fn faces(&self) -> impl Iterator<Item = &Face> {
        self.0
            .iter()
            .flat_map(|(&key, chunk)| chunk.mesh.get_or_init(|| self.extract(key, chunk)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_boundaries_rebuild_and_round_trip() {
        let mut volume = Volume::default();
        let location = Vec3::new(-0.5, 8.5, 0.5);
        volume.stamp(location, 0.9, false, Operation::Add(7));
        assert_eq!(volume.faces().count(), 6);
        let before = volume.clone();
        volume.stamp(location + Vec3::X, 0.9, false, Operation::Add(9));
        assert_eq!(volume.chunk_count(), 2);
        assert_eq!(volume.faces().count(), 10);
        assert_eq!(before.faces().count(), 6);
        assert!(volume.faces().all(|face| face.normal.is_normalized()));
        let json = serde_json::to_string(&volume).unwrap();
        let mut restored: Volume = serde_json::from_str(&json).unwrap();
        assert_eq!(volume, restored);
        restored.stamp(location + Vec3::X, 0.9, false, Operation::Subtract);
        assert_eq!(before, restored);
        assert_eq!(restored.faces().count(), 6);
    }
    #[test]
    fn volume_tunnel_retains_roof_and_floor() {
        let mut volume = Volume::default();
        let center = Vec3::new(99.5, 12.5, -100.5);
        volume.stamp(center, 4., true, Operation::Add(1));
        for step in -5_i16..=5 {
            volume.stamp(
                center + Vec3::Z * f32::from(step),
                2.,
                false,
                Operation::Subtract,
            );
        }
        assert_eq!(volume.material(center), None);
        for offset in [-3., 3.] {
            assert_eq!(volume.material(center + Vec3::Y * offset), Some(1));
        }
        let saved = ron::to_string(&volume).unwrap();
        assert_eq!(volume, ron::from_str::<Volume>(&saved).unwrap());
    }
}
