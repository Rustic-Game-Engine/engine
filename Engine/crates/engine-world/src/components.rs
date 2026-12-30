use crate::{AssetId, EntityId};
use bevy_ecs::prelude::Component;
pub use engine_scripting::{EngineValue, ScriptId, ScriptReference};
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Stable authored identity stored alongside an ECS entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub struct StableEntity(pub EntityId);

/// Optional human-readable entity name.
#[derive(Component, Clone, Debug, Eq, PartialEq)]
pub struct Name(pub String);

/// Editor-only organizational node in a scene hierarchy.
#[derive(Component, Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Folder;

/// Local translation, rotation, and scale relative to an optional parent.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct LocalTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl LocalTransform {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::ONE,
    };

    /// Converts the transform to a column-major affine matrix.
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }

    /// Rejects values that cannot be serialized or rendered reliably.
    pub fn is_finite(self) -> bool {
        self.translation.is_finite()
            && self.rotation.is_finite()
            && self.rotation.length_squared() > f32::EPSILON
            && self.scale.is_finite()
            && self.scale.abs().min_element() > f32::EPSILON
    }
}

impl Default for LocalTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

/// Cached world-space transform derived from the hierarchy.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WorldTransform(pub Mat4);

impl Default for WorldTransform {
    fn default() -> Self {
        Self(Mat4::IDENTITY)
    }
}

/// Stable parent link. Children are a derived cache.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub struct Parent(pub EntityId);

/// Deterministically ordered derived child list.
#[derive(Component, Clone, Debug, Default, Eq, PartialEq)]
pub struct Children(pub Vec<EntityId>);

/// Common editable properties shared by placed scene objects.
#[allow(
    clippy::struct_excessive_bools,
    reason = "touch, collision, anchoring and face visibility are independent authored boolean properties"
)]
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PartAttributes {
    pub mesh_proxy: bool,
    pub weight: f32,
    pub buoyancy: f32,
    pub cog: [f32; 3],
    pub com: [f32; 3],
    pub color: [f32; 4],
    pub can_touch: bool,
    pub can_collide: bool,
    pub anchored: bool,
    /// Render both front and back faces of primitives and imported meshes.
    #[serde(default)]
    pub double_sided: bool,
    /// Coulomb friction coefficient, combined geometrically at contacts.
    #[serde(default = "default_friction")]
    pub friction: f32,
    #[serde(default)]
    pub reflection: f32,
    /// Scene visibility and receiver layers, independent of collision filtering.
    #[serde(default = "default_visibility_layers")]
    pub visibility_layers: u32,
    /// Aerodynamic drag coefficient. Zero opts the primitive out of wind physics.
    #[serde(default, skip_serializing_if = "zero_wind_drag")]
    pub wind_drag: f32,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes predicates a reference"
)]
fn zero_wind_drag(value: &f32) -> bool {
    value.abs().to_bits() == 0
}

fn default_friction() -> f32 {
    0.5
}

pub(crate) const fn default_visibility_layers() -> u32 {
    u32::MAX
}

impl PartAttributes {
    pub fn valid_body(&self) -> bool {
        (0.001..=1e7).contains(&self.weight)
            && (0.0..=100.).contains(&self.buoyancy)
            && self.cog.iter().chain(&self.com).all(|v| v.abs() <= 1000.)
    }
}
impl Default for PartAttributes {
    fn default() -> Self {
        Self {
            color: [0.55, 0.62, 0.72, 1.0],
            can_touch: true,
            can_collide: true,
            anchored: false,
            double_sided: false,
            friction: default_friction(),
            reflection: 0.0,
            visibility_layers: u32::MAX,
            wind_drag: 0.0,
            mesh_proxy: false,
            weight: 1.,
            buoyancy: 1.,
            cog: [0.; 3],
            com: [0.; 3],
        }
    }
}

