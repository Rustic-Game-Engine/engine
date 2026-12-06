use engine_scripting::{ScriptId, ScriptLanguage};
use engine_world::SceneWorld;
use glam::{Mat4, Vec3};
use kuchikiki::traits::TendrilSink as _;
use resvg::{tiny_skia, usvg};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const BILLBOARD_WIDTH: u32 = 240;
const BILLBOARD_HEIGHT: u32 = 120;
const DEFAULT_OBJECT_OFFSET: Vec3 = Vec3::new(0.0, 1.5, 0.0);

#[derive(Default)]
pub struct GameUi {
    paths: Vec<PathBuf>,
    tree: Option<Arc<usvg::Tree>>,
    world_pages: Vec<Arc<Billboard>>,
    object_paths: HashMap<ScriptId, PathBuf>,
    object_pages: HashMap<ScriptId, Option<Arc<Billboard>>>,
    css: String,
    options: Option<usvg::Options<'static>>,
}

struct Billboard {
    pixels: tiny_skia::Pixmap,
    position: Option<Vec3>,
}

pub struct UiFrame {
    extent: [u32; 2],
    tree: Option<Arc<usvg::Tree>>,
    billboards: Vec<(Arc<Billboard>, Vec3)>,
}

impl GameUi {
    pub fn load(root: &Path) -> Result<Self, String> {
        let registry = read_ui_source(&root.join("config/scripts.ron"))?;
        let mut ui = Self::default();
        if let Some(registry) = registry {
            ui.object_paths = engine_scripting::load_manifest(registry.as_bytes())
                .map_err(|error| error.to_string())?
                .manifest
                .scripts
                .into_iter()
                .filter(|entry| {
                    html_page(&entry.relative_path) && entry.language == ScriptLanguage::Web
                })
                .map(|entry| (entry.id, entry.relative_path))
                .collect();
        }
        Ok(ui)
    }

    pub fn update(&mut self, root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        if self.paths == paths {
            return Ok(());
        }
        let mut css = String::new();
        for path in paths.iter().filter(|path| extension_is(path, "css")) {
            if let Some(source) = read_ui_source(&root.join(path))? {
                css.push_str(&source);
                css.push('\n');
            }
        }
        let mut screen = String::new();
        let mut world_pages = Vec::new();
        for path in paths.iter().filter(|path| html_page(path)) {
            let path = root.join(path);
            let Some(source) = read_ui_source(&path)? else {
                continue;
            };
            let document = kuchikiki::parse_html().one(source.as_str()).document_node;
            if let Ok(body) = document.select_first("body")
                && body.attributes.borrow().get("data-rustic-ui-space") == Some("scene")
            {
                let options = self.options.get_or_insert_with(svg_options);
                let page = Billboard::load(&body, &css, options)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                world_pages.push(Arc::new(page));
            } else {
                screen.push_str(&source);
                screen.push('\n');
            }
        }
        let tree = if screen.trim().is_empty() {
            None
        } else {
            let options = self.options.get_or_insert_with(svg_options);
            Some(Arc::new(svg_tree(&screen, &css, [640, 360], options)?))
        };
        self.paths = paths.to_vec();
        self.tree = tree;
        self.world_pages = world_pages;
        self.object_pages.clear();
        self.css = css;
        Ok(())
    }

    pub fn frame(
        &mut self,
        root: &Path,
        world: &SceneWorld,
        view_projection: [f32; 16],
        extent: [u32; 2],
    ) -> Result<UiFrame, String> {
        let mut frame = UiFrame {
            extent,
            tree: self.tree.clone(),
            billboards: Vec::new(),
        };
        let camera = Mat4::from_cols_array(&view_projection);
        if camera == Mat4::IDENTITY {
            // The renderer returns an identity view-projection without an active camera.
            return Ok(frame);
        }
        let mut add = |page: &Arc<Billboard>, position| {
            if let Some(point) = project(camera, position) {
                frame.billboards.push((Arc::clone(page), point));
            }
        };
        for page in &self.world_pages {
            add(page, page.position.unwrap_or(Vec3::ZERO));
        }
        if !self.object_paths.is_empty() {
            for entity in world.entity_ids() {
                let (Ok(scripts), Ok(transform)) = (
                    world.script_components(entity),
                    world.world_transform(entity),
                ) else {
                    continue;
                };
                for script in scripts.iter().filter(|script| script.enabled) {
                    let Some(path) = self.object_paths.get(&script.script_id) else {
                        continue;
                    };
                    let page = match self.object_pages.entry(script.script_id) {
                        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::hash_map::Entry::Vacant(entry) => {
                            let path = root.join(path);
                            let options = self.options.get_or_insert_with(svg_options);
                            entry.insert(load_object_page(&path, &self.css, options)?.map(Arc::new))
                        }
                    };
                    if let Some(page) = page {
                        let offset = page.position.unwrap_or(DEFAULT_OBJECT_OFFSET);
                        add(page, transform.0.w_axis.truncate() + offset);
                    }
                }
            }
        }
        // Draw distant panels first so nearer labels appear on top.
        frame.billboards.sort_by(|a, b| b.1.z.total_cmp(&a.1.z));
        Ok(frame)
    }
}

