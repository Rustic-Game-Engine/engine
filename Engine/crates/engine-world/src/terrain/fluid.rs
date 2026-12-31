//! Sparse one cubic metre control volumes. Cells transfer a bounded amount
//! through open faces. Solid samples never receive flux, even below a roof.
use super::Terrain;
use glam::{IVec3, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
type Key = [i32; 3];
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fluid {
    pub amount: f32,
    pub rate: f32,
    pub remaining: Option<f32>,
    #[serde(skip)]
    pub velocity: Vec3,
    #[serde(skip)]
    occupied: f32,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Water(BTreeMap<Key, Fluid>);
impl Serialize for Water {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(&self.0)
    }
}
impl<'de> Deserialize<'de> for Water {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut cells = BTreeMap::new();
        for (p, value) in Vec::<(Key, Fluid)>::deserialize(d)? {
            if cells.insert(p, value).is_some() {
                return Err(serde::de::Error::custom("duplicate fluid cell"));
            }
        }
        Ok(Self(cells))
    }
}
const SIDES: [IVec3; 4] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];
fn in_world(p: IVec3) -> bool {
    p.y >= -512 && p.to_array().iter().all(|v| v.unsigned_abs() <= 800_000)
}
impl Water {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn get(&self, p: IVec3) -> Fluid {
        self.0.get(&p.to_array()).copied().unwrap_or_default()
    }
    pub fn cells(&self) -> impl Iterator<Item = (IVec3, Fluid)> + '_ {
        self.0.iter().map(|(k, v)| (IVec3::from_array(*k), *v))
    }
    pub(super) fn valid(&self) -> bool {
        self.cells().all(|(p, c)| {
            in_world(p)
                && c.amount.is_finite()
                && c.amount >= 0.
                && c.rate.abs() <= 10.
                && c.remaining.is_none_or(|r| (0.0..=10000.).contains(&r))
        })
    }
    /// Occupied volume raises pressure but is excluded from conserved mass.
    pub fn displacement(&mut self, occupied: &BTreeMap<[i32; 3], f32>) {
        for (key, c) in &mut self.0 {
            c.occupied = occupied.get(key).copied().unwrap_or_default().clamp(0., 1.);
        }
    }

    pub fn volume(&self) -> f64 {
        self.0.values().map(|c| f64::from(c.amount)).sum()
    }
}
#[derive(Clone, Copy, Debug, Default)]
pub struct WaterEdit {
    pub amount: Option<f32>,
    pub rate: Option<f32>,
    pub budget: Option<f32>,
}
impl Terrain {
    /// The field acts as bedrock only within its horizontal bounds. Below
    /// ground, lower the bed first, then sculpt the cave roof with solids.
    pub fn blocks_water(&self, p: IVec3) -> bool {
        let center = p.as_vec3() + 0.5;
        !in_world(p)
            || self.volume.material(center).is_some()
            || self
                .index(center.x, center.z)
                .is_some_and(|i| self.cells[i].height > center.y)
    }
    pub fn stamp_water(
        &mut self,
        center: Vec3,
        radius: f32,
        edit: WaterEdit,
        include: impl Fn(Vec3) -> bool,
    ) {
        if !center.is_finite()
            || center.abs().max_element() > 799_900.
            || !(0.0..=32.).contains(&radius)
        {
            return;
        }
        let low = (center - radius).floor().as_ivec3();
        let high = (center + radius).floor().as_ivec3();
        for x in low.x..=high.x {
            for y in low.y..=high.y {
                for z in low.z..=high.z {
                    let p = IVec3::new(x, y, z);
                    if !include(p.as_vec3() + 0.5 - center) || !in_world(p) {
                        continue;
                    }
                    if edit.amount == Some(0.) && edit.rate == Some(0.) {
                        self.water.0.remove(&p.to_array());
                        continue;
                    }
                    if self.blocks_water(p) {
                        continue;
                    }
                    let cell = self.water.0.entry(p.to_array()).or_default();
                    if let Some(amount) = edit.amount {
                        cell.amount = amount;
                    }
                    if let Some(rate) = edit.rate {
                        cell.rate = rate;
                        cell.remaining = edit.budget;
                    }
                }
            }
        }
    }
    pub(super) fn advance_volume_water(&mut self, dt: f32) {
        if self.water.is_empty() {
            return;
        }
        let mut next = Water::default();
        for (p, mut cell) in self.water.cells() {
            let blocked = self.blocks_water(p);
            if !blocked {
                let change = (cell.rate * dt).max(-cell.amount);
                let change = if let Some(r) = &mut cell.remaining {
                    let actual = change.abs().min(*r);
                    *r -= actual;
                    actual.copysign(change)
                } else {
                    change
                };
                cell.amount += change;
            }
            let origin = next.0.entry(p.to_array()).or_default();
            origin.occupied = cell.occupied;
            origin.rate = cell.rate;
            origin.remaining = cell.remaining;
            if cell.amount <= 0. {
                continue;
            }
            let mut left = cell.amount;
            let mut send = |dir: IVec3, wanted: f32, remaining: &mut f32| {
                let dest = p + dir;
                if wanted <= 0. || *remaining <= 0. || self.blocks_water(dest) {
                    return;
                }
                let transfer = wanted.min(*remaining);
                *remaining -= transfer;
                let target = next.0.entry(dest.to_array()).or_default();
                target.amount += transfer;
                target.velocity += dir.as_vec3() * transfer;
            };
            // Gravity, then lateral equalisation, then pressure relief. Each
            // debit credits exactly one destination. Trapped water is retained.
            let neighbor = self.water.get(p - IVec3::Y);
            let below = neighbor.amount + neighbor.occupied;
            send(IVec3::NEG_Y, (1. - below).min(9.81 * dt), &mut left);
            let head = left + cell.occupied;
            // A falling column has no horizontal pressure until it is backed
            // by terrain or a nearly full cell. Keep free falls coherent.
            let supported = below >= 0.995 || self.blocks_water(p - IVec3::Y);
            let lateral = if supported { (dt * 3.).min(0.249) } else { 0. };
            for dir in SIDES {
                let adj = self.water.get(p + dir);
                let other = adj.amount + adj.occupied;
                let flux = if blocked {
                    head
                } else {
                    (head - other - 0.002).max(0.) * lateral
                };
                send(dir, flux, &mut left);
            }
            send(
                IVec3::Y,
                if blocked {
                    left
                } else if supported {
                    (left + cell.occupied - 1.).max(0.)
                } else {
                    0.
                },
                &mut left,
            );
            next.0.entry(p.to_array()).or_default().amount += left;
        }
        next.0.retain(|_, c| {
            c.velocity = (c.velocity / (dt * c.amount.max(0.001))).clamp_length_max(12.);
            c.amount > 0. || c.rate.abs() > 0.
        });
        self.water = next;
    }
}
#[cfg(test)]
mod tests {
    use super::super::volume::Operation;
    use super::*;
    #[test]
    fn terrain_waterfall_does_not_form_suspended_sheets() {
        let mut t = Terrain::default();
        t.stamp_water(
            Vec3::new(0.5, 5.5, 0.5),
            0.,
            WaterEdit {
                amount: Some(1.),
                ..Default::default()
            },
            |_| true,
        );
        for _ in 0..120 {
            t.advance_volume_water(1. / 120.);
            assert!(
                t.water
                    .cells()
                    .all(|(p, _)| p.y == 0 || (p.x == 0 && p.z == 0))
            );
        }
        assert!(t.water.get(IVec3::X).amount > 0.);
        assert!((t.water.volume() - 1.).abs() < 1e-5);
    }
    #[test]
    fn water_falls_and_flows_under_roof_after_opening_barrier() {
        let mut t = Terrain::default();
        let origin = Vec3::new(0.5, 4.5, 0.5);
        t.volume.stamp(origin, 4., true, Operation::Add(6));
        for x in -2_i16..=2 {
            if x != 0 {
                t.volume.stamp(
                    origin + Vec3::X * f32::from(x),
                    0.87,
                    true,
                    Operation::Subtract,
                );
            }
        }
        let start = origin - Vec3::X * 2. + Vec3::Y;
        t.volume.stamp(start, 0.87, true, Operation::Subtract);
        t.stamp_water(
            start,
            0.,
            WaterEdit {
                amount: Some(1.),
                ..Default::default()
            },
            |_| true,
        );
        for _ in 0..60 {
            t.advance_volume_water(1. / 60.);
        }
        assert!(t.water.get(IVec3::new(-2, 4, 0)).amount > 0.4);
        assert_eq!(t.water.get(IVec3::new(1, 4, 0)).amount.to_bits(), 0);
        t.volume.stamp(origin, 0.87, true, Operation::Subtract);
        for _ in 0..240 {
            t.advance_volume_water(1. / 60.);
        }
        assert!(t.water.get(IVec3::new(1, 4, 0)).amount > 0.1);
        assert!((t.water.volume() - 1.).abs() < 1e-5);
        let data = ron::to_string(&t).unwrap();
        let saved = ron::from_str::<Terrain>(&data).unwrap();
        assert!((saved.water.volume() - 1.).abs() < 1e-5);
    }
    #[test]
    fn displaced_water_pushes_up_a_closed_shaft() {
        let mut t = Terrain::default();
        let origin = Vec3::splat(0.5);
        t.volume.stamp(origin, 2., true, Operation::Add(2));
        for y in [0., 1.] {
            t.volume
                .stamp(origin + Vec3::Y * y, 0.87, true, Operation::Subtract);
        }
        t.stamp_water(
            origin,
            0.,
            WaterEdit {
                amount: Some(1.),
                ..Default::default()
            },
            |_| true,
        );
        t.water.displacement(&BTreeMap::from([([0, 0, 0], 0.4)]));
        t.advance_volume_water(1. / 60.);
        assert!((t.water.get(IVec3::Y).amount - 0.4).abs() < 1e-5);
        assert!((t.water.volume() - 1.).abs() < 1e-5);
    }
    #[test]
    fn finite_cave_source_and_drain() {
        let mut t = Terrain::default();
        let pos = Vec3::splat(0.5);
        t.volume.stamp(pos, 1.5, true, Operation::Add(2));
        t.volume.stamp(pos, 0.87, true, Operation::Subtract);
        for rate in [1., -1.] {
            t.stamp_water(
                pos,
                0.,
                WaterEdit {
                    rate: Some(rate),
                    budget: Some(0.5),
                    amount: None,
                },
                |_| true,
            );
            for _ in 0..80 {
                t.advance_volume_water(0.02);
            }
            assert!((t.water.volume() - if rate > 0. { 0.5 } else { 0. }).abs() < 1e-5);
        }
    }
}
