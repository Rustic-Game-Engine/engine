//! Runtime physics for authored primitives.
use engine_world::{EntityId, Primitive, SceneWorld, WorldCommand, WorldError};
mod mechanics;
use glam::{Quat, Vec3};
use std::collections::BTreeMap;

const GRAVITY: f32 = -9.81;
const SKIN: f32 = 0.025;

#[derive(Default)]
pub(crate) struct PhysicsWorld {
    origins: BTreeMap<EntityId, Vec3>,
    spins: BTreeMap<EntityId, Vec3>,
    rest: BTreeMap<(EntityId, EntityId, EntityId), (Vec3, Quat)>,
    elapsed_seconds: f64,
    velocities: BTreeMap<EntityId, Vec3>,
    contacts: BTreeMap<(EntityId, EntityId), Vec3>,
    pub events: Vec<ContactEvent>,
    notified: BTreeMap<(EntityId, EntityId), Vec3>,
}

pub(crate) struct ContactEvent {
    pub entity: EntityId,
    pub other: EntityId,
    pub name: &'static str,
    pub normal: Vec3,
}

struct Body {
    spin: Vec3,
    turn: Quat,
    weight: f32,
    buoyancy: f32,
    com: Vec3,
    cog: Vec3,
    id: EntityId,
    start: Vec3,
    original: Vec3,
    center: Vec3,
    half: Vec3,
    velocity: Vec3,
    axes: [Vec3; 3],
    friction: f32,
    wind_drag: f32,
    dynamic: bool,
    solid: bool,
}

impl PhysicsWorld {
    pub fn wind_velocity(&self, world: &SceneWorld) -> Vec3 {
        world
            .environment()
            .wind
            .map_or(Vec3::ZERO, |wind| wind.velocity_at(self.elapsed_seconds))
    }

