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
    #[serde(skip_serializing_if = "zero_energy")]
    pub hdri_intensity: f32,
    #[serde(skip_serializing_if = "zero_energy")]
    pub scattering: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terrain: Option<crate::terrain::Terrain>,
    /// A 2:1 equirectangular HDR, PNG, JPEG or TGA panorama; empty uses `sky_color`.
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
    /// Retains the Clouds entry in the editor while the cloud layer is disabled.
    #[serde(skip_serializing_if = "is_false")]
    pub clouds_added: bool,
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
    #[serde(skip_serializing_if = "SceneTimeSettings::is_default")]
    pub time: SceneTimeSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wind: Option<SceneWind>,
}

const CLOUD_COVERAGE: f32 = 0.55;
const CLOUD_DENSITY: f32 = 1.0;
const CLOUD_ALTITUDE: f32 = 180.0;
const CLOUD_THICKNESS: f32 = 90.0;
const CLOUD_SCALE: f32 = 240.0;

fn zero_energy(value: &f32) -> bool {
    *value == 0.
}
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

/// Horizontal wind in world units per second. Bearings describe the direction of travel.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SceneWind {
    pub enabled: bool,
    pub strength: [f32; 2],
    pub direction: [f32; 2],
}

const WIND_PERIOD: f64 = 24.0;

impl Default for SceneWind {
    fn default() -> Self {
        Self {
            enabled: true,
            strength: [6.0; 2],
            direction: [0.0; 2],
        }
    }
}

impl SceneWind {
    fn is_valid(self) -> bool {
        self.strength
            .into_iter()
            .all(|v| (0.0..=100.0).contains(&v))
            && self.strength[0] <= self.strength[1]
            && self
                .direction
                .into_iter()
                .all(|v| (0.0..=360.0).contains(&v))
    }

    /// Sample wind in world space. Zero degrees travels toward -Z, and 90 degrees toward +X.
    pub fn velocity_at(self, seconds: f64) -> glam::Vec3 {
        let horizontal = self.horizontal_velocity(seconds);
        glam::DVec3::new(horizontal.x, 0.0, horizontal.y).as_vec3()
    }

    fn horizontal_velocity(self, seconds: f64) -> glam::DVec2 {
        if !self.enabled || !seconds.is_finite() {
            return glam::DVec2::ZERO;
        }
        let phase = seconds.rem_euclid(WIND_PERIOD) * std::f64::consts::TAU / WIND_PERIOD;
        let [start, end] = self.strength.map(f64::from);
        let gust = 0.5 + 0.35 * phase.sin() + 0.15 * (3.0 * phase + 1.1).sin();
        let speed = start + (end - start) * gust;
        let [start, end] = self.direction.map(f64::from);
        let span = if end < start {
            end + 360.0 - start
        } else {
            end - start
        };
        let sway = 0.5 + 0.5 * (2.0 * phase + 0.7).sin();
        let (sin, cos) = (start + span * sway).to_radians().sin_cos();
        glam::DVec2::new(sin, -cos) * speed
    }

    /// Horizontal displacement of a parcel of air over elapsed simulation time.
    pub fn displacement_at(self, seconds: f64) -> glam::DVec2 {
        if !self.enabled || !seconds.is_finite() || seconds <= 0.0 {
            return glam::DVec2::ZERO;
        }
        let integrate = |duration| {
            let stride = duration / 32.0;
            (0..32)
                .map(|step| self.horizontal_velocity((f64::from(step) + 0.5) * stride))
                .sum::<glam::DVec2>()
                * stride
        };
        let cycles = (seconds / WIND_PERIOD).floor();
        integrate(WIND_PERIOD) * cycles + integrate(seconds.rem_euclid(WIND_PERIOD))
    }
}

/// A looping 24-hour sky clock. Panorama paths are relative to the project root.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SceneTimeSettings {
    pub enabled: bool,
    pub start_hour: f32,
    pub cycle_seconds: f32,
    pub sky_turns_per_day: i16,
    pub night_image: String,
    pub sunrise_image: String,
    pub sunset_image: String,
}

impl Default for SceneTimeSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            start_hour: 12.0,
            cycle_seconds: 120.0,
            sky_turns_per_day: 1,
            night_image: String::new(),
            sunrise_image: String::new(),
            sunset_image: String::new(),
        }
    }
}

impl SceneTimeSettings {
    fn is_default(&self) -> bool {
        self == &Self::default()
    }

