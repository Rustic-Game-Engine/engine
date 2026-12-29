//! A bounded height field. Coordinates are metres, Y is up, the grid spans 32 m.
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ground {
    pub name: String,
    pub color: [f32; 3],
    pub surface: crate::SurfaceTextures,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    pub height: f32,
    pub ground: u8,
    pub depth: f32,
    /// Continuous inflow in metres per second over this cell.
    pub source: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Terrain {
    pub subdivisions: usize,
    pub steepness: f32,
    pub ray_tracing: bool,
    pub spray: bool,
    #[serde(skip)]
    pub particles: Vec<Droplet>,
    pub size: usize,
    pub cells: Vec<Cell>,
    pub palette: Vec<Ground>,
    pub amplitude: f32,
    pub wavelength: f32,
    pub speed: f32,
    #[serde(skip)]
    pub time: f32,
    #[serde(skip)]
    flow: Vec<[f32; 2]>,
    #[serde(skip)]
    pub occupied: Vec<f32>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Droplet {
    pub position: glam::Vec3,
    pub velocity: glam::Vec3,
    pub age: f32,
}
impl Default for Terrain {
    fn default() -> Self {
        use crate::TexturePreset::*;
        let presets = [
            Grass, Grass, Grass, Concrete, Concrete, Sand, Granite, Granite, Slate, Slate, Sand,
            Concrete, Snow, Marble, Asphalt, Marble, Wood, Wood, Snow, Plastic,
        ];
        let palette = [
            ("Grass", 0x58743a, 0.85),
            ("Meadow", 0x90a451, 0.8),
            ("Moss", 0x44512c, 0.9),
            ("Soil", 0x684933, 0.94),
            ("Mud", 0x44352b, 0.28),
            ("Sand", 0xd5b980, 0.72),
            ("Gravel", 0x928578, 0.8),
            ("Granite", 0x76777a, 0.55),
            ("Basalt", 0x363639, 0.68),
            ("Slate", 0x596270, 0.42),
            ("Sandstone", 0xba7c52, 0.8),
            ("Clay", 0x93482e, 0.7),
            ("Snow", 0xe7f1fc, 0.78),
            ("Ice", 0xb1dce7, 0.12),
            ("Ash", 0x565353, 0.9),
            ("Limestone", 0xbdb69c, 0.65),
            ("Peat", 0x332720, 0.92),
            ("Forest floor", 0x544329, 0.85),
            ("Salt", 0xdad6ca, 0.6),
            ("Water", 0x207b91, 0.08),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, rgb, roughness))| Ground {
            name: name.into(),
            color: [16, 8, 0].map(|shift| (((rgb >> shift) & 255) as f32 / 255.).powf(2.2)),
            surface: crate::SurfaceTextures {
                preset: presets[i],
                pbr: true,
                roughness: Some(roughness),
                ..Default::default()
            },
        })
        .collect();
        Self {
            size: 32,
            subdivisions: 2,
            steepness: 0.65,
            ray_tracing: true,
            spray: true,
            particles: vec![],
            cells: vec![Cell::default(); 1024],
            palette,
            amplitude: 0.03,
            wavelength: 5.,
            speed: 1.5,
            time: 0.,
            flow: vec![],
            occupied: vec![],
        }
    }
}
impl Terrain {
    pub fn valid(&self) -> bool {
        matches!(self.subdivisions, 1 | 2 | 4)
            && (0.0..=1.).contains(&self.steepness)
            && matches!(self.size, 16 | 32 | 64 | 128)
            && self.cells.len() == self.size * self.size
            && self.palette.len() == 20
            && self.palette.iter().all(|g| {
                g.name.len() <= 256
                    && g.surface.validate().is_ok()
                    && g.color.iter().all(|v| (0.0..=1.).contains(v))
            })
            && self.cells.iter().all(|c| {
                c.ground < 19
                    && c.height.abs() <= 500.
                    && (0.0..=1000.).contains(&c.depth)
                    && (0.0..=10.).contains(&c.source)
            })
            && (0.0..=2.).contains(&self.amplitude)
            && (0.5..=50.).contains(&self.wavelength)
            && (0.0..=20.).contains(&self.speed)
    }
    pub fn resize(&mut self, n: usize) {
        if !matches!(n, 16 | 32 | 64 | 128) {
            return;
        }
        let old = self.size;
        self.cells = (0..n * n)
            .map(|i| self.cells[(i / n * old / n) * old + i % n * old / n])
            .collect();
        self.size = n;
        self.flow.clear();
        self.occupied.clear();
    }
    pub fn spacing(&self) -> f32 {
        32. / self.size as f32
    }
    pub fn index(&self, x: f32, z: f32) -> Option<usize> {
        if !(-16.0..16.).contains(&x) || !(-16.0..16.).contains(&z) {
            return None;
        }
        let axis = |v: f32| (((v + 16.) / self.spacing()) as usize).min(self.size - 1);
        Some(axis(z) * self.size + axis(x))
    }
    pub fn level(&self, i: usize) -> f32 {
        let c = self.cells[i];
        c.height + c.depth + self.occupied.get(i).copied().unwrap_or(0.)
    }
    /// Gerstner orbital displacement. Limit kA horizontally to avoid overturning
    /// and taper both components in shallow water.
    pub fn wave(&self, x: f32, z: f32, depth: f32) -> glam::Vec3 {
        let mut sum = glam::Vec3::ZERO;
        let amplitude = self.amplitude.min(depth.max(0.) * 0.45);
        for (angle, ratio, weight) in [
            (0.33_f32, 1_f32, 0.57_f32),
            (1.8, 0.56, 0.28),
            (-0.7, 0.28, 0.15),
        ] {
            let (dz, dx) = angle.sin_cos();
            let k = std::f32::consts::TAU / (self.wavelength * ratio);
            let phase = k * (dx * x + dz * z - self.time * self.speed * ratio.sqrt());
            let (s, c) = phase.sin_cos();
            let lateral = self.steepness * amplitude.min(0.85 / k) * c;
            sum += glam::Vec3::new(lateral * dx, amplitude * s, lateral * dz) * weight;
        }
        sum
    }
    pub fn surface(&self, i: usize) -> f32 {
        let x = ((i % self.size) as f32 + 0.5) * self.spacing() - 16.;
        let z = ((i / self.size) as f32 + 0.5) * self.spacing() - 16.;
        // Invert horizontal displacement to sample the crest at a fixed world point.
        let mut d = glam::Vec3::ZERO;
        for _ in 0..3 {
            d = self.wave(x - d.x, z - d.z, self.cells[i].depth);
        }
        self.level(i) + d.y
    }

