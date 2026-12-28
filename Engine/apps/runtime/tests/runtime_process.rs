use engine_play::{
    ControlRequest, PlayMode, RuntimeLaunch, RuntimeState, SnapshotBuilder, SnapshotInput,
    SupervisedRuntime, SupervisorError, SupervisorExit,
};
use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

fn spawn_runtime(launch: &RuntimeLaunch) -> SupervisedRuntime {
    SupervisedRuntime::spawn(launch).unwrap_or_else(|error| {
        // Startup errors precede the IPC handshake and otherwise disappear when
        // the fixture's temporary directory is dropped during panic unwinding.
        if let Ok(entries) = fs::read_dir(&launch.logs_directory) {
            for entry in entries.filter_map(Result::ok) {
                if let Ok(log) = fs::read_to_string(entry.path()) {
                    eprintln!("Runtime startup log {}:\n{log}", entry.path().display());
                }
            }
        }
        panic!("runtime failed to start: {error}");
    })
}

#[test]
fn real_runtime_child_authenticates_controls_all_modes_and_reaps() {
    verify_play_modes(false);
}

#[test]
#[ignore = "opens native game windows; requires a desktop and graphics adapter"]
fn native_runtime_windows_render_scene_and_reap() {
    verify_play_modes(true);
}

#[test]
fn invalid_snapshot_reaches_the_editor_without_initializing_graphics() {
    let directory = tempfile::tempdir().unwrap();
    let launch = RuntimeLaunch::new(
        env!("CARGO_BIN_EXE_rustic-runtime"),
        directory.path().join("missing-snapshot"),
        directory.path().join("logs"),
        PlayMode::Play,
        directory.path(),
    );
    let error = SupervisedRuntime::spawn(&launch).unwrap_err();
    let SupervisorError::Runtime { code, message } = error else {
        panic!("snapshot startup failure should reach the editor over IPC: {error}");
    };
    assert_eq!(code, "runtime_failed");
    assert!(message.contains("snapshot"), "{message}");
}

