//! Resolve scene endpoints once per fixed tick. Solve in world space with unit masses.
use super::{Body, ContactEvent, PhysicsWorld};
use engine_world::{EntityId, Mechanical, MechanicalKind as Kind, SceneWorld, WorldError};
use glam::{Quat, Vec3};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
struct Endpoint {
    index: usize,
    offset: Vec3,
    frame: Quat,
}
impl Endpoint {
    fn pose(self, bodies: &[Body]) -> (Vec3, Quat) {
        let body = &bodies[self.index];
        (
            body.center + body.turn * self.offset,
            body.turn * self.frame,
        )
    }
}

pub(super) struct Link {
    id: EntityId,
    settings: Mechanical,
    a: Endpoint,
    b: Option<Endpoint>,
    rest: (Vec3, Quat),
}
#[derive(Default)]
pub(super) struct Mechanisms {
    links: Vec<Link>,
    excluded: BTreeSet<(EntityId, EntityId)>,
}

fn rotation(matrix: glam::Mat4) -> Quat {
    let frame = matrix.to_scale_rotation_translation().1;
    if frame.is_finite() && frame.length_squared() > 0.0 {
        frame.normalize()
    } else {
        Quat::IDENTITY
    }
}

impl PhysicsWorld {
    pub(super) fn mechanisms(
        &mut self,
        world: &SceneWorld,
        bodies: &[Body],
    ) -> Result<Mechanisms, WorldError> {
        let mut result = Mechanisms::default();
        let indices: BTreeMap<_, _> = bodies
            .iter()
            .enumerate()
            .map(|(owner, b)| (b.id, owner))
            .collect();
        let endpoint = |id: EntityId| -> Option<Endpoint> {
            let matrix = world.world_transform(id).ok()?.0;
            let owner = world.mechanical_body(id)?;
            let index = indices[&owner];
            Some(Endpoint {
                index,
                offset: matrix.w_axis.truncate() - bodies[index].center,
                frame: rotation(matrix),
            })
        };
        let old = std::mem::take(&mut self.rest);
        for id in world.entity_ids() {
            let Some(settings) = world
                .mechanical(id)
                .filter(|settings| settings.enabled && !settings.kind.is_anchor())
            else {
                continue;
            };
            let Some(a) = world.parent(id)?.and_then(endpoint) else {
                continue;
            };
            let b = settings.target.and_then(endpoint);
            if settings.target.is_some() && b.is_none_or(|b| a.index == b.index) {
                continue;
            }
            let mut rest = (Vec3::ZERO, Quat::IDENTITY);
            if let Some(b) = b {
                let key = (id, bodies[a.index].id, bodies[b.index].id);
                if settings.kind == Kind::NoCollisionConstraint {
                    result.excluded.insert((key.1.min(key.2), key.1.max(key.2)));
                    continue;
                }
                if matches!(
                    settings.kind,
                    Kind::Weld | Kind::WeldConstraint | Kind::ManualWeld
                ) {
                    let (position, frame) = a.pose(bodies);
                    let (target_position, target_frame) = b.pose(bodies);
                    rest = old.get(&key).copied().unwrap_or((
                        target_frame.inverse() * (position - target_position),
                        target_frame.inverse() * frame,
                    ));
                    self.rest.insert(key, rest);
                }
            }
            result.links.push(Link {
                id,
                settings,
                a,
                b,
                rest,
            });
        }
        Ok(result)
    }
}

impl Body {
    fn rotate(&mut self, frame: Quat) {
        if self.dynamic {
            self.turn = (frame * self.turn).normalize();
            self.axes = self.axes.map(|v| frame * v);
        }
    }
}