    fn is_valid(&self) -> bool {
        (0.0..=24.0).contains(&self.start_hour)
            && (1.0..=86_400.0).contains(&self.cycle_seconds)
            && (-8..=8).contains(&self.sky_turns_per_day)
            && [&self.night_image, &self.sunrise_image, &self.sunset_image]
                .into_iter()
                .all(|path| valid_sky_path(path))
    }

    /// Time of day in [0, 24), including when a cycle wraps past midnight.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the normalized hour is within f32 range"
    )]
    pub fn hour_at(&self, elapsed_seconds: f64) -> f32 {
        let duration = f64::from(self.cycle_seconds);
        let elapsed_hours = elapsed_seconds.rem_euclid(duration) / duration * 24.0;
        (f64::from(self.start_hour) + elapsed_hours).rem_euclid(24.0) as f32 % 24.0
    }
}

fn valid_sky_path(path: &str) -> bool {
    !path.contains(['\\', ':', '\0'])
        && !path.starts_with('/')
        && (path.is_empty()
            || path
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != ".."))
}

impl Default for SceneEnvironment {
    fn default() -> Self {
        Self {
            enabled: false,
            hdri_intensity: 0.,
            scattering: 0.,
            terrain: None,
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
            clouds_added: false,
            cloud_coverage: CLOUD_COVERAGE,
            cloud_density: CLOUD_DENSITY,
            cloud_altitude: CLOUD_ALTITUDE,
            cloud_thickness: CLOUD_THICKNESS,
            cloud_scale: CLOUD_SCALE,
            time: SceneTimeSettings::default(),
            wind: None,
        }
    }
}

impl SceneEnvironment {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    /// Whether the scene has a Clouds entry, including cloud settings saved by older editors.
    pub fn has_clouds(&self) -> bool {
        self.clouds_added
            || self.clouds_enabled
            || !is_default_coverage(&self.cloud_coverage)
            || !is_default_density(&self.cloud_density)
            || !is_default_altitude(&self.cloud_altitude)
            || !is_default_thickness(&self.cloud_thickness)
            || !is_default_scale(&self.cloud_scale)
    }

    /// The editor and runtime APIs expose every setting, even when the scene file omits defaults.
    ///
    /// # Errors
    ///
    /// Returns an error if the settings cannot be serialized to a JSON value.
    pub fn settings_json(&self) -> serde_json::Result<serde_json::Value> {
        let mut settings = serde_json::to_value(self)?;
        if let Some(settings) = settings.as_object_mut() {
            settings.remove("clouds_added");
            settings.remove("terrain");
        }
        settings["hdri_intensity"] = self.hdri_intensity.into();
        settings["scattering"] = self.scattering.into();
        settings["sky_hidden"] = self.sky_hidden.into();
        settings["sky_procedural"] = self.sky_procedural.into();
        settings["clouds_enabled"] = self.clouds_enabled.into();
        settings["cloud_coverage"] = self.cloud_coverage.into();
        settings["cloud_density"] = self.cloud_density.into();
        settings["cloud_altitude"] = self.cloud_altitude.into();
        settings["cloud_thickness"] = self.cloud_thickness.into();
        settings["cloud_scale"] = self.cloud_scale.into();
        settings["time"] = serde_json::to_value(&self.time)?;
        settings["wind"] = serde_json::to_value(self.wind)?;
        Ok(settings)
    }

    /// Returns the edited cell alongside ordinary settings when requested.
    /// # Errors
    /// Returns an error for an invalid coordinate or serialization failure.
    pub fn settings_after_edit(
        &self,
        patch: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let mut settings = self.settings_json().map_err(|e| e.to_string())?;
        if let (Some(value), Some(t)) = (patch.get("terrain_edit"), &self.terrain) {
            settings["terrain_sample"] = t.sample_region(value)?;
        }
        Ok(settings)
    }

