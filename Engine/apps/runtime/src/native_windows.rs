//! Winit windows and input for a native game session.

use crate::{frame_fit, frame_quad};
use engine_play::native_windows::{
    GameWindowId, PRIMARY_WINDOW, WindowExchange, WindowFeedback, WindowMode, WindowOptions,
    WindowView,
};
use engine_play::pointer_input::{PointerDevice, PointerEvent, PointerPhase};
use engine_play::window_input::{
    MouseButton as GameMouseButton, WHEEL_PIXELS_PER_LINE, WindowInputEvent,
};
use engine_scripting::{KeyEvent, KeyEventState};
use renderer_wgpu::{BackendRequest, SurfaceRenderer, TexturedMesh};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::PhysicalKey;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Fullscreen, Window, WindowId};

pub(super) struct DesktopGame {
    pub finished: Arc<AtomicBool>,
    pub exchange: Arc<Mutex<WindowExchange>>,
    pub title: String,
    pub initial_size: [f64; 2],
    pub error: Option<String>,
    windows: BTreeMap<GameWindowId, GameWindow>,
    closing: BTreeSet<GameWindowId>,
}

impl DesktopGame {
    pub fn new(
        finished: Arc<AtomicBool>,
        exchange: Arc<Mutex<WindowExchange>>,
        title: String,
        initial_size: [f64; 2],
    ) -> Self {
        Self {
            finished,
            exchange,
            title,
            initial_size,
            error: None,
            windows: BTreeMap::new(),
            closing: BTreeSet::new(),
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, message: String) {
        self.error = Some(message);
        event_loop.exit();
    }
}

impl ApplicationHandler for DesktopGame {
    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Some((&id, game)) = self
            .windows
            .iter_mut()
            .find(|(_, game)| game.window.id() == window_id)
        else {
            return;
        };
        if self.closing.contains(&id) {
            return;
        }
        let size = match &event {
            WindowEvent::Resized(size) => *size,
            _ => game.window.inner_size(),
        };
        let error = match &event {
            WindowEvent::CloseRequested => {
                self.closing.insert(id);
                game.window.set_visible(false);
                None
            }
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                game.handle_resize(size);
                game.renderer
                    .resize(size.width, size.height, game.window.scale_factor())
                    .err()
            }
            WindowEvent::RedrawRequested => game.renderer.render(&game.mesh).err(),
            _ => None,
        };
        if let Some(error) = error {
            let message = format!("native runtime surface failed: {error}");
            if id == PRIMARY_WINDOW {
                self.fail(event_loop, message);
                return;
            }
            self.closing.insert(id);
            game.window.set_visible(false);
            if let Ok(mut exchange) = self.exchange.lock() {
                exchange
                    .errors
                    .push(format!("{}: {message}", game.view.scene));
            }
        }
        if let Ok(mut exchange) = self.exchange.lock() {
            let feedback = exchange.feedback.entry(id).or_default();
            feedback.extent = size.into();
            feedback.scene.clone_from(&game.view.scene);
            feedback.closed = self.closing.contains(&id);
            game.input.event(
                &event,
                size,
                game.view.aspect(size.into()),
                game.window.scale_factor(),
                feedback,
            );
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.finished.load(Ordering::Acquire) {
            event_loop.exit();
            return;
        }
        let (views, mut frames) = match self.exchange.lock() {
            Ok(mut exchange) => (exchange.views.clone(), std::mem::take(&mut exchange.frames)),
            Err(_) => return,
        };
        self.windows.retain(|id, _| views.contains_key(id));
        self.closing.retain(|id| views.contains_key(id));
        for (id, view) in views {
            if self.closing.contains(&id) {
                continue;
            }
            let title = if id == PRIMARY_WINDOW {
                &self.title
            } else {
                &view.scene
            };
            let game = match self.windows.entry(id) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    match GameWindow::new(event_loop, title, self.initial_size) {
                        Ok(game) => entry.insert(game),
                        Err(error) if id == PRIMARY_WINDOW => {
                            self.fail(event_loop, error);
                            return;
                        }
                        Err(error) => {
                            self.closing.insert(id);
                            if let Ok(mut exchange) = self.exchange.lock() {
                                exchange.feedback.entry(id).or_default().closed = true;
                                exchange.errors.push(format!(
                                    "Could not open scene `{}`: {error}",
                                    view.scene
                                ));
                            }
                            continue;
                        }
                    }
                }
            };
            let previous_scene = game.view.scene.clone();
            let error = game.apply_view(view);
            let size = game.window.inner_size();
            let pad_keys = if game.window.has_focus() {
                engine_play::gamepad::held_keys()
            } else {
                BTreeSet::new()
            };
            if let Ok(mut exchange) = self.exchange.lock() {
                let feedback = exchange.feedback.entry(id).or_default();
                feedback.extent = size.into();
                feedback.scene.clone_from(&game.view.scene);
                if previous_scene != game.view.scene {
                    // Start the new scene with an empty input snapshot.
                    game.input = WindowInput::default();
                    feedback.input.clear();
                    feedback.pointer.clear();
                    feedback.reset_pointer = true;
                }
                game.input.update_buttons(pad_keys, feedback);
                if let Some(error) = error {
                    exchange.errors.push(error);
                }
            }
            // Avoid uploading the same full-resolution texture on every input event.
            let next_frame = frames.remove(&id);
            let fresh_frame = next_frame.is_some();
            if let Some(frame) = next_frame {
                game.mesh.texture_width = frame.width;
                game.mesh.texture_height = frame.height;
                game.mesh.texture_rgba8 = frame.pixels;
                for pixel in game.mesh.texture_rgba8.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
            if size.width != 0 && size.height != 0 {
                let projection = frame_fit(
                    f64::from(size.width) / f64::from(size.height),
                    game.view.aspect(size.into()),
                );
                if fresh_frame
                    || projection.map(f32::to_bits)
                        != game.mesh.model_view_projection.map(f32::to_bits)
                {
                    game.mesh.model_view_projection = projection;
                    game.window.request_redraw();
                }
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(
            Instant::now() + Duration::from_millis(16),
        ));
    }
}

