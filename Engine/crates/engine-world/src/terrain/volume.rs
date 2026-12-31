//! Sparse one-metre samples. Each solid sample owns its exposed edges.
//! Chunks share immutable storage between scene snapshots and cache their surface nets.
use glam::{IVec3, Vec3};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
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
// Sparse and uniform chunks spend most of their lifetime as runs. The page
// changes representation without changing scene identity or the save format.
#[derive(Debug)]
enum Samples {
    Runs(Box<[(u16, u32)]>),
    Dense(Box<[u32; COUNT]>),
}
impl Samples {
    fn get(&self, slot: usize) -> u32 {
        match self {
            Self::Dense(data) => data[slot],
            Self::Runs(runs) => runs[runs.partition_point(|(end, _)| usize::from(*end) <= slot)].1,
        }
    }
    fn expand(&self) -> Box<[u32; COUNT]> {
        match self {
            Self::Dense(data) => data.clone(),
            Self::Runs(runs) => {
                let mut data = Box::new([0; COUNT]);
                let mut start = 0;
                for &(end, value) in runs {
                    data[start..usize::from(end)].fill(value);
                    start = usize::from(end);
                }
                data
            }
        }
    }
    fn pack(&mut self) {
        let Self::Dense(data) = self else { return };
        let mut runs = Vec::new();
        for index in 1..=512_u16 {
            let i = usize::from(index);
            if i == COUNT || data[i] != data[i - 1] {
                runs.push((index, data[i - 1]));
                if runs.len() >= COUNT / 2 {
                    return;
                }
            }
        }
        *self = Self::Runs(runs.into_boxed_slice());
    }
    fn dense(&mut self) -> &mut [u32; COUNT] {
        if matches!(self, Self::Runs(_)) {
            *self = Self::Dense(self.expand());
        }
        match self {
            Self::Dense(data) => data,
            Self::Runs(_) => unreachable!(),
        }
    }
}
#[derive(Debug)]
struct Page(std::sync::RwLock<Samples>);
impl Page {
    fn read(&self) -> std::sync::RwLockReadGuard<'_, Samples> {
        self.0
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn writable(&mut self) -> &mut [u32; COUNT] {
        self.0
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .dense()
    }
    fn set_resident(&self, resident: bool) {
        let mut page = self
            .0
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if resident {
            page.dense();
        } else {
            page.pack();
        }
    }
    fn valid(&self, count: usize) -> bool {
        let valid = |v: u32| v != 20 && v as usize <= count;
        match &*self.read() {
            Samples::Runs(runs) => runs.iter().all(|&(_, v)| valid(v)),
            Samples::Dense(data) => data.iter().copied().all(valid),
        }
    }
}
impl Default for Page {
    fn default() -> Self {
        Self(Samples::Dense(Box::new([0; COUNT])).into())
    }
}
impl Clone for Page {
    fn clone(&self) -> Self {
        Self(Samples::Dense(self.read().expand()).into())
    }
}
impl PartialEq for Page {
    fn eq(&self, other: &Self) -> bool {
        let left = self.read().expand();
        let right = other.read();
        left.iter()
            .enumerate()
            .all(|(slot, value)| *value == right.get(slot))
    }
}
#[derive(Debug, Default)]
struct Chunk {
    layers: Page,
    mesh: Mutex<Option<(u8, Arc<[Face]>)>>,
}
impl Clone for Chunk {
    fn clone(&self) -> Self {
        Self {
            layers: self.layers.clone(),
            mesh: Mutex::default(),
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
                let samples = chunk.layers.read();
                let cells = (0..512_u16)
                    .filter_map(|slot| {
                        let layer = samples.get(usize::from(slot));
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
                let Some(slot) = chunk.layers.writable().get_mut(usize::from(index)) else {
                    return Err(D::Error::custom("invalid voxel index"));
                };
                if layer == 0 || *slot != 0 {
                    return Err(D::Error::custom("invalid terrain sample"));
                }
                *slot = layer;
            }
            chunk.layers.set_resident(false);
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
        self.0.values().all(|chunk| chunk.layers.valid(count))
    }
    fn layer(&self, point: IVec3) -> u32 {
        let (key, index) = address(point);
        self.0
            .get(&key)
            .map_or(0, |chunk| chunk.layers.read().get(index))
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
            Arc::make_mut(self.0.entry(key).or_default())
                .layers
                .writable()[index] = value;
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
                if Arc::make_mut(chunk)
                    .layers
                    .writable()
                    .iter()
                    .all(|&v| v == 0)
                {
                    self.0.remove(&key);
                } else {
                    Arc::make_mut(chunk).mesh = Mutex::default();
                    chunk.layers.set_resident(false);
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
            let Some(material) = chunk.layers.read().get(usize::from(slot)).checked_sub(1) else {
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
                        if let Some(layer) =
                            chunk.layers.read().get(address(point).1).checked_sub(1)
                        {
                            visit(point.as_vec3(), layer);
                        }
                    }
                }
            }
        }
    }
    pub fn faces(&self) -> impl Iterator<Item = Face> {
        self.stream(None)
    }