impl Billboard {
    fn load(
        body: &kuchikiki::NodeDataRef<kuchikiki::ElementData>,
        css: &str,
        options: &usvg::Options<'_>,
    ) -> Result<Self, String> {
        let position = body
            .attributes
            .borrow()
            .get("data-rustic-ui-position")
            .map(parse_position)
            .transpose()?;
        let tree = svg_tree(
            &body.as_node().to_string(),
            css,
            [BILLBOARD_WIDTH, BILLBOARD_HEIGHT],
            options,
        )?;
        let mut pixels = tiny_skia::Pixmap::new(BILLBOARD_WIDTH, BILLBOARD_HEIGHT)
            .ok_or("invalid billboard dimensions")?;
        resvg::render(
            &tree,
            tiny_skia::Transform::identity(),
            &mut pixels.as_mut(),
        );
        Ok(Self { pixels, position })
    }
}

fn load_object_page(
    path: &Path,
    css: &str,
    options: &usvg::Options<'_>,
) -> Result<Option<Billboard>, String> {
    let Some(source) = read_ui_source(path)? else {
        return Ok(None);
    };
    let document = kuchikiki::parse_html().one(source).document_node;
    document
        .select_first("body")
        .ok()
        .map(|body| {
            Billboard::load(&body, css, options)
                .map_err(|error| format!("{}: {error}", path.display()))
        })
        .transpose()
}

fn read_ui_source(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read {}: {error}", path.display())),
    }
}

fn extension_is(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
}

fn html_page(path: &Path) -> bool {
    extension_is(path, "html") || extension_is(path, "htm")
}

impl UiFrame {
    #[allow(
        clippy::cast_precision_loss,
        reason = "screen dimensions are bounded by GPU texture limits and converted to float layout coordinates"
    )]
    pub fn composite_rgba(&self, target: &mut [u8]) -> Result<(), String> {
        if self.tree.is_none() && self.billboards.is_empty() {
            return Ok(());
        }
        let [width, height] = self.extent;
        let mut overlay = tiny_skia::Pixmap::new(width, height).ok_or("invalid game UI size")?;
        let sx = width as f32 / 640.0;
        let sy = height as f32 / 360.0;
        for (page, point) in &self.billboards {
            let x = point.x.midpoint(1.0) * width as f32 - BILLBOARD_WIDTH as f32 * sy * 0.5;
            let y = (1.0 - point.y) * 0.5 * height as f32 - BILLBOARD_HEIGHT as f32 * sy * 0.5;
            overlay.draw_pixmap(
                0,
                0,
                page.pixels.as_ref(),
                &tiny_skia::PixmapPaint::default(),
                tiny_skia::Transform::from_scale(sy, sy).post_translate(x, y),
                None,
            );
        }
        if let Some(tree) = &self.tree {
            resvg::render(
                tree,
                tiny_skia::Transform::from_scale(sx, sy),
                &mut overlay.as_mut(),
            );
        }
        for (dst, src) in target
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(overlay.data().as_chunks::<4>().0.iter())
        {
            let inverse_alpha = 255 - u16::from(src[3]);
            for channel in 0..3 {
                // tiny-skia stores premultiplied RGBA.
                dst[channel] = u8::try_from(
                    u16::from(src[channel]) + (u16::from(dst[channel]) * inverse_alpha + 127) / 255,
                )
                .unwrap_or(u8::MAX);
            }
        }
        Ok(())
    }
}

