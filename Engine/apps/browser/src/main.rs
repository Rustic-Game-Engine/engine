use engine_play::game_session::{GameInput, GameSession};
use renderer_wgpu::{BackendRequest, SceneViewportRenderer};
use std::cell::RefCell;
use std::path::Path;
#[path = "../../runtime/src/game_ui.rs"]
mod game_ui;

struct BrowserGame {
    session: GameSession,
    renderer: SceneViewportRenderer,
    scene_builder: renderer_wgpu::GameSceneBuilder,
    models: std::collections::BTreeMap<engine_core::AssetId, engine_assets::ModelArtifact>,
    ui: game_ui::GameUi,
    pending_ui: Option<game_ui::UiFrame>,
    // Own the bytes referenced by /frame.json until a new frame is published.
    presented_rgba: Vec<u8>,
}
thread_local! { static GAME: RefCell<Option<BrowserGame>> = const { RefCell::new(None) }; }

fn initialize() -> Result<(), String> {
    let root = Path::new("/game");
    let session = GameSession::load(root)?;
    let models = engine_assets::load_model_library(root)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|(id, (_, model))| (id, model))
        .collect();
    let mut renderer =
        SceneViewportRenderer::new(BackendRequest::OpenGl).map_err(|e| e.to_string())?;
    renderer.set_environment_root(root);
    session.render_world(|world| {
        world.submit_gpu_particle_feedback(renderer.gpu_particle_context(), &[]);
    })?;
    let ui = game_ui::GameUi::load(root)?;
    GAME.with(|slot| {
        *slot.borrow_mut() = Some(BrowserGame {
            session,
            renderer,
            scene_builder: renderer_wgpu::GameSceneBuilder::default(),
            models,
            ui,
            pending_ui: None,
            presented_rgba: Vec::new(),
        })
    });
    Ok(())
}
fn main() {
    if let Err(error) = initialize() {
        report_error(&error);
    }
}
fn report_error(error: &str) {
    eprintln!("{error}");
    let _ = std::fs::write("/error.txt", error);
}

/// Emscripten calls this synchronous, value-only entry point on the browser thread.
#[allow(
    unsafe_code,
    reason = "stable export name for a function taking only bounded scalar values"
)]
#[unsafe(no_mangle)]
pub extern "C" fn rustic_tick(width: u32, height: u32, seconds: f64) {
    let result = GAME.with(|slot| {
        let mut slot = slot.borrow_mut();
        let game = slot.as_mut().ok_or("Game did not initialize")?;
        let input: GameInput =
            serde_json::from_slice(&std::fs::read("/input.json").map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        game.session.render_world(|world| {
            world.submit_gpu_particle_feedback(game.renderer.gpu_particle_context(), &[]);
        })?;
        game.session.step(seconds, input)?;
        let [width, height] = engine_play::window_view_extent([width, height]);
        #[allow(
            clippy::cast_precision_loss,
            reason = "bounded render dimensions yield a representable projection aspect"
        )]
        let aspect = width as f32 / height as f32;
        let root = Path::new("/game");
        game.ui.update(root, game.session.web_ui_paths())?;
        let (scene, effects, ui_frame) = game.session.render_world(|world| {
            let scene = game.scene_builder.build(world, aspect, &game.models);
            let ui_frame = game
                .ui
                .frame(root, world, scene.view_projection, [width, height]);
            (scene, world.effect_frame().clone(), ui_frame)
        })?;
        let ui_frame = ui_frame?;
        game.renderer
            .set_effect_frame(&effects)
            .map_err(|error| error.to_string())?;
        #[cfg(target_os = "emscripten")]
        {
            let audio: Vec<u8> = game
                .session
                .take_audio()
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect();
            std::fs::write("/audio.f32", audio).map_err(|e| e.to_string())?;
        }
        for (level, message) in game.session.drain_logs() {
            eprintln!("{level}: {message}");
        }
        let Some(mut frame) = game
            .renderer
            .render_at_time(width, height, &scene, game.session.elapsed_seconds())
            .map_err(|e| e.to_string())?
        else {
            // The browser renderer completes the submitted framebuffer asynchronously.
            game.pending_ui.get_or_insert(ui_frame);
            return Ok(());
        };
        let context = game.renderer.gpu_particle_context();
        let acknowledgements = game.renderer.take_gpu_particle_acknowledgements();
        game.session.render_world(|world| {
            world.submit_gpu_particle_feedback(context, &acknowledgements);
        })?;
        let (width, height) = (frame.width, frame.height);
        game.pending_ui
            .take()
            .unwrap_or(ui_frame)
            .composite_rgba(&mut frame.rgba8)?;
        // The single-threaded loader presents synchronously after rustic_tick.
        // Pass a linear memory offset instead of copying through MEMFS twice.
        game.presented_rgba = frame.rgba8;
        let offset = game.presented_rgba.as_ptr() as usize;
        std::fs::write(
            "/frame.json",
            serde_json::to_vec(&(
                width,
                height,
                game.renderer.stats().frame_count,
                offset,
                game.presented_rgba.len(),
            ))
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        Ok::<(), String>(())
    });
    if let Err(error) = result {
        report_error(&error);
    }
}
