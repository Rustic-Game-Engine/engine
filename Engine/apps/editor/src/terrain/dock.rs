use super::{EditorTab, Terrain, Workspace, egui};
use egui_tiles::{Linear, LinearDir, Tile, Tiles, Tree};

fn layout() -> Tree<EditorTab> {
    let mut tiles = Tiles::default();
    let scene = tiles.insert_pane(EditorTab::Hierarchy);
    let view = tiles.insert_pane(EditorTab::Viewport3d);
    let console = tiles.insert_pane(EditorTab::Console);
    let center = tiles.insert_container(Linear::new_binary(
        LinearDir::Vertical,
        [view, console],
        0.82,
    ));
    let mut group = |tabs: [EditorTab; 4]| {
        let ids = tabs.map(|tab| tiles.insert_pane(tab));
        for id in &ids[1..] {
            tiles.set_visible(*id, false);
        }
        tiles.insert_tab_tile(ids.to_vec())
    };
    let tools = group([
        EditorTab::TerrainBrush,
        EditorTab::TerrainGeneration,
        EditorTab::TerrainSelection,
        EditorTab::TerrainProperties,
    ]);
    let library = group([
        EditorTab::TerrainMaterials,
        EditorTab::TerrainMaterialEditor,
        EditorTab::TerrainWater,
        EditorTab::TerrainRendering,
    ]);
    let right = tiles.insert_container(Linear::new_binary(
        LinearDir::Vertical,
        [tools, library],
        0.44,
    ));
    let mut columns = Linear::new(LinearDir::Horizontal, vec![scene, center, right]);
    for (id, share) in [(scene, 0.48), (center, 1.8), (right, 0.72)] {
        columns.shares.set_share(id, share);
    }
    let root = tiles.insert_container(columns);
    Tree::new("terrain-workspace", root, tiles)
}
impl Workspace {
    pub(crate) fn sync_dock(&mut self, dock: &mut Tree<EditorTab>) {
        if !self.active {
            if let Some(normal) = self.normal.take() {
                self.saved = Some(std::mem::replace(dock, normal));
            }
            return;
        }
        if self.normal.is_none() {
            self.normal = Some(std::mem::replace(
                dock,
                self.saved.take().unwrap_or_else(layout),
            ));
        }
        for panel in self.request.drain(..) {
            let pane = dock.tiles.iter().find_map(|(id, tile)| {
                matches!(tile,Tile::Pane(tab) if *tab==panel).then_some(*id)
            });
            if let Some(id) = pane {
                dock.set_visible(id, true);
                dock.make_active(|key, _| key == id);
            }
        }
    }
}
pub(super) fn graphics(ui: &mut egui::Ui, t: &mut Terrain) {
    let g = &mut t.graphics;
    ui.horizontal_wrapped(|ui| {
        for (label, size, distance, detail) in [
            ("Low", 256, 128., 32.),
            ("Medium", 512, 512., 96.),
            ("High", 1024, 1024., 192.),
            ("Ultra", 2048, 2048., 384.),
        ] {
            if ui.button(label).clicked() {
                g.texture_size = size;
                g.draw_distance = distance;
                g.detail_distance = detail;
            }
        }
    });
    ui.label("Custom");
    ui.horizontal_wrapped(|ui| {
        for size in [256, 512, 1024, 2048] {
            ui.selectable_value(&mut g.texture_size, size, format!("{size} px"));
        }
    });
    ui.add(
        egui::Slider::new(&mut g.draw_distance, 16.0..=8192.)
            .logarithmic(true)
            .text("Volume draw (m)"),
    );
    ui.add(
        egui::Slider::new(&mut g.detail_distance, 4.0..=8192.)
            .logarithmic(true)
            .text("Full detail (m)"),
    );
    ui.add(egui::Slider::new(&mut g.preload, 0.0..=512.).text("Preload (m)"));
    ui.label(format!(
        "{} / {} volume meshes resident",
        t.volume.resident_chunks(),
        t.volume.chunk_count()
    ));
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terrain_dock_restores_normal_layout() {
        let mut dock = Tree::new_tabs(
            "original",
            vec![EditorTab::Inspector, EditorTab::Viewport3d],
        );
        let original = dock.clone();
        let mut w = Workspace::default();
        w.enter();
        w.sync_dock(&mut dock);
        for tab in EditorTab::TERRAIN {
            w.request.push(tab);
            w.sync_dock(&mut dock);
            assert!(
                dock.tiles
                    .iter()
                    .any(|(id, tile)| matches!(tile,Tile::Pane(t) if *t==tab)
                        && dock.is_visible(*id))
            );
        }
        w.active = false;
        w.sync_dock(&mut dock);
        assert_eq!(dock, original);
    }
}
