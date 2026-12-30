use super::{EditorApp, EditorViewer, Icon, Severity, Vec2, Vec3, WorldRay, egui};
use Tool::*;
use engine_world::{
    TextureMap,
    terrain::{Terrain, WATER},
};
use num_traits::ToPrimitive;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Tool {
    Generate,
    #[default]
    Add,
    Subtract,
    Grow,
    Erode,
    Smooth,
    Flatten,
    Paint,
    Replace,
    Select,
    Water,
    Source,
    Drain,
    Remove,
    Raise,
    Lower,
    Noise,
    Fill,
}
const TOOLS: [(Tool, Icon); 11] = [
    (Generate, Icon::Mountain),
    (Add, Icon::Plus),
    (Subtract, Icon::Minus),
    (Grow, Icon::Trees),
    (Erode, Icon::CloudRain),
    (Smooth, Icon::Wind),
    (Flatten, Icon::Layers2),
    (Paint, Icon::SwatchBook),
    (Replace, Icon::MoveRight),
    (Select, Icon::SquareDashed),
    (Water, Icon::Droplet),
];

struct Brush {
    tool: Tool,
    layer: usize,
    from: usize,
    radius: f32,
    amount: f32,
    height: f32,
    hardness: f32,
    square: bool,
    seed: u16,
    frequency: f32,
}
impl Default for Brush {
    fn default() -> Self {
        Self {
            tool: Add,
            layer: 0,
            from: 0,
            radius: 2.,
            amount: 1.,
            height: 0.,
            hardness: 0.2,
            square: false,
            seed: 42,
            frequency: 0.25,
        }
    }
}
#[derive(Default)]
pub(super) struct Workspace {
    pub active: bool,
    pub focus: bool,
    pub pending: Option<Terrain>,
    brush: Brush,
    last: Option<Vec3>,
    region: Option<[Vec3; 2]>,
    search: String,
    materials: bool,
    settings: bool,
    panel: bool,
}
impl Workspace {
    pub fn enter(&mut self) {
        self.active = true;
        self.focus = true;
        self.panel = true;
        self.materials = true;
    }
    fn choose(&mut self, tool: Tool) {
        self.brush.tool = tool;
        self.focus = true;
        self.panel = true;
        if matches!(tool, Paint | Replace | Add | Generate) {
            self.materials = true;
        }
    }
    fn tools(&mut self, ui: &mut egui::Ui, list: &[(Tool, Icon)]) {
        for &(tool, icon) in list {
            let name = format!("{tool:?}");
            if ui
                .add(icon.button(&name).selected(self.brush.tool == tool))
                .on_hover_text(format!(
                    "{name} · [ ] radius · Shift smooth · Ctrl invert · Alt sample"
                ))
                .clicked()
            {
                self.choose(tool);
            }
        }
    }
    pub(super) fn toolbar(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(Icon::X.button("Exit"))
            .on_hover_text("Exit terrain (Esc)")
            .clicked()
        {
            self.active = false;
        }
        ui.separator();
        if ui.available_width() < 1050. {
            ui.menu_button("Tools", |ui| {
                ui.vertical(|ui| self.tools(ui, &TOOLS));
            });
        } else {
            self.tools(ui, &TOOLS);
        }
        ui.separator();
        for (icon, label, flag) in [
            (Icon::SwatchBook, "Materials", &mut self.materials),
            (Icon::SlidersHorizontal, "Settings", &mut self.settings),
        ] {
            if ui
                .add(icon.button(label).selected(*flag))
                .on_hover_text(format!("Toggle {label} in Inspector"))
                .clicked()
            {
                *flag = !*flag;
                self.focus = true;
            }
        }
    }
}
impl EditorApp {
    pub(super) fn finish_terrain_input(&mut self, ui: &egui::Ui) {
        if !self.terrain.active {
            return;
        }
        if self.play.is_some() || self.document.is_read_only() {
            self.terrain.active = false;
            self.terrain.pending = None;
            return;
        }
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            if self.terrain.pending.take().is_none() {
                self.terrain.active = false;
            }
            self.terrain.last = None;
            self.refresh_preview();
            return;
        }
        if !ui.input(|i| i.pointer.primary_down()) {
            self.terrain.last = None;
            if let Some(t) = self.terrain.pending.take() {
                let mut env = self.document.world().environment().clone();
                env.terrain = Some(t);
                if let Err(e) = self.document.set_environment(env) {
                    self.log(Severity::Error, "terrain", e.to_string());
                }
                self.refresh_preview();
            }
        }
        if self.terrain.pending.is_none() && !ui.ctx().text_edit_focused() {
            for (key, redo) in [(egui::Key::Z, false), (egui::Key::Y, true)] {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                    let result = if redo {
                        self.document.redo()
                    } else {
                        self.document.undo()
                    };
                    if let Err(e) = result {
                        self.log(Severity::Error, "terrain", e.to_string());
                    }
                    self.refresh_preview();
                }
            }
        }
    }
}
fn center(t: &Terrain, i: usize) -> Vec3 {
    Vec3::new(
        t.cell_edge(i % t.size) + t.spacing() * 0.5,
        t.cells[i].height,
        t.cell_edge(i / t.size) + t.spacing() * 0.5,
    )
}
fn hit(t: &Terrain, ray: WorldRay) -> Option<Vec3> {
    let n = t.size;
    let mut corners = Vec::with_capacity((n + 1) * (n + 1));
    for z in 0..=n {
        for x in 0..=n {
            let mut h = 0.;
            let mut count = 0_u8;
            for row in z.saturating_sub(1)..=z.min(n - 1) {
                for col in x.saturating_sub(1)..=x.min(n - 1) {
                    h += t.cells[row * n + col].height;
                    count += 1;
                }
            }
            corners.push(Vec3::new(
                t.cell_edge(x),
                h / f32::from(count),
                t.cell_edge(z),
            ));
        }
    }
    let mut best = f32::INFINITY;
    for i in 0..n * n {
        let a = i + i / n;
        for b in [a + 1, a + n + 1] {
            if let Some(d) =
                engine_editor::ray_triangle(ray, corners[a], corners[b], corners[a + n + 2])
            {
                best = best.min(d);
            }
        }
    }
    best.is_finite().then(|| ray.origin + best * ray.direction)
}
fn inside(p: Vec3, r: Option<[Vec3; 2]>) -> bool {
    r.is_none_or(|[a, b]| {
        p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x) && p.z >= a.z.min(b.z) && p.z <= a.z.max(b.z)
    })
}
impl Brush {
    fn generate(&self, t: &mut Terrain, r: Option<[Vec3; 2]>, clear: bool) {
        for i in 0..t.cells.len() {
            let p = center(t, i);
            if !inside(p, r) {
                continue;
            }
            let c = &mut t.cells[i];
            *c = Default::default();
            if clear {
                continue;
            }
            let phase = f32::from(self.seed) * 0.137;
            let mut height = self.height;
            for f in [1., 2., 4., 8.] {
                let x = p.x * self.frequency * f + phase * f;
                let z = p.z * self.frequency * f - phase;
                height += self.amount * (x + z.sin()).sin() * (z + x.cos()).cos() / f;
            }
            c.height = height.clamp(-500., 500.);
            c.ground = self.layer.to_u32().unwrap_or_default();
        }
    }
    fn stamp(&self, t: &mut Terrain, p: Vec3, tool: Tool, r: Option<[Vec3; 2]>) {
        let old = matches!(tool, Smooth | Erode | Grow).then(|| t.cells.clone());
        let n = t.size;
        let radius = self.radius.max(t.spacing() * 0.71);
        for z in t.cell_axis(p.z - radius)..=t.cell_axis(p.z + radius) {
            for x in t.cell_axis(p.x - radius)..=t.cell_axis(p.x + radius) {
                let i = z * n + x;
                let q = center(t, i);
                if !inside(q, r) {
                    continue;
                }
                let d = (p - q).abs();
                let dist = if self.square {
                    d.x.max(d.z)
                } else {
                    d.x.hypot(d.z)
                };
                if dist > radius {
                    continue;
                }
                let w = ((1. - dist / radius) / (1. - self.hardness).max(0.001)).clamp(0., 1.);
                let a = self.amount * w;
                let layer = self.layer.to_u32().unwrap_or_default();
                let c = &mut t.cells[i];
                match tool {
                    Add | Raise => {
                        c.height += a;
                        if tool == Add {
                            c.ground = layer;
                        }
                    }
                    Subtract | Lower => c.height -= a,
                    Paint => c.ground = layer,
                    Replace if c.ground as usize == self.from => c.ground = layer,
                    Fill => {
                        c.height = self.height;
                        c.ground = layer;
                    }
                    Flatten => c.height += (self.height - c.height) * a.min(1.),
                    Water => c.depth = self.amount,
                    Source => c.source = self.amount,
                    Drain => c.source = -self.amount,
                    Remove => {
                        c.depth = 0.;
                        c.source = 0.;
                    }
                    Noise => c.height += a * (q.x * 13.1 + q.z * 37.7 + f32::from(self.seed)).sin(),
                    Smooth | Erode | Grow => {
                        if let Some(old) = &old {
                            let h = [
                                z * n + x.saturating_sub(1),
                                z * n + (x + 1).min(n - 1),
                                z.saturating_sub(1) * n + x,
                                (z + 1).min(n - 1) * n + x,
                            ]
                            .map(|j| old[j].height);
                            let delta = h.iter().sum::<f32>() * 0.25 - c.height;
                            c.height += a.min(1.)
                                * match tool {
                                    Erode => delta.min(0.),
                                    Grow => h.into_iter().fold(c.height, f32::max) - c.height,
                                    _ => delta,
                                };
                        }
                    }
                    _ => {}
                }
                c.height = c.height.clamp(-500., 500.);
            }
        }
    }
}
impl EditorViewer<'_> {
    pub(super) fn terrain_input(&mut self, ui: &egui::Ui, response: &egui::Response) {
        let rect = response.rect;
        let Some(mouse) = response.hover_pos().filter(|p| rect.contains(*p)) else {
            return;
        };
        let extent = Vec2::new(rect.width(), rect.height());
        let Some(ray) = self.camera.world_ray(
            Vec2::new(mouse.x - rect.left(), mouse.y - rect.top()),
            extent,
        ) else {
            return;
        };
        let w = &mut self.terrain;
        let t = w
            .pending
            .as_ref()
            .or(self.document.world().environment().terrain.as_ref());
        let p = match t {
            Some(t) => hit(t, ray),
            None => {
                super::ray_ground_intersection(ray).filter(|v| v.x.abs() < 16. && v.z.abs() < 16.)
            }
        };
        let Some(p) = p else { return };
        let b = &mut w.brush;
        let (mods, delta, pressed, down) = ui.input(|i| {
            (
                i.modifiers,
                f32::from(i.key_pressed(egui::Key::CloseBracket))
                    - f32::from(i.key_pressed(egui::Key::OpenBracket)),
                i.pointer.primary_pressed(),
                i.pointer.primary_down(),
            )
        });
        b.radius = (b.radius + delta * 0.5).clamp(0.25, 256.);
        let tool = if mods.shift {
            Smooth
        } else if mods.ctrl {
            match b.tool {
                Add | Raise | Grow => Subtract,
                Subtract | Lower | Erode => Add,
                Water | Source => Remove,
                Remove | Drain => Water,
                other => other,
            }
        } else {
            b.tool
        };
        let vp = self.camera.view_projection(extent.x / extent.y);
        let project = |v: Vec3| {
            let q = vp.project_point3(v);
            rect.center() + egui::vec2(q.x * extent.x, -q.y * extent.y) * 0.5
        };
        let color = match tool {
            Subtract | Lower | Remove | Drain => ui.visuals().error_fg_color,
            Paint | Replace => ui.visuals().warn_fg_color,
            Smooth => ui.visuals().strong_text_color(),
            _ => ui.visuals().selection.bg_fill,
        };
        let radius = t
            .map_or(1., Terrain::spacing)
            .mul_add(0.71, 0.)
            .max(b.radius);
        let points = (0..48_u16)
            .map(|j| {
                let (s, c) = (f32::from(j) * std::f32::consts::TAU / 48.).sin_cos();
                let scale = if b.square { s.abs().max(c.abs()) } else { 1. };
                project(p + Vec3::new(s, 0., c) * radius / scale)
            })
            .collect();
        let painter = ui.painter_at(rect);
        painter.add(egui::Shape::convex_polygon(
            points,
            color.gamma_multiply(0.22),
            egui::Stroke::new(2., color),
        ));
        if let Some([a, d]) = w.region {
            painter.add(egui::Shape::closed_line(
                [a, Vec3::new(a.x, a.y, d.z), d, Vec3::new(d.x, a.y, a.z)]
                    .map(project)
                    .to_vec(),
                egui::Stroke::new(2., ui.visuals().warn_fg_color),
            ));
        }
        if !(pressed || down && response.is_pointer_button_down_on()) {
            return;
        }
        if mods.alt {
            if let Some(t) = t
                && let Some(i) = t.index(p.x, p.z)
            {
                b.layer = t.cells[i].ground as usize;
                b.height = p.y;
            }
            return;
        }
        if tool == Select {
            if pressed {
                w.region = Some([p, p]);
            }
            if let Some(r) = &mut w.region {
                r[1] = p;
            }
            return;
        }
        if tool == Generate {
            return;
        }
        let t = w.pending.get_or_insert_with(|| {
            self.document
                .world()
                .environment()
                .terrain
                .clone()
                .unwrap_or_default()
        });
        if b.layer >= t.palette.len() {
            b.layer = 0;
        }
        let start = w.last.unwrap_or(p);
        let delta = p - start;
        let steps = (delta.x.hypot(delta.z) / (radius * 0.5))
            .ceil()
            .to_u16()
            .unwrap_or(1)
            .max(1);
        for j in 1..=steps {
            b.stamp(
                t,
                start.lerp(p, f32::from(j) / f32::from(steps)),
                tool,
                w.region,
            );
        }
        w.last = Some(p);
        self.request_preview = true;
        ui.ctx().request_repaint();
    }

    pub(super) fn terrain_editor(&mut self, ui: &mut egui::Ui) {
        let mut env = self.document.world().environment().clone();
        let mut draft = env.terrain.clone().unwrap_or_default();
        let terrain = &mut draft;
        let w = &mut self.terrain;
        let b = &mut w.brush;
        if b.layer >= terrain.palette.len() {
            b.layer = 0;
        }
        let mut create = false;
        if w.panel {
            ui.horizontal(|ui| {
                ui.heading(match b.tool {
                    Generate => "Terrain Generation",
                    Select => "Terrain Selection",
                    Water | Source | Drain | Remove => "Water Editor",
                    _ => "Brush Settings",
                });
                if ui.add(Icon::X.button("")).clicked() {
                    w.panel = false;
                }
            });
            if w.region.is_some() && ui.button("Clear selection").clicked() {
                w.region = None;
            }
            match b.tool {
                Select => {
                    ui.label("Drag in the viewport to limit edits and generation to a rectangle.");
                }
                Generate => {
                    ui.add(egui::Slider::new(&mut b.seed, 0..=65535).text("Seed"));
                    ui.add(egui::Slider::new(&mut b.frequency, 0.01..=2.).text("Frequency"));
                    ui.add(egui::Slider::new(&mut b.amount, 0.0..=10.).text("Amplitude"));
                    ui.add(egui::Slider::new(&mut b.height, -500.0..=500.).text("Elevation"));
                    let run = ui.button("Generate").clicked();
                    let clear = ui.button("Clear region").clicked();
                    if run || clear {
                        b.generate(terrain, w.region, clear);
                        create = true;
                    }
                }
                _ => {
                    ui.horizontal_wrapped(|ui| {
                        for tool in [Raise, Lower, Noise, Fill, Water, Remove, Source, Drain] {
                            ui.selectable_value(
                                &mut b.tool,
                                tool,
                                if tool == Remove {
                                    "Remove water".into()
                                } else {
                                    format!("{tool:?}")
                                },
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut b.square, false, "Circle");
                        ui.selectable_value(&mut b.square, true, "Square");
                    });
                    ui.add(
                        egui::Slider::new(&mut b.radius, 0.25..=256.)
                            .logarithmic(true)
                            .text("Radius (m)"),
                    );
                    if matches!(b.tool, Fill | Flatten) {
                        ui.add(egui::Slider::new(&mut b.height, -500.0..=500.).text("Elevation"));
                    }
                    if !matches!(b.tool, Paint | Replace | Remove | Fill) {
                        ui.add(
                            egui::Slider::new(&mut b.amount, 0.0..=10.).text(match b.tool {
                                Source | Drain => "Rate (m/s)",
                                Water => "Depth (m)",
                                _ => "Strength",
                            }),
                        );
                        if !matches!(b.tool, Source | Drain | Water) {
                            ui.add(egui::Slider::new(&mut b.hardness, 0.0..=1.).text("Hardness"));
                        }
                    }
                    if b.tool == Replace {
                        b.from = b.from.min(terrain.palette.len() - 1);
                        egui::ComboBox::from_label("Replace")
                            .selected_text(&terrain.palette[b.from].name)
                            .show_ui(ui, |ui| {
                                for (i, g) in terrain.palette.iter().enumerate() {
                                    if i != WATER {
                                        ui.selectable_value(&mut b.from, i, &g.name);
                                    }
                                }
                            });
                    }
                    ui.small(
                        "[ ] radius · Shift smooth · Ctrl invert · Alt sample height and material",
                    );
                }
            }
        }
        if w.settings {
            ui.heading("Terrain Properties");
            ui.add(
                egui::Slider::new(&mut terrain.span, 1.0..=4096.)
                    .logarithmic(true)
                    .text("Span (m)"),
            );
            ui.horizontal_wrapped(|ui| {
                ui.label("Fidelity");
                for n in [16, 32, 64, 128] {
                    if ui
                        .selectable_label(terrain.size == n, format!("{n}²"))
                        .clicked()
                        && terrain.size != n
                    {
                        terrain.resize(n);
                    }
                }
            });
            if ui.button("Remove terrain").clicked() {
                env.terrain = None;
                self.apply_environment(env);
                return;
            }
        }
        if w.settings || matches!(b.tool, Water | Source | Drain | Remove) {
            ui.add(egui::Slider::new(&mut terrain.density, 0.01..=10.).text("Density (t/m³)"));
            ui.add(egui::Slider::new(&mut terrain.drag, 0.0..=50.).text("Water drag"));
            ui.collapsing("Water waves", |ui| {
                ui.checkbox(&mut terrain.ray_tracing, "Ray-traced reflections");
                ui.checkbox(&mut terrain.spray, "Splash particles");
                ui.horizontal_wrapped(|ui| {
                    ui.label("Subdivisions");
                    for n in [1, 2, 4] {
                        ui.selectable_value(&mut terrain.subdivisions, n, format!("{n}×"));
                    }
                });
                ui.add(
                    egui::Slider::new(&mut terrain.steepness, 0.0..=1.).text("Gerstner steepness"),
                );
                ui.add(egui::Slider::new(&mut terrain.amplitude, 0.0..=2.).text("Amplitude (m)"));
                ui.add(
                    egui::Slider::new(&mut terrain.wavelength, 0.5..=50.).text("Wavelength (m)"),
                );
                ui.add(egui::Slider::new(&mut terrain.speed, 0.0..=20.).text("Speed (m/s)"));
            });
        }
        if w.materials {
            ui.heading("Terrain Materials");
            ui.add(egui::TextEdit::singleline(&mut w.search).hint_text("Search materials…"));
            ui.horizontal_wrapped(|ui| {
                for (i, g) in terrain.palette.iter().enumerate() {
                    if !g.name.to_lowercase().contains(&w.search.to_lowercase()) {
                        continue;
                    }
                    let image = g
                        .surface
                        .maps
                        .get(&TextureMap::BaseColor)
                        .and_then(|path| {
                            renderer_wgpu::terrain_maps::embedded(path).map(|bytes| {
                                egui::Image::from_bytes(format!("bytes://{path}"), bytes)
                            })
                        })
                        .map_or_else(
                            || Icon::Droplet.image(ui.visuals().text_color(), 40.),
                            |im| im.fit_to_exact_size(egui::Vec2::splat(44.)),
                        );
                    if ui
                        .add(
                            egui::Button::image_and_text(image, &g.name).selected(if i == WATER {
                                b.tool == Water
                            } else {
                                b.layer == i && b.tool != Water
                            }),
                        )
                        .clicked()
                    {
                        if i == WATER {
                            b.tool = Water;
                            w.panel = true;
                        } else {
                            b.layer = i;
                            if matches!(b.tool, Water | Drain | Remove | Source) {
                                b.tool = Paint;
                            }
                        }
                    }
                }
            });
            let index = if matches!(b.tool, Water | Drain | Source | Remove) {
                WATER
            } else {
                b.layer
            };
            if index != WATER && ui.button("Duplicate material").clicked() {
                let mut copy = terrain.palette[index].clone();
                copy.name = format!("{} copy", copy.name.chars().take(58).collect::<String>());
                b.layer = terrain.palette.len();
                terrain.palette.push(copy);
            }
            let g = &mut terrain.palette[index];
            ui.collapsing("Material Editor", |ui| {
                if index != WATER {
                    ui.add(egui::Slider::new(&mut g.friction, 0.0..=5.).text("Friction"));
                }
                ui.horizontal(|ui| {
                    ui.color_edit_button_rgb(&mut g.color);
                    ui.add(egui::TextEdit::singleline(&mut g.name).char_limit(64));
                });
                ui.add(
                    egui::Slider::new(g.surface.roughness.get_or_insert(0.5), 0.04..=1.)
                        .text("Roughness"),
                );
                if ui
                    .add(
                        egui::Slider::new(&mut g.surface.uv_scale[0], 0.05..=8.).text("Tile scale"),
                    )
                    .changed()
                {
                    g.surface.uv_scale[1] = g.surface.uv_scale[0];
                }
                ui.add(
                    egui::Slider::new(&mut g.surface.normal_scale, 0.0..=10.)
                        .text("Normal strength"),
                );
                ui.add(
                    egui::Slider::new(&mut g.surface.emissive_strength, 0.0..=10.).text("Emission"),
                );
                for kind in TextureMap::ALL {
                    ui.push_id(kind, |ui| {
                        ui.label(kind.label());
                        if let Some(path) = g.surface.maps.get(&kind) {
                            ui.small(path);
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Browse…").clicked()
                                && let Some(path) = rfd::FileDialog::new()
                                    .set_directory(self.project_root)
                                    .pick_file()
                            {
                                match super::textures::import_texture(self.project_root, &path) {
                                    Ok(path) => {
                                        g.surface.maps.insert(kind, path);
                                    }
                                    Err(e) => self.console.push(super::simple_console(
                                        super::Severity::Error,
                                        "terrain",
                                        e,
                                    )),
                                }
                            }
                            if ui.button("Clear").clicked() {
                                g.surface.maps.remove(&kind);
                            }
                        });
                    });
                }
            });
        }
        if self.terrain.pending.is_none()
            && (create
                || env
                    .terrain
                    .as_ref()
                    .map_or_else(|| draft != Terrain::default(), |t| *t != draft))
        {
            env.terrain = Some(draft);
            self.apply_environment(env);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrain_region_generation_and_ray_paint() {
        let mut t = Terrain::default();
        let b = Brush {
            layer: 24,
            ..Default::default()
        };
        let region = Some([Vec3::splat(-3.), Vec3::splat(3.)]);
        b.generate(&mut t, region, false);
        let copy = t.clone();
        b.generate(&mut t, region, false);
        assert_eq!(copy, t);
        assert_eq!(t.cells[0], Default::default());
        let p = hit(
            &t,
            WorldRay {
                origin: Vec3::new(0.5, 20., 0.5),
                direction: Vec3::NEG_Y,
            },
        )
        .unwrap();
        let i = t.index(p.x, p.z).unwrap();
        assert_eq!(t.cells[i].ground, 24);
        let h = t.cells[i].height;
        Brush::default().stamp(&mut t, p, Paint, None);
        assert_eq!(t.cells[i].ground, 0);
        assert_eq!(t.cells[i].height.to_bits(), h.to_bits());
        b.stamp(&mut t, p, Subtract, None);
        assert!(t.cells[i].height < h);
        assert!(t.valid());
    }
}
