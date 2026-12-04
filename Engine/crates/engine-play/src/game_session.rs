//! Single-threaded game execution shared by browser and embedded runtimes.
use crate::PlaySnapshot;
use crate::pointer_input::PointerEvent;
use crate::script_runtime::RuntimeScripts;
use crate::window_input::WindowInputEvent;
use engine_world::SceneWorld;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GameInput {
    pub keys: Vec<String>,
    pub pointers: Vec<PointerEvent>,
    pub reset: bool,
    /// Requested browser viewport in CSS pixels for streamed game frames.
    pub viewport: Option<[u32; 2]>,
    pub mouse: Vec<WindowInputEvent>,
}

pub struct GameSession {
    scripts: RuntimeScripts,
    accumulator: f64,
    elapsed_seconds: f64,
    stream_audio: Option<crate::audio_output::StreamAudio>,
}
impl GameSession {
    /// Load verified packaged data and initialize the same gameplay callbacks as local play.
    /// # Errors
    /// Returns snapshot, scene, settings or script initialization errors.
    pub fn load(root: &Path) -> Result<Self, String> {
        let snapshot = PlaySnapshot::open(root).map_err(|e| e.to_string())?;
        Ok(Self {
            scripts: RuntimeScripts::load_snapshot(&snapshot, false)?,
            accumulator: 0.0,
            elapsed_seconds: 0.0,
            stream_audio: None,
        })
    }
    /// Load a native session whose mixed audio is returned to a website player.
    /// # Errors
    /// Returns the same validation and initialization errors as `load`.
    pub fn load_streamed(root: &Path) -> Result<Self, String> {
        let audio = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut session = crate::audio_output::with_stream_audio(&audio, || Self::load(root))?;
        session.stream_audio = Some(audio);
        Ok(session)
    }

    /// Drain bounded interleaved stereo 48 kHz samples for a hosted player.
    pub fn take_stream_audio(&self) -> Vec<f32> {
        self.stream_audio
            .as_ref()
            .and_then(|sink| {
                sink.lock()
                    .ok()
                    .map(|mut queue| std::mem::take(&mut *queue))
            })
            .unwrap_or_default()
    }

    /// Advance bounded real time using the configured gameplay language adapters.
    /// # Errors
    /// Rejects non-finite or negative frame intervals.
    pub fn step(&mut self, seconds: f64, input: GameInput) -> Result<(), String> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err("Invalid frame interval".into());
        }
        if let Some(audio) = self.stream_audio.clone() {
            crate::audio_output::with_stream_audio(&audio, || {
                self.step_inner(seconds, input);
            });
        } else {
            self.step_inner(seconds, input);
        }
        Ok(())
    }
    fn step_inner(&mut self, seconds: f64, input: GameInput) {
        self.scripts.set_input_keys(input.keys);
        if input.reset {
            self.scripts.window_input(WindowInputEvent::FocusLost);
            self.scripts.reset_pointer_input();
        }
        for event in input.mouse {
            self.scripts.window_input(event);
        }
        self.scripts.pointer_input(input.pointers);
        self.scripts.begin_window_input_frame();
        let seconds = seconds.min(0.25);
        self.elapsed_seconds += seconds;
        self.accumulator += seconds;
        while self.accumulator >= 1.0 / 60.0 {
            self.scripts.fixed_update(1.0 / 60.0);
            self.accumulator -= 1.0 / 60.0;
        }
        self.scripts.frame_update(seconds);
    }
    /// Bounded elapsed gameplay time for time-driven rendering.
    pub const fn elapsed_seconds(&self) -> f64 {
        self.elapsed_seconds
    }

    /// Extract an immutable view of the live game after script and physics updates.
    /// # Errors
    /// Returns an error if the scene state cannot be locked.
    pub fn render_world<T>(&self, render: impl FnOnce(&SceneWorld) -> T) -> Result<T, String> {
        self.scripts.render_world(render)
    }
    /// Enabled HTML/CSS assets linked to the active scene.
    pub fn web_ui_paths(&self) -> &[PathBuf] {
        self.scripts.web_ui_paths()
    }

    #[cfg(target_os = "emscripten")]
    pub fn take_audio(&self) -> Vec<f32> {
        crate::audio_output::take_browser_audio()
    }

    pub fn drain_logs(&self) -> Vec<(String, String)> {
        self.scripts.drain_logs()
    }
}
impl Drop for GameSession {
    fn drop(&mut self) {
        self.scripts.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PlayMode, SnapshotBuilder, SnapshotInput};
    use engine_scripting::{
        ScriptApiVersion, ScriptId, ScriptLanguage, ScriptManifest, ScriptManifestEntry,
        ScriptReference,
    };
    use engine_world::{EntitySnapshot, SceneDocument, ScriptComponent};