struct GameWindow {
    window: Arc<Window>,
    renderer: SurfaceRenderer,
    mesh: TexturedMesh,
    view: WindowView,
    input: WindowInput,
    applied: bool,
    desktop_bounds: Option<DisplayBounds>,
    saved_bounds: Option<(Option<PhysicalPosition<i32>>, PhysicalSize<u32>)>,
    last_size: PhysicalSize<u32>,
    resize_pending: bool,
}

impl GameWindow {
    fn new(
        event_loop: &ActiveEventLoop,
        title: &str,
        [width, height]: [f64; 2],
    ) -> Result<Self, String> {
        let window = Arc::new(
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title(title)
                        .with_inner_size(LogicalSize::new(width, height)),
                )
                .map_err(|error| format!("could not create native runtime window: {error}"))?,
        );
        let size = window.inner_size();
        let renderer = SurfaceRenderer::new(
            Arc::clone(&window),
            BackendRequest::Auto,
            size.width,
            size.height,
            window.scale_factor(),
        )
        .map_err(|error| format!("could not initialize native runtime surface: {error}"))?;
        Ok(Self {
            window,
            renderer,
            mesh: frame_quad(),
            input: WindowInput::default(),
            view: WindowView {
                scene: String::new(),
                options: WindowOptions::default(),
                default_aspect: None,
                minimize_request: None,
            },
            applied: false,
            desktop_bounds: None,
            saved_bounds: None,
            last_size: size,
            resize_pending: false,
        })
    }

    fn apply_view(&mut self, view: WindowView) -> Option<String> {
        let options = view.options;
        let previous = self.view.options;
        let display_changed = !self.applied
            || previous.mode != options.mode
            || previous.span_displays != options.span_displays;
        let bounds = options
            .span_displays
            .then(|| {
                display_bounds(
                    self.window
                        .available_monitors()
                        .map(|monitor| (monitor.position(), monitor.size())),
                )
            })
            .flatten()
            .filter(|_| self.supports_placement());
        let bounds_fit = bounds.is_none_or(|bounds| {
            [bounds.size.width, bounds.size.height]
                .into_iter()
                .all(|dimension| dimension <= renderer_wgpu::MAX_RENDER_DIMENSION)
        });
        let bounds = bounds.filter(|_| bounds_fit);
        let span_changed = bounds != self.desktop_bounds;
        let mut error = None;
        if display_changed || span_changed {
            error = self.apply_mode(options, bounds);
            if !bounds_fit {
                error = Some(
                    "Combined display bounds exceed the maximum native render surface size".into(),
                );
            }
            self.desktop_bounds = bounds;
        }
        if !self.applied || previous != options || span_changed {
            let windowed = bounds.is_none() && options.mode != WindowMode::Fullscreen;
            if !self.applied
                || display_changed
                || span_changed
                || previous.min_size != options.min_size
                || previous.max_size != options.max_size
            {
                self.window.set_min_inner_size(None::<LogicalSize<u32>>);
                self.window.set_max_inner_size(
                    windowed
                        .then_some(options.max_size)
                        .flatten()
                        .map(logical_size),
                );
                self.window.set_min_inner_size(
                    windowed
                        .then_some(options.min_size)
                        .flatten()
                        .map(logical_size),
                );
            }
            if let Some(bounds) = bounds {
                self.window.set_outer_position(bounds.position);
                let _ = self.window.request_inner_size(bounds.size);
            } else if windowed {
                self.fit_window_size(options, None);
            }
        }
        if let Some((_, minimized)) = view.minimize_request
            && view.minimize_request != self.view.minimize_request
        {
            self.window.set_minimized(minimized);
        }
        self.applied = true;
        self.view = view;
        error
    }

    fn apply_mode(
        &mut self,
        options: WindowOptions,
        bounds: Option<DisplayBounds>,
    ) -> Option<String> {
        let immersive = bounds.is_some() || options.mode == WindowMode::Fullscreen;
        if immersive && self.saved_bounds.is_none() {
            self.saved_bounds = Some((self.window.outer_position().ok(), self.window.inner_size()));
        }
        let mut error = (options.span_displays && bounds.is_none()).then(|| {
            "Could not span displays because this desktop does not expose multiple positionable displays".into()
        });
        if bounds.is_none() && options.mode == WindowMode::Fullscreen {
            let monitor = self
                .window
                .current_monitor()
                .or_else(|| self.window.primary_monitor());
            let video_mode = monitor.as_ref().and_then(|monitor| {
                self.supports_placement()
                    .then(|| {
                        monitor
                            .video_modes()
                            .filter(|mode| mode.size() == monitor.size())
                            .max_by_key(|mode| (mode.refresh_rate_millihertz(), mode.bit_depth()))
                    })
                    .flatten()
            });
            if error.is_none() && video_mode.is_none() {
                error =
                    Some("Exclusive fullscreen is unavailable; using desktop fullscreen".into());
            }
            self.window.set_fullscreen(Some(
                video_mode.map_or(Fullscreen::Borderless(monitor), Fullscreen::Exclusive),
            ));
        } else {
            self.window.set_fullscreen(None);
            self.window
                .set_decorations(!immersive && options.mode == WindowMode::Windowed);
            if !immersive && let Some((position, size)) = self.saved_bounds.take() {
                if let Some(position) = position {
                    self.window.set_outer_position(position);
                }
                let _ = self.window.request_inner_size(size);
            }
        }
        error
    }

    fn supports_placement(&self) -> bool {
        self.window.window_handle().is_ok_and(|handle| {
            matches!(
                handle.as_raw(),
                RawWindowHandle::Win32(_)
                    | RawWindowHandle::AppKit(_)
                    | RawWindowHandle::Xlib(_)
                    | RawWindowHandle::Xcb(_)
            )
        })
    }

    fn handle_resize(&mut self, size: PhysicalSize<u32>) {
        let previous = std::mem::replace(&mut self.last_size, size);
        if std::mem::take(&mut self.resize_pending)
            || self.desktop_bounds.is_some()
            || self.view.options.mode == WindowMode::Fullscreen
            || self.view.options.aspect_ratio.is_none()
            || self.window.is_maximized()
            || size.width == 0
            || size.height == 0
        {
            return;
        }
        let aspect = self.view.aspect(size.into());
        let width_delta = f64::from(size.width.abs_diff(previous.width)) / aspect;
        let height_delta = f64::from(size.height.abs_diff(previous.height));
        self.fit_window_size(self.view.options, Some(width_delta >= height_delta));
    }

    fn fit_window_size(&mut self, options: WindowOptions, width_drives: Option<bool>) {
        let scale = self.window.scale_factor();
        let physical = self.window.inner_size();
        let size = physical.to_logical::<f64>(scale);
        let [min_width, min_height] = options.min_size.unwrap_or([1, 1]).map(f64::from);
        let [max_width, max_height] = options.max_size.unwrap_or([u32::MAX; 2]).map(f64::from);
        let desired = if let Some(aspect) = options.aspect_ratio {
            let height = match width_drives {
                Some(true) => size.width / aspect,
                Some(false) => size.height,
                None => (size.width / aspect).min(size.height),
            }
            .clamp(
                (min_width / aspect).max(min_height),
                (max_width / aspect).min(max_height),
            );
            LogicalSize::new(height * aspect, height)
        } else {
            LogicalSize::new(
                size.width.clamp(min_width, max_width),
                size.height.clamp(min_height, max_height),
            )
        };
        let desired = desired.to_physical::<u32>(scale);
        if physical != desired {
            // Backends may deliver a second resize event or reject the requested correction.
            self.resize_pending = self.window.request_inner_size(desired).is_none();
        }
    }
}

