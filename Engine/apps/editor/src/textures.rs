use super::{
    EditorViewer, EntityId, Path, PathBuf, Severity, Vec2, ViewportDrop, egui, hash_value,
    pick_meshes, pick_scene, simple_console,
};
use crate::ui_theme::{property_row, property_table};
use engine_world::TextureMap;
use std::io::{Cursor, Read, Write};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

const MAX_DOWNLOAD_BYTES: u64 = 32 * 1024 * 1024;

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
    validate_image(
        reader.with_guessed_format().map_err(|e| e.to_string())?,
        &source.display().to_string(),
    )?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    if source.starts_with(root.join("assets")) {
        return Ok(source
            .strip_prefix(&root)
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/"));
    }
    let bytes = std::fs::read(&source).map_err(|e| e.to_string())?;
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let extension = source.extension().unwrap_or_default().to_string_lossy();
    store_texture(&root, &stem, &extension, &bytes)
}

fn validate_image<R: std::io::BufRead + std::io::Seek>(
    mut reader: image::ImageReader<R>,
    source: &str,
) -> Result<(), String> {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| format!("Cannot load {source}: {e}"))?;
    Ok(())
}

fn store_texture(root: &Path, stem: &str, extension: &str, bytes: &[u8]) -> Result<String, String> {
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let folder = root.join("assets/textures");
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    if !folder
        .canonicalize()
        .map_err(|e| e.to_string())?
        .starts_with(&root)
    {
        return Err("Texture asset directory leaves the project".into());
    }
    let name = format!("{stem}-{:016x}.{extension}", hash_value(&bytes));
    let destination = folder.join(&name);
    if !destination.is_file() {
        let mut temporary = tempfile::NamedTempFile::new_in(&folder).map_err(|e| e.to_string())?;
        temporary.write_all(bytes).map_err(|e| e.to_string())?;
        if let Err(error) = temporary.persist_noclobber(&destination)
            && error.error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(error.to_string());
        }
    }
    Ok(format!("assets/textures/{name}"))
}

fn import_texture_url(root: &Path, url: &str) -> Result<String, String> {
    let uri = url
        .parse::<ureq::http::Uri>()
        .map_err(|_| "Enter a valid image URL")?;
    if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.host().is_none() {
        return Err("Enter an HTTP or HTTPS image URL".into());
    }
    let tga = Path::new(uri.path())
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("tga"));
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::NativeTls)
                .root_certs(RootCerts::PlatformVerifier)
                .build(),
        )
        .build()
        .into();
    let mut response = agent
        .get(uri)
        .call()
        .map_err(|error| format!("Image download failed: {error}"))?;
    let mut bytes = Vec::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_DOWNLOAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Image download failed: {error}"))?;
    if bytes.len() as u64 > MAX_DOWNLOAD_BYTES {
        return Err("Image download exceeds 32 MiB".into());
    }
    let format = image::guess_format(&bytes)
        .ok()
        .or(tga.then_some(image::ImageFormat::Tga));
    let (format, extension) = match format {
        Some(format @ image::ImageFormat::Png) => (format, "png"),
        Some(format @ image::ImageFormat::Jpeg) => (format, "jpg"),
        Some(format @ image::ImageFormat::Tga) => (format, "tga"),
        Some(format @ image::ImageFormat::Hdr) => (format, "hdr"),
        _ => return Err("URL must return a PNG, JPEG, TGA or Radiance HDR image".into()),
    };
    validate_image(
        image::ImageReader::with_format(Cursor::new(&bytes), format),
        "downloaded image",
    )?;
    store_texture(root, "download", extension, &bytes)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum TextureSlot {
    Map(TextureMap),
    Image,
}

impl TextureSlot {
    fn path(self, surface: &engine_world::SurfaceTextures) -> Option<&String> {
        match self {
            Self::Map(kind) => surface.maps.get(&kind),
            Self::Image => surface.image_texture.as_ref()?.image.as_ref(),
        }
    }

    fn set(self, surface: &mut engine_world::SurfaceTextures, path: Option<String>) {
        match self {
            Self::Map(kind) => {
                if let Some(path) = path {
                    surface.maps.insert(kind, path);
                } else {
                    surface.maps.remove(&kind);
                }
            }
            Self::Image => {
                if let Some(texture) = &mut surface.image_texture {
                    texture.image = path;
                }
            }
        }
    }
}

