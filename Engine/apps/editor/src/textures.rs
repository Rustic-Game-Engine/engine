use super::{
    EditorViewer, EntityId, Path, PathBuf, Severity, Vec2, ViewportDrop, egui, hash_value,
    pick_meshes, pick_scene, simple_console,
};
use crate::ui_theme::{property_row, property_table};
use engine_world::TextureMap;

pub(super) fn is_texture(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["png", "jpg", "jpeg", "tga", "hdr"]
            .iter()
            .any(|kind| e.eq_ignore_ascii_case(kind))
    })
}

pub(super) fn validate_sky_panorama(path: &Path) -> Result<(), String> {
    if !is_texture(path) {
        return Err("Use PNG, JPEG, TGA or Radiance HDR images".into());
    }
    let (width, height) = image::image_dimensions(path).map_err(|e| e.to_string())?;
    if width != height.saturating_mul(2) {
        return Err("Sky image must be a 2:1 equirectangular panorama".into());
    }
    if width > renderer_wgpu::MAX_RENDER_DIMENSION {
        return Err(format!(
            "Sky image must be at most {} pixels wide",
            renderer_wgpu::MAX_RENDER_DIMENSION
        ));
    }
    Ok(())
}

/// Import external images into the project so saved scenes and builds remain portable.
pub(super) fn import_texture(root: &Path, source: &Path) -> Result<String, String> {
    let source = if source.is_absolute() {
        source.to_path_buf()
    } else {
        root.join(source)
    };
    if !is_texture(&source) {
        return Err("Use PNG, JPEG, TGA or Radiance HDR images".into());
    }
    let source = source.canonicalize().map_err(|e| e.to_string())?;
    // Decode before changing the document. Never accept a broken slot silently.
    let reader = image::ImageReader::open(&source).map_err(|e| e.to_string())?;
    let mut reader = reader.with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| format!("Cannot load {}: {e}", source.display()))?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let destination = if source.starts_with(root.join("assets")) {
        source
    } else {
        let bytes = std::fs::read(&source).map_err(|e| e.to_string())?;
        let folder = root.join("assets/textures");
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let stem = source.file_stem().unwrap_or_default().to_string_lossy();
        let extension = source.extension().unwrap_or_default().to_string_lossy();
        let destination = folder.join(format!("{stem}-{:016x}.{extension}", hash_value(&bytes)));
        if !destination.exists() {
            std::fs::write(&destination, bytes).map_err(|e| e.to_string())?;
        }
        destination
    };
    Ok(destination
        .strip_prefix(root)
        .map_err(|e| e.to_string())?
        .to_string_lossy()
        .replace('\\', "/"))
}