fn logical_size([width, height]: [u32; 2]) -> LogicalSize<u32> {
    LogicalSize::new(width, height)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DisplayBounds {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
}

fn display_bounds(
    monitors: impl IntoIterator<Item = (PhysicalPosition<i32>, PhysicalSize<u32>)>,
) -> Option<DisplayBounds> {
    let mut monitors = monitors.into_iter();
    let (first, size) = monitors.next()?;
    let mut left = first.x;
    let mut top = first.y;
    let mut right = i64::from(left) + i64::from(size.width);
    let mut bottom = i64::from(top) + i64::from(size.height);
    let mut has_multiple = false;
    for (position, size) in monitors {
        has_multiple = true;
        left = left.min(position.x);
        top = top.min(position.y);
        right = right.max(i64::from(position.x) + i64::from(size.width));
        bottom = bottom.max(i64::from(position.y) + i64::from(size.height));
    }
    has_multiple.then(|| DisplayBounds {
        position: PhysicalPosition::new(left, top),
        size: PhysicalSize::new(
            u32::try_from(right - i64::from(left)).unwrap_or(u32::MAX),
            u32::try_from(bottom - i64::from(top)).unwrap_or(u32::MAX),
        ),
    })
}

#[derive(Default)]
struct WindowInput {
    pad_keys: BTreeSet<String>,
    cursor: [f64; 2],
    mouse_down: bool,
}

impl WindowInput {
    fn update_buttons(&mut self, held: BTreeSet<String>, feedback: &mut WindowFeedback) {
        for key in self.pad_keys.symmetric_difference(&held) {
            let state = if held.contains(key) {
                KeyEventState::Pressed
            } else {
                KeyEventState::Released
            };
            queue_input(
                feedback,
                WindowInputEvent::Key(KeyEvent {
                    key: key.clone(),
                    state,
                    repeat: false,
                }),
            );
        }
        self.pad_keys = held;
    }

    fn event(
        &mut self,
        event: &WindowEvent,
        size: PhysicalSize<u32>,
        aspect: f64,
        scale_factor: f64,
        feedback: &mut WindowFeedback,
    ) {
        let pointer = match event {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if let Some(event) = key_event(event) {
                    queue_input(feedback, event);
                }
                None
            }
            WindowEvent::Focused(false) => {
                self.mouse_down = false;
                self.pad_keys.clear();
                queue_input(feedback, WindowInputEvent::FocusLost);
                feedback.reset_pointer = true;
                feedback.pointer.clear();
                None
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = [position.x, position.y];
                self.mouse_down.then(|| {
                    (
                        PointerDevice::Mouse,
                        "mouse".into(),
                        PointerPhase::Move,
                        self.cursor,
                    )
                })
            }
            WindowEvent::MouseInput { state, button, .. } => {
                let down = *state == ElementState::Pressed;
                let inside = normalized(self.cursor, size, aspect).is_some_and(inside);
                if let Some(button) = mouse_button(*button) {
                    queue_input(
                        feedback,
                        WindowInputEvent::MouseButton {
                            button,
                            down,
                            inside,
                        },
                    );
                }
                if *button != MouseButton::Left {
                    None
                } else if down {
                    self.mouse_down = inside;
                    self.mouse_down.then(|| {
                        (
                            PointerDevice::Mouse,
                            "mouse".into(),
                            PointerPhase::Start,
                            self.cursor,
                        )
                    })
                } else {
                    std::mem::take(&mut self.mouse_down).then(|| {
                        (
                            PointerDevice::Mouse,
                            "mouse".into(),
                            PointerPhase::End,
                            self.cursor,
                        )
                    })
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                let [x, y] = wheel_lines(*delta, scale_factor);
                queue_input(feedback, WindowInputEvent::MouseWheel { x, y });
                None
            }
            WindowEvent::CursorLeft { .. } => {
                self.mouse_down = false;
                queue_input(feedback, WindowInputEvent::CancelMouse);
                feedback.reset_pointer = true;
                feedback.pointer.clear();
                None
            }
            WindowEvent::Touch(touch) => {
                let phase = match touch.phase {
                    TouchPhase::Started => PointerPhase::Start,
                    TouchPhase::Moved => PointerPhase::Move,
                    TouchPhase::Ended => PointerPhase::End,
                    TouchPhase::Cancelled => PointerPhase::Cancel,
                };
                Some((
                    PointerDevice::Touch,
                    touch.id.to_string(),
                    phase,
                    [touch.location.x, touch.location.y],
                ))
            }
            _ => None,
        };
        if let Some((device, id, phase, position)) = pointer
            && let Some(position) = normalized(position, size, aspect)
            && (phase != PointerPhase::Start || inside(position))
        {
            enqueue_pointer(feedback, device, id, phase, position, aspect);
        }
    }
}

fn key_event(event: &winit::event::KeyEvent) -> Option<WindowInputEvent> {
    let PhysicalKey::Code(code) = event.physical_key else {
        return None;
    };
    Some(WindowInputEvent::Key(KeyEvent {
        key: format!("{code:?}"),
        state: match event.state {
            ElementState::Pressed => KeyEventState::Pressed,
            ElementState::Released => KeyEventState::Released,
        },
        repeat: event.repeat,
    }))
}

fn enqueue_pointer(
    feedback: &mut WindowFeedback,
    device: PointerDevice,
    id: String,
    phase: PointerPhase,
    position: [f32; 2],
    aspect: f64,
) {
    if feedback.pointer.len() >= 256 {
        feedback.pointer.clear();
        feedback.reset_pointer = true;
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "physical window aspects fit within f32 range"
    )]
    let aspect = aspect as f32;
    feedback.pointer.push(PointerEvent {
        device,
        id,
        phase,
        position,
        pressure: 1.0,
        aspect,
    });
}