    pub fn colliders(
        world: &mut SceneWorld,
    ) -> Result<Vec<engine_core::gameplay::physics::Collider>, String> {
        world.propagate_transforms();
        let mut result = Vec::new();
        for id in world.entity_ids() {
            let Some(primitive) = world.primitive(id).map_err(|e| e.to_string())? else {
                continue;
            };
            if !world
                .part_attributes(id)
                .map_err(|e| e.to_string())?
                .can_collide
            {
                continue;
            }
            let (min, max) = bounds(primitive);
            let m = world.world_transform(id).map_err(|e| e.to_string())?.0;
            let center = m.transform_point3((min + max) * 0.5);
            let h = (max - min) * 0.5;
            let half = m.x_axis.truncate().abs() * h.x
                + m.y_axis.truncate().abs() * h.y
                + m.z_axis.truncate().abs() * h.z;
            result.push(engine_core::gameplay::physics::Collider {
                entity: id,
                center: center.as_dvec3().to_array(),
                half: half.as_dvec3().to_array(),
            });
        }
        Ok(result)
    }
    pub fn cast(
        world: &mut SceneWorld,
        origin: [f64; 3],
        direction: [f64; 3],
        distance: f64,
        radius: f64,
        ignore: &[EntityId],
    ) -> Result<Option<engine_core::gameplay::physics::Hit>, String> {
        use engine_core::gameplay::physics::{Collider, cast};
        // Validate even an empty scene.
        cast(&[], origin, direction, distance, radius, ignore)?;
        world.propagate_transforms();
        let mut best: Option<engine_core::gameplay::physics::Hit> = None;
        for id in world.entity_ids() {
            if ignore.contains(&id)
                || !world
                    .part_attributes(id)
                    .map_err(|e| e.to_string())?
                    .can_collide
            {
                continue;
            }
            let Some(primitive) = world.primitive(id).map_err(|e| e.to_string())? else {
                continue;
            };
            let (min, max) = bounds(primitive);
            let (center, half, axes) = shape(
                world.world_transform(id).map_err(|e| e.to_string())?.0,
                min,
                max,
            );
            let basis =
                glam::DMat3::from_cols(axes[0].as_dvec3(), axes[1].as_dvec3(), axes[2].as_dvec3());
            let local_origin =
                basis.transpose() * (glam::DVec3::from_array(origin) - center.as_dvec3());
            let local_direction = basis.transpose() * glam::DVec3::from_array(direction);
            let collider = Collider {
                entity: id,
                center: [0.0; 3],
                half: half.as_dvec3().to_array(),
            };
            if let Some(mut hit) = cast(
                &[collider],
                local_origin.to_array(),
                local_direction.to_array(),
                distance,
                radius,
                &[],
            )? && best.as_ref().is_none_or(|old| hit.distance < old.distance)
            {
                hit.point =
                    (basis * glam::DVec3::from_array(hit.point) + center.as_dvec3()).to_array();
                hit.normal = (basis * glam::DVec3::from_array(hit.normal)).to_array();
                best = Some(hit);
            }
        }
        Ok(best)
    }
    pub fn ground(&self, id: EntityId, max_angle: f64) -> Result<serde_json::Value, String> {
        if !max_angle.is_finite() || !(0.0..=90.0).contains(&max_angle) {
            return Err("maximum slope must be between 0 and 90 degrees".into());
        }
        let mut support: Option<(EntityId, Vec3)> = None;
        for (&(a, b), &normal) in &self.contacts {
            let (other, n) = if a == id {
                (b, normal)
            } else if b == id {
                (a, -normal)
            } else {
                continue;
            };
            if n.y > 0.0 && support.is_none_or(|(_, old)| n.y > old.y) {
                support = Some((other, n));
            }
        }
        Ok(support.map_or(serde_json::Value::Null, |(entity, normal)| {
            let angle = f64::from(normal.y.clamp(-1.0, 1.0).acos().to_degrees());
            serde_json::json!({"entity":entity,"normal":normal.to_array(),"angle":angle,"walkable":angle <= max_angle})
        }))
    }
    pub fn impulse(
        &mut self,
        world: &SceneWorld,
        id: EntityId,
        impulse: [f64; 3],
    ) -> Result<(), String> {
        let v = glam::DVec3::from_array(impulse).as_vec3();
        if !v.is_finite() {
            return Err("impulse must be finite and representable".into());
        }
        if world.primitive(id).map_err(|e| e.to_string())?.is_none() {
            return Err("physics requires an authored primitive collider".into());
        }
        if world
            .part_attributes(id)
            .map_err(|e| e.to_string())?
            .anchored
        {
            return Err("cannot impulse an anchored body".into());
        }
        let velocity = self.velocities.entry(id).or_default();
        let next = *velocity + v / world.part_attributes(id).map_err(|e| e.to_string())?.weight;
        if !next.is_finite() {
            return Err("velocity overflow".into());
        }
        *velocity = next;
        Ok(())
    }
    pub fn launch(
        &mut self,
        world: &SceneWorld,
        id: EntityId,
        velocity: [f64; 3],
    ) -> Result<(), String> {
        if !glam::DVec3::from_array(velocity).as_vec3().is_finite() {
            return Err("velocity must be finite and representable".into());
        }
        self.impulse(world, id, [0.0; 3])?;
        self.velocities
            .insert(id, glam::DVec3::from_array(velocity).as_vec3());
        Ok(())
    }
    #[allow(
        clippy::too_many_lines,
        reason = "keep sweep, contact resolution, and transform updates in their integration order"
    )]
    pub fn step(&mut self, world: &mut SceneWorld, delta: f64) -> Result<(), WorldError> {
        if !delta.is_finite() || delta <= 0.0 {
            return Ok(());
        }
        self.animate(world)?;
        world.propagate_transforms();
        let mut bodies = Vec::new();
        for id in world.entity_ids() {
            let (min, max) = if let Some(primitive) = world.primitive(id)? {
                bounds(primitive)
            } else if world.environment().terrain.is_some()
                && world.mesh(id)?.is_some()
                && world.part_attributes(id)?.mesh_proxy
            {
                (Vec3::splat(-0.5), Vec3::splat(0.5))
            } else {
                continue;
            };
            let matrix = world.world_transform(id)?.0;
            let (center, half, axes) = shape(matrix, min, max);
            let attributes = world.part_attributes(id)?;
            bodies.push(Body {
                spin: if attributes.anchored {
                    Vec3::ZERO
                } else {
                    self.spins.get(&id).copied().unwrap_or_default()
                },
                turn: Quat::IDENTITY,
                weight: attributes.weight,
                buoyancy: attributes.buoyancy,
                com: matrix.transform_vector3(Vec3::from_array(attributes.com)),
                cog: matrix.transform_vector3(Vec3::from_array(attributes.cog)),

                id,
                start: center,
                original: center,
                center,
                half,
                axes,
                friction: attributes.friction,
                wind_drag: attributes.wind_drag,
                velocity: if attributes.anchored {
                    Vec3::ZERO
                } else {
                    self.velocities.get(&id).copied().unwrap_or(Vec3::ZERO)
                },
                dynamic: !attributes.anchored,
                solid: attributes.can_collide,
            });
        }
        let mechanisms = self.mechanisms(world, &bodies)?;
        // Bound large caller intervals; normal runtime steps are 1/60 second.
        #[allow(
            clippy::cast_possible_truncation,
            reason = "finite positive delta is clamped to 0.1 before converting to simulation precision"
        )]
        let dt = delta.min(0.1) as f32 / 4.0;
        let mut contacts = BTreeMap::new();
        let wind = world.environment().wind.filter(|wind| wind.enabled);
        for substep in 0..4 {
            let wind_velocity = wind.map(|wind| {
                wind.velocity_at(self.elapsed_seconds + (f64::from(substep) + 0.5) * f64::from(dt))
            });
            mechanisms.drive(&mut bodies, dt);
            if let Some(t) = world.terrain_mut() {
                water_step(t, &mut bodies, dt);
            }
            for body in &mut bodies {
                body.start = body.center;
                if body.dynamic {
                    let lever = body.turn * (body.cog - body.com);
                    body.spin += lever.cross(Vec3::Y * GRAVITY) * dt * 3.
                        / body.half.length_squared().max(0.01);
                    body.velocity.y = (body.velocity.y + GRAVITY * dt).max(-100.0);
                    if let Some(air_velocity) = wind_velocity
                        && body.wind_drag > 0.0
                    {
                        apply_air_drag(body, air_velocity, dt);
                    }
                    body.center += body.velocity * dt;
                    if let Some(t) = &world.environment().terrain {
                        volume_contacts(body, t, dt);
                    }
                }
            }
            // Sweep before resolving overlaps so fast falls cannot cross thin floors.
            for i in 0..bodies.len() {
                let (left, right) = bodies.split_at_mut(i + 1);
                for b in right {
                    let a = &mut left[i];
                    if !a.solid
                        || !b.solid
                        || (!a.dynamic && !b.dynamic)
                        || mechanisms.excludes(a.id, b.id)
                    {
                        continue;
                    }
                    if let Some((time, normal)) = sweep(a, b) {
                        let relative_move = (a.center - a.start) - (b.center - b.start);
                        let correction = normal * (-relative_move.dot(normal) * (1.0 - time));
                        record_contact(&mut contacts, a, b, normal);
                        separate(a, b, correction, normal);
                    }
                }
            }
            // Sequential impulses settle equal-mass stacks and initial intersections.
            for _ in 0..12 {
                mechanisms.solve(&mut bodies);
                for i in 0..bodies.len() {
                    let (left, right) = bodies.split_at_mut(i + 1);
                    for b in right {
                        let a = &mut left[i];
                        if !a.solid
                            || !b.solid
                            || (!a.dynamic && !b.dynamic)
                            || mechanisms.excludes(a.id, b.id)
                        {
                            continue;
                        }
                        if let Some((depth, normal)) = penetration(a, b) {
                            record_contact(&mut contacts, a, b, normal);
                            separate(a, b, normal * depth.max(0.0), normal);
                        }
                    }
                }
            }
        }
        self.elapsed_seconds += delta;
        self.events.clear();
        let notified: BTreeMap<_, _> = contacts
            .iter()
            .filter(|((a, b), _)| {
                world.part_attributes(*a).is_ok_and(|p| p.can_touch)
                    && world.part_attributes(*b).is_ok_and(|p| p.can_touch)
            })
            .map(|(pair, normal)| (*pair, *normal))
            .collect();
        for (&(a, b), &normal) in &notified {
            let name = if self.notified.contains_key(&(a, b)) {
                "CollisionStay"
            } else {
                "CollisionEnter"
            };
            self.events.push(ContactEvent {
                entity: a,
                other: b,
                name,
                normal,
            });
            self.events.push(ContactEvent {
                entity: b,
                other: a,
                name,
                normal: -normal,
            });
        }
        for (&(a, b), &normal) in &self.notified {
            if !notified.contains_key(&(a, b)) {
                self.events.push(ContactEvent {
                    entity: a,
                    other: b,
                    name: "CollisionExit",
                    normal,
                });
                self.events.push(ContactEvent {
                    entity: b,
                    other: a,
                    name: "CollisionExit",
                    normal: -normal,
                });
            }
        }
        for index in 0..self.events.len() {
            let entity = self.events[index].entity;
            if !world.contains(entity) {
                continue;
            }
            for &child in world.children(entity)? {
                if world.mechanical(child).is_some_and(|m| {
                    m.enabled && m.kind == engine_world::MechanicalKind::TouchTransmitter
                }) {
                    self.events.push(ContactEvent {
                        entity: child,
                        ..self.events[index]
                    });
                }
            }
        }
        mechanisms.proximity(&bodies, &mut self.events);
        self.contacts = contacts;
        self.notified = notified;
        self.velocities.clear();
        self.spins.clear();
        // Parents must be written first, then convert each absolute target through
        // the updated parent matrix. Otherwise moving parents double-move children.
        let mut targets = Vec::new();
        for body in bodies {
            if !body.dynamic {
                continue;
            }
            self.velocities.insert(body.id, body.velocity);
            if body.spin != Vec3::ZERO {
                self.spins.insert(body.id, body.spin);
            }
            let mut depth = 0;
            let mut parent = world.parent(body.id)?;
            while let Some(id) = parent {
                depth += 1;
                parent = world.parent(id)?;
            }
            let matrix = world.world_transform(body.id)?.0;
            let translation = body.center + body.turn * (matrix.w_axis.truncate() - body.original);
            let rotation = (body.turn != Quat::IDENTITY)
                .then(|| body.turn * matrix.to_scale_rotation_translation().1.normalize());
            targets.push((depth, body.id, translation, rotation));
        }
        targets.sort_by_key(|&(depth, id, ..)| (depth, id));
        for (_, id, translation, rotation) in targets {
            world.propagate_transforms();
            let mut local = world.local_transform(id)?;
            if let Some(rotation) = rotation {
                local.rotation = match world.parent(id)? {
                    Some(parent) => {
                        world
                            .world_transform(parent)?
                            .0
                            .to_scale_rotation_translation()
                            .1
                            .normalize()
                            .inverse()
                            * rotation
                    }
                    None => rotation,
                }
                .normalize();
            }
            local.translation = match world.parent(id)? {
                Some(parent) => world
                    .world_transform(parent)?
                    .0
                    .inverse()
                    .transform_point3(translation),
                None => translation,
            };
            world.apply_commands(&[WorldCommand::SetLocalTransform {
                entity: id,
                value: local,
            }])?;
        }
        world.propagate_transforms();
        Ok(())
    }
}