    /// Validate a partial update without changing the live or authored scene.
    ///
    /// # Errors
    ///
    /// Returns an error for unknown settings or invalid values.
    pub fn patched_settings(&self, settings: &serde_json::Value) -> Result<Self, String> {
        let fields = settings
            .as_object()
            .ok_or("environment settings must be an object")?;
        let mut value = self.settings_json().map_err(|e| e.to_string())?;
        for (name, setting) in fields {
            if name == "terrain_edit" {
                continue;
            }
            if name == "wind" && setting.is_null() {
                value["wind"] = serde_json::Value::Null;
            } else if matches!(name.as_str(), "time" | "wind") {
                let patch = setting
                    .as_object()
                    .ok_or_else(|| format!("{name} settings must be an object"))?;
                if name == "wind" && value[name].is_null() {
                    value[name] = serde_json::to_value(SceneWind::default())
                        .map_err(|error| error.to_string())?;
                }
                for (field, setting) in patch {
                    let slot = value[name]
                        .get_mut(field)
                        .ok_or_else(|| format!("unknown {name} setting `{field}`"))?;
                    *slot = setting.clone();
                }
            } else {
                let slot = value
                    .get_mut(name)
                    .ok_or_else(|| format!("unknown environment setting `{name}`"))?;
                *slot = setting.clone();
            }
        }
        let mut environment: Self = serde_json::from_value(value)
            .map_err(|e| format!("invalid environment settings: {e}"))?;
        environment.terrain.clone_from(&self.terrain);
        if let Some(edit) = fields.get("terrain_edit") {
            environment
                .terrain
                .get_or_insert_default()
                .edit_region(edit)?;
        }
        environment.clouds_added =
            self.clouds_added || (self.has_clouds() && !environment.has_clouds());
        if !environment.is_valid() {
            return Err("invalid environment settings".into());
        }
        Ok(environment)
    }

    /// Reject non-finite settings, negative energy/distances and unsafe image paths.
    pub fn is_valid(&self) -> bool {
        let colors = [
            self.sky_color,
            self.ambient_color,
            self.sun_color,
            self.haze_color,
        ];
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
            && (0.0..=20.).contains(&self.hdri_intensity)
            && (0.0..=1.).contains(&self.scattering)
            && self
                .terrain
                .as_ref()
                .is_none_or(crate::terrain::Terrain::valid)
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
            && valid_sky_path(&self.sky_image)
            && self.time.is_valid()
            && self.wind.is_none_or(SceneWind::is_valid)
    }

