//! A bounded height field. Coordinates are metres, Y is up, legacy grids span 32 m.
pub mod behavior;
pub mod fluid;
pub mod volume;
use serde::{Deserialize, Serialize};
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Ground {
    #[serde(default, skip_serializing_if = "behavior::Behavior::disabled")]
    pub behavior: behavior::Behavior,
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub friction: f32,
    pub name: String,
    pub color: [f32; 3],
    pub surface: crate::SurfaceTextures,
}
#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    pub height: f32,
    pub ground: u32,
    pub depth: f32,
    /// Continuous inflow in metres per second over this cell.
    pub source: f32,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Terrain {
    #[serde(skip)]
    pub tracks: Vec<behavior::Track>,
    #[serde(default, skip_serializing_if = "fluid::Water::is_empty")]
    pub water: fluid::Water,
    #[serde(default, skip_serializing_if = "Graphics::standard")]
    pub graphics: Graphics,
    #[serde(default, skip_serializing_if = "volume::Volume::is_empty")]
    pub volume: volume::Volume,
    #[serde(default = "legacy_span", skip_serializing_if = "is_legacy_span")]
    pub span: f32,
    #[serde(default = "unit", skip_serializing_if = "is_unit")]
    pub density: f32,
    #[serde(default = "default_drag", skip_serializing_if = "is_default_drag")]
    pub drag: f32,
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Graphics {
    pub texture_size: u16,
    pub draw_distance: f32,
    pub detail_distance: f32,
    pub preload: f32,
}
impl Default for Graphics {
    fn default() -> Self {
        Self {
            texture_size: 512,
            draw_distance: 512.,
            detail_distance: 96.,
            preload: 32.,
        }
    }
}
impl Graphics {
    fn standard(&self) -> bool {
        self == &Self::default()
    }
    fn valid(&self) -> bool {
        matches!(self.texture_size, 256 | 512 | 1024 | 2048)
            && (16.0..=8192.).contains(&self.draw_distance)
            && (4.0..=8192.).contains(&self.detail_distance)
            && (0.0..=512.).contains(&self.preload)
    }
}
fn unit() -> f32 {
    1.
}
fn legacy_span() -> f32 {
    32.
}
fn default_drag() -> f32 {
    3.
}
pub const WATER: usize = 19;
fn default_palette() -> Vec<Ground> {
    use crate::TextureMap::{BaseColor, Normal, Roughness};
    // Keep water at the legacy shader slot. Old projects retain their serialized palette.
    let mut names = [
        "Grass",
        "Leafy Grass",
        "Mud",
        "Dirt",
        "Water",
        "Sand",
        "Rock",
        "Slate",
        "Granite",
        "Limestone",
        "Sandstone",
        "Basalt",
        "Gravel",
        "Pebbles",
        "Snow",
        "Ice",
        "Glacier",
        "Clay",
        "Moss",
        "Cracked Lava",
        "Asphalt",
        "Concrete",
        "Forest Floor",
        "Dry Grass",
        "Wet Sand",
    ];
    names.swap(4, WATER);
    names
        .into_iter()
        .enumerate()
        .map(|(slot, name)| {
            let i = match slot {
                4 => WATER,
                WATER => 4,
                _ => slot,
            };
            let mut surface = crate::SurfaceTextures {
                pbr: true,
                emissive_strength: 0.,
                uv_scale: [0.25; 2],
                ..Default::default()
            };
            if slot == WATER {
                surface.roughness = Some(0.08);
            } else {
                for (kind, suffix) in [
                    (BaseColor, "diff"),
                    (Normal, "nor_gl"),
                    (Roughness, "rough"),
                    (crate::TextureMap::AmbientOcclusion, "ao"),
                    (crate::TextureMap::Height, "disp"),
                ] {
                    surface
                        .maps
                        .insert(kind, format!("builtin/terrain/{i}_{suffix}.jpg"));
                }
                // Displacement is opt-in so shared edges stay coincident across layers.
                surface.height_scale = 0.;
                if i == 19 {
                    surface.maps.insert(
                        crate::TextureMap::Emissive,
                        "builtin/terrain/19_emit.png".into(),
                    );
                    surface.emissive_strength = 5.;
                }
                surface.roughness = Some(match i {
                    2 | 24 => 0.38,
                    15 | 16 => 0.16,
                    _ => 1.,
                });
            }
            Ground {
                behavior: behavior::Behavior::preset(i),
                name: name.into(),
                friction: [
                    1., 0.91, 0.42, 0.97, 0., 1.12, 1.2, 0.74, 0.82, 0.95, 1.09, 1.18, 1.05, 0.79,
                    0.55, 0.04, 0.1, 0.68, 0.84, 1.24, 1.32, 1.21, 1.03, 0.98, 0.88,
                ][i],
                color: if slot == WATER {
                    [0.015, 0.2, 0.28]
                } else {
                    [1.; 3]
                },
                surface,
            }
        })
        .collect()
}
impl Default for Terrain {
    fn default() -> Self {
        let palette = default_palette();
        Self {
            water: fluid::Water::default(),
            tracks: vec![],
            graphics: Graphics::default(),
            span: 32.,
            volume: volume::Volume::default(),
            density: 1.,
            drag: 3.,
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
// Grid indices and spray seeds are at most 128² × 7 + 3, exactly representable.
#[expect(
    clippy::cast_precision_loss,
    reason = "bounded grid indices fit in the f32 mantissa"
)]
fn grid_number(index: usize) -> f32 {
    index as f32
}

impl Terrain {
    pub fn valid(&self) -> bool {
        self.water.valid()
            && self.graphics.valid()
            && matches!(self.subdivisions, 1 | 2 | 4)
            && (0.0..=1.).contains(&self.steepness)
            && matches!(self.size, 16 | 32 | 64 | 128)
            && self.cells.len() == self.size * self.size
            && self.palette.len() >= 20
            && self.volume.valid(self.palette.len())
            && (1.0..=4096.).contains(&self.span)
            && (0.01..=10.).contains(&self.density)
            && (0.0..=50.).contains(&self.drag)
            && self.palette.iter().all(|g| {
                (0.0..=5.).contains(&g.friction)
                    && g.behavior.valid()
                    && g.name.len() <= 256
                    && g.surface.validate().is_ok()
                    && g.color.iter().all(|v| (0.0..=1.).contains(v))
            })
            && self.cells.iter().all(|c| {
                c.ground != 19
                    && (c.ground as usize) < self.palette.len()
                    && c.height.abs() <= 500.
                    && (0.0..=1000.).contains(&c.depth)
                    && (-10.0..=10.).contains(&c.source)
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
        self.span / grid_number(self.size)
    }
    /// World coordinate of a grid line on either horizontal axis.
    pub fn cell_edge(&self, index: usize) -> f32 {
        grid_number(index) * self.spacing() - self.span * 0.5
    }
    /// Map a world coordinate onto a grid axis, clamping outside the field.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "floor to a nonnegative cell number after clamping to the terrain bounds"
    )]
    pub fn cell_axis(&self, value: f32) -> usize {
        (((value + self.span * 0.5).clamp(0., self.span) / self.spacing()).floor() as usize)
            .min(self.size - 1)
    }
    pub fn index(&self, x: f32, z: f32) -> Option<usize> {
        let half = self.span * 0.5;
        if !(-half..half).contains(&x) || !(-half..half).contains(&z) {
            return None;
        }
        let axis = |v: f32| self.cell_axis(v);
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
            let (sine, cosine) = phase.sin_cos();
            let lateral = self.steepness * amplitude.min(0.85 / k) * cosine;
            sum += glam::Vec3::new(lateral * dx, amplitude * sine, lateral * dz) * weight;
        }
        sum
    }
    pub fn surface(&self, i: usize) -> f32 {
        let x = (grid_number(i % self.size) + 0.5) * self.spacing() - self.span * 0.5;
        let z = (grid_number(i / self.size) + 0.5) * self.spacing() - self.span * 0.5;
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
            let x = (grid_number(i % self.size) + 0.5) * self.spacing() - self.span * 0.5;
            let z = (grid_number(i / self.size) + 0.5) * self.spacing() - self.span * 0.5;
            let speed = impact.min(6.);
            let count = 1 + [1., 2., 3.].partition_point(|threshold| *threshold <= speed * 0.6);
            for j in 0..count.min(512 - particles.len()) {
                let angle = grid_number(i * 7 + j) * 2.4 + self.time * 39.;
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
        let west = if i.is_multiple_of(self.size) {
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
        self.tracks.retain(|track| self.time - track.time < 12.);
        self.advance_volume_water(dt);
        self.update_spray(dt, &occupied);
        self.occupied = occupied;
        self.flow.resize(self.cells.len(), [0.; 2]);
        let mut change = vec![0.; self.cells.len()];
        let dx = self.spacing();
        for (i, c) in self.cells.iter().enumerate() {
            change[i] += c.source.max(0.) * dt;
            for (axis, j) in [i + 1, i + self.size].into_iter().enumerate() {
                if j >= self.cells.len() || (axis == 0 && j.is_multiple_of(self.size)) {
                    continue;
                }
                let b = self.cells[j];
                let floor = c.height.max(b.height);
                let left = (c.height + c.depth + self.occupied[i] - floor).max(0.);
                let right = (b.height + b.depth + self.occupied[j] - floor).max(0.);
                let q = &mut self.flow[i][axis];
                let accel = 9.81 * (left - right) * left.midpoint(right).min(10.) / dx;
                *q = (*q + accel * dt) * (-1.6 * dt).exp();
                let transfer =
                    (*q * dt / dx).clamp(-0.249 * b.depth.min(right), 0.249 * c.depth.min(left));
                *q = transfer * dx / dt;
                change[i] -= transfer;
                change[j] += transfer;
            }
        }
        for (c, d) in self.cells.iter_mut().zip(change) {
            c.depth = (c.depth + d + c.source.min(0.) * dt).clamp(0., 1000.);
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegionEdit {
    y: Option<f32>,
    action: Option<VolumeAction>,
    #[serde(default)]
    cube: bool,
    x: f32,
    z: f32,
    #[serde(default)]
    radius: f32,
    height: Option<f32>,
    raise: Option<f32>,
    material: Option<String>,
    replace: Option<String>,
    depth: Option<f32>,
    source: Option<f32>,
    budget: Option<f32>,
    density: Option<f32>,
    drag: Option<f32>,
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum VolumeAction {
    Add,
    Subtract,
    Paint,
    Replace,
    Grow,
    Erode,
    Hollow,
    Smooth,
}
impl RegionEdit {
    fn apply_volume(
        &self,
        terrain: &mut Terrain,
        y: f32,
        layer: Option<u32>,
        filter: Option<u32>,
    ) -> Result<(), String> {
        use volume::Operation;
        let center = glam::Vec3::new(self.x, y, self.z);
        if !center.is_finite()
            || center.abs().max_element() > 799_900.
            || !(0.0..=32.).contains(&self.radius)
        {
            return Err("volume coordinates or radius out of range".into());
        }
        if self.height.is_some()
            || self.raise.is_some()
            || self.drag.is_some()
            || self.density.is_some()
        {
            return Err("height and global settings require a ground edit".into());
        }
        if self.depth.is_some() || self.source.is_some() || self.budget.is_some() {
            if layer.is_some()
                || self.action.is_some()
                || self.depth.is_some_and(|v| !(0.0..=1.).contains(&v))
                || (self.budget.is_some() && self.source.is_none())
            {
                return Err("volume water needs depth 0–1, or source and optional budget, without a solid action".into());
            }
            terrain.stamp_water(
                center,
                self.radius,
                fluid::WaterEdit {
                    amount: self.depth,
                    rate: self.source,
                    budget: self.budget,
                },
                |delta| self.cube || self.radius == 0. || delta.length() <= self.radius,
            );
            return Ok(());
        }
        let material = layer.ok_or("provide a ground material");
        let op = match self.action {
            None if layer.is_none() => return Ok(()),
            None => return Err("specify a volume action".into()),
            Some(VolumeAction::Add) => Operation::Add(material?),
            Some(VolumeAction::Subtract) => Operation::Subtract,
            Some(VolumeAction::Paint) => Operation::Paint(material?),
            Some(VolumeAction::Replace) => {
                Operation::Replace(filter.ok_or("provide replace material")?, material?)
            }
            Some(VolumeAction::Grow) => Operation::Grow,
            Some(VolumeAction::Erode) => Operation::Erode,
            Some(VolumeAction::Hollow) => Operation::Hollow,
            Some(VolumeAction::Smooth) => Operation::Smooth,
        };
        terrain.volume.stamp(center, self.radius, self.cube, op);
        Ok(())
    }
}
impl Terrain {
    // The caller owns a private transaction copy until scene validation succeeds.
    pub(crate) fn edit_region(&mut self, value: &serde_json::Value) -> Result<(), String> {
        let edit: RegionEdit = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        let resolve = |name: &String| {
            self.palette
                .iter()
                .position(|g| g.name == *name)
                .filter(|i| *i != WATER)
                .and_then(|i| u32::try_from(i).ok())
                .ok_or_else(|| format!("unknown ground material {name}"))
        };
        let layer = edit.material.as_ref().map(resolve).transpose()?;
        let filter = edit.replace.as_ref().map(resolve).transpose()?;
        if filter.is_some() && layer.is_none() {
            return Err("replace requires a material".into());
        }
        if let Some(y) = edit.y {
            return edit.apply_volume(self, y, layer, filter);
        }
        if edit.action.is_some() || edit.cube || edit.budget.is_some() {
            return Err("volume edits require y".into());
        }
        let index = self
            .index(edit.x, edit.z)
            .ok_or("terrain location outside field")?;
        if !(0.0..=self.span * 2.).contains(&edit.radius) {
            return Err("invalid terrain radius".into());
        }
        let dx = self.spacing();
        self.density = edit.density.unwrap_or(self.density);
        self.drag = edit.drag.unwrap_or(self.drag);
        for (i, c) in self.cells.iter_mut().enumerate() {
            let x = (grid_number(i % self.size) + 0.5) * dx - self.span * 0.5;
            let z = (grid_number(i / self.size) + 0.5) * dx - self.span * 0.5;
            if (i != index && (x - edit.x).hypot(z - edit.z) > edit.radius)
                || filter.is_some_and(|f| c.ground != f)
            {
                continue;
            }
            c.height = edit.height.unwrap_or(c.height) + edit.raise.unwrap_or_default();
            c.ground = layer.unwrap_or(c.ground);
            c.depth = edit.depth.unwrap_or(c.depth);
            c.source = edit.source.unwrap_or(c.source);
        }
        Ok(())
    }
    pub(crate) fn sample_region(
        &self,
        value: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let edit: RegionEdit = serde_json::from_value(value.clone()).map_err(|e| e.to_string())?;
        if let Some(y) = edit.y {
            let ground = self
                .volume
                .material(glam::Vec3::new(edit.x, y, edit.z))
                .map(|id| &self.palette[id as usize].name);
            let wet = self
                .water
                .get(glam::Vec3::new(edit.x, y, edit.z).floor().as_ivec3());
            return Ok(
                serde_json::json!({"solid":ground.is_some(),"material":ground,"depth":wet.amount,"velocity":wet.velocity.to_array(),"source":wet.rate,"remaining":wet.remaining}),
            );
        }
        let i = self
            .index(edit.x, edit.z)
            .ok_or("terrain location outside field")?;
        let c = self.cells[i];
        Ok(
            serde_json::json!({"height":c.height,"material":self.palette[c.ground as usize].name,"depth":c.depth,"source":c.source,"velocity":self.current(i).to_array(),"density":self.density,"drag":self.drag}),
        )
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

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip predicates receive a reference"
)]
fn is_unit(v: &f32) -> bool {
    v.to_bits() == unit().to_bits()
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip predicates receive a reference"
)]
fn is_legacy_span(v: &f32) -> bool {
    v.to_bits() == legacy_span().to_bits()
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip predicates receive a reference"
)]
fn is_default_drag(v: &f32) -> bool {
    v.to_bits() == default_drag().to_bits()
}
#[cfg(test)]
mod persistence_tests {
    use super::*;
    #[test]
    fn terrain_legacy_defaults_and_large_palette_round_trip() {
        let mut t = Terrain::default();
        t.palette.truncate(20);
        for g in &mut t.palette {
            g.friction = 1.;
        }
        let json = serde_json::to_string(&t).unwrap();
        assert!(!json.contains("friction") && !json.contains("span"));
        assert_eq!(serde_json::from_str::<Terrain>(&json).unwrap(), t);
        t.span = 512.;
        t.palette.resize(300, t.palette[0].clone());
        t.cells[0].ground = 299;
        assert!(t.valid());
        assert_eq!(t.index(-256., -256.), Some(0));
        assert_eq!(t.index(256., 0.), None);
        assert_eq!(
            serde_json::from_str::<Terrain>(&serde_json::to_string(&t).unwrap()).unwrap(),
            t
        );
    }
    #[test]
    fn terrain_drains_never_create_negative_depth() {
        let mut t = Terrain::default();
        for c in &mut t.cells {
            c.depth = 0.01;
            c.source = -1.;
        }
        t.advance(0.02, vec![0.; 1024]);
        assert!(t.valid() && t.cells.iter().all(|c| c.depth <= f32::EPSILON));
    }
}