impl Mechanisms {
    pub(super) fn excludes(&self, a: EntityId, b: EntityId) -> bool {
        self.excluded.contains(&(a.min(b), a.max(b)))
    }
    pub(super) fn drive(&self, bodies: &mut [Body], dt: f32) {
        for link in &self.links {
            let settings = link.settings;
            let owner = link.a.index;
            let (position, frame) = link.a.pose(bodies);
            let (target_position, target_frame) = link
                .b
                .map_or((Vec3::ZERO, Quat::IDENTITY), |b| b.pose(bodies));
            let v = Vec3::from_array(settings.vector);
            let delta = target_position - position;
            let n = delta.normalize_or_zero();
            let relative =
                link.b.map_or(Vec3::ZERO, |b| bodies[b.index].velocity) - bodies[owner].velocity;
            let a = &mut bodies[owner];
            if a.dynamic {
                match settings.kind {
                    Kind::LinearVelocity | Kind::BodyVelocity => a.velocity = v,
                    Kind::BodyAngularVelocity | Kind::AngularVelocity => a.spin = v,
                    Kind::BodyForce | Kind::VectorForce => a.velocity += v * dt,
                    Kind::BodyThrust => a.velocity += frame * v * dt,
                    Kind::Torque => a.spin += v * dt,
                    Kind::AlignPosition | Kind::BodyPosition => {
                        a.velocity += ((delta + v) * settings.stiffness
                            + relative * settings.damping.min(1. / dt))
                            * dt;
                    }
                    Kind::AlignOrientation | Kind::BodyGyro => {
                        let goal =
                            target_frame * Quat::from_euler(glam::EulerRot::XYZ, v.x, v.y, v.z);
                        a.spin += ((goal * frame.inverse()).to_scaled_axis() * settings.stiffness
                            - a.spin * settings.damping.min(1. / dt))
                            * dt;
                    }
                    Kind::Motor | Kind::Motor6D => {
                        a.spin = if link.b.is_some() {
                            target_frame
                        } else {
                            frame
                        } * Vec3::Y
                            * settings.speed;
                    }
                    Kind::RocketPropulsion if link.b.is_some() => {
                        a.velocity += n * settings.speed * dt;
                    }
                    Kind::IKControl if link.b.is_some() && n != Vec3::ZERO => {
                        a.rotate(Quat::from_rotation_arc(frame * Vec3::Y, n));
                    }
                    _ => {}
                }
            }
            let Some(b) = link.b else { continue };
            let target = b.index;
            let impulse = match settings.kind {
                Kind::SpringConstraint => {
                    n * ((delta.length() - settings.length) * settings.stiffness
                        + relative.dot(n) * settings.damping.min(0.5 / dt))
                        * dt
                }
                Kind::LineForce => n * settings.speed * dt,
                Kind::TorsionSpringConstraint => {
                    let axis = target_frame * Vec3::Y;
                    let torque = axis
                        * ((target_frame * frame.inverse()).to_scaled_axis() * settings.stiffness
                            + (bodies[target].spin - bodies[owner].spin)
                                * settings.damping.min(0.5 / dt))
                        .dot(axis)
                        * dt;
                    if bodies[owner].dynamic {
                        bodies[owner].spin += torque;
                    }
                    if bodies[target].dynamic {
                        bodies[target].spin -= torque;
                    }
                    continue;
                }
                _ => continue,
            };
            if bodies[owner].dynamic {
                bodies[owner].velocity += impulse;
            }
            if bodies[target].dynamic {
                bodies[target].velocity -= impulse;
            }
        }
        for body in bodies {
            body.spin = body.spin.clamp_length_max(200.);
            if body.spin != Vec3::ZERO {
                body.rotate(Quat::from_scaled_axis(body.spin * dt));
            }
        }
    }