fn apply_air_drag(body: &mut Body, air: Vec3, dt: f32) {
    let relative = air - body.velocity;
    let speed = relative.length();
    if !speed.is_finite() || speed <= f32::EPSILON {
        return;
    }
    let direction = relative / speed;
    let width = (2.0 * body.half).max(Vec3::splat(0.01));
    let areas = Vec3::new(width.y * width.z, width.x * width.z, width.x * width.y);
    let projected = areas.dot(Vec3::from_array(
        body.axes.map(|axis| axis.dot(direction).abs()),
    ));
    // The translational solver has no authored mass. Use the bounding volume
    // with a uniform light material density of 100 kg/m³.
    let mass = 100.0 * width.x * width.y * width.z;
    // Integrate quadratic drag analytically over the substep so it cannot overshoot air speed.
    let drag = 0.5 * 1.225 * body.wind_drag * (projected / mass) * speed * dt;
    if drag.is_finite() {
        body.velocity += relative * (drag / (1.0 + drag));
    }
}
// Integrate pressure over the footprint of each oriented box's world bounds.
// Occupied columns raise the hydraulic head even for stationary anchored bodies.
/// Sweep the same world-aligned proxy used by the liquid solver along each axis.
/// Testing crossed faces lets a body pass under a roof without snapping to its top.
fn volume_contacts(body: &mut Body, t: &engine_world::terrain::Terrain, dt: f32) {
    if !body.solid || t.volume.is_empty() {
        return;
    }
    let half = Vec3::new(
        radius(body, Vec3::X),
        radius(body, Vec3::Y),
        radius(body, Vec3::Z),
    );
    let destination = body.center;
    body.center = body.start;
    for axis in [1, 0, 2] {
        let mut next = body.center;
        next[axis] = destination[axis];
        let mut friction = 0.;
        let mut limit = next[axis];
        t.volume.visit(
            body.center.min(next) - half,
            body.center.max(next) + half,
            |point, material| {
                let lower = point[axis] - half[axis];
                let upper = point[axis] + 1. + half[axis];
                if body.center[axis] <= lower && limit > lower {
                    limit = lower;
                } else if body.center[axis] >= upper && limit < upper {
                    limit = upper;
                    friction = t.palette[material as usize].friction;
                }
            },
        );
        if limit.to_bits() != next[axis].to_bits() {
            body.velocity[axis] = 0.;
            if axis == 1 {
                let damping = (1. - body.friction * friction * dt * 9.81).max(0.);
                body.velocity.x *= damping;
                body.velocity.z *= damping;
            }
        }
        body.center[axis] = limit;
    }
}

