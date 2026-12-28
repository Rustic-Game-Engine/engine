use crate::EntityId;
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MechanicalKind {
    Attachment,
    Bone,
    HingeConstraint,
    PrismaticConstraint,
    CylindricalConstraint,
    SpringConstraint,
    RopeConstraint,
    RodConstraint,
    BallSocketConstraint,
    SlidingBallConstraint,
    TorsionSpringConstraint,
    RigidConstraint,
    PlaneConstraint,
    AlignPosition,
    AlignOrientation,
    LinearVelocity,
    AngularVelocity,
    VectorForce,
    Torque,
    LineForce,
    WeldConstraint,
    NoCollisionConstraint,
    Weld,
    Motor6D,
    Motor,
    Snap,
    ManualWeld,
    DragDetector,
    ClickDetector,
    ProximityPrompt,
    Seat,
    TouchTransmitter,
    AnimationController,
    Animator,
    Animation,
    IKControl,
    BodyPosition,
    BodyGyro,
    BodyVelocity,
    BodyAngularVelocity,
    BodyForce,
    BodyThrust,
    RocketPropulsion,
}

impl MechanicalKind {
    pub const GROUPS: &'static [(&'static str, &'static [Self])] = &[
        ("Anchors", &[Self::Attachment, Self::Bone]),
        (
            "Constraints",
            &[
                Self::HingeConstraint,
                Self::PrismaticConstraint,
                Self::CylindricalConstraint,
                Self::SpringConstraint,
                Self::RopeConstraint,
                Self::RodConstraint,
                Self::BallSocketConstraint,
                Self::SlidingBallConstraint,
                Self::TorsionSpringConstraint,
                Self::RigidConstraint,
                Self::PlaneConstraint,
            ],
        ),
        (
            "Movers",
            &[
                Self::AlignPosition,
                Self::AlignOrientation,
                Self::LinearVelocity,
                Self::AngularVelocity,
                Self::VectorForce,
                Self::Torque,
                Self::LineForce,
            ],
        ),
        (
            "Joints",
            &[
                Self::WeldConstraint,
                Self::NoCollisionConstraint,
                Self::Weld,
                Self::Motor6D,
                Self::Motor,
                Self::Snap,
                Self::ManualWeld,
            ],
        ),
        (
            "Interaction",
            &[
                Self::DragDetector,
                Self::ClickDetector,
                Self::ProximityPrompt,
                Self::Seat,
                Self::TouchTransmitter,
            ],
        ),
        (
            "Animation",
            &[
                Self::AnimationController,
                Self::Animator,
                Self::Animation,
                Self::IKControl,
            ],
        ),
        (
            "Body movers",
            &[
                Self::BodyPosition,
                Self::BodyGyro,
                Self::BodyVelocity,
                Self::BodyAngularVelocity,
                Self::BodyForce,
                Self::BodyThrust,
                Self::RocketPropulsion,
            ],
        ),
    ];
    pub fn label(self) -> String {
        format!("{self:?}")
    }
    pub fn is_anchor(self) -> bool {
        matches!(self, Self::Attachment | Self::Bone)
    }
}

/// The parent supplies the first endpoint. Target IDs survive renaming and reparenting.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Mechanical {
    pub kind: MechanicalKind,
    pub enabled: bool,
    pub target: Option<EntityId>,
    pub length: f32,
    pub stiffness: f32,
    pub damping: f32,
    pub speed: f32,
    pub vector: [f32; 3],
}
impl Mechanical {
    pub fn new(kind: MechanicalKind) -> Self {
        Self {
            kind,
            enabled: true,
            target: None,
            length: 2.,
            stiffness: 40.,
            damping: 5.,
            speed: 1.,
            vector: [0.; 3],
        }
    }
    pub fn is_valid(self) -> bool {
        [self.length, self.stiffness, self.damping]
            .into_iter()
            .all(|x| (0.0..=10000.).contains(&x))
            && self
                .vector
                .into_iter()
                .chain([self.speed])
                .all(|x| x.abs() <= 10000.)
    }
    pub fn remap_entities(&mut self, ids: &std::collections::BTreeMap<EntityId, EntityId>) {
        if let Some(id) = self.target
            && let Some(new) = ids.get(&id)
        {
            self.target = Some(*new);
        }
    }
}
