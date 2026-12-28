use eframe::egui;
use engine_editor::{EditorCamera, GizmoOperation, GizmoSettings, GizmoSpace};
use engine_world::{EntityId, LocalTransform};
use glam::{Mat4, Quat, Vec3};
use transform_gizmo_egui::{
    Gizmo, GizmoConfig, GizmoExt, GizmoInteraction, GizmoMode, GizmoOrientation, GizmoResult,
    math::{DMat4, DQuat, DVec3, Transform},
};

#[derive(Clone, Copy)]
pub struct Target {
    pub entity: EntityId,
    pub world: Mat4,
    pub parent: Mat4,
}

#[derive(Default)]
pub struct TransformWidget {
    gizmo: Gizmo,
    entity: Option<EntityId>,
    owns_primary_press: bool,
}

impl TransformWidget {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn owns_primary_press(&self) -> bool {
        self.owns_primary_press
    }

    #[cfg(test)]
    fn is_focused(&self) -> bool {
        self.gizmo.is_focused()
    }

    pub fn interact(
        &mut self,
        ui: &mut egui::Ui,
        response: &egui::Response,
        camera: EditorCamera,
        target: Target,
        settings: GizmoSettings,
    ) -> Option<LocalTransform> {
        let Target {
            entity,
            world,
            parent,
        } = target;
        if self.entity != Some(entity) {
            self.reset();
            self.entity = Some(entity);
        }
        if !world.is_finite() || !parent.inverse().is_finite() {
            return None;
        }
        let rect = response.rect;
        let (scale, rotation, translation) = world.to_scale_rotation_translation();
        self.gizmo.update_config(GizmoConfig {
            view_matrix: DMat4::from_cols_array(
                &camera.view_matrix().to_cols_array().map(f64::from),
            )
            .into(),
            projection_matrix: DMat4::from_cols_array(
                &camera
                    .projection_matrix(rect.aspect_ratio())
                    .to_cols_array()
                    .map(f64::from),
            )
            .into(),
            viewport: rect,
            pixels_per_point: ui.pixels_per_point(),
            modes: match settings.operation {
                GizmoOperation::Translate => GizmoMode::all_translate(),
                GizmoOperation::Rotate => GizmoMode::all_rotate(),
                GizmoOperation::Scale => GizmoMode::all_scale(),
            },
            orientation: match settings.space {
                GizmoSpace::World => GizmoOrientation::Global,
                GizmoSpace::Local => GizmoOrientation::Local,
            },
            snapping: settings.snapping,
            snap_angle: settings.rotation_snap_radians.max(0.001),
            snap_distance: settings.translation_snap.max(0.001),
            snap_scale: settings.scale_snap.max(0.001),
            ..Default::default()
        });
        let target = Transform::from_scale_rotation_translation(
            DVec3::from_array(scale.to_array().map(f64::from)),
            DQuat::from_array(rotation.to_array().map(f64::from)),
            DVec3::from_array(translation.to_array().map(f64::from)),
        );
        // Use the existing viewport response so empty space between handles
        // remains clickable for scene selection.
        let (cursor, pressed, down) = ui.input(|input| {
            (
                input.pointer.interact_pos().unwrap_or_default(),
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
            )
        });
        let hovered = response.contains_pointer() && ui.clip_rect().contains(cursor);
        let result = self.gizmo.update(
            GizmoInteraction {
                cursor_pos: (cursor.x, cursor.y),
                hovered,
                drag_started: pressed && hovered,
                dragging: down,
            },
            &[target],
        );
        if pressed {
            self.owns_primary_press = hovered && self.gizmo.is_focused();
        }
        self.owns_primary_press &= down;
        let draw = self.gizmo.draw();
        ui.painter().with_clip_rect(rect).add(egui::Mesh {
            indices: draw.indices,
            vertices: draw
                .vertices
                .into_iter()
                .zip(draw.colors)
                .map(|(pos, [r, g, b, a])| egui::epaint::Vertex {
                    pos: pos.into(),
                    uv: egui::Pos2::default(),
                    color: egui::Rgba::from_rgba_premultiplied(r, g, b, a).into(),
                })
                .collect(),
            ..Default::default()
        });
        let (_, transforms) = result?;
        let after = transforms.first()?;
        let translation = Vec3::from_array(DVec3::from(after.translation).as_vec3().to_array());
        let result_world = if settings.operation == GizmoOperation::Translate {
            // Preserve the original linear transform, including parent-induced
            // shear, when only moving the pivot.
            let mut moved = world;
            moved.w_axis = translation.extend(1.0);
            moved
        } else {
            Mat4::from_scale_rotation_translation(
                Vec3::from_array(DVec3::from(after.scale).as_vec3().to_array()),
                Quat::from_array(DQuat::from(after.rotation).as_quat().to_array()),
                translation,
            )
        };
        local_from_world(parent, result_world)
    }
}