fn parse_position(value: &str) -> Result<Vec3, String> {
    let values: Vec<_> = value
        .split_whitespace()
        .map(str::parse::<f32>)
        .collect::<Result<_, _>>()
        .map_err(|_| "invalid data-rustic-ui-position")?;
    let xyz: [f32; 3] = values
        .try_into()
        .map_err(|_| "data-rustic-ui-position must contain X Y Z")?;
    let point = Vec3::from_array(xyz);
    if !point.is_finite() {
        return Err("data-rustic-ui-position coordinates must be finite".into());
    }
    Ok(point)
}

fn project(camera: Mat4, position: Vec3) -> Option<Vec3> {
    let clip = camera * position.extend(1.0);
    if !clip.is_finite() || clip.w <= 0.0 || clip.z < 0.0 || clip.z > clip.w {
        return None;
    }
    let point = clip.truncate() / clip.w;
    point.is_finite().then_some(point)
}

fn svg_options() -> usvg::Options<'static> {
    let mut options = usvg::Options::default();
    let mut fonts = usvg::fontdb::Database::new();
    #[cfg(not(target_os = "emscripten"))]
    fonts.load_system_fonts();
    #[cfg(target_os = "emscripten")]
    {
        fonts.load_font_data(epaint_default_fonts::UBUNTU_LIGHT.to_vec());
        fonts.set_serif_family("Ubuntu");
        fonts.set_sans_serif_family("Ubuntu");
        options.font_family = "Ubuntu".into();
    }
    options.fontdb = std::sync::Arc::new(fonts);
    options
}

fn svg_tree(
    html: &str,
    css: &str,
    size: [u32; 2],
    options: &usvg::Options<'_>,
) -> Result<usvg::Tree, String> {
    usvg::Tree::from_str(&html_to_svg(html, css, size), options)
        .map_err(|e| format!("could not layout game UI: {e}"))
}