    const LOADING_CONTROLLER: &[u8] = br"
local frames = 0
return {
    Start = function()
        assert(Game.loading.timeLeft() == nil)
        assert(Game.loading.loadScene('scenes/next.scene') == 'Next')
        assert(Game.loading.loadScript('scripts/global.lua'))
        assert(Game.loading.loadAsset('assets/silence.wav'))
        assert(not pcall(Game.scene.load, 'scenes/main.scene'))
        assert(not pcall(Game.scene.switchTo, 'Next'))
        print('loading ready')
    end,
    Update = function()
        frames = frames + 1
        if frames == 2 then
            assert(Game.loading.finish(0.2))
            assert(Game.loading.timeLeft() == 0.2)
            assert(not Game.loading.finish())
        end
    end,
    OnDestroy = function() print('loading destroyed') end,
}
";

    const GLOBAL_STARTUP: &[u8] = br"
return { Start = function()
    assert(Game.scene.getActive() == 'Main')
    assert(Game.scene.isLoaded('Next'))
    assert(not Game.scene.isLoaded('Loading'))
    assert(Game.loading.timeLeft() == nil)
    assert(not Game.loading.finish())
    print('global started')
end }
";

    fn silence_wave() -> Vec<u8> {
        let mut wave = std::io::Cursor::new(Vec::new());
        let mut writer = hound::WavWriter::new(
            &mut wave,
            hound::WavSpec {
                channels: 1,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        writer.write_sample(0_i16).unwrap();
        writer.finalize().unwrap();
        wave.into_inner()
    }

    #[test]
    fn startup_loading_waits_for_finish_and_preserves_preloaded_resources() {
        let temp = tempfile::tempdir().unwrap();
        let loading_script = ScriptId::new();
        let global_script = ScriptId::new();
        let mut loading = SceneDocument::new("Loading");
        loading
            .startup_scripts
            .push(engine_scripting::ScriptReference::new(loading_script));
        let mut start = SceneDocument::new("Main");
        let start_entity = EntitySnapshot::default();
        let start_id = start_entity.id;
        start.entities.push(start_entity);
        let manifest = ScriptManifest {
            format_version: engine_scripting::CURRENT_SCRIPT_MANIFEST_VERSION,
            scripts: [
                (loading_script, "scripts/loading.lua"),
                (global_script, "scripts/global.lua"),
            ]
            .into_iter()
            .map(|(id, path)| ScriptManifestEntry {
                id,
                language: ScriptLanguage::Lua54,
                relative_path: path.into(),
                api_version: ScriptApiVersion::CURRENT,
                public_properties: vec![],
            })
            .collect(),
        };
        let settings = engine_scripting::GameSettings {
            global_scripts: vec![engine_scripting::ScriptReference::new(global_script)],
            ..Default::default()
        };
        settings.save(temp.path()).unwrap();
        let loading_path = Path::new("scenes/loading.scene");
        let snapshot = SnapshotBuilder::new(temp.path().join("snapshots"))
            .stage_with_loading_scene(
                PlayMode::Standalone,
                SnapshotInput::new("scenes/main.scene", start.to_bytes().unwrap()),
                &[
                    SnapshotInput::new(loading_path, loading.to_bytes().unwrap()),
                    SnapshotInput::new(
                        "scenes/next.scene",
                        SceneDocument::new("Next").to_bytes().unwrap(),
                    ),
                    SnapshotInput::new("assets/silence.wav", silence_wave()),
                    SnapshotInput::new(
                        engine_scripting::GAME_SETTINGS_FILE,
                        std::fs::read(temp.path().join(engine_scripting::GAME_SETTINGS_FILE))
                            .unwrap(),
                    ),
                    SnapshotInput::new(
                        "config/scripts.ron",
                        ron::to_string(&manifest).unwrap().into_bytes(),
                    ),
                    SnapshotInput::new("scripts/loading.lua", LOADING_CONTROLLER.to_vec()),
                    SnapshotInput::new("scripts/global.lua", GLOBAL_STARTUP.to_vec()),
                ],
                Some(loading_path),
            )
            .unwrap();
        let mut session = GameSession::load(snapshot.root()).unwrap();
        assert_eq!(
            session.drain_logs(),
            vec![("info".into(), "loading ready".into())]
        );
        for _ in 0..2 {
            session.step(0.1, GameInput::default()).unwrap();
            assert!(
                !session
                    .render_world(|world| world.contains(start_id))
                    .unwrap()
            );
        }
        session.step(0.1, GameInput::default()).unwrap();
        assert!(
            session
                .render_world(|world| world.contains(start_id))
                .unwrap()
        );
        assert_eq!(
            session.drain_logs(),
            vec![
                ("info".into(), "loading destroyed".into()),
                ("info".into(), "global started".into()),
            ]
        );
        snapshot.remove().unwrap();
    }

    #[test]
    fn streamed_sessions_execute_available_native_language_adapters() {
        let fixtures: &[(ScriptLanguage, &str, &[u8])] = &[
            (ScriptLanguage::Lua54, "scripts/test.lua", br"return {Start=function() rustic.set_translation(1,2,3) end}"),
            (ScriptLanguage::Luau, "scripts/test.luau", br"return {Start=function() rustic.set_translation(1,2,3) end}"),
            (ScriptLanguage::JavaScript, "scripts/test.js", br"globalThis.behavior={Start(){rustic.set_translation(1,2,3);}};"),
            (ScriptLanguage::Web, "ui/test.html", br"<!doctype html><html><head><title>Test</title></head><body><script>globalThis.behavior={Start(){rustic.set_translation(1,2,3);}};</script></body></html>"),
            (ScriptLanguage::Python, "scripts/test.py", b"from rustic import rustic,run\ndef on_start():\n    rustic.set_translation(1,2,3)\nrun(globals())\n"),
            (ScriptLanguage::C, "scripts/test.c", br#"#include "rustic.h"
void start(void){rustic.set_translation(1,2,3);} int main(void){return rustic_run((RusticBehavior){.on_start=start});}"#),
            (ScriptLanguage::Cpp, "scripts/test.cpp", br#"#include "rustic.hpp"
void start(){rustic.set_translation(1,2,3);} int main(){return rustic_run(RusticBehavior{.on_start=start});}"#),
            (ScriptLanguage::CSharp, "scripts/test.cs", br#"using static Rustic;
Run((callback,dt)=>{if(callback=="on_start")rustic.set_translation(1,2,3);});"#),
            (ScriptLanguage::Java, "scripts/RusticBehavior.java", br#"class RusticBehavior extends Rustic{public static void main(String[]args)throws Exception{run((callback,dt)->{if(callback.equals("on_start"))rustic.set_translation(1,2,3);});}}"#),
            (ScriptLanguage::Php, "ui/test.php", br"<?php
require_once __DIR__.'/rustic.php';
rustic_run(['on_start'=>function(){global $rustic;$rustic->set_translation(1,2,3);}]);"),
        ];
        for &(language, path, source) in fixtures {
            if !engine_scripting::probe_language_toolchain(language).available {
                assert!(
                    std::env::var_os("RUSTIC_REQUIRE_ALL_API_ADAPTERS").is_none(),
                    "{} toolchain is required",
                    language.display_name()
                );
                eprintln!(
                    "SKIPPED hosted session {}: missing toolchain",
                    language.display_name()
                );
                continue;
            }
            let temp = tempfile::tempdir().unwrap();
            let script = ScriptId::new();
            let mut entity = EntitySnapshot::default();
            let id = entity.id;
            let mut scene = SceneDocument::new("Hosted language test");
            if language.is_ui() {
                scene.startup_scripts.push(ScriptReference::new(script));
            } else {
                entity.scripts.push(ScriptComponent::new(script));
            }
            scene.entities.push(entity);
            let manifest = ScriptManifest {
                format_version: 2,
                scripts: vec![ScriptManifestEntry {
                    id: script,
                    language,
                    relative_path: path.into(),
                    api_version: ScriptApiVersion::CURRENT,
                    public_properties: vec![],
                }],
            };
            let snapshot = SnapshotBuilder::new(temp.path().join("stage"))
                .stage(
                    PlayMode::Standalone,
                    SnapshotInput::new("scene/main.scene", scene.to_bytes().unwrap()),
                    &[
                        SnapshotInput::new(
                            "config/scripts.ron",
                            ron::ser::to_string(&manifest).unwrap().into_bytes(),
                        ),
                        SnapshotInput::new(path, source),
                    ],
                )
                .unwrap();
            let mut session = GameSession::load_streamed(snapshot.root()).unwrap();
            session.step(1.0 / 60.0, GameInput::default()).unwrap();
            let position = session
                .render_world(|world| world.local_transform(id).unwrap().translation)
                .unwrap();
            assert_eq!(
                position,
                glam::Vec3::new(1.0, 2.0, 3.0),
                "{}: {:?}",
                language.display_name(),
                session.drain_logs()
            );
        }
    }
}