/// Keep the upstream cursor-sized interaction widget inside its canvas. Its
/// default parent UI can also contain toolbars, whose hover would otherwise be
/// stolen on later frames. Always update the gizmo so active drags can finish
/// outside the canvas.
pub fn interact_in_viewport(
    ui: &mut egui::Ui,
    rect: egui::Rect,
    gizmo: &mut Gizmo,
    targets: &[Transform],
) -> Option<(GizmoResult, Vec<Transform>)> {
    let clip = rect.intersect(ui.clip_rect());
    let mut canvas = ui.new_child(
        egui::UiBuilder::new()
            .id(ui.id().with("transform-gizmo-canvas"))
            .max_rect(rect),
    );
    canvas.set_clip_rect(clip);
    gizmo.interact(&canvas, targets)
}

fn local_from_world(parent: Mat4, world: Mat4) -> Option<LocalTransform> {
    let local = parent.inverse() * world;
    if !local.is_finite() {
        return None;
    }
    let (scale, rotation, translation) = local.to_scale_rotation_translation();
    let result = LocalTransform {
        scale,
        rotation,
        translation,
    };
    // A TRS-only scene cannot represent shear from a rotated, nonuniform parent.
    // Reject it rather than silently corrupting the authored local transform.
    (result.is_finite() && result.matrix().abs_diff_eq(local, 0.001)).then_some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_handle_owns_pointer_and_translates_in_camera_projection() {
        let context = egui::Context::default();
        let mut widget = TransformWidget::default();
        let entity = EntityId::new();
        let camera = EditorCamera {
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        };
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let frame = |widget: &mut TransformWidget, events| {
            let mut result = None;
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = ui.allocate_rect(rect, egui::Sense::click_and_drag());
                    result = widget.interact(
                        ui,
                        &response,
                        camera,
                        Target {
                            entity,
                            world: Mat4::IDENTITY,
                            parent: Mat4::IDENTITY,
                        },
                        GizmoSettings::default(),
                    );
                },
            );
            output.textures_delta.clear();
            result
        };
        let start = egui::pos2(440.0, 300.0);
        frame(&mut widget, vec![egui::Event::PointerMoved(start)]);
        frame(&mut widget, vec![]);
        frame(
            &mut widget,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(widget.is_focused());
        let after = frame(
            &mut widget,
            vec![egui::Event::PointerMoved(egui::pos2(470.0, 300.0))],
        )
        .expect("the upstream X handle should produce a transform");
        assert!(after.translation.x > 0.0);
        assert!(after.translation.y.abs() < 0.001);
        assert!(after.translation.z.abs() < 0.001);
        let outside = egui::pos2(850.0, 300.0);
        let beyond = frame(&mut widget, vec![egui::Event::PointerMoved(outside)])
            .expect("active drag continues outside the canvas");
        assert!(beyond.translation.x > after.translation.x);
        frame(
            &mut widget,
            vec![egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!widget.is_focused());
        widget.reset();
        assert!(!widget.is_focused());
    }

    #[test]
    fn viewport_receives_clicks_away_from_handles_with_each_transform_tool() {
        for operation in [
            GizmoOperation::Translate,
            GizmoOperation::Rotate,
            GizmoOperation::Scale,
        ] {
            let context = egui::Context::default();
            let mut widget = TransformWidget::default();
            let entity = EntityId::new();
            let position = egui::pos2(100.0, 100.0);
            let mut frame = |events| {
                let mut viewport_clicked = false;
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 600.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let (_, response) = ui.allocate_exact_size(
                            ui.available_size(),
                            egui::Sense::click_and_drag(),
                        );
                        let had_gizmo_press = widget.owns_primary_press();
                        let _ = widget.interact(
                            ui,
                            &response,
                            EditorCamera::default(),
                            Target {
                                entity,
                                world: Mat4::IDENTITY,
                                parent: Mat4::IDENTITY,
                            },
                            GizmoSettings {
                                operation,
                                ..Default::default()
                            },
                        );
                        viewport_clicked =
                            !had_gizmo_press && !widget.owns_primary_press() && response.clicked();
                    },
                );
                output.textures_delta.clear();
                viewport_clicked
            };
            frame(vec![egui::Event::PointerMoved(position)]);
            frame(vec![]);
            let button = |pressed| egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            assert!(!frame(vec![button(true)]));
            assert!(frame(vec![button(false)]));
        }
    }

    #[test]
    fn selected_gizmo_does_not_steal_toolbar_hover_between_frames() {
        for dark in [true, false] {
            let context = egui::Context::default();
            context.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let mut widget = TransformWidget::default();
            let entity = EntityId::new();
            let labels = [
                "Move",
                "Scale",
                "Save UI",
                "Undo UI",
                "Redo UI",
                "Scene properties",
                "Discard changes",
            ];
            let mut frame = |events| {
                let mut hovered = Vec::new();
                let mut rects = Vec::new();
                let mut clicked = Vec::new();
                let mut output = context.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(800.0, 600.0),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        ui.horizontal(|ui| {
                            for label in labels {
                                let button = ui.button(label);
                                hovered.push(button.hovered());
                                rects.push(button.rect);
                                clicked.push(button.clicked());
                            }
                        });
                        let (_, canvas) = ui.allocate_exact_size(
                            ui.available_size(),
                            egui::Sense::click_and_drag(),
                        );
                        let _ = widget.interact(
                            ui,
                            &canvas,
                            EditorCamera::default(),
                            Target {
                                entity,
                                world: Mat4::IDENTITY,
                                parent: Mat4::IDENTITY,
                            },
                            GizmoSettings::default(),
                        );
                    },
                );
                output.textures_delta.clear();
                (rects, hovered, clicked)
            };
            let (rects, _, _) = frame(vec![]);
            for (index, rect) in rects.iter().enumerate() {
                frame(vec![egui::Event::PointerMoved(rect.center())]);
                frame(vec![]);
                let hovered: Vec<_> = (0..12).map(|_| frame(vec![]).1[index]).collect();
                assert!(
                    hovered.iter().all(|hovered| *hovered),
                    "{} stationary hover flickered: {hovered:?}",
                    labels[index]
                );
                let click = |pressed| egui::Event::PointerButton {
                    pos: rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                assert!(!frame(vec![click(true)]).2[index]);
                for _ in 0..3 {
                    assert!(!frame(vec![]).2[index]);
                }
                assert!(
                    frame(vec![click(false)]).2[index],
                    "{} lost its click to the gizmo",
                    labels[index]
                );
                assert!(!frame(vec![]).2[index]);
            }
        }
    }

    #[test]
    fn parented_world_transform_round_trips_to_local() {
        let parent = Mat4::from_scale_rotation_translation(
            Vec3::splat(2.0),
            Quat::from_rotation_y(0.7),
            Vec3::new(3.0, 4.0, 5.0),
        );
        let local = LocalTransform {
            translation: Vec3::new(1.0, 2.0, 3.0),
            rotation: Quat::from_rotation_x(0.3),
            scale: Vec3::splat(0.5),
        };
        let actual = local_from_world(parent, parent * local.matrix()).unwrap();
        assert!(actual.matrix().abs_diff_eq(local.matrix(), 0.0001));
    }

    #[test]
    fn singular_parents_and_sheared_results_are_rejected() {
        assert!(local_from_world(Mat4::from_scale(Vec3::ZERO), Mat4::IDENTITY).is_none());
        let parent = Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
        assert!(local_from_world(parent, Mat4::from_rotation_z(0.7)).is_none());
    }
}