fn html_to_svg(html: &str, css: &str, [width, height]: [u32; 2]) -> String {
    let html = without_blocks(html, "script");
    let html = without_blocks(&html, "style");
    let background = css_value(css, "background-color")
        .or_else(|| css_value(css, "background"))
        .unwrap_or("none");
    let color = css_value(css, "color").unwrap_or("white");
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}"><rect width="{width}" height="{height}" fill="{}"/>"#,
        escape(background)
    );
    let mut y = 32;
    let mut rest = html.as_str();
    while let Some(start) = rest.find('<') {
        let text = strip_tags(&rest[..start]);
        rest = &rest[start + 1..];
        let Some(end) = rest.find('>') else { break };
        let tag = rest[..end].trim().to_ascii_lowercase();
        rest = &rest[end + 1..];
        if !text.trim().is_empty() {
            let _ = write!(
                svg,
                r#"<text x="20" y="{}" fill="{}" font-family="sans-serif" font-size="18">{}</text>"#,
                y,
                escape(color),
                escape(text.trim())
            );
            y += 28;
        }
        if tag.starts_with("button") || tag.starts_with("input") {
            let _ = write!(
                svg,
                r##"<rect x="16" y="{}" width="180" height="32" rx="5" fill="#334155" stroke="#94a3b8"/>"##,
                y - 23
            );
        }
    }
    let tail = strip_tags(rest);
    if !tail.trim().is_empty() {
        let _ = write!(
            svg,
            r#"<text x="20" y="{}" fill="{}" font-family="sans-serif" font-size="18">{}</text>"#,
            y,
            escape(color),
            escape(tail.trim())
        );
    }
    svg.push_str("</svg>");
    svg
}
fn without_blocks(value: &str, tag: &str) -> String {
    let mut output = value.to_owned();
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    while let Some(start) = output.to_ascii_lowercase().find(&open) {
        let lower = output.to_ascii_lowercase();
        let end = lower[start..]
            .find(&close)
            .map_or(output.len(), |offset| start + offset + close.len());
        output.replace_range(start..end, "");
    }
    output
}
fn css_value<'a>(css: &'a str, name: &str) -> Option<&'a str> {
    let pos = css.find(name)? + name.len();
    let rest = &css[pos..];
    let colon = rest.find(':')?;
    Some(rest[colon + 1..].split([';', '}']).next()?.trim())
}
fn strip_tags(value: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for c in value.chars() {
        match c {
            '<' => inside = true,
            '>' => inside = false,
            _ if !inside => out.push(c),
            _ => {}
        }
    }
    out
}
fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_uses_current_scene_links_only() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir(root.join("ui")).unwrap();
        std::fs::write(root.join("ui/index.html"), "<p>Game HUD</p>").unwrap();
        std::fs::write(root.join("ui/standalone.php"), "<?php exit(99);").unwrap();
        std::fs::write(root.join("ui/hud.css"), "body { background: red; }").unwrap();

        let mut ui = GameUi::default();
        ui.update(root, &[]).unwrap();
        assert!(ui.tree.is_none());
        ui.update(root, &["ui/index.html".into(), "ui/hud.css".into()])
            .unwrap();
        assert!(ui.tree.is_some());
        let mut pixel = [0, 0, 0, 255];
        ui.frame(
            root,
            &SceneWorld::new(),
            Mat4::IDENTITY.to_cols_array(),
            [1, 1],
        )
        .unwrap()
        .composite_rgba(&mut pixel)
        .unwrap();
        assert_eq!(pixel, [255, 0, 0, 255]);
        ui.update(root, &[]).unwrap();
        assert!(ui.tree.is_none());
    }

    #[test]
    fn scene_and_object_pages_project_and_follow_enabled_attachments() {
        use engine_scripting::{
            ScriptApiVersion, ScriptManifest, ScriptManifestEntry, save_manifest_atomic,
        };
        use engine_world::{EntitySnapshot, LocalTransform, ScriptComponent, WorldCommand};

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::create_dir(root.join("ui")).unwrap();
        std::fs::create_dir(root.join("config")).unwrap();
        let id = ScriptId::new();
        let mut manifest = ScriptManifest::default();
        manifest.scripts.push(ScriptManifestEntry {
            id,
            language: ScriptLanguage::Web,
            relative_path: "ui/label.html".into(),
            api_version: ScriptApiVersion::CURRENT,
            public_properties: Vec::new(),
        });
        save_manifest_atomic(&root.join("config/scripts.ron"), &manifest).unwrap();
        std::fs::write(root.join("ui/label.html"), "<p>Object</p>").unwrap();
        std::fs::write(root.join("ui/world.html"), r#"<body data-rustic-ui-space="scene" data-rustic-ui-position="0 0 -4"><p>World</p></body>"#).unwrap();
        let mut ui = GameUi::load(root).unwrap();
        ui.update(root, &["ui/world.html".into()]).unwrap();
        assert!(ui.tree.is_none());

        let camera = glam::camera::rh::proj::directx::perspective(1.0, 16.0 / 9.0, 0.1, 100.0)
            .to_cols_array();
        let mut world = SceneWorld::new();
        let object = EntitySnapshot {
            local_transform: LocalTransform {
                translation: Vec3::new(0.0, -1.5, -3.0),
                ..Default::default()
            },
            scripts: vec![ScriptComponent::new(id)],
            ..Default::default()
        };
        let entity = object.id;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(object))])
            .unwrap();
        world.propagate_transforms();
        let extent = [640, 360];
        let frame = ui.frame(root, &world, camera, extent).unwrap();
        assert_eq!(frame.billboards.len(), 2);
        assert!(frame.billboards[1].1.x.abs() < f32::EPSILON);

        world
            .apply_commands(&[WorldCommand::SetLocalTransform {
                entity,
                value: LocalTransform {
                    translation: Vec3::new(1.0, -1.5, -3.0),
                    ..Default::default()
                },
            }])
            .unwrap();
        world.propagate_transforms();
        assert!(
            ui.frame(root, &world, camera, extent).unwrap().billboards[1]
                .1
                .x
                > 0.0
        );

        let mut disabled = ScriptComponent::new(id);
        disabled.enabled = false;
        world
            .apply_commands(&[WorldCommand::SetScripts {
                entity,
                value: vec![disabled],
            }])
            .unwrap();
        assert_eq!(
            ui.frame(root, &world, camera, extent)
                .unwrap()
                .billboards
                .len(),
            1
        );
        ui.update(root, &[]).unwrap();
        assert!(
            ui.frame(root, &world, camera, extent)
                .unwrap()
                .billboards
                .is_empty()
        );
        let mut pixels = vec![0; 640 * 360 * 4];
        frame.composite_rgba(&mut pixels).unwrap();
        assert!(pixels.as_chunks::<4>().0.iter().any(|pixel| pixel[0] > 0));
    }
}
