//! Normalized stamps. The viewport and occupied lattice samples share vertical profiles.
use super::{Vec3, egui};
use num_traits::ToPrimitive;
use std::path::Path;

#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
enum Shape {
    #[default]
    Sphere,
    Cube,
    Cylinder,
    Capsule,
    Cone,
    Plane,
    Ellipsoid,
    Heightmap,
}

pub(super) struct Stamp {
    shape: Shape,
    scale: Vec3,
    yaw: f32,
    map: Option<image::GrayImage>,
    error: Option<String>,
    snap: bool,
}

impl Default for Stamp {
    fn default() -> Self {
        Self {
            shape: Shape::Sphere,
            scale: Vec3::ONE,
            yaw: 0.,
            map: None,
            error: None,
            snap: false,
        }
    }
}

impl Stamp {
    pub(super) fn profile(&self, x: f32, z: f32) -> Option<(f32, f32)> {
        if x.abs().max(z.abs()) > 1. {
            return None;
        }
        let r = x.hypot(z);
        let half = match self.shape {
            Shape::Cube => 1.,
            Shape::Plane => 0.05,
            Shape::Heightmap => {
                let index = |v: f32| {
                    ((v + 1.) * 31.5)
                        .round()
                        .to_u32()
                        .unwrap_or_default()
                        .min(63)
                };
                let level = self.map.as_ref()?.get_pixel(index(x), index(z))[0];
                return (level > 0).then_some((-1., f32::from(level) / 127.5 - 1.));
            }
            Shape::Capsule if r <= 0.5 => 0.5 + (0.25 - r * r).sqrt(),
            Shape::Capsule => return None,
            _ if r > 1. => return None,
            Shape::Cone => return Some((-1., 1. - 2. * r)),
            Shape::Cylinder => 1.,
            Shape::Sphere => (1. - r * r).sqrt(),
            Shape::Ellipsoid => 0.55 * (1. - r * r).sqrt(),
        };
        Some((-half, half))
    }

    pub(super) fn transform(&self, radius: f32) -> glam::Mat3 {
        glam::Mat3::from_rotation_y(self.yaw.to_radians())
            * glam::Mat3::from_diagonal(self.scale * radius)
    }

    pub(super) fn center(&self, p: Vec3) -> Vec3 {
        if self.snap {
            p.floor() + 0.5
        } else if self.shape == Shape::Plane {
            p.with_y(p.y.floor() + 0.5)
        } else {
            p
        }
    }

    pub(super) fn controls(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_label("Shape")
            .selected_text(format!("{:?}", self.shape))
            .show_ui(ui, |ui| {
                for shape in [
                    Shape::Sphere,
                    Shape::Cube,
                    Shape::Cylinder,
                    Shape::Capsule,
                    Shape::Cone,
                    Shape::Plane,
                    Shape::Ellipsoid,
                    Shape::Heightmap,
                ] {
                    ui.selectable_value(&mut self.shape, shape, format!("{shape:?}"));
                }
            });
        if self.shape == Shape::Heightmap {
            if ui.button("Import stamp…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("Heightmap", &["png", "jpg", "jpeg"])
                    .pick_file()
            {
                match load(&path) {
                    Ok(map) => {
                        self.map = Some(map);
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e.to_string()),
                }
            }
            if let Some(error) = &self.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if self.map.is_none() {
                ui.small("Import a grayscale image to begin. Black skips a column.");
            }
        }
        ui.checkbox(&mut self.snap, "Snap to voxel centers");
        ui.collapsing("Dimensions and rotation", |ui| {
            for (axis, label) in ["Width", "Height", "Depth"].into_iter().enumerate() {
                ui.add(egui::Slider::new(&mut self.scale[axis], 0.1..=1.).text(label));
            }
            ui.add(egui::Slider::new(&mut self.yaw, -180.0..=180.).text("Rotation (°)"));
        });
    }

    pub(super) fn preview(
        &self,
        painter: &egui::Painter,
        project: impl Fn(Vec3) -> egui::Pos2,
        color: egui::Color32,
        radius: f32,
    ) {
        let transform = self.transform(radius);
        for axis in [false, true] {
            for i in -4_i16..=4 {
                let mut previous: Option<[egui::Pos2; 2]> = None;
                for j in -32_i16..=32 {
                    let (a, b) = (f32::from(i) / 4., f32::from(j) / 32.);
                    let (x, z) = if axis { (a, b) } else { (b, a) };
                    let current = self
                        .profile(x, z)
                        .map(|(lo, hi)| [lo, hi].map(|y| project(transform * Vec3::new(x, y, z))));
                    if let Some([base, top]) = current {
                        if let Some([prev_base, prev_top]) = previous {
                            painter.add(egui::Shape::convex_polygon(
                                vec![base, top, prev_top, prev_base],
                                color.gamma_multiply(0.035),
                                egui::Stroke::NONE,
                            ));
                            for edge in [[prev_base, base], [prev_top, top]] {
                                painter.line_segment(edge, egui::Stroke::new(1., color));
                            }
                        } else {
                            painter.line_segment([base, top], egui::Stroke::new(1., color));
                        }
                    }
                    if (current.is_none() || j == 32)
                        && let Some(edge) = current.or(previous)
                    {
                        painter.line_segment(edge, egui::Stroke::new(1., color));
                    }
                    previous = current;
                }
            }
        }
    }
}

fn load(path: &Path) -> image::ImageResult<image::GrayImage> {
    let mut reader = image::ImageReader::open(path)?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    Ok(reader
        .decode()?
        .resize_exact(64, 64, image::imageops::FilterType::Triangle)
        .into_luma8())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::{Terrain, Tool, Workspace};
    #[test]
    fn terrain_stamps_clip_selection_and_import_height() {
        let mut w = Workspace {
            pending: Some(Terrain::default()),
            region: Some([Vec3::ZERO, Vec3::splat(10.)]),
            ..Default::default()
        };
        w.brush.volume = true;
        w.brush.solid.shape = Shape::Cylinder;
        w.stroke(Vec3::splat(0.5), Tool::Add, 3.);
        let v = &w.pending.as_ref().unwrap().volume;
        assert_eq!(v.material(Vec3::new(2.5, 3.5, 0.5)), Some(0));
        assert_eq!(v.material(Vec3::new(-0.5, 0.5, 0.5)), None);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hill.png");
        image::GrayImage::from_fn(64, 64, |x, _| image::Luma([if x < 32 { 0 } else { 255 }]))
            .save(&path)
            .unwrap();
        let stamp = Stamp {
            shape: Shape::Heightmap,
            map: Some(load(&path).unwrap()),
            ..Default::default()
        };
        assert_eq!(stamp.profile(-1., 0.), None);
        assert_eq!(stamp.profile(1., 0.), Some((-1., 1.)));
    }
}
