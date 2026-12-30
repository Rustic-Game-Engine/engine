use super::{EditorViewer, egui};
use engine_world::{TextureMap, terrain::Terrain};
use num_traits::ToPrimitive;
#[derive(Clone)]
struct Brush {
    layer: usize,
    radius: f32,
    amount: f32,
    mode: usize,
}
impl Default for Brush {
    fn default() -> Self {
        Self {
            layer: 0,
            radius: 2.,
            amount: 1.,
            mode: 0,
        }
    }
}
impl EditorViewer<'_> {
    pub(super) fn terrain_editor(&mut self, ui: &mut egui::Ui, slot: &mut Option<Terrain>) {
        let Some(terrain) = slot else {
            if ui.button("Create terrain").clicked() {
                *slot = Some(Terrain::default());
            }
            return;
        };
        let id = ui.id().with("terrain brush");
        let mut brush = ui.data_mut(|distance| distance.get_temp::<Brush>(id).unwrap_or_default());
        ui.label("32 × 32 m · centered at the world origin");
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
        self.surface_settings(ui, terrain, &mut brush);
        ui.collapsing("Water waves", |ui| {
            ui.checkbox(&mut terrain.ray_tracing, "Ray-traced reflections");
            ui.checkbox(&mut terrain.spray, "Splash particles");
            ui.horizontal_wrapped(|ui| {
                ui.label("Subdivisions");
                for n in [1, 2, 4] {
                    ui.selectable_value(&mut terrain.subdivisions, n, format!("{n}×"));
                }
            });
            ui.add(egui::Slider::new(&mut terrain.steepness, 0.0..=1.).text("Gerstner steepness"));
            ui.add(egui::Slider::new(&mut terrain.amplitude, 0.0..=2.).text("Amplitude (m)"));
            ui.add(egui::Slider::new(&mut terrain.wavelength, 0.5..=50.).text("Wavelength (m)"));
            ui.add(egui::Slider::new(&mut terrain.speed, 0.0..=20.).text("Speed (m/s)"));
        });
        ui.horizontal_wrapped(|ui| {
            for (i, label) in [
                "Paint", "Raise", "Lower", "Flatten", "Water", "Source", "Drain",
            ]
            .iter()
            .enumerate()
            {
                if ui.selectable_value(&mut brush.mode, i, *label).clicked()
                    && i == 0
                    && brush.layer == 19
                {
                    brush.layer = 0;
                }
            }
        });
        ui.add(egui::Slider::new(&mut brush.radius, 0.25..=24.).text("Radius (m)"));
        if matches!(brush.mode, 1..=5) {
            ui.add(
                egui::Slider::new(&mut brush.amount, 0.0..=10.).text(if brush.mode == 5 {
                    "Inflow (m/s)"
                } else {
                    "Amount (m)"
                }),
            );
        }
        terrain_preview(ui, terrain, &brush);
        ui.data_mut(|distance| distance.insert_temp(id, brush));
        if ui.button("Remove terrain").clicked() {
            *slot = None;
        }
    }
    fn surface_settings(&mut self, ui: &mut egui::Ui, terrain: &mut Terrain, brush: &mut Brush) {
        egui::ComboBox::from_label("Surface")
            .selected_text(&terrain.palette[brush.layer].name)
            .show_ui(ui, |ui| {
                for (i, g) in terrain.palette.iter().enumerate() {
                    if ui.selectable_value(&mut brush.layer, i, &g.name).clicked() {
                        brush.mode = if i == 19 { 4 } else { 0 };
                    }
                }
            });
        let g = &mut terrain.palette[brush.layer];
        ui.collapsing("Edit surface", |ui| {
            ui.horizontal(|ui| {
                ui.color_edit_button_rgb(&mut g.color);
                ui.add(egui::TextEdit::singleline(&mut g.name).char_limit(64));
            });
            ui.add(
                egui::Slider::new(g.surface.roughness.get_or_insert(0.5), 0.04..=1.)
                    .text("Roughness"),
            );
            ui.add(egui::Slider::new(&mut g.surface.uv_scale[0], 0.05..=8.).text("Tile scale"));
            g.surface.uv_scale[1] = g.surface.uv_scale[0];
            for kind in [
                TextureMap::BaseColor,
                TextureMap::Normal,
                TextureMap::Roughness,
            ] {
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
fn terrain_preview(ui: &mut egui::Ui, terrain: &mut Terrain, brush: &Brush) {
    ui.small("Click to apply · +X right, +Z down · bright cells mark sources");
    let pixels = terrain
        .cells
        .iter()
        .map(|c| {
            let color = terrain.palette[if c.depth > 0. {
                19
            } else {
                usize::from(c.ground)
            }]
            .color;
            let brightness = (0.8 + c.height * 0.05).clamp(0.25, 1.5);
            if c.source > 0. {
                ui.visuals().strong_text_color()
            } else {
                let [r, g, b] = color.map(|v| {
                    (v.powf(1. / 2.2) * brightness * 255.)
                        .clamp(0., 255.)
                        .to_u8()
                        .unwrap_or_default()
                });
                egui::Color32::from_rgb(r, g, b)
            }
        })
        .collect();
    let image = egui::ColorImage::new([terrain.size, terrain.size], pixels);
    let handle = ui
        .ctx()
        .load_texture("Terrain", image, egui::TextureOptions::NEAREST);
    let size = egui::Vec2::splat(ui.available_width().min(384.));
    let response = ui.add(egui::Image::new((handle.id(), size)).sense(egui::Sense::click()));
    if let Some(pos) = response.hover_pos() {
        let p = (pos - response.rect.min) / size.x * 32. - egui::Vec2::splat(16.);
        if let Some(index) = terrain.index(p.x, p.y) {
            let cell = terrain.cells[index];
            ui.label(format!(
                "Height {:.2} m · Depth {:.2} m · Source {:.2} m/s",
                cell.height, cell.depth, cell.source
            ));
            if response.clicked() {
                let dx = terrain.spacing();
                for (i, c) in terrain.cells.iter_mut().enumerate() {
                    let x = (i % terrain.size)
                        .abs_diff(index % terrain.size)
                        .to_f32()
                        .unwrap_or_default();
                    let z = (i / terrain.size)
                        .abs_diff(index / terrain.size)
                        .to_f32()
                        .unwrap_or_default();
                    let distance = x.hypot(z) * dx / brush.radius;
                    if distance > 1. {
                        continue;
                    }
                    match brush.mode {
                        0 => c.ground = brush.layer.min(18).to_u8().unwrap_or_default(),
                        1 | 2 => {
                            c.height = (c.height
                                + if brush.mode == 1 { 1. } else { -1. }
                                    * brush.amount
                                    * (1. - distance * distance))
                                .clamp(-500., 500.);
                        }
                        3 => c.height = brush.amount,
                        4 => c.depth = brush.amount,
                        5 => c.source = brush.amount,
                        _ => {
                            c.source = 0.;
                            c.depth = 0.;
                        }
                    }
                }
            }
        }
    }
}
