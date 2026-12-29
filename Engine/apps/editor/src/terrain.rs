use super::{EditorViewer, egui};
use engine_world::{TextureMap, terrain::Terrain};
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
        let Some(t) = slot else {
            if ui.button("Create terrain").clicked() {
                *slot = Some(Terrain::default());
            }
            return;
        };
        let id = ui.id().with("terrain brush");
        let mut brush = ui.data_mut(|d| d.get_temp::<Brush>(id).unwrap_or_default());
        ui.label("32 × 32 m · centered at the world origin");
        ui.horizontal_wrapped(|ui| {
            ui.label("Fidelity");
            for n in [16, 32, 64, 128] {
                if ui.selectable_label(t.size == n, format!("{n}²")).clicked() && t.size != n {
                    t.resize(n);
                }
            }
        });
        egui::ComboBox::from_label("Surface")
            .selected_text(&t.palette[brush.layer].name)
            .show_ui(ui, |ui| {
                for (i, g) in t.palette.iter().enumerate() {
                    if ui.selectable_value(&mut brush.layer, i, &g.name).clicked() {
                        brush.mode = if i == 19 { 4 } else { 0 };
                    }
                }
            });
        let g = &mut t.palette[brush.layer];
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
        ui.collapsing("Water waves", |ui| {
            ui.checkbox(&mut t.ray_tracing, "Ray-traced reflections");
            ui.checkbox(&mut t.spray, "Splash particles");
            ui.horizontal_wrapped(|ui| {
                ui.label("Subdivisions");
                for n in [1, 2, 4] {
                    ui.selectable_value(&mut t.subdivisions, n, format!("{n}×"));
                }
            });
            ui.add(egui::Slider::new(&mut t.steepness, 0.0..=1.).text("Gerstner steepness"));
            ui.add(egui::Slider::new(&mut t.amplitude, 0.0..=2.).text("Amplitude (m)"));
            ui.add(egui::Slider::new(&mut t.wavelength, 0.5..=50.).text("Wavelength (m)"));
            ui.add(egui::Slider::new(&mut t.speed, 0.0..=20.).text("Speed (m/s)"));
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
        ui.small("Click to apply · +X right, +Z down · bright cells mark sources");
        let pixels = t
            .cells
            .iter()
            .map(|c| {
                let color = t.palette[if c.depth > 0. {
                    19
                } else {
                    usize::from(c.ground)
                }]
                .color;
                let brightness = (0.8 + c.height * 0.05).clamp(0.25, 1.5);
                if c.source > 0. {
                    ui.visuals().strong_text_color()
                } else {
                    let [r, g, b] = color.map(|v| (v.powf(1. / 2.2) * brightness * 255.) as u8);
                    egui::Color32::from_rgb(r, g, b)
                }
            })
            .collect();
        let image = egui::ColorImage::new([t.size, t.size], pixels);
        let handle = ui
            .ctx()
            .load_texture("Terrain", image, egui::TextureOptions::NEAREST);
        let size = egui::Vec2::splat(ui.available_width().min(384.));
        let response = ui.add(egui::Image::new((handle.id(), size)).sense(egui::Sense::click()));
        if let Some(pos) = response.hover_pos() {
            let p = (pos - response.rect.min) / size.x * 32. - egui::Vec2::splat(16.);
            if let Some(index) = t.index(p.x, p.y) {
                let cell = t.cells[index];
                ui.label(format!(
                    "Height {:.2} m · Depth {:.2} m · Source {:.2} m/s",
                    cell.height, cell.depth, cell.source
                ));
                if response.clicked() {
                    let dx = t.spacing();
                    for (i, c) in t.cells.iter_mut().enumerate() {
                        let x = (i % t.size) as f32 - (index % t.size) as f32;
                        let z = (i / t.size) as f32 - (index / t.size) as f32;
                        let d = x.hypot(z) * dx / brush.radius;
                        if d > 1. {
                            continue;
                        }
                        match brush.mode {
                            0 => c.ground = brush.layer.min(18) as u8,
                            1 | 2 => {
                                c.height = (c.height
                                    + if brush.mode == 1 { 1. } else { -1. }
                                        * brush.amount
                                        * (1. - d * d))
                                    .clamp(-500., 500.)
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
        ui.data_mut(|d| d.insert_temp(id, brush));
        if ui.button("Remove terrain").clicked() {
            *slot = None;
        }
    }
}