    pub(super) fn solve(&self, bodies: &mut [Body]) {
        for link in &self.links {
            let Some(b) = link.b else { continue };
            let (owner, target) = (link.a.index, b.index);
            let kind = link.settings.kind;
            let (position, frame) = link.a.pose(bodies);
            let (target_position, target_frame) = b.pose(bodies);
            let axis = target_frame * Vec3::Y;
            let separation = target_position - position;
            let v = bodies[target].velocity - bodies[owner].velocity;
            let axial = |x: Vec3| axis * x.dot(axis);
            let side = |x: Vec3| x - axial(x);
            let (shift, dv) = match kind {
                Kind::RopeConstraint | Kind::RodConstraint => {
                    let length = separation.length();
                    let gap = length - link.settings.length;
                    let n = separation.try_normalize().unwrap_or(axis);
                    let speed = v.dot(n);
                    if kind == Kind::RopeConstraint {
                        if gap < 0. {
                            continue;
                        }
                        (n * gap, n * speed.max(0.))
                    } else {
                        (n * gap, n * speed)
                    }
                }
                Kind::PrismaticConstraint
                | Kind::CylindricalConstraint
                | Kind::SlidingBallConstraint => (side(separation), side(v)),
                Kind::PlaneConstraint => (axial(separation), axial(v)),
                Kind::Weld | Kind::WeldConstraint | Kind::ManualWeld => {
                    (separation + target_frame * link.rest.0, v)
                }
                Kind::Seat if separation.length() <= link.settings.length => (separation, v),
                Kind::BallSocketConstraint
                | Kind::HingeConstraint
                | Kind::RigidConstraint
                | Kind::Snap
                | Kind::Motor
                | Kind::Motor6D
                | Kind::TorsionSpringConstraint => (separation, v),
                _ => continue,
            };
            let (wa, wb) = match (bodies[owner].dynamic, bodies[target].dynamic) {
                (true, true) => (0.5, 0.5),
                (true, false) => (1., 0.),
                (false, true) => (0., 1.),
                _ => continue,
            };
            bodies[owner].center += shift * wa;
            bodies[target].center -= shift * wb;
            bodies[owner].velocity += dv * wa;
            bodies[target].velocity -= dv * wb;
            let spin = bodies[target].spin - bodies[owner].spin;
            let (correction, dspin) = match kind {
                Kind::HingeConstraint
                | Kind::CylindricalConstraint
                | Kind::TorsionSpringConstraint
                | Kind::Motor
                | Kind::Motor6D => (Quat::from_rotation_arc(frame * Vec3::Y, axis), side(spin)),
                Kind::RigidConstraint
                | Kind::Snap
                | Kind::PrismaticConstraint
                | Kind::Weld
                | Kind::WeldConstraint
                | Kind::ManualWeld => (target_frame * link.rest.1 * frame.inverse(), spin),
                _ => continue,
            };
            bodies[owner].rotate(Quat::IDENTITY.slerp(correction, wa));
            bodies[target].rotate(Quat::IDENTITY.slerp(correction.inverse(), wb));
            bodies[owner].spin += dspin * wa;
            bodies[target].spin -= dspin * wb;
        }
    }

    pub(super) fn proximity(&self, bodies: &[Body], events: &mut Vec<ContactEvent>) {
        for link in &self.links {
            if link.settings.kind == Kind::ProximityPrompt
                && let Some(b) = link.b
            {
                let separation = b.pose(bodies).0 - link.a.pose(bodies).0;
                if separation.length() <= link.settings.length {
                    events.push(ContactEvent {
                        entity: link.id,
                        other: bodies[b.index].id,
                        name: "Proximity",
                        normal: separation.normalize_or_zero(),
                    });
                }
            }
        }
    }
}

impl PhysicsWorld {
    // Procedural local translation clips. Controllers and animators gate playback
    // and multiply speed. Keep authored origins separate from simulated poses.
    pub(super) fn animate(&mut self, world: &mut SceneWorld) -> Result<(), WorldError> {
        let mut commands = Vec::new();
        let mut origins = BTreeMap::new();
        for id in world.entity_ids() {
            let Some(clip) = world
                .mechanical(id)
                .filter(|settings| settings.kind == Kind::Animation)
            else {
                continue;
            };
            let mut rate = f64::from(clip.speed);
            let mut playing = clip.enabled;
            let mut target = world.parent(id)?;
            while let Some(parent) = target
                && let Some(controller) = world.mechanical(parent)
                && matches!(controller.kind, Kind::AnimationController | Kind::Animator)
            {
                playing &= controller.enabled;
                rate *= f64::from(controller.speed);
                target = world.parent(parent)?;
            }
            let Some(entity) = target else { continue };
            let mut value = world.local_transform(entity)?;
            let origin = self
                .origins
                .get(&entity)
                .copied()
                .unwrap_or(value.translation);
            origins.insert(entity, origin);
            if playing {
                value.translation = origin
                    + (Vec3::from_array(clip.vector).as_dvec3()
                        * (self.elapsed_seconds * rate).sin())
                    .as_vec3();
                commands.push(engine_world::WorldCommand::SetLocalTransform { entity, value });
            }
        }
        self.origins = origins;
        if !commands.is_empty() {
            world.apply_commands(&commands)?;
        }
        Ok(())
    }
}
