use resvg::{tiny_skia, usvg};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct GameUi {
    paths: Vec<PathBuf>,
    tree: Option<usvg::Tree>,
}

impl GameUi {
    pub fn update(&mut self, root: &Path, paths: &[PathBuf]) -> Result<(), String> {
        if self.paths == paths {
            return Ok(());
        }
        self.tree = Self::load_tree(root, paths)?;
        self.paths = paths.to_vec();
        Ok(())
    }

    fn load_tree(root: &Path, paths: &[PathBuf]) -> Result<Option<usvg::Tree>, String> {
        let mut html = String::new();
        let mut css = String::new();
        for relative in paths {
            let target = match relative
                .extension()
                .and_then(|extension| extension.to_str())
            {
                Some(extension) if extension.eq_ignore_ascii_case("css") => &mut css,
                Some(extension)
                    if extension.eq_ignore_ascii_case("html")
                        || extension.eq_ignore_ascii_case("htm") =>
                {
                    &mut html
                }
                _ => continue,
            };
            let path = root.join(relative);
            match std::fs::read_to_string(&path) {
                Ok(content) => {
                    target.push_str(&content);
                    target.push('\n');
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                Err(error) => return Err(format!("could not read {}: {error}", path.display())),
            }
        }
        if html.trim().is_empty() {
            return Ok(None);
        }
        let svg = html_to_svg(&html, &css);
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
        let tree = usvg::Tree::from_str(&svg, &options)
            .map_err(|e| format!("could not layout game UI: {e}"))?;
        Ok(Some(tree))
    }

    #[allow(
        clippy::cast_precision_loss,
        reason = "screen dimensions are bounded by GPU texture limits and converted to float layout coordinates"
    )]
    pub fn composite_rgba(&self, width: u32, height: u32, target: &mut [u8]) -> Result<(), String> {
        let Some(tree) = &self.tree else {
            return Ok(());
        };
        let mut overlay = tiny_skia::Pixmap::new(width, height).ok_or("invalid game UI size")?;
        resvg::render(
            tree,
            tiny_skia::Transform::from_scale(width as f32 / 640.0, height as f32 / 360.0),
            &mut overlay.as_mut(),
        );
        for (dst, src) in target
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(overlay.data().as_chunks::<4>().0.iter())
        {
            let a = u16::from(src[3]);
            for channel in 0..3 {
                dst[channel] = u8::try_from(
                    (u16::from(src[channel]) * a + u16::from(dst[channel]) * (255 - a)) / 255,
                )
                .unwrap_or(u8::MAX);
            }
        }
        Ok(())
    }
}

fn html_to_svg(html: &str, css: &str) -> String {
    let html = without_blocks(html, "script");
    let html = without_blocks(&html, "style");
    let background = css_value(css, "background-color")
        .or_else(|| css_value(css, "background"))
        .unwrap_or("none");
    let color = css_value(css, "color").unwrap_or("white");
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="640" height="360"><rect width="640" height="360" fill="{}"/>"#,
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
        ui.composite_rgba(1, 1, &mut pixel).unwrap();
        assert_eq!(pixel, [255, 0, 0, 255]);
        ui.update(root, &[]).unwrap();
        assert!(ui.tree.is_none());
    }
}