    /// Samples remain authoritative. Only resident chunks retain derived mesh data.
    /// The preload band warms approaching chunks without submitting them for drawing.
    pub fn stream<'a>(
        &'a self,
        view: Option<(Vec3, &'a super::Graphics)>,
    ) -> impl Iterator<Item = Face> + 'a {
        self.0
            .iter()
            .filter_map(move |(&key, chunk)| {
                let base = IVec3::from_array(key).as_vec3() * 8.;
                let mut cache = chunk
                    .mesh
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut visible = true;
                let mut lod = 0;
                if let Some((camera, settings)) = view {
                    let distance = camera.distance(camera.clamp(base, base + 8.));
                    if distance > settings.draw_distance + settings.preload {
                        if cache.take().is_some() {
                            chunk.layers.set_resident(false);
                        }
                        return None;
                    }
                    visible = distance <= settings.draw_distance;
                    lod = u8::from(distance > settings.detail_distance)
                        + u8::from(distance > settings.detail_distance * 2.);
                }
                if cache.as_ref().is_none_or(|(level, _)| *level != lod) {
                    chunk.layers.set_resident(true);
                    let mut faces = self.extract(key, chunk);
                    if lod != 0 {
                        simplify(&mut faces, base, lod);
                    }
                    *cache = Some((lod, faces.into()));
                }
                cache
                    .as_ref()
                    .filter(|_| visible)
                    .map(|(_, faces)| faces.clone())
            })
            .flat_map(|faces| (0..faces.len()).map(move |i| faces[i]))
    }

    pub fn resident_chunks(&self) -> usize {
        self.0
            .values()
            .filter(|chunk| chunk.mesh.lock().is_ok_and(|cache| cache.is_some()))
            .count()
    }
}

// Cluster nearby dual vertices on the same side of a surface. Lock the outer
// lattice ring so adjacent chunks share identical vertices at every LOD.
fn simplify(faces: &mut Vec<Face>, base: Vec3, lod: u8) {
    let width = if lod == 1 { 2. } else { 4. };
    let mut vertices = BTreeMap::new();
    for face in faces.iter_mut() {
        for (point, n) in face.points.iter_mut().zip(face.normals) {
            let local = *point - base;
            if local.min_element() <= 1. || local.max_element() >= 7. {
                continue;
            }
            let axis = n.abs().max_position();
            let key = (
                (local / width).floor().as_ivec3().to_array(),
                axis,
                n[axis].is_sign_negative(),
            );
            *point = *vertices.entry(key).or_insert(*point);
        }
    }
    faces.retain(|face| {
        let [a, b, c, d] = face.points;
        (b - a).cross(c - a).length_squared() + (d - a).cross(c - a).length_squared() > 1e-10
    });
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
    fn stream_releases_distant_meshes_and_preserves_boundary() {
        let mut volume = Volume::default();
        volume.stamp(Vec3::splat(4.), 3., false, Operation::Add(1));
        let settings = super::super::Graphics {
            detail_distance: 8.,
            draw_distance: 64.,
            preload: 16.,
            ..Default::default()
        };
        let count = |x| volume.stream(Some((Vec3::X * x, &settings))).count();
        let cold = ron::to_string(&volume).unwrap();
        let fine = count(0.);
        assert_eq!(ron::to_string(&volume).unwrap(), cold);
        assert!(count(40.) < fine);
        assert_eq!(count(80.), 0);
        assert_eq!(volume.resident_chunks(), 1);
        assert_eq!(count(100.), 0);
        assert_eq!(volume.resident_chunks(), 0);
        assert!(
            volume
                .0
                .values()
                .all(|chunk| matches!(*chunk.layers.read(), Samples::Runs(_)))
        );
        assert_eq!(ron::to_string(&volume).unwrap(), cold);
        assert_eq!(count(0.), fine);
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
