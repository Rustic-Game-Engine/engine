//! Material response travels with the palette asset. Tracks and impact
//! particles belong to Play, never to the saved authoring document.
use super::Terrain;
use glam::Vec3;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Behavior {
    pub blades: u8,
    pub leaves: bool,
    pub wind: f32,
    pub compression: f32,
    pub footprints: bool,
    pub particles: u8,
    pub wetness: f32,
    pub translucency: f32,
    pub heat: f32,
}
impl Behavior {
    pub(super) fn disabled(&self) -> bool {
        *self == Self::default()
    }
    pub(super) fn valid(self) -> bool {
        self.blades <= 64
            && self.particles <= 16
            && (0.0..=0.25).contains(&self.compression)
            && [self.wind, self.wetness, self.translucency, self.heat]
                .iter()
                .all(|v| (0.0..=1.).contains(v))
    }
    pub(super) fn preset(id: usize) -> Self {
        let mut b = Self::default();
        match id {
            0 | 1 | 23 => {
                b.blades = if id == 1 { 10 } else { 14 };
                b.wind = 0.55;
                b.leaves = id == 1;
                b.particles = if b.leaves { 5 } else { 0 };
            }
            2 | 3 | 5 | 14 | 24 => {
                b.compression = match id {
                    14 => 0.075,
                    2 => 0.045,
                    5 => 0.02,
                    _ => 0.,
                };
                b.wetness = match id {
                    2 | 24 => 0.9,
                    5 => 0.75,
                    _ => 0.,
                };
                b.footprints = true;
                b.particles = 7;
            }
            15 | 16 => b.translucency = if id == 15 { 0.29 } else { 0.12 },
            19 => b.heat = 0.9,
            _ => {}
        }
        b
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub position: Vec3,
    pub direction: Vec3,
    pub time: f32,
    pub layer: usize,
}
impl Terrain {
    pub fn disturb(&mut self, point: Vec3, velocity: Vec3) {
        let Some(index) = self.index(point.x, point.z) else {
            return;
        };
        let c = &mut self.cells[index];
        let layer = c.ground as usize;
        let response = self.palette[layer].behavior;
        if response.disabled() || velocity.length_squared() < 0.09 || point.y > c.height + 0.05 {
            return;
        }
        if self
            .tracks
            .iter()
            .rev()
            .take_while(|t| self.time - t.time < 0.16)
            .any(|t| t.position.distance_squared(point) < 0.08)
        {
            return;
        }
        if response.compression > 0.
            && !self
                .tracks
                .iter()
                .any(|t| self.index(t.position.x, t.position.z) == Some(index))
        {
            self.cells[index].height = (self.cells[index].height - response.compression).max(-500.);
        }
        if self.tracks.len() >= 256 {
            self.tracks.remove(0);
        }
        self.tracks.push(Track {
            position: Vec3::new(point.x, self.cells[index].height, point.z),
            direction: velocity.with_y(0.).try_normalize().unwrap_or(Vec3::Z),
            time: self.time,
            layer,
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn contact_compresses_snow_once_and_expires() {
        let mut t = Terrain::default();
        let i = t.index(0., 0.).unwrap();
        t.cells[i].ground = 14;
        t.disturb(Vec3::ZERO, Vec3::X);
        t.disturb(Vec3::ZERO, Vec3::X);
        assert_eq!(t.tracks.len(), 1);
        assert!((t.cells[i].height + 0.075).abs() < 0.0001);
        t.advance(20., vec![0.; t.cells.len()]);
        assert!(t.tracks.is_empty());
    }
}
