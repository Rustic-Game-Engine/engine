use crate::ui_theme::{property_row, property_table, property_widget};
use eframe::egui;
use engine_world::{EntityId, Mechanical, MechanicalKind as Kind, SceneWorld};

pub fn properties(ui: &mut egui::Ui, world: &SceneWorld, id: EntityId, m: &mut Mechanical) {
    ui.separator();
    ui.strong(m.kind.label());
    if world.parent(id).ok().flatten().is_none() {
        ui.label("Parent this object to a part or attachment in Scene Explorer.");
    }
    if m.kind.is_anchor() {
        ui.label("Use the local transform to place this endpoint. Local Y sets the joint axis.");
        return;
    }
    property_table(ui, "mechanical", |ui| {
        property_widget(ui, "Enabled", egui::Checkbox::new(&mut m.enabled, ""));
        target_picker(ui, world, id, m);
        if matches!(
            m.kind,
            Kind::SpringConstraint
                | Kind::RopeConstraint
                | Kind::RodConstraint
                | Kind::ProximityPrompt
                | Kind::Seat
        ) {
            property_widget(
                ui,
                match m.kind {
                    Kind::SpringConstraint => "Rest length",
                    Kind::Seat | Kind::ProximityPrompt => "Range",
                    _ => "Length",
                },
                egui::DragValue::new(&mut m.length)
                    .range(0.0..=10000.)
                    .speed(0.05),
            );
        }
        if matches!(
            m.kind,
            Kind::SpringConstraint
                | Kind::TorsionSpringConstraint
                | Kind::BodyPosition
                | Kind::AlignPosition
                | Kind::BodyGyro
                | Kind::AlignOrientation
        ) {
            for (label, v) in [("Stiffness", &mut m.stiffness), ("Damping", &mut m.damping)] {
                property_widget(
                    ui,
                    label,
                    egui::DragValue::new(v).range(0.0..=10000.).speed(0.1),
                );
            }
        }
        if matches!(
            m.kind,
            Kind::Motor
                | Kind::Motor6D
                | Kind::LineForce
                | Kind::RocketPropulsion
                | Kind::Animation
                | Kind::Animator
                | Kind::AnimationController
        ) {
            property_widget(
                ui,
                match m.kind {
                    Kind::LineForce | Kind::RocketPropulsion => "Force",
                    Kind::Animator | Kind::AnimationController => "Speed multiplier",
                    _ => "Speed (rad/s)",
                },
                egui::DragValue::new(&mut m.speed)
                    .range(-10000.0..=10000.)
                    .speed(0.05),
            );
        }
        let vector = match m.kind {
            Kind::BodyVelocity | Kind::LinearVelocity => "Velocity",
            Kind::AngularVelocity | Kind::BodyAngularVelocity => "Angular velocity",
            Kind::VectorForce | Kind::BodyForce | Kind::BodyThrust => "Force",
            Kind::Torque => "Torque",
            Kind::AlignPosition | Kind::BodyPosition => "Position",
            Kind::AlignOrientation | Kind::BodyGyro => "Euler radians",
            Kind::Animation => "Amplitude",
            _ => return,
        };
        for (axis, v) in ["X", "Y", "Z"].into_iter().zip(&mut m.vector) {
            property_widget(
                ui,
                format!("{vector} {axis}"),
                egui::DragValue::new(v).range(-10000.0..=10000.).speed(0.05),
            );
        }
    });
}

fn target_picker(ui: &mut egui::Ui, world: &SceneWorld, id: EntityId, m: &mut Mechanical) {
    let source = world
        .parent(id)
        .ok()
        .flatten()
        .and_then(|parent| world.mechanical_body(parent));
    if !matches!(
        m.kind,
        Kind::LinearVelocity
            | Kind::AngularVelocity
            | Kind::VectorForce
            | Kind::Torque
            | Kind::BodyVelocity
            | Kind::BodyAngularVelocity
            | Kind::BodyForce
            | Kind::BodyThrust
            | Kind::DragDetector
            | Kind::ClickDetector
            | Kind::TouchTransmitter
            | Kind::AnimationController
            | Kind::Animator
            | Kind::Animation
    ) {
        property_row(ui, "Target", |ui| {
            let label = m.target.map_or_else(
                || "None".into(),
                |t| {
                    world
                        .entity_path(t)
                        .unwrap_or_else(|_| "Missing target".into())
                },
            );
            egui::ComboBox::from_id_salt("endpoint")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut m.target, None, "None");
                    for t in world.entity_ids() {
                        if let Some(owner) = world.mechanical_body(t)
                            && Some(owner) != source
                        {
                            ui.selectable_value(
                                &mut m.target,
                                Some(t),
                                world.entity_path(t).unwrap_or_default(),
                            )
                            .on_hover_text(t.to_string());
                        }
                    }
                });
        });
    }
}
