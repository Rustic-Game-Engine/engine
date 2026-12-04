#![allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "Serde passes settings by reference to skip_serializing_if predicates"
)]

use serde::{Deserialize, Serialize};

/// Scene-owned sky and atmosphere. Image paths are relative to the project root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "The scene and scripting formats expose independently editable settings"
)]
pub struct SceneEnvironment {
    pub enabled: bool,
    /// A 2:1 equirectangular HDR, PNG, JPEG or TGA panorama. An empty path uses the selected solid or daylight sky.
    pub sky_image: String,
    pub sky_color: [f32; 3],
    pub rotation_degrees: f32,
    /// Exposure in stops, applied to the sky image.
    pub exposure: f32,
    pub ambient_color: [f32; 3],
    pub ambient_intensity: f32,
    pub sun_color: [f32; 3],
    pub sun_intensity: f32,
    /// Direction from the surface towards the sun.
    pub sun_direction: [f32; 3],
    pub haze_color: [f32; 3],
    pub haze_density: f32,
    pub haze_start: f32,
    // Omit the new settings at their defaults to preserve existing scene checksums.
    #[serde(skip_serializing_if = "is_false")]
    pub sky_hidden: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub sky_procedural: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub clouds_enabled: bool,
    #[serde(skip_serializing_if = "is_default_coverage")]
    pub cloud_coverage: f32,
    #[serde(skip_serializing_if = "is_default_density")]
    pub cloud_density: f32,
    #[serde(skip_serializing_if = "is_default_altitude")]
    pub cloud_altitude: f32,
    #[serde(skip_serializing_if = "is_default_thickness")]
    pub cloud_thickness: f32,
    #[serde(skip_serializing_if = "is_default_scale")]
    pub cloud_scale: f32,
}

const CLOUD_COVERAGE: f32 = 0.55;
const CLOUD_DENSITY: f32 = 1.0;
const CLOUD_ALTITUDE: f32 = 180.0;
const CLOUD_THICKNESS: f32 = 90.0;
const CLOUD_SCALE: f32 = 240.0;

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_default_coverage(value: &f32) -> bool {
    value.to_bits() == CLOUD_COVERAGE.to_bits()
}

fn is_default_density(value: &f32) -> bool {
    value.to_bits() == CLOUD_DENSITY.to_bits()
}

fn is_default_altitude(value: &f32) -> bool {
    value.to_bits() == CLOUD_ALTITUDE.to_bits()
}

fn is_default_thickness(value: &f32) -> bool {
    value.to_bits() == CLOUD_THICKNESS.to_bits()
}

fn is_default_scale(value: &f32) -> bool {
    value.to_bits() == CLOUD_SCALE.to_bits()
}

impl Default for SceneEnvironment {
    fn default() -> Self {
        Self {
            enabled: false,
            sky_image: String::new(),
            sky_color: [0.045, 0.06, 0.085],
            rotation_degrees: 0.0,
            exposure: 0.0,
            ambient_color: [1.0; 3],
            ambient_intensity: 0.12,
            sun_color: [1.0, 0.95, 0.85],
            sun_intensity: 0.0,
            sun_direction: [0.3, 0.8, 0.4],
            haze_color: [0.6, 0.7, 0.8],
            haze_density: 0.0,
            haze_start: 0.0,
            sky_hidden: false,
            sky_procedural: false,
            clouds_enabled: false,
            cloud_coverage: CLOUD_COVERAGE,
            cloud_density: CLOUD_DENSITY,
            cloud_altitude: CLOUD_ALTITUDE,
            cloud_thickness: CLOUD_THICKNESS,
            cloud_scale: CLOUD_SCALE,
        }
    }
}

impl SceneEnvironment {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// The editor and runtime APIs expose every setting, even when the scene file omits defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings cannot be serialized to a JSON value.
    pub fn settings_json(&self) -> serde_json::Result<serde_json::Value> {
        let mut settings = serde_json::to_value(self)?;
        settings["sky_hidden"] = self.sky_hidden.into();
        settings["sky_procedural"] = self.sky_procedural.into();
        settings["clouds_enabled"] = self.clouds_enabled.into();
        settings["cloud_coverage"] = self.cloud_coverage.into();
        settings["cloud_density"] = self.cloud_density.into();
        settings["cloud_altitude"] = self.cloud_altitude.into();
        settings["cloud_thickness"] = self.cloud_thickness.into();
        settings["cloud_scale"] = self.cloud_scale.into();
        Ok(settings)
    }