    /// Sky images currently used by the scene, in night, sunrise, day, sunset order.
    pub fn sky_images(&self) -> [&str; 4] {
        if self.time.enabled {
            [
                &self.time.night_image,
                &self.time.sunrise_image,
                &self.sky_image,
                &self.time.sunset_image,
            ]
        } else {
            ["", "", &self.sky_image, ""]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SceneDocument, SceneEdit, SceneWorld, UndoStack, WorldCommand, load_scene};

    #[test]
    fn wind_ranges_wrap_north_and_partial_patches_preserve_endpoints() {
        let env = SceneEnvironment::default()
            .patched_settings(
                &serde_json::json!({"wind": {"strength": [4, 12], "direction": [350, 10]}}),
            )
            .unwrap();
        let wind = env.wind.unwrap();
        for second in 0..120 {
            let velocity = wind.velocity_at(f64::from(second) / 2.0);
            assert!((3.99..=12.01).contains(&velocity.length()));
            assert!(velocity.z < 0.0);
            assert!(velocity.x.abs() <= velocity.length() * 0.174);
        }
        let fixed = env
            .patched_settings(&serde_json::json!({"wind": {"direction": [90, 90]}}))
            .unwrap()
            .wind
            .unwrap();
        assert_eq!(
            fixed.strength.map(f32::to_bits),
            [4.0_f32, 12.0].map(f32::to_bits)
        );
        assert!(fixed.displacement_at(24.0).x > 180.0);
        assert!(
            env.patched_settings(&serde_json::json!({"wind": {"strength": [20, 10]}}))
                .is_err()
        );
    }

    #[test]
    fn optional_cloud_entry_survives_saving_and_api_updates() {
        assert!(!SceneEnvironment::default().has_clouds());
        let legacy = SceneEnvironment {
            clouds_enabled: true,
            ..SceneEnvironment::default()
        };
        assert!(legacy.has_clouds());
        let disabled = legacy
            .patched_settings(&serde_json::json!({"clouds_enabled": false}))
            .unwrap();
        assert!(!disabled.clouds_enabled);
        assert!(disabled.has_clouds());

        let stored = ron::to_string(&disabled).unwrap();
        let loaded: SceneEnvironment = ron::from_str(&stored).unwrap();
        assert_eq!(loaded, disabled);
        assert!(
            loaded
                .settings_json()
                .unwrap()
                .get("clouds_added")
                .is_none()
        );
        assert!(
            loaded
                .patched_settings(&serde_json::json!({"ambient_intensity": 0.5}))
                .unwrap()
                .has_clouds()
        );
    }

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
            time: SceneTimeSettings {
                enabled: true,
                start_hour: 22.0,
                night_image: "assets/night.hdr".into(),
                sunrise_image: "assets/sunrise.hdr".into(),
                sunset_image: "assets/sunset.hdr".into(),
                ..Default::default()
            },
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
    fn scene_clock_starts_at_the_authored_hour_and_wraps() {
        let time = SceneTimeSettings {
            start_hour: 18.0,
            cycle_seconds: 24.0,
            ..Default::default()
        };
        assert!((time.hour_at(0.0) - 18.0).abs() < f32::EPSILON);
        assert!(time.hour_at(6.0).abs() < f32::EPSILON);
        assert!((time.hour_at(9.0) - 3.0).abs() < f32::EPSILON);
        assert!((time.hour_at(24.0) - 18.0).abs() < f32::EPSILON);
    }

    #[test]
    fn legacy_custom_environment_omits_new_defaults_from_its_checksum() {
        let mut document = SceneDocument::new("Custom sky");
        document.environment.enabled = true;
        document.environment.sky_image = "assets/sky.hdr".into();
        let bytes = document.to_bytes().unwrap();
        let serialized = std::str::from_utf8(&bytes).unwrap();
        assert!(serialized.contains("sky_image:"));
        for field in [
            "sky_hidden",
            "sky_procedural",
            "clouds_enabled",
            "cloud_",
            "time:",
        ] {
            assert!(!serialized.contains(field), "{field}");
        }
        let loaded = load_scene(&bytes).unwrap();
        assert!(!loaded.read_only);
        assert_eq!(loaded.document.to_bytes().unwrap(), bytes);
        assert!(!loaded.document.environment.time.enabled);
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
            SceneEnvironment {
                time: SceneTimeSettings {
                    cycle_seconds: 0.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            SceneEnvironment {
                time: SceneTimeSettings {
                    sunrise_image: "../sky.hdr".into(),
                    ..Default::default()
                },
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

#[cfg(test)]
mod terrain_api_tests {
    use super::SceneEnvironment;
    use serde_json::json;
    #[test]
    fn terrain_volume_water_script_roundtrip() {
        let patch =
            json!({"terrain_edit":{"x":1,"y":2,"z":1,"depth":0.5,"source":0.25,"budget":2}});
        let scene = SceneEnvironment::default()
            .patched_settings(&patch)
            .unwrap();
        let sample = scene.settings_after_edit(&patch).unwrap();
        assert_eq!(sample["terrain_sample"]["depth"], 0.5);
        assert_eq!(sample["terrain_sample"]["remaining"], 2.);
        let invalid = json!({"terrain_edit":{"x":1,"y":2,"z":1,"depth":1.5}});
        assert!(scene.patched_settings(&invalid).is_err());
    }

    #[test]
    fn volume_patch_supports_runtime_excavation_and_sampling() {
        let env = SceneEnvironment::default();
        let patch = json!({"terrain_edit":{"x":80,"y":8,"z":0,"action":"add","radius":3,"material":"Rock"}});
        let rock = env.patched_settings(&patch).unwrap();
        assert_eq!(
            rock.settings_after_edit(&patch).unwrap()["terrain_sample"]["material"],
            "Rock"
        );
        let cut = json!({"terrain_edit":{"x":80,"y":8,"z":0,"action":"subtract","radius":1}});
        let cavity = rock.patched_settings(&cut).unwrap();
        assert_eq!(
            cavity.settings_after_edit(&cut).unwrap()["terrain_sample"]["solid"],
            false
        );
        assert_eq!(
            rock.settings_after_edit(&cut).unwrap()["terrain_sample"]["solid"],
            true
        );
        let restored: SceneEnvironment = ron::from_str(&ron::to_string(&cavity).unwrap()).unwrap();
        assert_eq!(restored, cavity);
    }

    #[test]
    fn terrain_region_updates_are_atomic_and_sampled() {
        let env = SceneEnvironment::default();
        let patch = json!({"terrain_edit":{"x":0,"z":0,"radius":3,"height":-2,"material":"Wet Sand","source":0.25,"depth":1}});
        let lake = env.patched_settings(&patch).unwrap();
        let settings = lake.settings_after_edit(&patch).unwrap();
        assert_eq!(settings["terrain_sample"]["material"], "Wet Sand");
        assert_eq!(settings["terrain_sample"]["height"], -2.);
        assert!(env.terrain.is_none());
        assert!(
            lake.patched_settings(&json!({"terrain_edit":{"x":0,"z":0,"depth":-1}}))
                .is_err()
        );
        assert_eq!(
            lake.terrain.unwrap().cells[0],
            crate::terrain::Cell::default()
        );
    }
}
