use super::{Icon, Terrain, TextureMap, WATER, egui};
use engine_world::terrain::Ground;
use std::{collections::BTreeSet, path::Path};

#[derive(Default)]
pub(super) struct Browser {
    filter: &'static str,
    favorites: BTreeSet<usize>,
    recent: Vec<usize>,
    size: Option<f32>,
    query: String,
    message: String,
}

fn category(slot: usize) -> &'static str {
    match slot {
        WATER => "Liquid",
        4 | 6..=13 => "Rock",
        20 | 21 => "Built",
        25.. => "Custom",
        _ => "Natural",
    }
}

impl Browser {
    pub fn filters(&mut self, ui: &mut egui::Ui) {
        ui.add(egui::TextEdit::singleline(&mut self.query).hint_text("Search materials…"));
        ui.horizontal_wrapped(|ui| {
            for group in [
                "All",
                "Natural",
                "Rock",
                "Built",
                "Liquid",
                "Custom",
                "Favorites",
                "Recent",
            ] {
                ui.selectable_value(
                    &mut self.filter,
                    if group == "All" { "" } else { group },
                    group,
                );
            }
        });
        ui.add(egui::Slider::new(self.size.get_or_insert(44.), 28.0..=100.).text("Thumbnail"));
    }
    pub fn entries(&self, t: &Terrain) -> Vec<usize> {
        let query = self.query.to_lowercase();
        let mut slots: Vec<_> = (0..t.palette.len())
            .filter(|&i| {
                let show = match self.filter {
                    "" => true,
                    "Favorites" => self.favorites.contains(&i),
                    "Recent" => self.recent.contains(&i),
                    group => category(i) == group,
                };
                show && t.palette[i].name.to_lowercase().contains(&query)
            })
            .collect();
        if self.filter == "Recent" {
            slots.sort_by_key(|i| self.recent.iter().position(|slot| slot == i));
        }
        slots
    }
    pub fn record(&mut self, slot: usize) {
        self.recent.retain(|i| *i != slot);
        self.recent.insert(0, slot);
        self.recent.truncate(10);
    }
    pub fn thumbnail(
        &self,
        ui: &egui::Ui,
        root: &Path,
        g: &Ground,
        index: usize,
    ) -> egui::Image<'static> {
        let size = self.size.unwrap_or(44.);
        let path = g.surface.maps.get(&TextureMap::BaseColor);
        if let Some(path) = path {
            if let Some(bytes) = renderer_wgpu::terrain_maps::embedded(path) {
                return egui::Image::from_bytes(format!("bytes://{path}"), bytes)
                    .fit_to_exact_size(egui::Vec2::splat(size));
            }
            if let Ok(file) = root.join(path).canonicalize()
                && file.starts_with(root)
            {
                return egui::Image::new(format!("file://{}", file.display()))
                    .fit_to_exact_size(egui::Vec2::splat(size));
            }
        }
        let icon = if index == WATER {
            Icon::Droplet
        } else {
            Icon::SwatchBook
        };
        icon.image(ui.visuals().text_color(), size)
    }

    pub fn actions(
        &mut self,
        ui: &mut egui::Ui,
        root: &Path,
        t: &mut Terrain,
        i: usize,
    ) -> Option<usize> {
        let mut selected = None;
        ui.horizontal_wrapped(|ui| {
            let starred = self.favorites.contains(&i);
            if ui.selectable_label(starred, "Favorite").clicked() && !self.favorites.remove(&i) {
                self.favorites.insert(i);
            }
            if i < 25
                && ui
                    .button("Reset preset")
                    .on_hover_text("Use the current engine default for this slot")
                    .clicked()
            {
                t.palette[i] = Terrain::default().palette.swap_remove(i);
            }
            let dialog = || {
                rfd::FileDialog::new()
                    .set_directory(root)
                    .add_filter("Terrain material", &["json"])
            };
            if i != WATER
                && ui.button("Export material…").clicked()
                && let Some(path) = dialog().set_file_name("ground.terrain.json").save_file()
            {
                self.message = save(&path, &t.palette[i]).err().unwrap_or_default();
            }
            if ui.button("Import material…").clicked()
                && let Some(path) = dialog().pick_file()
            {
                match import(&path, t) {
                    Ok(slot) => {
                        self.message.clear();
                        selected = Some(slot);
                    }
                    Err(e) => self.message = e,
                }
            }
            if i >= 25 && i + 1 == t.palette.len() && ui.button("Delete last material").clicked() {
                let entry = t.palette.pop().expect("selected entry");
                if t.valid() {
                    selected = Some(0);
                    self.favorites.remove(&i);
                    self.recent.retain(|v| *v != i);
                    self.message.clear();
                } else {
                    t.palette.push(entry);
                    self.message = "Replace this material on terrain before deleting it.".into();
                }
            }
        });
        if !self.message.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.message);
        }
        selected
    }
}
fn save(path: &Path, g: &Ground) -> Result<(), String> {
    let data = serde_json::to_string_pretty(g).map_err(|e| e.to_string())?;
    std::fs::write(path, data).map_err(|e| e.to_string())
}
fn import(path: &Path, t: &mut Terrain) -> Result<usize, String> {
    if path.metadata().map_err(|e| e.to_string())?.len() > 1024 * 1024 {
        return Err("Material file exceeds 1 MiB".into());
    }
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let entry = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    t.palette.push(entry);
    if !t.valid() {
        t.palette.pop();
        return Err("Invalid terrain material".into());
    }
    Ok(t.palette.len() - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_library_round_trip_and_filters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sand.terrain.json");
        let mut t = Terrain::default();
        save(&path, &t.palette[5]).unwrap();
        let slot = import(&path, &mut t).unwrap();
        assert_eq!(slot, 25);
        assert_eq!(t.palette[slot], t.palette[5]);
        let mut browser = Browser {
            filter: "Recent",
            ..Default::default()
        };
        browser.record(5);
        browser.record(1);
        browser.record(5);
        assert_eq!(browser.entries(&t), [5, 1]);
        browser.filter = "Custom";
        assert_eq!(browser.entries(&t), [slot]);
        let mut invalid = t.palette[slot].clone();
        invalid.friction = -1.;
        save(&path, &invalid).unwrap();
        assert!(import(&path, &mut t).is_err());
        assert_eq!(t.palette.len(), 26);
    }
}