pub(super) struct TextureImport {
    entity: EntityId,
    scene: PathBuf,
    slot: TextureSlot,
    previous: Option<String>,
    result: Receiver<Result<String, String>>,
}

impl super::EditorApp {
    pub(super) fn finish_texture_import(&mut self) {
        let Some(import) = self.texture_import.take() else {
            return;
        };
        let result = match import.result.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => {
                self.texture_import = Some(import);
                return;
            }
            Err(TryRecvError::Disconnected) => Err("Image download stopped unexpectedly".into()),
        };
        let result = result.and_then(|path| {
            if self.play.is_some() || self.document.scene_path() != import.scene {
                return Err(
                    "Image downloaded. Reimport it in the original scene while editing.".into(),
                );
            }
            let mut surface = self
                .document
                .world()
                .surface_textures(import.entity)
                .map_err(|e| e.to_string())?
                .ok_or("The image target was removed during download")?;
            if matches!(import.slot, TextureSlot::Image) != surface.image_texture.is_some() {
                return Err("The image target changed during download".into());
            }
            if import.slot.path(&surface) != import.previous.as_ref() {
                return Err("The image slot changed during download".into());
            }
            import.slot.set(&mut surface, Some(path));
            self.document
                .set_textures(import.entity, Some(surface))
                .map_err(|e| e.to_string())
        });
        match result {
            Ok(()) => self.refresh_preview(),
            Err(error) => self
                .console
                .push(simple_console(Severity::Error, "textures", error)),
        }
    }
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
                let current = snapshot
                    .textures
                    .as_ref()
                    .map_or(engine_world::TexturePreset::Plastic, |s| s.preset);
                let mut selected = current;
                property_table(ui, "mesh-surface", |ui| {
                    property_row(ui, "Texture preset", |ui| {
                        egui::ComboBox::from_id_salt("preset")
                            .selected_text(format!("{current:?}"))
                            .show_ui(ui, |ui| {
                                for preset in engine_world::TexturePreset::ALL {
                                    ui.selectable_value(
                                        &mut selected,
                                        preset,
                                        format!("{preset:?}"),
                                    );
                                }
                            });
                    });
                });
                if selected != current {
                    let result = self
                        .document
                        .set_texture_preset(snapshot.id, selected)
                        .map_err(|e| e.to_string());
                    self.texture_result(result);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Add Displacement Map").clicked() {
                        let result = self
                            .document
                            .add_displacement_child(snapshot.id)
                            .map(|_| ())
                            .map_err(|e| e.to_string());
                        self.texture_result(result);
                    }
                    for (label, image) in
                        [("Add Material child", false), ("Add Texture child", true)]
                    {
                        if ui.button(label).clicked() {
                            let result = self
                                .document
                                .add_surface_child(snapshot.id, image)
                                .map(|_| ())
                                .map_err(|e| e.to_string());
                            self.texture_result(result);
                        }
                    }
                });
            });
            return;
        }
        let Some(mut textures) = snapshot.textures.clone() else {
            return;
        };
        ui.separator();
        let is_image = textures.image_texture.is_some();
        ui.heading(if textures.displacement_only {
            "Displacement Map"
        } else if is_image {
            "Texture"
        } else {
            "Surface material"
        });
        let before = textures.clone();
        ui.add_enabled_ui(!self.document.is_read_only() && !self.playing, |ui| {
            if textures.displacement_only {
                property_table(ui, "displacement", |ui| {
                    self.texture_slot(
                        ui,
                        snapshot.id,
                        &mut textures,
                        TextureSlot::Map(TextureMap::Height),
                    );
                    property_row(ui, "Displacement", |ui| {
                        ui.add(
                            egui::DragValue::new(&mut textures.height_scale)
                                .speed(0.001)
                                .range(-100.0..=100.),
                        )
                    });
                });
                return;
            }
            if is_image {
                property_table(ui, "image-texture", |ui| {
                    self.texture_slot(ui, snapshot.id, &mut textures, TextureSlot::Image);
                    if let Some(texture) = &mut textures.image_texture {
                        property_row(ui, "Tint", |ui| {
                            ui.color_edit_button_rgb(&mut texture.color)
                        });
                        property_row(ui, "Transparency", |ui| {
                            ui.add(egui::Slider::new(&mut texture.transparency, 0.0..=1.0));
                        });
                        transform_texture_pair(ui, "UV scale", &mut texture.uv_scale);
                        transform_texture_pair(ui, "UV offset", &mut texture.uv_offset);
                    }
                });
                return;
            }
            for (group, maps) in [
                ("Standard maps", &TextureMap::ALL[..7]),
                ("Advanced maps", &TextureMap::ALL[7..]),
            ] {
                egui::CollapsingHeader::new(group)
                    .default_open(group == "Standard maps")
                    .show(ui, |ui| {
                        property_table(ui, group, |ui| {
                            for &kind in maps {
                                self.texture_slot(
                                    ui,
                                    snapshot.id,
                                    &mut textures,
                                    TextureSlot::Map(kind),
                                );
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

    fn texture_slot(
        &mut self,
        ui: &mut egui::Ui,
        entity: EntityId,
        surface: &mut engine_world::SurfaceTextures,
        slot: TextureSlot,
    ) {
        let label = match slot {
            TextureSlot::Map(kind) => kind.label(),
            TextureSlot::Image => "Image",
        };
        property_row(ui, label, |ui| {
            ui.push_id((entity, slot), |ui| {
                let (row, payload) =
                    ui.dnd_drop_zone::<ViewportDrop, _>(egui::Frame::group(ui.style()), |ui| {
                        let path = slot.path(surface);
                        ui.label(path.map_or("None", String::as_str));
                        let has_image = path.is_some();
                        let mut file = None;
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Browse…").clicked() {
                                file = rfd::FileDialog::new()
                                    .set_directory(self.project_root)
                                    .add_filter(
                                        "Texture image",
                                        &["png", "jpg", "jpeg", "tga", "hdr"],
                                    )
                                    .pick_file();
                            }
                            if has_image && ui.button("Clear").clicked() {
                                slot.set(surface, None);
                            }
                        });
                        egui::CollapsingHeader::new("Import from URL").show(ui, |ui| {
                            self.texture_url_field(ui, entity, surface, slot);
                        });
                        file
                    });
                let mut file = row.inner.or_else(|| match payload.as_deref() {
                    Some(ViewportDrop::File(path)) => Some(path.clone()),
                    Some(ViewportDrop::Entries(paths)) => match paths.as_slice() {
                        [path] => Some(path.clone()),
                        _ => None,
                    },
                    _ => None,
                });
                if row.response.contains_pointer() {
                    let files = ui
                        .ctx()
                        .input_mut(|i| std::mem::take(&mut i.raw.dropped_files));
                    file =
                        file.or_else(|| files.into_iter().next().map(|f| f.path().to_path_buf()));
                }
                if let Some(file) = file {
                    match import_texture(self.project_root, &file) {
                        Ok(path) => slot.set(surface, Some(path)),
                        Err(error) => self.texture_result(Err(error)),
                    }
                }
            });
        });
    }

    fn texture_url_field(
        &mut self,
        ui: &mut egui::Ui,
        entity: EntityId,
        surface: &engine_world::SurfaceTextures,
        slot: TextureSlot,
    ) {
        let id = ui.id().with("texture-url");
        let mut url = ui.data_mut(|data| data.get_temp::<String>(id).unwrap_or_default());
        ui.add(egui::TextEdit::singleline(&mut url).hint_text("https://example.com/image.png"));
        let pending = self.texture_import.is_some();
        if ui
            .add_enabled(
                !pending && !url.trim().is_empty(),
                egui::Button::new("Import"),
            )
            .clicked()
        {
            let (sender, result) = channel();
            let ctx = ui.ctx().clone();
            let root = self.project_root.to_path_buf();
            let address = url.trim().to_owned();
            std::thread::spawn(move || {
                let _ = sender.send(import_texture_url(&root, &address));
                ctx.request_repaint();
            });
            *self.texture_import = Some(TextureImport {
                entity,
                scene: self.document.scene_path().to_path_buf(),
                slot,
                previous: slot.path(surface).cloned(),
                result,
            });
        }
        if self
            .texture_import
            .as_ref()
            .is_some_and(|import| import.entity == entity && import.slot == slot)
        {
            ui.spinner();
        }
        ui.data_mut(|data| data.insert_temp(id, url));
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
        return Err("Choose a mesh, primitive, Material or Texture child".into());
    }
    let renderable = s.mesh.is_some() || s.primitive.is_some();
    // Reuse the final Material child in resolution order so repeated drops
    // replace supplied slots while preserving the other maps and controls.
    let target = if renderable {
        document
            .world()
            .children(entity)
            .map_err(|e| e.to_string())?
            .iter()
            .filter_map(|id| document.world().snapshot(*id).ok())
            .rfind(|child| {
                child.mesh.is_none()
                    && child.primitive.is_none()
                    && child.textures.as_ref().is_some_and(|surface| {
                        surface.image_texture.is_none() && !surface.displacement_only
                    })
            })
    } else {
        Some(s)
    };
    let mut textures = target
        .as_ref()
        .and_then(|child| child.textures.clone())
        .unwrap_or_default();
    if let Some(texture) = &mut textures.image_texture {
        let [path] = paths else {
            return Err("A Texture child accepts one image".into());
        };
        texture.image = Some(import_texture(root, path)?);
    } else {
        for path in paths {
            let relative = import_texture(root, path)?;
            textures.maps.insert(
                if textures.displacement_only {
                    TextureMap::Height
                } else {
                    TextureMap::from_filename(path)
                },
                relative,
            );
        }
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
            name: Some("Material".into()),
            textures: Some(textures),
            ..Default::default()
        };
        let id = snapshot.id;
        document
            .edit_transaction(
                "Drop Material child",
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
    fn material_and_texture_children_show_their_own_controls_in_both_themes() {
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
        let child = document.add_surface_child(owner, false).unwrap();
        let image = document.add_surface_child(owner, true).unwrap();
        let image = document.world().snapshot(image).unwrap();
        let owner = document.world().snapshot(owner).unwrap();
        let child = document.world().snapshot(child).unwrap();
        let root = document.project().root().to_path_buf();
        let mut action = None;
        let mut viewer = EditorViewer {
            document: &mut document,
            texture_import: &mut None,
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
            terrain: &mut crate::terrain::Workspace::default(),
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
            for (snapshot, material, texture) in [
                (&owner, false, false),
                (&child, true, false),
                (&image, false, true),
            ] {
                let mut output = context.run_ui(egui::RawInput::default(), |ui| {
                    viewer.material_inspector(ui, snapshot);
                    viewer.texture_inspector(ui, snapshot);
                });
                output.textures_delta.clear();
                let visible = |label: &str| {
                    output.shapes.iter().any(|shape| matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.job.text == label))
                };
                assert_eq!(visible("PBR material"), material);
                assert_eq!(visible("Texture preset"), !material && !texture);
                assert_eq!(visible("Surface material"), material);
                assert_eq!(visible("Tint"), texture);
                assert_eq!(visible("Transparency"), texture);
                assert_eq!(visible("UV scale"), material || texture);
                assert_eq!(visible("Add Material child"), !material && !texture);
                assert_eq!(visible("Add Texture child"), !material && !texture);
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
    fn url_import_validates_content_and_saves_a_project_asset() {
        use image::ImageEncoder as _;
        use std::io::{BufRead as _, BufReader};
        use std::net::TcpListener;

        let root = tempfile::tempdir().unwrap();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[51, 102, 153, 200], 1, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for body in [png.as_slice(), b"<html>not an image</html>"] {
                let (mut stream, _) = listener.accept().unwrap();
                for line in BufReader::new(&stream).lines() {
                    if line.unwrap().is_empty() {
                        break;
                    }
                }
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len(),
                )
                .unwrap();
                stream.write_all(body).unwrap();
            }
        });
        let url = format!("http://{address}/image?format=png");
        let path = import_texture_url(root.path(), &url).unwrap();
        assert!(import_texture_url(root.path(), &url).is_err());
        server.join().unwrap();
        assert!(path.starts_with("assets/textures/"));
        assert_eq!(Path::new(&path).extension().unwrap(), "png");
        let image = image::open(root.path().join(path)).unwrap().into_rgba8();
        assert_eq!(image[(0, 0)].0, [51, 102, 153, 200]);
        assert!(import_texture_url(root.path(), "file:///image.png").is_err());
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