fn water_step(t: &mut engine_world::terrain::Terrain, bodies: &mut [Body], dt: f32) {
    let mut volume_obstacles = BTreeMap::new();
    let mut occupied = vec![0.; t.cells.len()];
    let dx = t.spacing();
    for b in bodies {
        let half = Vec3::new(radius(b, Vec3::X), radius(b, Vec3::Y), radius(b, Vec3::Z));
        let lo = b.center - half;
        let hi = b.center + half;
        let axis = |v: f32| t.cell_axis(v);
        let mut volume = 0.;
        let mut moment = Vec3::ZERO;
        let mut current = Vec3::ZERO;
        let mut floor = f32::NEG_INFINITY;
        let mut friction = 1.;
        for z in axis(lo.z)..=axis(hi.z) {
            for x in axis(lo.x)..=axis(hi.x) {
                let i = z * t.size + x;
                let px = t.cell_edge(x);
                let pz = t.cell_edge(z);
                let x0 = px.max(lo.x);
                let x1 = (px + dx).min(hi.x);
                let z0 = pz.max(lo.z);
                let z1 = (pz + dx).min(hi.z);
                if x1 <= x0 || z1 <= z0 {
                    continue;
                }
                let c = t.cells[i];
                if c.height > floor {
                    floor = c.height;
                    friction = t.palette[c.ground as usize].friction;
                }
                if c.depth <= 0.0001 {
                    continue;
                }
                let wet = (hi.y.min(t.surface(i)) - lo.y.max(c.height)).max(0.);
                let displaced = wet * (x1 - x0) * (z1 - z0);
                occupied[i] += displaced / (dx * dx);
                volume += displaced;
                current += t.current(i) * displaced;
                moment += (Vec3::new(x0.midpoint(x1), b.center.y, z0.midpoint(z1))
                    - b.center
                    - b.turn * b.com)
                    * displaced;
            }
        }
        for (cell, fluid) in t.water.cells() {
            let base = cell.as_vec3();
            if fluid.amount <= 0.
                || base.cmpge(hi).any()
                || (base + 1.).cmple(lo).any()
                || t.blocks_water(cell)
            {
                continue;
            }
            let bottom = base.max(lo);
            let mut surface = fluid.amount.min(1.);
            if t.water.get(cell + glam::IVec3::Y).amount <= 0. {
                surface += t.wave(base.x + 0.5, base.z + 0.5, surface).y;
            }
            let top = (base + Vec3::new(1., surface, 1.)).min(hi);
            let sizes = (top - bottom).max(Vec3::ZERO);
            let displaced = sizes.x * sizes.y * sizes.z;
            volume += displaced;
            *volume_obstacles.entry(cell.to_array()).or_insert(0.) += displaced;
            current += fluid.velocity * displaced;
            moment += ((bottom + top) * 0.5 - b.center - b.turn * b.com) * displaced;
        }
        if !b.dynamic {
            continue;
        }
        if b.solid && floor > lo.y {
            t.disturb(b.center.with_y(lo.y), b.velocity);
            b.center.y = floor + half.y;
            b.velocity.y = b.velocity.y.max(-GRAVITY * dt);
            let drag = (b.friction * friction * dt * 9.81).min(1.);
            b.velocity.x *= 1. - drag;
            b.velocity.z *= 1. - drag;
        }
        // One mass unit is the mass of a cubic metre of water.
        let lift = (-GRAVITY * t.density * b.buoyancy / b.weight).min(10000.);
        let submerged = (volume / (8. * half.x * half.y * half.z).max(1e-6)).min(1.);
        b.velocity.y += (lift * volume).min(500.) * dt;
        b.velocity = b.velocity.lerp(
            current / volume.max(1e-6),
            1. - (-t.drag * submerged * dt).exp(),
        );
        let torque = moment.cross(Vec3::Y * lift);
        b.spin = ((b.spin + torque * dt * 3. / half.length_squared().max(0.01))
            * (-dt * (0.5 + 4. * submerged)).exp())
        .clamp_length_max(8.);
    }
    t.water.displacement(&volume_obstacles);
    t.advance(dt, occupied);
}

fn separate(a: &mut Body, b: &mut Body, correction: Vec3, normal: Vec3) {
    let wa = if a.dynamic { a.weight.recip() } else { 0.0 };
    let wb = if b.dynamic { b.weight.recip() } else { 0.0 };
    let total = wa + wb;
    a.center += correction * (wa / total);
    b.center -= correction * (wb / total);
    let closing = (a.velocity - b.velocity).dot(normal);
    if closing < 0.0 {
        a.velocity -= normal * (closing * wa / total);
        b.velocity += normal * (closing * wb / total);
        let relative = a.velocity - b.velocity;
        let tangent = relative - normal * relative.dot(normal);
        let speed = tangent.length();
        if speed > 1e-8 {
            // Coulomb friction cannot reverse the tangential relative velocity.
            let coefficient = (a.friction * b.friction).sqrt();
            let impulse = tangent / speed * speed.min(-closing * coefficient);
            a.velocity -= impulse * (wa / total);
            b.velocity += impulse * (wb / total);
        }
    }
}

// SAT handles oriented boxes without introducing angular dynamics. Continuous
// SAT uses the same axes, so fast bodies cannot tunnel through rotated ramps.
fn axes(a: &Body, b: &Body) -> impl Iterator<Item = Vec3> {
    let cross: [Vec3; 9] = std::array::from_fn(|i| a.axes[i / 3].cross(b.axes[i % 3]));
    a.axes
        .into_iter()
        .chain(b.axes)
        .chain(cross.into_iter().filter_map(Vec3::try_normalize))
}
fn radius(body: &Body, axis: Vec3) -> f32 {
    body.axes
        .iter()
        .enumerate()
        .map(|(i, a)| a.dot(axis).abs() * body.half[i])
        .sum()
}
fn penetration(a: &Body, b: &Body) -> Option<(f32, Vec3)> {
    let distance = a.center - b.center;
    let mut best = (f32::INFINITY, Vec3::Y);
    for axis in axes(a, b) {
        let depth = radius(a, axis) + radius(b, axis) - distance.dot(axis).abs();
        if depth < -1e-5 {
            return None;
        }
        if depth < best.0 {
            best = (
                depth,
                axis * if distance.dot(axis) >= 0.0 { 1.0 } else { -1.0 },
            );
        }
    }
    Some(best)
}
fn record_contact(
    contacts: &mut BTreeMap<(EntityId, EntityId), Vec3>,
    a: &Body,
    b: &Body,
    normal: Vec3,
) {
    contacts.insert((a.id, b.id), normal);
}
fn sweep(a: &Body, b: &Body) -> Option<(f32, Vec3)> {
    let origin = a.start - b.start;
    let movement = (a.center - a.start) - (b.center - b.start);
    let mut enter = f32::NEG_INFINITY;
    let mut exit = f32::INFINITY;
    let mut normal = Vec3::ZERO;
    for axis in axes(a, b) {
        let half = radius(a, axis) + radius(b, axis);
        let position = origin.dot(axis);
        let speed = movement.dot(axis);
        if speed.abs() < 1e-8 {
            if position.abs() > half {
                return None;
            }
            continue;
        }
        let t1 = (-half - position) / speed;
        let t2 = (half - position) / speed;
        if t1.min(t2) > enter {
            enter = t1.min(t2);
            normal = -axis * speed.signum();
        }
        exit = exit.min(t1.max(t2));
    }
    ((0.0..=1.0).contains(&enter) && enter <= exit).then_some((enter, normal))
}

