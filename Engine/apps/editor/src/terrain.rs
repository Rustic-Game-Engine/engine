use super::{EditorApp, EditorViewer, Icon, Severity, Vec2, Vec3, WorldRay, egui};
use Tool::{
    Add, Drain, Erode, Fill, Flatten, Generate, Grow, Hollow, Lower, Noise, Paint, Raise, Remove,
    Replace, Select, Smooth, Source, Subtract, Water,
};
use engine_world::{
    TextureMap,
    terrain::{Terrain, WATER},
};
use num_traits::ToPrimitive;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Tool {
    Hollow,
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

/// Compact row-major cells. A move snapshots the source before clearing so
/// overlapping pastes are safe. Reject stale indices after palette changes.
struct Clipboard {
    cells: Vec<engine_world::terrain::Cell>,
    width: usize,
    origin: usize,
    size: usize,
    palette: Vec<String>,
}
impl Clipboard {
    fn copy(terrain: &Terrain, [start, end]: [Vec3; 2]) -> Self {
        let lo = start.min(end);
        let hi = start.max(end);
        let left = terrain.cell_axis(lo.x);
        let right = terrain.cell_axis(hi.x);
        let top = terrain.cell_axis(lo.z);
        let bottom = terrain.cell_axis(hi.z);
        let mut cells = Vec::new();
        for row in top..=bottom {
            cells.extend_from_slice(
                &terrain.cells[row * terrain.size + left..=row * terrain.size + right],
            );
        }
        Self {
            cells,
            width: right - left + 1,
            origin: top * terrain.size + left,
            size: terrain.size,
            palette: terrain.palette.iter().map(|g| g.name.clone()).collect(),
        }
    }
    fn paste(
        &self,
        terrain: &mut Terrain,
        at: Vec3,
        moving: bool,
    ) -> Result<[Vec3; 2], &'static str> {
        if terrain.size != self.size
            || !self
                .palette
                .iter()
                .eq(terrain.palette.iter().map(|g| &g.name))
        {
            return Err("Resolution or palette changed. Copy the selection again.");
        }
        let height = self.cells.len() / self.width;
        let x = terrain
            .cell_axis(at.x)
            .saturating_sub(self.width / 2)
            .min(self.size - self.width);
        let z = terrain
            .cell_axis(at.z)
            .saturating_sub(height / 2)
            .min(self.size - height);
        let target = z * self.size + x;
        if moving {
            for (row, source) in self.cells.chunks_exact(self.width).enumerate() {
                let i = self.origin + row * self.size;
                if &terrain.cells[i..i + self.width] != source {
                    return Err("The source changed. Select the terrain again.");
                }
            }
            for row in 0..height {
                let i = self.origin + row * self.size;
                terrain.cells[i..i + self.width].fill(engine_world::terrain::Cell::default());
            }
        }
        for (row, source) in self.cells.chunks_exact(self.width).enumerate() {
            let i = target + row * self.size;
            terrain.cells[i..i + self.width].copy_from_slice(source);
        }
        Ok([
            center(terrain, target),
            center(terrain, target + (height - 1) * self.size + self.width - 1),
        ])
    }
}