impl EditorViewer<'_> {
    pub(super) fn texture_drop_target(
        &self,
        ui: &egui::Ui,
        response: &egui::Response,
    ) -> Option<EntityId> {
        let p = ui.input(|i| i.pointer.interact_pos())?;
        let ray = self.camera.world_ray(
            Vec2::new(p.x - response.rect.left(), p.y - response.rect.top()),
            Vec2::new(response.rect.width(), response.rect.height()),
        )?;
        pick_meshes(ray, &pick_scene(self.document, self.model_assets))
    }

    pub(super) fn drop_viewport_textures(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        paths: &[PathBuf],
    ) {
        if self.playing || self.document.is_read_only() {
            return;
        }
        if let Some(target) = self.texture_drop_target(ui, response) {
            self.assign_texture_files(target, paths);
        } else {
            self.console.push(simple_console(
                Severity::Warning,
                "textures",
                "Drop textures onto the surface of a mesh or primitive.",
            ));
        }
    }

    pub(super) fn assign_texture_files(&mut self, entity: EntityId, paths: &[PathBuf]) {
        if self.playing || self.document.is_read_only() {
            return;
        }
        let result = assign_files(self.document, self.project_root, entity, paths);
        self.texture_result(result);
    }

    fn texture_result(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.request_preview = true,
            Err(error) => self
                .console
                .push(simple_console(Severity::Error, "textures", error)),
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "map slots and controls commit one undoable material edit"
    )]
    pub(super) fn texture_inspector(
        &mut self,
        ui: &mut egui::Ui,
        snapshot: &engine_world::EntitySnapshot,
    ) {
        let renderable = snapshot.mesh.is_some() || snapshot.primitive.is_some();
        if renderable {
            ui.separator();
            ui.add_enabled_ui(!self.document.is_read_only() && !self.playing, |ui| {
                if ui.button("Add Texture child").clicked() {
                    let result = self
                        .document
                        .add_texture_child(snapshot.id)
                        .map(|_| ())
                        .map_err(|e| e.to_string());
                    self.texture_result(result);
                }
            });
            return;
        }
        let Some(mut textures) = snapshot.textures.clone() else {
            return;
        };
        ui.separator();
        ui.heading("Surface textures");
        ui.small("All maps are optional. Browse or drop an image onto a slot.");
        let before = textures.clone();
        ui.add_enabled_ui(!self.document.is_read_only() && !self.playing, |ui| {
            for (group, maps) in [
                ("Standard maps", &TextureMap::ALL[..7]),
                ("Advanced maps", &TextureMap::ALL[7..]),
            ] {
                egui::CollapsingHeader::new(group)
                    .default_open(group == "Standard maps")
                    .show(ui, |ui| {
                        property_table(ui, group, |ui| {
                            for &kind in maps {
                                property_row(ui, kind.label(), |ui| {
                                    let (row, payload) = ui.dnd_drop_zone::<ViewportDrop, _>(
                                        egui::Frame::group(ui.style()),
                                        |ui| {
                                            ui.label(
                                                textures
                                                    .maps
                                                    .get(&kind)
                                                    .map_or("None", String::as_str),
                                            );
                                            ui.horizontal_wrapped(|ui| {
                                                if ui.button("Browse…").clicked()
                                                    && let Some(path) = rfd::FileDialog::new()
                                                        .set_directory(self.project_root)
                                                        .add_filter(
                                                            "Texture image",
                                                            &["png", "jpg", "jpeg", "tga", "hdr"],
                                                        )
                                                        .pick_file()
                                                {
                                                    match import_texture(self.project_root, &path) {
                                                        Ok(path) => {
                                                            textures.maps.insert(kind, path);
                                                        }
                                                        Err(error) => {
                                                            self.texture_result(Err(error));
                                                        }
                                                    }
                                                }
                                                if textures.maps.contains_key(&kind)
                                                    && ui.button("Clear").clicked()
                                                {
                                                    textures.maps.remove(&kind);
                                                }
                                            });
                                        },
                                    );
                                    let mut path = payload.as_deref().and_then(|p| {
                                        if let ViewportDrop::File(p) = p {
                                            Some(p.clone())
                                        } else {
                                            None
                                        }
                                    });
                                    if row.response.contains_pointer() {
                                        let files = ui.ctx().input_mut(|i| {
                                            std::mem::take(&mut i.raw.dropped_files)
                                        });
                                        path = path.or_else(|| {
                                            files.into_iter().next().map(|f| f.path().to_path_buf())
                                        });
                                    }
                                    if let Some(path) = path {
                                        match import_texture(self.project_root, &path) {
                                            Ok(path) => {
                                                textures.maps.insert(kind, path);
                                            }
                                            Err(error) => self.texture_result(Err(error)),
                                        }
                                    }
                                });
                            }
                        });
                    });
            }
            property_table(ui, "texture-settings", |ui| {
                transform_texture_pair(ui, "UV scale", &mut textures.uv_scale);
                transform_texture_pair(ui, "UV offset", &mut textures.uv_offset);
                property_row(ui, "Displacement", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut textures.height_scale)
                            .speed(0.001)
                            .range(-100.0..=100.0),
                    )
                });
                property_row(ui, "Emissive strength", |ui| {
                    ui.add(
                        egui::DragValue::new(&mut textures.emissive_strength)
                            .speed(0.1)
                            .range(0.0..=10000.0),
                    )
                });
            });
        });
        if textures != before {
            let result = self
                .document
                .set_textures(snapshot.id, Some(textures))
                .map_err(|e| e.to_string());
            self.texture_result(result);
        }
        ui.small("Applies to the immediate parent object only.");
    }
}
/// Validate a complete drop before committing one child creation or map edit.
fn assign_files(
    document: &mut engine_editor::AuthoringDocument,
    root: &Path,
    entity: EntityId,
    paths: &[PathBuf],
) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let s = document
        .world()
        .snapshot(entity)
        .map_err(|e| e.to_string())?;
    if s.mesh.is_none() && s.primitive.is_none() && s.textures.is_none() {
        return Err("Choose a mesh, primitive or Texture child".into());
    }
    let renderable = s.mesh.is_some() || s.primitive.is_some();
    // Reuse the final Texture child in resolution order so repeated drops
    // replace supplied slots while preserving the other maps and controls.
    let target = if renderable {
        document
            .world()
            .children(entity)
            .map_err(|e| e.to_string())?
            .iter()
            .filter_map(|id| document.world().snapshot(*id).ok())
            .rfind(|child| {
                child.mesh.is_none() && child.primitive.is_none() && child.textures.is_some()
            })
    } else {
        Some(s)
    };
    let mut textures = target
        .as_ref()
        .and_then(|child| child.textures.clone())
        .unwrap_or_default();
    for path in paths {
        let relative = import_texture(root, path)?;
        textures
            .maps
            .insert(TextureMap::from_filename(path), relative);
    }
    if let Some(target) = target {
        document
            .set_textures(target.id, Some(textures))
            .map_err(|e| e.to_string())?;
        document.select(Some(target.id));
        Ok(())
    } else {
        let snapshot = engine_world::EntitySnapshot {
            parent: Some(entity),
            name: Some("Texture".into()),
            textures: Some(textures),
            ..Default::default()
        };
        let id = snapshot.id;
        document
            .edit_transaction(
                "Drop Texture child",
                vec![engine_world::SceneEdit::Create { snapshot }],
            )
            .map_err(|e| e.to_string())?;
        document.select(Some(id));
        Ok(())
    }
}