// A nonuniformly scaled, rotated parent can shear its children. Conservatively
// enclose sheared transforms; orthogonal transforms retain their slope surfaces.
fn shape(matrix: glam::Mat4, min: Vec3, max: Vec3) -> (Vec3, Vec3, [Vec3; 3]) {
    let center = matrix.transform_point3((min + max) * 0.5);
    let local_half = (max - min) * 0.5;
    let columns = [
        matrix.x_axis.truncate(),
        matrix.y_axis.truncate(),
        matrix.z_axis.truncate(),
    ];
    let axes = columns.map(|v| v.try_normalize().unwrap_or(Vec3::ZERO));
    if axes.iter().all(|v| v.length_squared() > 0.5)
        && axes[0].dot(axes[1]).abs() < 1e-4
        && axes[0].dot(axes[2]).abs() < 1e-4
        && axes[1].dot(axes[2]).abs() < 1e-4
    {
        (
            center,
            (local_half
                * Vec3::new(
                    columns[0].length(),
                    columns[1].length(),
                    columns[2].length(),
                ))
            .max(Vec3::splat(SKIN)),
            axes,
        )
    } else {
        (
            center,
            (columns[0].abs() * local_half.x
                + columns[1].abs() * local_half.y
                + columns[2].abs() * local_half.z)
                .max(Vec3::splat(SKIN)),
            [Vec3::X, Vec3::Y, Vec3::Z],
        )
    }
}

pub(crate) fn bounds(primitive: &Primitive) -> (Vec3, Vec3) {
    let half = match primitive {
        Primitive::Editable { mesh } => {
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = -min;
            for &point in &mesh.positions {
                min = min.min(point.into());
                max = max.max(point.into());
            }
            return (min, max.max(min + Vec3::splat(SKIN)));
        }
        Primitive::Cube { size } => Vec3::splat(*size * 0.5),
        Primitive::RectangularPrism { size } => Vec3::from_array(*size) * 0.5,
        Primitive::Plane { size } => Vec3::new(size[0] * 0.5, SKIN, size[1] * 0.5),
        Primitive::Sphere { radius, .. } => Vec3::splat(*radius),
        Primitive::Cylinder { radius, height, .. } | Primitive::Cone { radius, height, .. } => {
            Vec3::new(*radius, *height * 0.5, *radius)
        }
        Primitive::Capsule { radius, height, .. } => {
            Vec3::new(*radius, (*height * 0.5).max(*radius), *radius)
        }
        Primitive::Torus {
            major_radius,
            minor_radius,
            ..
        } => Vec3::new(
            major_radius + minor_radius,
            *minor_radius,
            major_radius + minor_radius,
        ),
        Primitive::Rectangle2d { size } => Vec3::new(size[0] * 0.5, size[1] * 0.5, SKIN),
        Primitive::Circle2d { radius, .. } => Vec3::new(*radius, *radius, SKIN),
        Primitive::Polygon2d { points } => {
            let mut min = Vec3::splat(f32::INFINITY);
            let mut max = Vec3::splat(f32::NEG_INFINITY);
            for point in points {
                let p = Vec3::new(point[0], point[1], 0.0);
                min = min.min(p);
                max = max.max(p);
            }
            min.z = -SKIN;
            max.z = SKIN;
            return (min, max);
        }
    };
    (-half, half)
}

#[cfg(test)]
#[allow(
    clippy::field_reassign_with_default,
    reason = "fixtures start from defaults and vary only the authored values under test"
)]
mod tests {
    use super::*;
    use engine_world::{EntitySnapshot, LocalTransform};
    use glam::Quat;

    use engine_world::{Mechanical, MechanicalKind as Kind};