    /// Reject non-finite settings, negative energy/distances and unsafe image paths.
    pub fn is_valid(&self) -> bool {
        let colors = [
            self.sky_color,
            self.ambient_color,
            self.sun_color,
            self.haze_color,
        ];
        let path = &self.sky_image;
        colors
            .into_iter()
            .flatten()
            .all(|v| v.is_finite() && v >= 0.0)
            && [
                self.ambient_intensity,
                self.sun_intensity,
                self.haze_density,
                self.haze_start,
            ]
            .into_iter()
            .all(|v| v.is_finite() && v >= 0.0)
            && self.rotation_degrees.is_finite()
            && self.exposure.is_finite()
            && (-20.0..=20.0).contains(&self.exposure)
            && (0.0..=1.0).contains(&self.cloud_coverage)
            && (0.0..=4.0).contains(&self.cloud_density)
            && (-100_000.0..=100_000.0).contains(&self.cloud_altitude)
            && (1.0..=20_000.0).contains(&self.cloud_thickness)
            && (1.0..=20_000.0).contains(&self.cloud_scale)
            && self.sun_direction.into_iter().all(f32::is_finite)
            && glam::Vec3::from_array(self.sun_direction)
                .length_squared()
                .is_finite()
            && glam::Vec3::from_array(self.sun_direction).length_squared() > 0.000_001
            && !path.contains(['\\', ':', '\0'])
            && !path.starts_with('/')
            && (path.is_empty()
                || path
                    .split('/')
                    .all(|s| !s.is_empty() && s != "." && s != ".."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SceneDocument, SceneEdit, SceneWorld, UndoStack, WorldCommand, load_scene};

    #[test]
    fn environment_survives_save_load_world_capture_and_undo() {
        let mut world = SceneWorld::new();
        let env = SceneEnvironment {
            enabled: true,
            sky_image: "assets/sky.hdr".into(),
            sun_intensity: 2.0,
            haze_density: 0.03,
            haze_start: 4.0,
            clouds_enabled: true,
            cloud_altitude: 350.0,
            cloud_coverage: 0.75,
            ..Default::default()
        };
        let mut undo = UndoStack::new();
        undo.execute(
            &mut world,
            SceneEdit::Environment {
                before: SceneEnvironment::default(),
                after: env.clone(),
            },
        )
        .unwrap();
        let document = SceneDocument::from_world(crate::SceneId::new(), "Sky", &world).unwrap();
        let loaded = load_scene(&document.to_bytes().unwrap()).unwrap();
        assert!(!loaded.read_only);
        assert_eq!(loaded.document.environment, env);
        assert_eq!(loaded.document.create_world().unwrap().environment(), &env);
        undo.undo(&mut world).unwrap();
        assert_eq!(world.environment(), &SceneEnvironment::default());
        undo.redo(&mut world).unwrap();
        assert_eq!(world.environment(), &env);
    }

    #[test]
    fn legacy_scenes_keep_their_checksum_and_default_environment() {
        let document = SceneDocument::new("Legacy");
        let bytes = document.to_bytes().unwrap();
        assert!(
            !String::from_utf8(bytes.clone())
                .unwrap()
                .contains("environment:")
        );
        let loaded = load_scene(&bytes).unwrap();
        assert!(!loaded.read_only);
        assert_eq!(loaded.document.environment, SceneEnvironment::default());
        assert_eq!(loaded.document.to_bytes().unwrap(), bytes);
    }

    #[test]
    fn legacy_custom_environment_omits_new_defaults_from_its_checksum() {
        let mut document = SceneDocument::new("Custom sky");
        document.environment.enabled = true;
        document.environment.sky_image = "assets/sky.hdr".into();
        let bytes = document.to_bytes().unwrap();
        let serialized = std::str::from_utf8(&bytes).unwrap();
        assert!(serialized.contains("sky_image:"));
        for field in ["sky_hidden", "sky_procedural", "clouds_enabled", "cloud_"] {
            assert!(!serialized.contains(field), "{field}");
        }
        let loaded = load_scene(&bytes).unwrap();
        assert!(!loaded.read_only);
        assert_eq!(loaded.document.to_bytes().unwrap(), bytes);
        assert_eq!(
            loaded.document.environment.settings_json().unwrap()["clouds_enabled"],
            false
        );
    }

    #[test]
    fn invalid_environment_cannot_partially_commit_a_transaction() {
        let mut world = SceneWorld::new();
        for env in [
            SceneEnvironment {
                haze_density: f32::NAN,
                ..Default::default()
            },
            SceneEnvironment {
                sky_image: "../sky.hdr".into(),
                ..Default::default()
            },
            SceneEnvironment {
                sky_image: "C:/sky.hdr".into(),
                ..Default::default()
            },
            SceneEnvironment {
                sun_direction: [0.0; 3],
                ..Default::default()
            },
        ] {
            let spawn = crate::EntitySnapshot::default();
            let id = spawn.id;
            assert!(
                world
                    .apply_commands(&[
                        WorldCommand::Spawn(Box::new(spawn)),
                        WorldCommand::SetEnvironment(env)
                    ])
                    .is_err()
            );
            assert!(!world.contains(id));
            assert_eq!(world.environment(), &SceneEnvironment::default());
        }
    }
}