#[test]
fn early_process_exit_reports_status_and_logs_without_waiting_for_the_deadline() {
    let directory = tempfile::tempdir().unwrap();
    let mut launch = RuntimeLaunch::new(
        env!("CARGO_BIN_EXE_rustic-runtime"),
        directory.path().join("unused-snapshot"),
        directory.path().join("logs"),
        PlayMode::Play,
        directory.path(),
    );
    // A smoke invocation exits successfully before opening an IPC listener.
    launch.extra_arguments.push("--headless-smoke".into());
    launch.connect_timeout = Duration::from_secs(30);
    let started = std::time::Instant::now();
    let error = SupervisedRuntime::spawn(&launch).unwrap_err();
    assert!(matches!(&error, SupervisorError::Startup { .. }));
    let diagnostic = error.to_string();
    assert!(diagnostic.contains("runtime exited before IPC authentication"));
    assert!(diagnostic.contains(&launch.logs_directory.display().to_string()));
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[allow(
    clippy::too_many_lines,
    reason = "keep the complete integration fixture and assertions together"
)]
fn verify_play_modes(native_windows: bool) {
    let executable = Path::new(env!("CARGO_BIN_EXE_rustic-runtime"));
    for mode in [PlayMode::Play, PlayMode::NewWindow, PlayMode::Standalone] {
        let directory = tempfile::tempdir().unwrap();
        let play_directory = directory.path().join("temp/play");
        let logs_directory = directory.path().join("logs");
        let mut scene = engine_world::SceneDocument::new("Game view");
        let startup_script = engine_scripting::ScriptId::new();
        scene.startup_scripts = vec![engine_scripting::ScriptReference::new(startup_script)];
        scene.entities = vec![
            engine_world::EntitySnapshot {
                name: Some("GameCamera".into()),
                camera: Some(engine_world::Camera {
                    active: false,
                    order: 10,
                    ..engine_world::Camera::default()
                }),
                local_transform: engine_world::LocalTransform {
                    translation: glam::Vec3::new(0.0, 0.0, -5.0),
                    ..engine_world::LocalTransform::IDENTITY
                },
                ..engine_world::EntitySnapshot::default()
            },
            engine_world::EntitySnapshot {
                light: Some(engine_world::Light::default()),
                ..engine_world::EntitySnapshot::default()
            },
            engine_world::EntitySnapshot {
                primitive: Some(engine_world::Primitive::Cube { size: 2.0 }),
                part_attributes: engine_world::PartAttributes {
                    color: [1.0, 0.02, 0.02, 1.0],
                    // Keep gravity from creating unrelated changes in this control test.
                    anchored: true,
                    ..engine_world::PartAttributes::default()
                },
                ..engine_world::EntitySnapshot::default()
            },
        ];
        // The authoring camera looks away. The startup script must select the
        // game camera before the first frame, in every play mode.
        scene.entities.push(engine_world::EntitySnapshot {
            camera: Some(engine_world::Camera::default()),
            local_transform: engine_world::LocalTransform {
                translation: glam::Vec3::new(100.0, 0.0, -5.0),
                ..engine_world::LocalTransform::IDENTITY
            },
            ..engine_world::EntitySnapshot::default()
        });
        let source_bytes = scene.to_bytes().unwrap();
        fs::create_dir_all(directory.path().join("config")).unwrap();
        engine_scripting::save_manifest_atomic(
            &directory.path().join("config/scripts.ron"),
            &engine_scripting::ScriptManifest {
                format_version: engine_scripting::CURRENT_SCRIPT_MANIFEST_VERSION,
                scripts: vec![engine_scripting::ScriptManifestEntry {
                    id: startup_script,
                    language: engine_scripting::ScriptLanguage::Lua54,
                    relative_path: "scripts/main.lua".into(),
                    api_version: engine_scripting::ScriptApiVersion::CURRENT,
                    public_properties: Vec::new(),
                }],
            },
        )
        .unwrap();
        let manifest_bytes = fs::read(directory.path().join("config/scripts.ron")).unwrap();
        let snapshot = SnapshotBuilder::new(&play_directory)
            .stage(
                mode,
                SnapshotInput::new("scenes/main.rscene", source_bytes.clone()),
                &[
                    SnapshotInput::new("settings.json", br"{}".to_vec()),
                    SnapshotInput::new("config/scripts.ron", manifest_bytes),
                    SnapshotInput::new(
                        "scripts/main.lua",
                        b"Game.setCurrentCamera('GameCamera')".to_vec(),
                    ),
                ],
            )
            .unwrap();
        let mut launch = RuntimeLaunch::new(
            executable,
            snapshot.root(),
            &logs_directory,
            mode,
            directory.path().join("ipc"),
        );
        launch.connect_timeout = Duration::from_secs(10);
        launch.stop_grace_period = Duration::from_secs(3);
        if !native_windows {
            launch.extra_arguments.push("--no-native-window".into());
        }
        let mut runtime = spawn_runtime(&launch);
        let initial_frame = runtime.take_latest_frame().unwrap().unwrap();
        if native_windows {
            assert!(initial_frame.width >= 640);
            assert!(initial_frame.width <= engine_play::MAX_GAME_DIMENSION);
        } else {
            assert_eq!((initial_frame.width, initial_frame.height), (640, 360));
        }
        let center = usize::try_from(
            (initial_frame.height / 2 * initial_frame.width + initial_frame.width / 2) * 4,
        )
        .unwrap();
        assert!(
            initial_frame.pixels[center + 2] > 100
                && initial_frame.pixels[center + 2] > initial_frame.pixels[center] * 2,
            "Play must render the lit scene through its camera"
        );
        assert_eq!(
            initial_frame.pixels.len(),
            usize::try_from(initial_frame.stride_bytes * initial_frame.height).unwrap()
        );

        let running_deadline = std::time::Instant::now() + Duration::from_secs(2);
        let running = loop {
            let state = runtime
                .control(ControlRequest::QueryState, Duration::from_secs(2))
                .unwrap();
            if state.fixed_tick > 0 {
                break state;
            }
            assert!(
                std::time::Instant::now() < running_deadline,
                "fixed simulation did not begin"
            );
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(running.state, RuntimeState::Running);
        assert!(runtime.take_latest_frame().unwrap().is_some());

        let paused = runtime
            .control(ControlRequest::Pause, Duration::from_secs(2))
            .unwrap();
        thread::sleep(Duration::from_millis(50));
        let frozen = runtime
            .control(ControlRequest::QueryState, Duration::from_secs(2))
            .unwrap();
        assert_eq!(frozen.state, RuntimeState::Paused);
        assert_eq!(frozen.fixed_tick, paused.fixed_tick);

        if !native_windows {
            for extent in [[1920, 1080], [1080, 1920], [640, 360]] {
                runtime.set_viewport_extent(extent).unwrap();
                let resized = runtime
                    .control(ControlRequest::QueryState, Duration::from_secs(5))
                    .unwrap();
                assert_eq!(resized.fixed_tick, paused.fixed_tick);
                let frame = runtime.take_latest_frame().unwrap().unwrap();
                let expected = if mode == PlayMode::Standalone {
                    engine_play::window_view_extent(extent)
                } else {
                    engine_play::game_view_extent(extent)
                };
                assert_eq!([frame.width, frame.height], expected);
                let center =
                    usize::try_from((frame.height / 2 * frame.width + frame.width / 2) * 4)
                        .unwrap();
                assert!(
                    frame.pixels[center + 2] > 100,
                    "Resizing must retain the rendered scene"
                );
            }
        }

        let stepped = runtime
            .control(ControlRequest::FrameAdvance, Duration::from_secs(2))
            .unwrap();
        assert_eq!(stepped.fixed_tick, frozen.fixed_tick + 1);
        thread::sleep(Duration::from_millis(40));
        let still_frozen = runtime
            .control(ControlRequest::QueryState, Duration::from_secs(2))
            .unwrap();
        assert_eq!(still_frozen.fixed_tick, stepped.fixed_tick);
        assert_eq!(still_frozen.state, RuntimeState::Paused);

        runtime
            .control(ControlRequest::Resume, Duration::from_secs(2))
            .unwrap();
        thread::sleep(Duration::from_millis(40));
        let resumed = runtime
            .control(ControlRequest::QueryState, Duration::from_secs(2))
            .unwrap();
        assert!(resumed.fixed_tick > still_frozen.fixed_tick);

        let exit = runtime.stop().unwrap();
        assert!(matches!(exit, SupervisorExit::Graceful(_)));
        assert!(exit.status().success());
        let changes = runtime.take_runtime_changes().unwrap();
        assert!(changes.changes.is_empty());
        assert_eq!(snapshot.scene_bytes().unwrap(), source_bytes);
        assert!(
            fs::read_dir(&logs_directory)
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().starts_with("runtime-"))
        );
        snapshot.remove().unwrap();
    }
}

#[test]
fn injected_runtime_crash_is_observed_and_persisted_without_touching_snapshot() {
    let executable = Path::new(env!("CARGO_BIN_EXE_rustic-runtime"));
    let directory = tempfile::tempdir().unwrap();
    let logs_directory = directory.path().join("logs");
    let source_bytes = b"saved source scene".to_vec();
    let snapshot = SnapshotBuilder::new(directory.path().join("temp/play"))
        .stage(
            PlayMode::Play,
            SnapshotInput::new("scenes/main.rscene", source_bytes.clone()),
            &[],
        )
        .unwrap();
    let mut launch = RuntimeLaunch::new(
        executable,
        snapshot.root(),
        &logs_directory,
        PlayMode::Play,
        directory.path().join("ipc"),
    );
    launch.connect_timeout = Duration::from_secs(10);
    launch.extra_arguments.push("--crash-after-ready".into());
    let mut runtime = spawn_runtime(&launch);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let exit = loop {
        if let Some(exit) = runtime.try_wait().unwrap() {
            break exit;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "runtime did not exit after injected crash"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(matches!(exit, SupervisorExit::Exited(_)));
    assert!(!exit.status().success());
    assert_eq!(snapshot.scene_bytes().unwrap(), source_bytes);
    assert!(
        fs::read_dir(&logs_directory)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry.file_name().to_string_lossy().starts_with("crash-"))
    );
    snapshot.remove().unwrap();
}

#[test]
fn unresponsive_runtime_is_force_killed_and_reaped_after_grace() {
    let executable = Path::new(env!("CARGO_BIN_EXE_rustic-runtime"));
    let directory = tempfile::tempdir().unwrap();
    let snapshot = SnapshotBuilder::new(directory.path().join("temp/play"))
        .stage(
            PlayMode::Play,
            SnapshotInput::new("scenes/main.rscene", b"scene".to_vec()),
            &[],
        )
        .unwrap();
    let mut launch = RuntimeLaunch::new(
        executable,
        snapshot.root(),
        directory.path().join("logs"),
        PlayMode::Play,
        directory.path().join("ipc"),
    );
    launch.connect_timeout = Duration::from_secs(10);
    launch.stop_grace_period = Duration::from_millis(100);
    launch.extra_arguments.push("--ignore-stop".into());
    let mut runtime = spawn_runtime(&launch);

    let exit = runtime.stop().unwrap();
    assert!(matches!(exit, SupervisorExit::Forced(_)));
    snapshot.remove().unwrap();
}

#[test]
#[ignore = "opens two native windows; requires a desktop and graphics adapter"]
#[allow(
    clippy::too_many_lines,
    reason = "exercise visible window sizing and graceful shutdown in one runtime session"
)]
fn native_scene_window_runs_alongside_main_and_can_close_the_game() {
    use engine_scripting::{
        ScriptApiVersion, ScriptId, ScriptLanguage, ScriptManifest, ScriptManifestEntry,
        ScriptReference,
    };
    use engine_world::SceneDocument;
    use std::time::Instant;

    let directory = tempfile::tempdir().unwrap();
    let loading_script = ScriptId::new();
    let main_script = ScriptId::new();
    let panel_script = ScriptId::new();
    let mut loading = SceneDocument::new("Loading");
    loading
        .startup_scripts
        .push(ScriptReference::new(loading_script));
    let mut main = SceneDocument::new("Window API");
    main.startup_scripts.push(ScriptReference::new(main_script));
    let mut panel = SceneDocument::new("Secondary panel");
    panel
        .startup_scripts
        .push(ScriptReference::new(panel_script));
    let manifest_path = directory.path().join("scripts.ron");
    engine_scripting::save_manifest_atomic(
        &manifest_path,
        &ScriptManifest {
            format_version: engine_scripting::CURRENT_SCRIPT_MANIFEST_VERSION,
            scripts: [
                (loading_script, "loading"),
                (main_script, "main"),
                (panel_script, "panel"),
            ]
            .into_iter()
            .map(|(id, name)| ScriptManifestEntry {
                id,
                language: ScriptLanguage::Lua54,
                relative_path: format!("scripts/{name}.lua").into(),
                api_version: ScriptApiVersion::CURRENT,
                public_properties: Vec::new(),
            })
            .collect(),
        },
    )
    .unwrap();
    let loading_path = Path::new("scene/loading.scene");
    let snapshot = SnapshotBuilder::new(directory.path().join("play"))
        .stage_with_loading_scene(
            PlayMode::Standalone,
            SnapshotInput::new("scene/main.scene", main.to_bytes().unwrap()),
            &[
                SnapshotInput::new(loading_path, loading.to_bytes().unwrap()),
                SnapshotInput::new(
                    "scripts/loading.lua",
                    br#"
return { Start = function()
    assert(game.window.isSupported())
    assert(game.window.current() == 0)
    assert(not pcall(function() game.scene.openInWindow("Window API") end))
    game.window.configure({ aspectRatio={1,1} })
    game.scene.setWindowOptions("scene/main.scene", {
        aspectRatio={4,3}, minSize={640,480}, maxSize={640,480}
    })
    assert(Game.loading.finish(0.1))
end }
"#
                    .to_vec(),
                ),
                SnapshotInput::new("scene/panel.scene", panel.to_bytes().unwrap()),
                SnapshotInput::new("config/scripts.ron", fs::read(manifest_path).unwrap()),
                SnapshotInput::new(
                    "scripts/main.lua",
                    br#"
return { Start = function()
    assert(game.window.isSupported())
    assert(Game.loading.timeLeft() == nil)
    game.scene.openInWindow("scene/panel.scene", { mode="borderlessWindowed", aspectRatio={1,1} })
end }
"#
                    .to_vec(),
                ),
                SnapshotInput::new(
                    "scripts/panel.lua",
                    br#"
local elapsed = 0
return {
  Start = function()
    assert(game.window.current() > 0)
    assert(game.scene.getActive() == "Window API")
    print("secondary startup")
  end,
  Update = function(dt)
    elapsed = elapsed + dt
    if elapsed > 3 then
        print("secondary requested game shutdown")
        game.window.close(0)
    end
  end
}
"#
                    .to_vec(),
                ),
            ],
            Some(loading_path),
        )
        .unwrap();
    let launch = RuntimeLaunch::new(
        env!("CARGO_BIN_EXE_rustic-runtime"),
        snapshot.root(),
        directory.path().join("logs"),
        PlayMode::Standalone,
        directory.path(),
    );
    let mut runtime = spawn_runtime(&launch);
    let loading_frame = runtime.take_latest_frame().unwrap().unwrap();
    assert_eq!((loading_frame.width, loading_frame.height), (360, 360));
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut saw_sized_frame = false;
    let mut messages = Vec::new();
    loop {
        let ack = runtime
            .control(ControlRequest::QueryState, Duration::from_secs(5))
            .unwrap();
        if let Some(frame) = runtime.take_latest_frame().unwrap() {
            saw_sized_frame |=
                frame.width >= 640 && (frame.width * 3).abs_diff(frame.height * 4) <= 4;
        }
        messages.extend(
            runtime
                .drain_console_events()
                .map(|event| event.record.message),
        );
        if ack.state == RuntimeState::Stopped {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "runtime did not stop: {messages:?}"
        );
        thread::sleep(Duration::from_millis(16));
    }
    assert!(saw_sized_frame);
    assert!(
        messages
            .iter()
            .any(|message| message == "secondary startup")
    );
    assert!(
        messages
            .iter()
            .any(|message| message == "secondary requested game shutdown")
    );
    assert!(runtime.take_runtime_changes().is_some());
    loop {
        if let Some(exit) = runtime.try_wait().unwrap() {
            assert!(exit.status().success());
            break;
        }
        assert!(Instant::now() < deadline, "runtime process did not exit");
        thread::sleep(Duration::from_millis(16));
    }
}
