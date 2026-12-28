//! Keyboard and mouse events from a focused game window.
use engine_scripting::{InputFrame, KeyEvent, KeyEventState, KeyboardInput};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Converts high-resolution wheel events from logical pixels to scroll lines.
pub const WHEEL_PIXELS_PER_LINE: f64 = 40.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum WindowInputEvent {
    Key(KeyEvent),
    MouseButton {
        button: MouseButton,
        down: bool,
        inside: bool,
    },
    MouseWheel {
        x: f64,
        y: f64,
    },
    CancelMouse,
    FocusLost,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent edge flags can all be true in one input frame"
)]
pub(crate) struct MouseButtonState {
    held: bool,
    pressed: bool,
    released: bool,
    clicked: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub(crate) struct MouseWheel {
    x: f64,
    y: f64,
}

#[derive(Default)]
pub(crate) struct WindowInput {
    keyboard: KeyboardInput,
    key_events: usize,
    pub keys: InputFrame,
    mouse_buttons: BTreeMap<MouseButton, MouseButtonState>,
    frame_buttons: BTreeMap<MouseButton, MouseButtonState>,
    wheel: MouseWheel,
    pub frame_wheel: MouseWheel,
}

impl WindowInput {
    pub fn event(&mut self, event: WindowInputEvent) {
        match event {
            WindowInputEvent::Key(event) => {
                // Keep held state current even if the runtime is paused for a long time.
                if self.key_events >= 1024 {
                    self.keyboard.take_frame();
                    self.key_events = 0;
                }
                self.keyboard.set_key(
                    event.key,
                    event.state == KeyEventState::Pressed,
                    event.repeat,
                );
                self.key_events += 1;
            }
            WindowInputEvent::MouseButton {
                button,
                down,
                inside,
            } => {
                let state = self.mouse_buttons.entry(button).or_default();
                if down != state.held && (!down || inside) {
                    state.held = down;
                    state.pressed |= down;
                    state.released |= !down;
                    state.clicked |= !down && inside;
                }
            }
            WindowInputEvent::MouseWheel { x, y } if x.is_finite() && y.is_finite() => {
                self.wheel.x = (self.wheel.x + x).clamp(-1.0e6, 1.0e6);
                self.wheel.y = (self.wheel.y + y).clamp(-1.0e6, 1.0e6);
            }
            WindowInputEvent::MouseWheel { .. } => {}
            WindowInputEvent::CancelMouse => self.release_mouse(),
            WindowInputEvent::FocusLost => {
                self.keyboard.focus_lost();
                self.release_mouse();
                self.wheel = MouseWheel::default();
            }
        }
    }

    fn release_mouse(&mut self) {
        for state in self.mouse_buttons.values_mut() {
            state.released |= state.held;
            state.held = false;
        }
    }

    pub fn begin_frame(&mut self) {
        self.keys = self.keyboard.take_frame();
        self.key_events = 0;
        self.frame_buttons.clone_from(&self.mouse_buttons);
        for state in self.mouse_buttons.values_mut() {
            *state = MouseButtonState {
                held: state.held,
                ..MouseButtonState::default()
            };
        }
        self.frame_wheel = std::mem::take(&mut self.wheel);
    }

    pub fn button(&self, button: MouseButton) -> MouseButtonState {
        self.frame_buttons.get(&button).copied().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_input_preserves_short_presses_and_clears_edges_each_frame() {
        let mut input = WindowInput::default();
        for (state, repeat) in [
            (KeyEventState::Pressed, false),
            (KeyEventState::Pressed, true),
            (KeyEventState::Released, false),
        ] {
            input.event(WindowInputEvent::Key(KeyEvent {
                key: "KeyW".into(),
                state,
                repeat,
            }));
        }
        let button = MouseButton::Right;
        for down in [true, false] {
            input.event(WindowInputEvent::MouseButton {
                button,
                down,
                inside: true,
            });
        }
        input.event(WindowInputEvent::MouseWheel { x: -1.0, y: 2.0 });
        input.event(WindowInputEvent::MouseWheel { x: 0.5, y: -1.0 });
        input.begin_frame();
        assert!(input.keys.key("KeyW").pressed && input.keys.key("KeyW").released);
        assert!(!input.keys.key("KeyW").held);
        assert!(input.keys.key_events[1].repeat);
        assert_eq!(
            input.button(button),
            MouseButtonState {
                pressed: true,
                released: true,
                clicked: true,
                held: false
            }
        );
        assert_eq!(input.frame_wheel, MouseWheel { x: -0.5, y: 1.0 });
        input.begin_frame();
        assert_eq!(
            input.keys.key("KeyW"),
            engine_scripting::ActionState::default()
        );
        assert_eq!(input.button(button), MouseButtonState::default());
        assert_eq!(input.frame_wheel, MouseWheel::default());
    }

    #[test]
    fn window_input_losing_focus_releases_without_clicking() {
        let mut input = WindowInput::default();
        let button = MouseButton::Left;
        input.event(WindowInputEvent::Key(KeyEvent {
            key: "KeyW".into(),
            state: KeyEventState::Pressed,
            repeat: false,
        }));
        input.event(WindowInputEvent::MouseButton {
            button,
            down: true,
            inside: true,
        });
        input.begin_frame();
        assert!(input.keys.key("KeyW").held && input.button(button).held);
        input.event(WindowInputEvent::FocusLost);
        input.begin_frame();
        assert!(input.keys.key("KeyW").released && !input.keys.key("KeyW").held);
        assert_eq!(
            input.button(button),
            MouseButtonState {
                released: true,
                ..MouseButtonState::default()
            }
        );
    }
}