struct Brush {
    tool: Tool,
    layer: usize,
    from: usize,
    radius: f32,
    amount: f32,
    height: f32,
    hardness: f32,
    volume: bool,
    offset: f32,
    square: bool,
    seed: u16,
    frequency: f32,
    octaves: u8,
    roughness: f32,
    flood: bool,
    sea_level: f32,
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
            volume: false,
            offset: 0.,
            square: false,
            seed: 42,
            frequency: 0.25,
            octaves: 4,
            roughness: 0.5,
            flood: false,
            sea_level: 0.,
        }
    }
}
#[derive(Default)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independently visible Inspector sections and dock focus request"
)]
pub(super) struct Workspace {
    pub active: bool,
    pub focus: bool,
    pub pending: Option<Terrain>,
    brush: Brush,
    last: Option<Vec3>,
    region: Option<[Vec3; 2]>,
    clipboard: Option<Clipboard>,
    placement: Option<bool>,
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
        self.placement = None;
        self.brush.tool = tool;
        self.focus = true;
        self.panel = true;
        if matches!(tool, Paint | Replace | Add | Generate) {
            self.materials = true;
        }
    }
    fn stroke(&mut self, p: Vec3, tool: Tool, radius: f32) {
        let Some(t) = self.pending.as_mut() else {
            return;
        };
        let b = &self.brush;
        let start = self.last.unwrap_or(p);
        let delta = p - start;
        let steps = (delta.length() / (radius * 0.5))
            .ceil()
            .to_u16()
            .unwrap_or(1)
            .clamp(1, 128);
        for j in 1..=steps {
            let location = start.lerp(p, f32::from(j) / f32::from(steps));
            if let Some(op) = b.volume_operation(tool) {
                if inside(location, self.region) {
                    t.volume.stamp(location, radius, b.square, op);
                }
            } else {
                b.stamp(t, location, tool, self.region);
            }
        }
        self.last = Some(p);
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
            if self.terrain.pending.take().is_none() && self.terrain.placement.take().is_none() {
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
    fn volume_operation(&self, tool: Tool) -> Option<engine_world::terrain::volume::Operation> {
        use engine_world::terrain::volume::Operation;
        if !self.volume {
            return None;
        }
        let layer = self.layer.to_u32()?;
        Some(match tool {
            Add => Operation::Add(layer),
            Subtract => Operation::Subtract,
            Paint => Operation::Paint(layer),
            Replace => Operation::Replace(self.from.to_u32()?, layer),
            Smooth => Operation::Smooth,
            Grow => Operation::Grow,
            Erode => Operation::Erode,
            Hollow => Operation::Hollow,
            _ => return None,
        })
    }
    fn target(&self, terrain: Option<&Terrain>, ray: WorldRay) -> Option<Vec3> {
        let surface = terrain.and_then(|t| hit(t, ray));
        if self.volume_operation(self.tool).is_none() {
            return if terrain.is_none() {
                super::ray_ground_intersection(ray).filter(|v| v.x.abs() < 16. && v.z.abs() < 16.)
            } else {
                surface
            };
        }
        let mut distance = surface.map_or(f32::INFINITY, |p| p.distance(ray.origin));
        if let Some(t) = terrain {
            for face in t.volume.faces() {
                let [a, b, c, d] = face.points;
                for middle in [b, d] {
                    if let Some(depth) = engine_editor::ray_triangle(ray, a, middle, c) {
                        distance = distance.min(depth);
                    }
                }
            }
        }
        let p = if distance.is_finite() {
            ray.origin + distance * ray.direction
        } else {
            super::ray_ground_intersection(ray)?
        };
        Some(p + Vec3::Y * self.offset)
    }
    fn effective_tool(&self, mods: egui::Modifiers) -> Tool {
        if mods.shift {
            Smooth
        } else if mods.ctrl {
            match self.tool {
                Add | Raise | Grow => Subtract,
                Subtract | Lower | Erode => Add,
                Water | Source => Remove,
                Remove | Drain => Water,
                other => other,
            }
        } else {
            self.tool
        }
    }
    fn preview(
        &self,
        ui: &egui::Ui,
        rect: egui::Rect,
        vp: glam::Mat4,
        p: Vec3,
        (tool, radius): (Tool, f32),
        region: Option<[Vec3; 2]>,
    ) {
        let extent = Vec2::new(rect.width(), rect.height());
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

        let points = (0..48_u16)
            .map(|j| {
                let (s, c) = (f32::from(j) * std::f32::consts::TAU / 48.).sin_cos();
                let scale = if self.square {
                    s.abs().max(c.abs())
                } else {
                    1.
                };
                project(p + Vec3::new(s, 0., c) * radius / scale)
            })
            .collect();
        let painter = ui.painter_at(rect);
        painter.add(egui::Shape::convex_polygon(
            points,
            color.gamma_multiply(0.22),
            egui::Stroke::new(2., color),
        ));
        if self.volume_operation(tool).is_some() {
            for axis in [Vec3::X, Vec3::Z] {
                let path = (0..48_u16)
                    .map(|j| {
                        let (s, c) = (f32::from(j) * std::f32::consts::TAU / 48.).sin_cos();
                        let scale = if self.square {
                            s.abs().max(c.abs())
                        } else {
                            1.
                        };
                        project(p + (axis * s + Vec3::Y * c) * radius / scale)
                    })
                    .collect();
                painter.add(egui::Shape::closed_line(path, egui::Stroke::new(1., color)));
            }
        }
        if let Some([a, d]) = region {
            painter.add(egui::Shape::closed_line(
                [a, Vec3::new(a.x, a.y, d.z), d, Vec3::new(d.x, a.y, a.z)]
                    .map(project)
                    .to_vec(),
                egui::Stroke::new(2., ui.visuals().warn_fg_color),
            ));
        }
    }
    fn generation_panel(
        &mut self,
        ui: &mut egui::Ui,
        terrain: &mut Terrain,
        region: Option<[Vec3; 2]>,
    ) -> bool {
        ui.horizontal(|ui| {
            if ui.button("Random seed").clicked() {
                let time = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                let [low, high, _, _] = time.subsec_nanos().to_le_bytes();
                self.seed = u16::from_le_bytes([low, high]);
            }
        });
        ui.add(egui::Slider::new(&mut self.octaves, 1..=8).text("Octaves"));
        ui.add(egui::Slider::new(&mut self.roughness, 0.0..=1.).text("Roughness"));
        ui.checkbox(&mut self.flood, "Fill below sea level");
        if self.flood {
            ui.add(egui::Slider::new(&mut self.sea_level, -500.0..=500.).text("Sea level"));
        }
        ui.add(egui::Slider::new(&mut self.seed, 0..=65535).text("Seed"));
        ui.add(egui::Slider::new(&mut self.frequency, 0.01..=2.).text("Frequency"));
        ui.add(egui::Slider::new(&mut self.amount, 0.0..=10.).text("Amplitude"));
        ui.add(egui::Slider::new(&mut self.height, -500.0..=500.).text("Elevation"));
        let run = ui.button("Generate").clicked();
        let clear = ui.button("Clear region").clicked();
        if run || clear {
            self.generate(terrain, region, clear);
        }
        run || clear
    }
    fn generate(&self, terrain: &mut Terrain, region: Option<[Vec3; 2]>, clear: bool) {
        for i in 0..terrain.cells.len() {
            let point = center(terrain, i);
            if !inside(point, region) {
                continue;
            }
            let cell = &mut terrain.cells[i];
            *cell = engine_world::terrain::Cell::default();
            if clear {
                continue;
            }
            let phase = f32::from(self.seed) * 0.137;
            let mut height = self.height;
            let mut frequency = 1.;
            let mut amplitude = self.amount;
            for _ in 0..self.octaves {
                let x = point.x * self.frequency * frequency + phase * frequency;
                let z = point.z * self.frequency * frequency - phase;
                height += amplitude * (x + z.sin()).sin() * (z + x.cos()).cos();
                frequency *= 2.;
                amplitude *= self.roughness;
            }
            cell.height = height.clamp(-500., 500.);
            if self.flood {
                cell.depth = (self.sea_level - cell.height).max(0.);
            }
            cell.ground = self.layer.to_u32().unwrap_or_default();
        }
    }
    fn stamp(&self, terrain: &mut Terrain, origin: Vec3, tool: Tool, region: Option<[Vec3; 2]>) {
        let old = matches!(tool, Smooth | Erode | Grow).then(|| terrain.cells.clone());
        let size = terrain.size;
        let radius = self.radius.max(terrain.spacing() * 0.71);
        for z in terrain.cell_axis(origin.z - radius)..=terrain.cell_axis(origin.z + radius) {
            for x in terrain.cell_axis(origin.x - radius)..=terrain.cell_axis(origin.x + radius) {
                let i = z * size + x;
                let point = center(terrain, i);
                if !inside(point, region) {
                    continue;
                }
                let offset = (origin - point).abs();
                let dist = if self.square {
                    offset.x.max(offset.z)
                } else {
                    offset.x.hypot(offset.z)
                };
                if dist > radius {
                    continue;
                }
                let weight = ((1. - dist / radius) / (1. - self.hardness).max(0.001)).clamp(0., 1.);
                let amount = self.amount * weight;
                let layer = self.layer.to_u32().unwrap_or_default();
                let cell = &mut terrain.cells[i];
                match tool {
                    Add | Raise => {
                        cell.height += amount;
                        if tool == Add {
                            cell.ground = layer;
                        }
                    }
                    Subtract | Lower => cell.height -= amount,
                    Paint => cell.ground = layer,
                    Replace if cell.ground as usize == self.from => cell.ground = layer,
                    Fill => {
                        cell.height = self.height;
                        cell.ground = layer;
                    }
                    Flatten => cell.height += (self.height - cell.height) * amount.min(1.),
                    Water => cell.depth = self.amount,
                    Source => cell.source = self.amount,
                    Drain => cell.source = -self.amount,
                    Remove => {
                        cell.depth = 0.;
                        cell.source = 0.;
                    }
                    Noise => {
                        cell.height +=
                            amount * (point.x * 13.1 + point.z * 37.7 + f32::from(self.seed)).sin();
                    }
                    Smooth | Erode | Grow => {
                        if let Some(old) = &old {
                            let neighbors = [
                                z * size + x.saturating_sub(1),
                                z * size + (x + 1).min(size - 1),
                                z.saturating_sub(1) * size + x,
                                (z + 1).min(size - 1) * size + x,
                            ]
                            .map(|j| old[j].height);
                            let delta = neighbors.iter().sum::<f32>() * 0.25 - cell.height;
                            cell.height += amount.min(1.)
                                * match tool {
                                    Erode => delta.min(0.),
                                    Grow => {
                                        neighbors.into_iter().fold(cell.height, f32::max)
                                            - cell.height
                                    }
                                    _ => delta,
                                };
                        }
                    }
                    _ => {}
                }
                cell.height = cell.height.clamp(-500., 500.);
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
        let w = &mut *self.terrain;
        let t = w
            .pending
            .as_ref()
            .or(self.document.world().environment().terrain.as_ref());
        let b = &mut w.brush;
        let Some(p) = b.target(t, ray) else {
            return;
        };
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
        let tool = b.effective_tool(mods);
        let radius = if b.volume_operation(tool).is_some() {
            b.radius.clamp(0.87, 16.)
        } else {
            (t.map_or(1., Terrain::spacing) * 0.71).max(b.radius)
        };
        b.preview(
            ui,
            rect,
            self.camera.view_projection(extent.x / extent.y),
            p,
            (tool, radius),
            w.region,
        );
        if !(pressed
            || down
                && response.is_pointer_button_down_on()
                && (w.pending.is_some() || tool == Select))
        {
            return;
        }
        if mods.alt {
            if b.volume_operation(tool).is_some()
                && let Some(layer) =
                    t.and_then(|terrain| terrain.volume.material(p + ray.direction * 0.5))
            {
                b.layer = layer as usize;
            } else if let Some(t) = t
                && let Some(i) = t.index(p.x, p.z)
            {
                b.layer = t.cells[i].ground as usize;
                b.height = p.y;
            }
            return;
        }
        if tool == Select {
            self.place_region(p, pressed);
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
        w.stroke(p, tool, radius);
        self.request_preview = true;
        ui.ctx().request_repaint();
    }

    fn place_region(&mut self, p: Vec3, pressed: bool) {
        let w = &mut *self.terrain;
        if pressed && let Some(moving) = w.placement.take() {
            if let (Some(clipboard), Some(mut target)) = (
                &w.clipboard,
                self.document.world().environment().terrain.clone(),
            ) {
                match clipboard.paste(&mut target, p, moving) {
                    Ok(region) => {
                        w.region = Some(region);
                        w.pending = Some(target);
                        self.request_preview = true;
                    }
                    Err(message) => self.console.push(super::simple_console(
                        Severity::Error,
                        "terrain",
                        message.to_owned(),
                    )),
                }
            }
            return;
        }
        if w.pending.is_none() {
            if pressed {
                w.region = Some([p, p]);
            }
            if let Some(r) = &mut w.region {
                r[1] = p;
            }
        }
    }
    fn selection_panel(w: &mut Workspace, ui: &mut egui::Ui, terrain: &Terrain) {
        ui.label("Drag in the viewport to limit edits and generation to a rectangle.");
        if let Some(region) = w.region {
            if ui.button("Copy").clicked() {
                w.clipboard = Some(Clipboard::copy(terrain, region));
            }
            if ui.button("Move").clicked() {
                w.clipboard = Some(Clipboard::copy(terrain, region));
                w.placement = Some(true);
            }
        }
        if w.clipboard.is_some() && ui.button("Paste").clicked() {
            w.placement = Some(false);
        }
        if w.placement.is_some() {
            ui.label("Click the new center in the viewport.");
        }
    }
    fn shape_panel(ui: &mut egui::Ui, b: &mut Brush) {
        if matches!(
            b.tool,
            Add | Subtract | Grow | Erode | Smooth | Paint | Replace | Hollow
        ) && ui.checkbox(&mut b.volume, "Volume layer").changed()
            && !b.volume
            && b.tool == Hollow
        {
            b.tool = Add;
        }
        let solid = b.volume_operation(b.tool).is_some();
        if solid {
            ui.selectable_value(&mut b.tool, Hollow, "Hollow");
            ui.add(egui::Slider::new(&mut b.offset, -32.0..=32.).text("Height offset"));
        }
        ui.horizontal(|ui| {
            ui.selectable_value(
                &mut b.square,
                false,
                if solid { "Sphere" } else { "Circle" },
            );
            ui.selectable_value(&mut b.square, true, if solid { "Cube" } else { "Square" });
        });
        ui.add(
            egui::Slider::new(&mut b.radius, if solid { 0.87..=16. } else { 0.25..=256. })
                .logarithmic(true)
                .text("Radius (m)"),
        );
        if matches!(b.tool, Fill | Flatten) {
            ui.add(egui::Slider::new(&mut b.height, -500.0..=500.).text("Elevation"));
        }
        if !solid && !matches!(b.tool, Paint | Replace | Remove | Fill) {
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
    }
    fn brush_settings(w: &mut Workspace, ui: &mut egui::Ui, terrain: &mut Terrain) -> bool {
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
                    Self::selection_panel(w, ui, terrain);
                }
                Generate => {
                    create = b.generation_panel(ui, terrain, w.region);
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
                    Self::shape_panel(ui, b);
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
        create
    }
    pub(super) fn terrain_editor(&mut self, ui: &mut egui::Ui) {
        let mut env = self.document.world().environment().clone();
        let mut draft = env.terrain.clone().unwrap_or_default();
        let terrain = &mut draft;
        let w = &mut *self.terrain;
        let create = Self::brush_settings(w, ui, terrain);
        let b = &mut w.brush;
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
            let index = Self::library(w, ui, terrain);
            self.material_controls(ui, terrain, index);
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

    fn library(w: &mut Workspace, ui: &mut egui::Ui, terrain: &mut Terrain) -> usize {
        let b = &mut w.brush;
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
                        renderer_wgpu::terrain_maps::embedded(path)
                            .map(|bytes| egui::Image::from_bytes(format!("bytes://{path}"), bytes))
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
        index
    }
    fn material_controls(&mut self, ui: &mut egui::Ui, terrain: &mut Terrain, index: usize) {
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
                .add(egui::Slider::new(&mut g.surface.uv_scale[0], 0.05..=8.).text("Tile scale"))
                .changed()
            {
                g.surface.uv_scale[1] = g.surface.uv_scale[0];
            }
            ui.add(
                egui::Slider::new(&mut g.surface.normal_scale, 0.0..=10.).text("Normal strength"),
            );
            ui.add(egui::Slider::new(&mut g.surface.emissive_strength, 0.0..=10.).text("Emission"));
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
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrain_overlap_move_preserves_sources_and_layers() {
        let mut terrain = Terrain::default();
        terrain.cells[0].depth = 2.;
        terrain.cells[0].source = 0.5;
        terrain.cells[1].ground = 24;
        let data = Clipboard::copy(&terrain, [center(&terrain, 0), center(&terrain, 1)]);
        let destination = center(&terrain, 2);
        data.paste(&mut terrain, destination, true).unwrap();
        assert_eq!(terrain.cells[0], engine_world::terrain::Cell::default());
        assert_eq!(terrain.cells[1].depth.to_bits(), 2_f32.to_bits());
        assert_eq!(terrain.cells[1].source.to_bits(), 0.5_f32.to_bits());
        assert_eq!(terrain.cells[2].ground, 24);
    }
    #[test]
    fn terrain_region_generation_and_ray_paint() {
        let mut terrain = Terrain::default();
        let brush = Brush {
            layer: 24,
            ..Default::default()
        };
        let region = Some([Vec3::splat(-3.), Vec3::splat(3.)]);
        brush.generate(&mut terrain, region, false);
        let copy = terrain.clone();
        brush.generate(&mut terrain, region, false);
        assert_eq!(copy, terrain);
        assert_eq!(terrain.cells[0], engine_world::terrain::Cell::default());
        let point = hit(
            &terrain,
            WorldRay {
                origin: Vec3::new(0.5, 20., 0.5),
                direction: Vec3::NEG_Y,
            },
        )
        .unwrap();
        let index = terrain.index(point.x, point.z).unwrap();
        assert_eq!(terrain.cells[index].ground, 24);
        let initial_height = terrain.cells[index].height;
        Brush::default().stamp(&mut terrain, point, Paint, None);
        assert_eq!(terrain.cells[index].ground, 0);
        assert_eq!(
            terrain.cells[index].height.to_bits(),
            initial_height.to_bits()
        );
        brush.stamp(&mut terrain, point, Subtract, None);
        assert!(terrain.cells[index].height < initial_height);
        assert!(terrain.valid());
    }
}