    fn link(
        world: &mut SceneWorld,
        parent: EntityId,
        kind: Kind,
        target: Option<EntityId>,
    ) -> EntityId {
        let mut entity = EntitySnapshot::default();
        entity.parent = Some(parent);
        entity.mechanical = Some(Mechanical {
            target,
            ..Mechanical::new(kind)
        });
        let id = entity.id;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(entity))])
            .unwrap();
        id
    }

    #[test]
    fn mechanical_rod_uses_attachment_offset_and_stops_on_target_removal() {
        let mut world = SceneWorld::new();
        let anchor = cube(&mut world, Vec3::Y * 8., true);
        let weight = cube(&mut world, Vec3::ZERO, false);
        let point = link(&mut world, anchor, Kind::Attachment, None);
        world
            .apply_commands(&[WorldCommand::SetLocalTransform {
                entity: point,
                value: LocalTransform {
                    translation: -Vec3::Y,
                    ..LocalTransform::IDENTITY
                },
            }])
            .unwrap();
        link(&mut world, weight, Kind::RodConstraint, Some(point));
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 30);
        assert!((world.local_transform(weight).unwrap().translation.y - 5.).abs() < 0.001);
        world
            .apply_commands(&[WorldCommand::Despawn(point)])
            .unwrap();
        tick(&mut physics, &mut world, 30);
        assert!(world.local_transform(weight).unwrap().translation.y < 4.);
    }

    #[test]
    fn mechanical_spring_settles_under_gravity() {
        let mut world = SceneWorld::new();
        let anchor = cube(&mut world, Vec3::Y * 8., true);
        let weight = cube(&mut world, Vec3::ZERO, false);
        link(&mut world, weight, Kind::SpringConstraint, Some(anchor));
        tick(&mut PhysicsWorld::default(), &mut world, 240);
        assert!(
            (world.local_transform(weight).unwrap().translation.y - (6. - 9.81 / 40.)).abs() < 0.01
        );
    }

    #[test]
    fn mechanical_motor_and_collision_exclusion_are_pair_specific() {
        let mut world = SceneWorld::new();
        let anchor = cube(&mut world, Vec3::ZERO, true);
        let rotor = cube(&mut world, Vec3::ZERO, false);
        let falling = cube(&mut world, Vec3::Y * 2., false);
        link(&mut world, rotor, Kind::NoCollisionConstraint, Some(anchor));
        link(&mut world, rotor, Kind::Motor, Some(anchor));
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 60);
        let pose = world.local_transform(rotor).unwrap();
        assert!(pose.translation.length() < 0.001);
        assert!(pose.rotation.angle_between(Quat::from_rotation_y(1.)) < 0.002);
        assert!(world.local_transform(falling).unwrap().translation.y > 0.99);
        assert!(
            !physics
                .contacts
                .contains_key(&(anchor.min(rotor), anchor.max(rotor)))
        );
    }

    #[test]
    fn mechanical_animation_controller_scales_local_motion() {
        let mut world = SceneWorld::new();
        let owner = cube(&mut world, Vec3::Y, true);
        let control = link(&mut world, owner, Kind::AnimationController, None);
        let animator = link(&mut world, control, Kind::Animator, None);
        let clip = link(&mut world, animator, Kind::Animation, None);
        let mut settings = world.mechanical(clip).unwrap();
        settings.vector = [1., 0., 0.];
        world
            .apply_commands(&[WorldCommand::SetMechanical {
                entity: clip,
                value: Some(settings),
            }])
            .unwrap();
        tick(&mut PhysicsWorld::default(), &mut world, 61);
        assert!((world.local_transform(owner).unwrap().translation.x - 1f32.sin()).abs() < 0.001);
    }

    fn cube(world: &mut SceneWorld, position: Vec3, anchored: bool) -> EntityId {
        let mut entity = EntitySnapshot::default();
        entity.primitive = Some(Primitive::Cube { size: 1.0 });
        entity.local_transform.translation = position;
        entity.part_attributes.anchored = anchored;
        let id = entity.id;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(entity))])
            .unwrap();
        id
    }

    fn tick(physics: &mut PhysicsWorld, world: &mut SceneWorld, count: usize) {
        for _ in 0..count {
            physics.step(world, 1.0 / 60.0).unwrap();
        }
    }

    #[test]
    fn terrain_volume_buoyancy_distinguishes_weight() {
        use engine_world::terrain::{Terrain, fluid::WaterEdit, volume::Operation};
        let height = |weight| {
            let mut world = SceneWorld::new();
            let mut t = Terrain::default();
            t.amplitude = 0.;
            let center = Vec3::new(0., 2., 0.);
            t.volume.stamp(center, 3., true, Operation::Add(6));
            t.volume.stamp(center, 2., true, Operation::Subtract);
            t.stamp_water(
                center,
                2.,
                WaterEdit {
                    amount: Some(1.),
                    ..Default::default()
                },
                |v| v.y < 0. && v.abs().max_element() < 2.,
            );
            let mass = t.water.volume();
            world
                .apply_commands(&[WorldCommand::SetEnvironment(
                    engine_world::SceneEnvironment {
                        terrain: Some(t),
                        ..Default::default()
                    },
                )])
                .unwrap();
            let id = cube(&mut world, Vec3::Y * 1.4, false);
            let mut value = world.part_attributes(id).unwrap();
            value.weight = weight;
            world
                .apply_commands(&[WorldCommand::SetPartAttributes { entity: id, value }])
                .unwrap();
            tick(&mut PhysicsWorld::default(), &mut world, 24);
            let water = &world.environment().terrain.as_ref().unwrap().water;
            assert!((water.volume() - mass).abs() < 0.001);
            world.local_transform(id).unwrap().translation.y
        };
        assert!(height(0.4) > height(2.) + 0.25);
    }

    #[test]
    fn terrain_density_controls_whether_the_same_cube_floats_or_sinks() {
        let height = |density| {
            let mut world = SceneWorld::new();
            let mut terrain = engine_world::terrain::Terrain::default();
            terrain.density = density;
            terrain.amplitude = 0.;
            for c in &mut terrain.cells {
                c.depth = 2.;
            }
            world
                .apply_commands(&[WorldCommand::SetEnvironment(
                    engine_world::SceneEnvironment {
                        terrain: Some(terrain),
                        ..Default::default()
                    },
                )])
                .unwrap();
            let id = cube(&mut world, Vec3::Y * 1.5, false);
            let mut value = world.part_attributes(id).unwrap();
            value.weight = 1.;
            world
                .apply_commands(&[WorldCommand::SetPartAttributes { entity: id, value }])
                .unwrap();
            tick(&mut PhysicsWorld::default(), &mut world, 90);
            world.local_transform(id).unwrap().translation.y
        };
        assert!(height(0.25) < 0.6);
        assert!(height(2.) > 1.5);
    }

    #[test]
    fn volume_supports_a_cube_above_the_ground_field() {
        let mut terrain = engine_world::terrain::Terrain::default();
        terrain.volume.stamp(
            Vec3::new(40., 4., 40.),
            2.,
            true,
            engine_world::terrain::volume::Operation::Add(1),
        );
        let mut world = SceneWorld::new();
        world
            .apply_commands(&[WorldCommand::SetEnvironment(
                engine_world::SceneEnvironment {
                    terrain: Some(terrain),
                    ..Default::default()
                },
            )])
            .unwrap();
        let id = cube(&mut world, Vec3::new(40., 8., 40.), false);
        tick(&mut PhysicsWorld::default(), &mut world, 90);
        let y = world.local_transform(id).unwrap().translation.y;
        assert!((y - 6.5).abs() < 0.01, "actual height {y}");
    }
    #[test]
    fn floating_body_disturbs_water_and_conserves_volume() {
        let mut world = SceneWorld::new();
        let mut terrain = engine_world::terrain::Terrain::default();
        terrain.amplitude = 0.;
        for c in &mut terrain.cells {
            c.depth = 2.;
        }
        world
            .apply_commands(&[WorldCommand::SetEnvironment(
                engine_world::SceneEnvironment {
                    terrain: Some(terrain),
                    ..Default::default()
                },
            )])
            .unwrap();
        let id = cube(&mut world, Vec3::Y * 3., false);
        let mut value = world.part_attributes(id).unwrap();
        value.weight = 0.45;
        world
            .apply_commands(&[WorldCommand::SetPartAttributes { entity: id, value }])
            .unwrap();
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 90);
        let t = world.environment().terrain.as_ref().unwrap();
        assert!(t.cells.iter().any(|c| (c.depth - 2.).abs() > 0.001));
        assert!((t.cells.iter().map(|c| f64::from(c.depth)).sum::<f64>() - 2048.).abs() < 0.01);
        let y = world.local_transform(id).unwrap().translation.y;
        assert!(y > 1. && y < 3., "body height {y}");
    }

    #[test]
    fn wind_moves_only_unanchored_primitives_with_drag() {
        let mut world = SceneWorld::new();
        let moving = cube(&mut world, Vec3::Y * 20.0, false);
        let untouched = cube(&mut world, Vec3::new(0.0, 20.0, 10.0), false);
        let anchored = cube(&mut world, Vec3::new(0.0, 20.0, 20.0), true);
        for entity in [moving, anchored] {
            let mut value = world.part_attributes(entity).unwrap();
            value.wind_drag = 1.0;
            world
                .apply_commands(&[WorldCommand::SetPartAttributes { entity, value }])
                .unwrap();
        }
        world
            .apply_commands(&[WorldCommand::SetEnvironment(
                engine_world::SceneEnvironment {
                    wind: Some(engine_world::SceneWind {
                        enabled: true,
                        strength: [20.0; 2],
                        direction: [90.0; 2],
                    }),
                    ..engine_world::SceneEnvironment::default()
                },
            )])
            .unwrap();
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 60);
        assert!(world.local_transform(moving).unwrap().translation.x > 0.5);
        assert!(
            world
                .local_transform(untouched)
                .unwrap()
                .translation
                .x
                .abs()
                < f32::EPSILON
        );
        assert!(world.local_transform(anchored).unwrap().translation.x.abs() < f32::EPSILON);
        assert!(physics.velocities[&moving].x < 20.0);
    }

    fn floor(world: &mut SceneWorld, rotation: f32, friction: f32) -> EntityId {
        let mut e = EntitySnapshot::default();
        e.primitive = Some(Primitive::RectangularPrism {
            size: [40.0, 1.0, 20.0],
        });
        e.local_transform.rotation = Quat::from_rotation_z(rotation);
        e.part_attributes.anchored = true;
        e.part_attributes.friction = friction;
        let id = e.id;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(e))])
            .unwrap();
        id
    }
    fn friction(world: &mut SceneWorld, id: EntityId, value: f32) {
        let mut attributes = world.part_attributes(id).unwrap();
        attributes.friction = value;
        world
            .apply_commands(&[WorldCommand::SetPartAttributes {
                entity: id,
                value: attributes,
            }])
            .unwrap();
    }
    #[test]
    fn friction_stops_sliding_and_zero_friction_preserves_speed() {
        for coefficient in [0.0, 1.0] {
            let mut world = SceneWorld::new();
            floor(&mut world, 0.0, coefficient);
            let id = cube(&mut world, Vec3::Y, false);
            friction(&mut world, id, coefficient);
            let mut physics = PhysicsWorld::default();
            physics.launch(&world, id, [3.0, 0.0, 0.0]).unwrap();
            tick(&mut physics, &mut world, 60);
            let speed = physics.velocities[&id].x;
            if coefficient == 0.0 {
                assert!((speed - 3.0).abs() < 0.001);
            } else {
                assert!(speed.abs() < 0.001);
            }
        }
    }
    #[test]
    fn slopes_slide_or_hold_using_the_surface_normal() {
        for coefficient in [0.0, 1.0] {
            let mut world = SceneWorld::new();
            let angle = 0.4_f32;
            let ramp = floor(&mut world, angle, coefficient);
            let id = cube(&mut world, Vec3::Y * 3.0, false);
            friction(&mut world, id, coefficient);
            let mut physics = PhysicsWorld::default();
            tick(&mut physics, &mut world, 100);
            let ground = physics.ground(id, 30.0).unwrap();
            assert_eq!(ground["entity"], serde_json::json!(ramp));
            assert!(
                (ground["angle"].as_f64().unwrap() - f64::from(angle.to_degrees())).abs() < 0.01
            );
            assert_eq!(ground["walkable"], true);
            assert_eq!(physics.ground(id, 10.0).unwrap()["walkable"], false);
            if coefficient == 0.0 {
                assert!(physics.velocities[&id].x < -1.0);
            } else {
                assert!(physics.velocities[&id].length() < 0.01);
            }
        }
    }
    #[test]
    fn casts_hit_rotated_surfaces_and_respect_ignore() {
        let mut world = SceneWorld::new();
        let angle = 0.4_f32;
        let id = floor(&mut world, angle, 0.5);
        let hit = PhysicsWorld::cast(
            &mut world,
            [2.0, 10.0, 0.0],
            [0.0, -2.0, 0.0],
            20.0,
            0.0,
            &[],
        )
        .unwrap()
        .unwrap();
        assert_eq!(hit.entity, id);
        let expected_y = 2.0 * angle.tan() + 0.5 / angle.cos();
        assert!((hit.point[1] - f64::from(expected_y)).abs() < 0.001);
        assert!((hit.normal[0] + f64::from(angle.sin())).abs() < 0.001);
        assert!(
            PhysicsWorld::cast(
                &mut world,
                [2.0, 10.0, 0.0],
                [0.0, -1.0, 0.0],
                20.0,
                0.0,
                &[id]
            )
            .unwrap()
            .is_none()
        );
        let sphere = PhysicsWorld::cast(
            &mut world,
            [2.0, 10.0, 0.0],
            [0.0, -1.0, 0.0],
            20.0,
            0.25,
            &[],
        )
        .unwrap()
        .unwrap();
        assert!((hit.distance - sphere.distance - 0.25 / f64::from(angle.cos())).abs() < 0.001);
    }
    #[test]
    fn contact_events_are_paired_and_despawn_produces_exit() {
        let mut world = SceneWorld::new();
        let floor = floor(&mut world, 0.0, 0.5);
        let id = cube(&mut world, Vec3::Y, false);
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 1);
        assert_eq!(physics.events.len(), 2);
        assert!(physics.events.iter().all(|e| e.name == "CollisionEnter"));
        assert!(
            physics
                .events
                .iter()
                .find(|e| e.entity == id)
                .unwrap()
                .normal
                .y
                > 0.99
        );
        tick(&mut physics, &mut world, 1);
        assert!(physics.events.iter().all(|e| e.name == "CollisionStay"));
        world
            .apply_commands(&[WorldCommand::Despawn(floor)])
            .unwrap();
        tick(&mut physics, &mut world, 1);
        assert!(
            physics
                .events
                .iter()
                .any(|e| e.entity == id && e.other == floor && e.name == "CollisionExit")
        );
        tick(&mut physics, &mut world, 1);
        assert!(physics.events.is_empty());
    }
    #[test]
    fn can_touch_controls_events_without_losing_ground_support() {
        let mut world = SceneWorld::new();
        floor(&mut world, 0.0, 0.5);
        let id = cube(&mut world, Vec3::Y, false);
        let mut attributes = world.part_attributes(id).unwrap();
        attributes.can_touch = false;
        world
            .apply_commands(&[WorldCommand::SetPartAttributes {
                entity: id,
                value: attributes,
            }])
            .unwrap();
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 2);
        assert!(physics.events.is_empty());
        assert_eq!(physics.ground(id, 45.0).unwrap()["walkable"], true);
    }

    #[test]
    fn gravity_and_anchoring() {
        let mut world = SceneWorld::new();
        let falling = cube(&mut world, Vec3::Y * 10.0, false);
        let fixed = cube(&mut world, Vec3::X * 4.0, true);
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 60);
        assert!((world.local_transform(falling).unwrap().translation.y - 5.075).abs() < 0.03);
        assert_eq!(
            world.local_transform(fixed).unwrap().translation,
            Vec3::X * 4.0
        );
        let mut attributes = world.part_attributes(falling).unwrap();
        attributes.anchored = true;
        world
            .apply_commands(&[WorldCommand::SetPartAttributes {
                entity: falling,
                value: attributes,
            }])
            .unwrap();
        let position = world.local_transform(falling).unwrap().translation;
        tick(&mut physics, &mut world, 30);
        assert_eq!(
            world.local_transform(falling).unwrap().translation,
            position
        );
        attributes.anchored = false;
        world
            .apply_commands(&[WorldCommand::SetPartAttributes {
                entity: falling,
                value: attributes,
            }])
            .unwrap();
        tick(&mut physics, &mut world, 1);
        assert!(world.local_transform(falling).unwrap().translation.y > position.y - 0.01);
    }

    #[test]
    fn boxes_settle_in_a_stack() {
        let mut world = SceneWorld::new();
        cube(&mut world, Vec3::ZERO, true);
        let bottom = cube(&mut world, Vec3::Y * 3.0, false);
        let top = cube(&mut world, Vec3::Y * 5.0, false);
        tick(&mut PhysicsWorld::default(), &mut world, 300);
        assert!((world.local_transform(bottom).unwrap().translation.y - 1.0).abs() < 0.01);
        assert!((world.local_transform(top).unwrap().translation.y - 2.0).abs() < 0.01);
    }

    #[test]
    fn collision_flags_on_either_body_allow_pass_through() {
        for disable_floor in [false, true] {
            let mut world = SceneWorld::new();
            let floor = cube(&mut world, Vec3::ZERO, true);
            let falling = cube(&mut world, Vec3::Y * 3.0, false);
            let id = if disable_floor { floor } else { falling };
            let mut attributes = world.part_attributes(id).unwrap();
            attributes.can_collide = false;
            world
                .apply_commands(&[WorldCommand::SetPartAttributes {
                    entity: id,
                    value: attributes,
                }])
                .unwrap();
            tick(&mut PhysicsWorld::default(), &mut world, 90);
            assert!(world.local_transform(falling).unwrap().translation.y < -5.0);
        }
    }

    #[test]
    fn fast_fall_hits_thin_plane_and_touch_flag_does_not_disable_solids() {
        let mut world = SceneWorld::new();
        let mut floor = EntitySnapshot::default();
        floor.primitive = Some(Primitive::Plane { size: [20.0, 20.0] });
        floor.part_attributes.anchored = true;
        floor.part_attributes.can_touch = false;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(floor))])
            .unwrap();
        let falling = cube(&mut world, Vec3::Y * 0.8, false);
        let mut physics = PhysicsWorld::default();
        physics.velocities.insert(falling, Vec3::Y * -100.0);
        tick(&mut physics, &mut world, 60);
        assert!((world.local_transform(falling).unwrap().translation.y - 0.525).abs() < 0.001);
    }

    #[test]
    fn world_gravity_respects_rotated_scaled_parent() {
        let mut world = SceneWorld::new();
        let mut parent = EntitySnapshot::default();
        parent.local_transform = LocalTransform {
            translation: Vec3::new(5.0, 10.0, 0.0),
            rotation: Quat::from_rotation_z(0.7),
            scale: Vec3::splat(2.0),
        };
        let parent_id = parent.id;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(parent))])
            .unwrap();
        let child = cube(&mut world, Vec3::ZERO, false);
        world
            .apply_commands(&[WorldCommand::SetParent {
                child,
                parent: Some(parent_id),
            }])
            .unwrap();
        tick(&mut PhysicsWorld::default(), &mut world, 60);
        let position = world.world_transform(child).unwrap().0.w_axis.truncate();
        assert!((position.x - 5.0).abs() < 0.001);
        assert!((position.y - 5.075).abs() < 0.03);
    }

    #[test]
    fn scaled_floor_and_2d_platform_use_authored_dimensions() {
        for is_2d in [false, true] {
            let mut world = SceneWorld::new();
            let mut floor = EntitySnapshot::default();
            floor.primitive = Some(if is_2d {
                Primitive::Rectangle2d { size: [10.0, 1.0] }
            } else {
                Primitive::RectangularPrism {
                    size: [10.0, 1.0, 10.0],
                }
            });
            floor.local_transform.scale = Vec3::splat(2.0);
            floor.part_attributes.anchored = true;
            world
                .apply_commands(&[WorldCommand::Spawn(Box::new(floor))])
                .unwrap();
            let falling = cube(&mut world, Vec3::Y * 4.0, false);
            tick(&mut PhysicsWorld::default(), &mut world, 120);
            assert!((world.local_transform(falling).unwrap().translation.y - 1.5).abs() < 0.001);
        }
    }

    #[test]
    fn fast_dynamic_bodies_collide_without_crossing() {
        let mut world = SceneWorld::new();
        let left = cube(&mut world, Vec3::X * -1.0, false);
        let right = cube(&mut world, Vec3::X, false);
        let mut physics = PhysicsWorld::default();
        physics.velocities.insert(left, Vec3::X * 100.0);
        physics.velocities.insert(right, Vec3::X * -100.0);
        tick(&mut physics, &mut world, 1);
        let a = world.local_transform(left).unwrap().translation;
        let b = world.local_transform(right).unwrap().translation;
        assert!((b.x - a.x - 1.0).abs() < 0.001);
        assert!(physics.velocities[&left].x.abs() < 0.001);
        assert!(physics.velocities[&right].x.abs() < 0.001);
    }

    #[test]
    fn moving_parent_does_not_double_apply_child_gravity() {
        let mut world = SceneWorld::new();
        let parent = cube(&mut world, Vec3::Y * 10.0, false);
        let child = cube(&mut world, Vec3::X * 3.0, false);
        world
            .apply_commands(&[WorldCommand::SetParent {
                child,
                parent: Some(parent),
            }])
            .unwrap();
        tick(&mut PhysicsWorld::default(), &mut world, 60);
        let parent_pos = world.world_transform(parent).unwrap().0.w_axis.truncate();
        let child_pos = world.world_transform(child).unwrap().0.w_axis.truncate();
        assert!((child_pos - parent_pos - Vec3::X * 3.0).length() < 0.001);
    }

    #[test]
    fn removed_bodies_and_non_physical_nodes_have_no_velocity() {
        let mut world = SceneWorld::new();
        let id = cube(&mut world, Vec3::ZERO, false);
        let empty = EntitySnapshot::default();
        let empty_id = empty.id;
        world
            .apply_commands(&[WorldCommand::Spawn(Box::new(empty))])
            .unwrap();
        let mut physics = PhysicsWorld::default();
        tick(&mut physics, &mut world, 1);
        world.apply_commands(&[WorldCommand::Despawn(id)]).unwrap();
        tick(&mut physics, &mut world, 1);
        assert!(physics.velocities.is_empty());
        assert_eq!(
            world.local_transform(empty_id).unwrap(),
            LocalTransform::IDENTITY
        );
    }
}