fn transform_texture_pair(ui: &mut egui::Ui, label: &str, values: &mut [f32; 2]) {
    property_row(ui, label, |ui| {
        ui.horizontal_wrapped(|ui| {
            for value in values {
                ui.add(egui::DragValue::new(value).speed(0.01));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn surface_controls_belong_only_to_texture_objects_in_both_themes() {
        use crate::*;
        let temporary = tempfile::tempdir().unwrap();
        let project = Project::create(
            temporary.path().join("game"),
            "Textures",
            engine_project::ProjectTemplate::Blank,
        )
        .unwrap();
        let mut document = AuthoringDocument::open(project, false).unwrap();
        let owner = document
            .add_primitive("Cube", engine_world::Primitive::Cube { size: 1.0 }, None)
            .unwrap();
        // Legacy direct components must not expose surface controls on 3D objects either.
        document
            .set_textures(owner, Some(engine_world::SurfaceTextures::default()))
            .unwrap();
        let child = document.add_texture_child(owner).unwrap();
        let owner = document.world().snapshot(owner).unwrap();
        let child = document.world().snapshot(child).unwrap();
        let root = document.project().root().to_path_buf();
        let mut action = None;
        let mut viewer = EditorViewer {
            document: &mut document,
            environment_selection: &mut None,
            project_root: &root,
            console: &mut RuntimeConsole::default(),
            project_tree: None,
            project_filter: &mut String::new(),
            preview: None,
            preview_status: "",
            request_preview: false,
            playing: false,
            can_switch_scene: true,
            play: None,
            play_keys: BTreeSet::new(),
            camera: &mut EditorCamera::default(),
            viewport_extent: &mut [640, 480],
            gizmo: &mut GizmoSettings::default(),
            gizmo_drag: &mut None,
            gizmo_widget: &mut transform_widget::TransformWidget::default(),
            scene_graph: &mut scene_graph::SceneGraph::default(),
            effect_preview: &mut effects::EffectPreview::default(),
            ui_designer: &mut ui_designer::UiDesigner::default(),
            model_assets: &mut BTreeMap::new(),
            viewport_geometry: &mut renderer_wgpu::ViewportGeometryCache::default(),
            project_file_action: &mut action,
        };
        for dark in [true, false] {
            let context = egui::Context::default();
            context.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            for (snapshot, expected) in [(&owner, false), (&child, true)] {
                let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                    viewer.texture_inspector(ui, snapshot);
                });
                output.textures_delta.clear();
                let visible = |label: &str| {
                    output.shapes.iter().any(|shape| matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.job.text == label))
                };
                assert_eq!(visible("Surface textures"), expected);
                assert_eq!(visible("UV scale"), expected);
                assert_eq!(visible("Add Texture child"), !expected);
            }
        }
    }

    #[test]
    fn drops_create_and_reuse_texture_children_atomically() {
        let temporary = tempfile::tempdir().unwrap();
        let project = engine_project::Project::create(
            temporary.path().join("game"),
            "Textures",
            engine_project::ProjectTemplate::Blank,
        )
        .unwrap();
        let root = project.root().to_path_buf();
        let mut document = engine_editor::AuthoringDocument::open(project.clone(), false).unwrap();
        let owner = document
            .add_primitive("Cube", engine_world::Primitive::Cube { size: 1.0 }, None)
            .unwrap();
        let image = root.join("assets/albedo.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([255u8; 4]))
            .save(&image)
            .unwrap();
        let broken = root.join("assets/broken.png");
        std::fs::write(&broken, b"broken").unwrap();
        assert!(
            assign_files(
                &mut document,
                &root,
                owner,
                &[image.clone(), broken.clone()]
            )
            .is_err()
        );
        assert!(document.world().children(owner).unwrap().is_empty());
        assign_files(&mut document, &root, owner, std::slice::from_ref(&image)).unwrap();
        let child = document.selected().unwrap();
        assert_ne!(child, owner);
        assert!(document.world().surface_textures(owner).unwrap().is_none());
        assert_eq!(
            document.world().snapshot(child).unwrap().parent,
            Some(owner)
        );
        assert!(
            document
                .world()
                .resolved_textures(owner)
                .maps
                .contains_key(&TextureMap::BaseColor)
        );
        document.undo().unwrap();
        assert!(!document.world().contains(child));
        document.redo().unwrap();
        let normal = root.join("assets/normal.png");
        std::fs::copy(&image, &normal).unwrap();
        assign_files(&mut document, &root, owner, std::slice::from_ref(&normal)).unwrap();
        assert_eq!(document.world().children(owner).unwrap(), &[child]);
        let before = document.world().surface_textures(child).unwrap();
        assert_eq!(before.as_ref().unwrap().maps.len(), 2);
        assert!(assign_files(&mut document, &root, owner, &[image.clone(), broken]).is_err());
        assert_eq!(document.world().surface_textures(child).unwrap(), before);
        document.undo().unwrap();
        assert_eq!(document.world().resolved_textures(owner).maps.len(), 1);
        document.redo().unwrap();
        document.save().unwrap();
        let mut reopened = engine_editor::AuthoringDocument::open(project, true).unwrap();
        assert_eq!(reopened.world().surface_textures(child).unwrap(), before);
        assert!(assign_files(&mut reopened, &root, child, &[image]).is_err());
    }

    #[test]
    fn external_textures_are_copied_and_invalid_images_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let file = external.path().join("brick_normal.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([128u8, 128, 255, 255]))
            .save(&file)
            .unwrap();
        let path = import_texture(root.path(), &file).unwrap();
        assert!(path.starts_with("assets/textures/"));
        assert_eq!(
            std::fs::read(&file).unwrap(),
            std::fs::read(root.path().join(&path)).unwrap()
        );
        assert_eq!(import_texture(root.path(), &file).unwrap(), path);
        assert_eq!(import_texture(root.path(), Path::new(&path)).unwrap(), path);
        let invalid = external.path().join("broken.hdr");
        std::fs::write(&invalid, b"not an image").unwrap();
        assert!(import_texture(root.path(), &invalid).is_err());
    }
}