    fn update_spray(&mut self, dt: f32, occupied: &[f32]) {
        if !self.spray {
            self.particles.clear();
            return;
        }
        let mut particles = std::mem::take(&mut self.particles);
        particles.retain_mut(|p| {
            p.age += dt;
            p.velocity.y -= 9.81 * dt;
            p.position += p.velocity * dt;
            p.age < 2.
                && self
                    .index(p.position.x, p.position.z)
                    .is_some_and(|i| p.position.y > self.level(i))
        });
        for (i, &height) in occupied.iter().enumerate() {
            if particles.len() >= 512 {
                break;
            }
            let impact = (height - self.occupied.get(i).copied().unwrap_or(0.)) / dt;
            if impact < 0.45 || self.cells[i].depth < 0.02 {
                continue;
            }
            let x = ((i % self.size) as f32 + 0.5) * self.spacing() - 16.;
            let z = ((i / self.size) as f32 + 0.5) * self.spacing() - 16.;
            let speed = impact.min(6.);
            for j in 0..(1 + (speed * 0.6) as usize).min(512 - particles.len()) {
                let angle = (i * 7 + j) as f32 * 2.4 + self.time * 39.;
                let (s, c) = angle.sin_cos();
                let position = glam::Vec3::new(x, self.surface(i) + 0.06 + height.min(0.15), z);
                particles.push(Droplet {
                    position,
                    velocity: glam::Vec3::new(c * 0.5, 0.65 + 0.2 * s, s * 0.5) * speed,
                    age: 0.,
                });
            }
        }
        self.particles = particles;
    }
    /// Average the two face discharges along each axis to get current velocity.
    pub fn current(&self, i: usize) -> glam::Vec3 {
        let Some([east, south]) = self.flow.get(i).copied() else {
            return glam::Vec3::ZERO;
        };
        let west = if i % self.size == 0 {
            0.
        } else {
            self.flow[i - 1][0]
        };
        let north = if i < self.size {
            0.
        } else {
            self.flow[i - self.size][1]
        };
        (glam::Vec3::new(east + west, 0., south + north) / (2. * self.cells[i].depth.max(0.01)))
            .clamp_length_max(15.)
    }
    /// Damped shallow-water flux across each +X/+Z face. Cap outgoing volume
    /// per face so four neighbours together cannot drain more than a cell holds.
    pub fn advance(&mut self, dt: f32, occupied: Vec<f32>) {
        if !dt.is_finite() || dt <= 0. || occupied.len() != self.cells.len() {
            return;
        }
        self.time += dt;
        self.update_spray(dt, &occupied);
        self.occupied = occupied;
        self.flow.resize(self.cells.len(), [0.; 2]);
        let mut change = vec![0.; self.cells.len()];
        let dx = self.spacing();
        for (i, c) in self.cells.iter().enumerate() {
            change[i] += c.source * dt;
            for (axis, j) in [i + 1, i + self.size].into_iter().enumerate() {
                if j >= self.cells.len() || (axis == 0 && j % self.size == 0) {
                    continue;
                }
                let b = self.cells[j];
                let floor = c.height.max(b.height);
                let left = (c.height + c.depth + self.occupied[i] - floor).max(0.);
                let right = (b.height + b.depth + self.occupied[j] - floor).max(0.);
                let q = &mut self.flow[i][axis];
                let accel = 9.81 * (left - right) * (0.5 * (left + right)).min(10.) / dx;
                *q = (*q + accel * dt) * (-1.6 * dt).exp();
                let transfer =
                    (*q * dt / dx).clamp(-0.249 * b.depth.min(right), 0.249 * c.depth.min(left));
                *q = transfer * dx / dt;
                change[i] -= transfer;
                change[j] += transfer;
            }
        }
        for (c, d) in self.cells.iter_mut().zip(change) {
            c.depth = (c.depth + d).clamp(0., 1000.);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn basin_conserves_inflow() {
        let mut t = Terrain::default();
        t.cells[0].height = 1.;
        t.cells[0].source = 1.;
        for _ in 0..240 {
            t.advance(1. / 240., vec![0.; 1024]);
        }
        assert!(t.cells[1].depth > 0.);
        assert!((t.cells.iter().map(|c| c.depth).sum::<f32>() - 1.).abs() < 0.001);
        assert!(t.valid());
    }
}

#[cfg(test)]
mod wave_tests {
    use super::*;
    #[test]
    fn gerstner_orbits_and_spray_are_bounded() {
        let mut t = Terrain::default();
        let mut displaced = vec![0.; t.cells.len()];
        let i = t.index(0., 0.).unwrap();
        t.cells[i].depth = 1.;
        displaced[i] = 0.1;
        assert!(t.wave(0., 0., 1.).x > 0.);
        assert_eq!(t.wave(0., 0., 0.), glam::Vec3::ZERO);
        t.advance(1. / 240., displaced.clone());
        assert!(!t.particles.is_empty());
        let count = t.particles.len();
        t.advance(1. / 240., displaced.clone());
        assert!(t.particles.len() <= count);
        t.spray = false;
        t.advance(1. / 240., displaced);
        assert!(t.particles.is_empty());
    }
}