/// Appearance of a Highlight entity applied to its immediate mesh or primitive parent.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Highlight {
    pub outline_enabled: bool,
    pub outline_color: [f32; 3],
    pub outline_transparency: f32,
    pub outline_thickness: f32,
    pub fill_enabled: bool,
    pub fill_color: [f32; 3],
    pub fill_transparency: f32,
    /// Draw the outline and fill over scene geometry.
    #[serde(default)]
    pub always_on_top: bool,
}

impl Default for Highlight {
    fn default() -> Self {
        Self {
            outline_enabled: true,
            outline_color: [1.0, 1.0, 1.0],
            outline_transparency: 0.0,
            outline_thickness: 3.0,
            fill_enabled: true,
            fill_color: [1.0, 0.75, 0.15],
            fill_transparency: 0.5,
            always_on_top: false,
        }
    }
}

impl Highlight {
    pub const MAX_OUTLINE_THICKNESS: f32 = 32.0;

    pub fn is_valid(self) -> bool {
        self.outline_color
            .into_iter()
            .chain(self.fill_color)
            .chain([self.outline_transparency, self.fill_transparency])
            .all(|value| (0.0..=1.0).contains(&value))
            && (0.0..=Self::MAX_OUTLINE_THICKNESS).contains(&self.outline_thickness)
    }
}

/// Static mesh asset attached to an entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mesh {
    pub asset: AssetId,
}

/// Material asset attached to a mesh entity.
#[derive(Component, Clone, Copy, Debug, Eq, PartialEq)]
pub struct Material {
    pub asset: AssetId,
}

/// Versioned gameplay behavior attachment. Multiple entries are ordered and persisted.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptComponents(pub Vec<ScriptComponent>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScriptComponent {
    pub format_version: u32,
    pub script_id: ScriptId,
    pub enabled: bool,
    pub properties: BTreeMap<String, EngineValue>,
}

impl ScriptComponent {
    pub fn new(script_id: ScriptId) -> Self {
        Self {
            format_version: 1,
            script_id,
            enabled: true,
            properties: BTreeMap::new(),
        }
    }

    /// Validates the persisted component bounds and schema version.
    ///
    /// # Errors
    /// Returns an error for an incompatible version or invalid property bounds.
    pub fn validate(&self) -> Result<(), String> {
        if self.format_version != 1 {
            return Err(format!(
                "unsupported script component version {}",
                self.format_version
            ));
        }
        if self.properties.len() > 256 {
            return Err("script component exceeds 256 public properties".into());
        }
        if self
            .properties
            .keys()
            .any(|name| name.is_empty() || name.len() > 128)
        {
            return Err("script property names must contain 1..=128 bytes".into());
        }
        Ok(())
    }
}

/// Backend-independent camera projection.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum CameraProjection {
    Perspective {
        vertical_fov_radians: f32,
        near: f32,
        far: f32,
    },
    Orthographic {
        vertical_size: f32,
        near: f32,
        far: f32,
    },
}

impl Default for CameraProjection {
    fn default() -> Self {
        Self::Perspective {
            vertical_fov_radians: 60.0_f32.to_radians(),
            near: 0.1,
            far: 1_000.0,
        }
    }
}

/// Camera component extracted for rendering.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Camera {
    pub projection: CameraProjection,
    /// Optical magnification. Values above 1 narrow the view; values below 1 widen it.
    pub zoom: f32,
    pub active: bool,
    pub order: i32,
    #[serde(default = "default_visibility_layers")]
    pub visibility_layers: u32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            projection: CameraProjection::default(),
            zoom: 1.0,
            active: true,
            order: 0,
            visibility_layers: u32::MAX,
        }
    }
}

/// Supported baseline light shapes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightKind {
    Directional,
    Point,
    Spot,
}

/// Backend-independent light component.
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Light {
    pub kind: LightKind,
    pub color: Vec3,
    pub intensity: f32,
    pub range: f32,
    pub spot_outer_angle_radians: f32,
    pub casts_shadows: bool,
}