fn queue_input(feedback: &mut WindowFeedback, event: WindowInputEvent) {
    if feedback.input.len() >= 1024 {
        feedback.input.clear();
        feedback.input.push(WindowInputEvent::FocusLost);
    }
    feedback.input.push(event);
}

fn mouse_button(button: MouseButton) -> Option<GameMouseButton> {
    Some(match button {
        MouseButton::Left => GameMouseButton::Left,
        MouseButton::Right => GameMouseButton::Right,
        MouseButton::Middle => GameMouseButton::Middle,
        MouseButton::Back => GameMouseButton::Back,
        MouseButton::Forward => GameMouseButton::Forward,
        MouseButton::Other(_) => return None,
    })
}

fn wheel_lines(delta: MouseScrollDelta, scale_factor: f64) -> [f64; 2] {
    match delta {
        MouseScrollDelta::LineDelta(x, y) => [f64::from(x), f64::from(y)],
        MouseScrollDelta::PixelDelta(pixels) => {
            let pixels_per_line = WHEEL_PIXELS_PER_LINE * scale_factor;
            [pixels.x / pixels_per_line, pixels.y / pixels_per_line]
        }
    }
}

fn inside(position: [f32; 2]) -> bool {
    position.iter().all(|value| (0.0..=1.0).contains(value))
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "normalized positions use the input protocol's f32 coordinates"
)]
fn normalized(position: [f64; 2], size: PhysicalSize<u32>, aspect: f64) -> Option<[f32; 2]> {
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let width = f64::from(size.width);
    let height = f64::from(size.height);
    let game_width = width.min(height * aspect);
    let game_height = height.min(width / aspect);
    Some([
        ((position[0] - (width - game_width) / 2.0) / game_width) as f32,
        ((position[1] - (height - game_height) / 2.0) / game_height) as f32,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controller_changes_send_one_press_and_one_release() {
        let mut input = WindowInput::default();
        let mut feedback = WindowFeedback::default();
        for _ in 0..2 {
            input.update_buttons(["GamepadSouth".to_owned()].into(), &mut feedback);
        }
        input.update_buttons(BTreeSet::new(), &mut feedback);
        assert_eq!(feedback.input.len(), 2);
        for (event, state) in feedback
            .input
            .iter()
            .zip([KeyEventState::Pressed, KeyEventState::Released])
        {
            let WindowInputEvent::Key(key) = event else {
                panic!("expected button event")
            };
            assert_eq!(key.key, "GamepadSouth");
            assert_eq!(key.state, state);
            assert!(!key.repeat);
        }
    }

    #[test]
    fn spanning_uses_the_union_of_displays_even_with_negative_origins() {
        let bounds = display_bounds([
            (PhysicalPosition::new(0, 0), PhysicalSize::new(1920, 1080)),
            (
                PhysicalPosition::new(-1280, -200),
                PhysicalSize::new(1280, 1024),
            ),
        ])
        .unwrap();
        assert_eq!(bounds.position, PhysicalPosition::new(-1280, -200));
        assert_eq!(bounds.size, PhysicalSize::new(3200, 1280));
        assert!(display_bounds([(bounds.position, bounds.size)]).is_none());
    }

    #[test]
    fn pointer_mapping_uses_the_scene_aspect_and_ignores_bars() {
        let size = PhysicalSize::new(1000, 1000);
        assert_eq!(normalized([500.0, 500.0], size, 2.0), Some([0.5, 0.5]));
        assert!(!inside(normalized([500.0, 0.0], size, 2.0).unwrap()));
        assert!(inside(normalized([500.0, 0.0], size, 0.5).unwrap()));
        assert_eq!(normalized([0.0, 0.0], PhysicalSize::new(0, 0), 1.0), None);
    }
}