impl Default for Light {
    fn default() -> Self {
        Self {
            kind: LightKind::Directional,
            color: Vec3::ONE,
            intensity: 1.0,
            range: 10.0,
            spot_outer_angle_radians: 45.0_f32.to_radians(),
            casts_shadows: true,
        }
    }
}

impl Camera {
    pub fn is_valid(self) -> bool {
        let (size, near, far, perspective) = match self.projection {
            CameraProjection::Perspective {
                vertical_fov_radians,
                near,
                far,
            } => (vertical_fov_radians, near, far, true),
            CameraProjection::Orthographic {
                vertical_size,
                near,
                far,
            } => (vertical_size, near, far, false),
        };
        size.is_finite()
            && size > 0.0
            && (!perspective || size < std::f32::consts::PI)
            && self.zoom.is_finite()
            && self.zoom > 0.0
            && near.is_finite()
            && far.is_finite()
            && near > 0.0
            && far > near
    }
}
impl Light {
    pub fn is_valid(self) -> bool {
        self.color.is_finite()
            && self.color.min_element() >= 0.0
            && self.intensity.is_finite()
            && self.intensity >= 0.0
            && self.range.is_finite()
            && self.range > 0.0
            && self.spot_outer_angle_radians.is_finite()
            && self.spot_outer_angle_radians > 0.0
            && self.spot_outer_angle_radians < std::f32::consts::PI
    }
}

#[cfg(test)]
mod highlight_tests {
    use super::Highlight;

    #[test]
    fn legacy_highlights_use_scene_depth() {
        let legacy = "(
            outline_enabled:true,outline_color:(1.0,1.0,1.0),
            outline_transparency:0.0,outline_thickness:3.0,
            fill_enabled:true,fill_color:(1.0,0.75,0.15),fill_transparency:0.5,
        )";
        assert_eq!(
            ron::from_str::<Highlight>(legacy).unwrap(),
            Highlight::default()
        );
    }
}

#[cfg(test)]
mod physics_attribute_tests {
    use super::*;
    #[test]
    fn legacy_attributes_default_to_friction_and_new_values_round_trip() {
        let legacy = ron::ser::to_string(&PartAttributes::default())
            .unwrap()
            .replace(",friction:0.5", "");
        assert!(!legacy.contains("friction"));
        let mut attributes: PartAttributes = ron::from_str(&legacy).unwrap();
        assert!((attributes.friction - 0.5).abs() < f32::EPSILON);
        attributes.friction = 0.8;
        let encoded = ron::ser::to_string(&attributes).unwrap();
        assert_eq!(
            ron::from_str::<PartAttributes>(&encoded).unwrap(),
            attributes
        );
    }
    #[test]
    fn legacy_attributes_are_single_sided_and_double_sided_round_trips() {
        let legacy = "(color:(0.55,0.62,0.72,1.0),can_touch:true,can_collide:true,anchored:false)";
        let mut attributes: PartAttributes = ron::from_str(legacy).unwrap();
        assert!(!attributes.double_sided);
        attributes.double_sided = true;
        let encoded = ron::ser::to_string(&attributes).unwrap();
        assert!(
            ron::from_str::<PartAttributes>(&encoded)
                .unwrap()
                .double_sided
        );
    }

    #[test]
    fn invalid_friction_is_rejected_before_world_mutation() {
        let mut world = crate::SceneWorld::new();
        let entity = crate::EntitySnapshot::default();
        let id = entity.id;
        world
            .apply_commands(&[crate::WorldCommand::Spawn(Box::new(entity))])
            .unwrap();
        for value in [f32::NAN, f32::INFINITY, -1.0, 10.1] {
            let mut attributes = world.part_attributes(id).unwrap();
            attributes.friction = value;
            assert!(
                world
                    .apply_commands(&[crate::WorldCommand::SetPartAttributes {
                        entity: id,
                        value: attributes
                    }])
                    .is_err()
            );
            assert!((world.part_attributes(id).unwrap().friction - 0.5).abs() < f32::EPSILON);
        }
    }
}
