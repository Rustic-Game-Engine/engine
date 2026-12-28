//! Poll on the window thread. All connected pads share one set of digital keys.
use gilrs::{Button, Gilrs};
use std::cell::RefCell;
use std::collections::BTreeSet;

thread_local! {
    static PADS: RefCell<Option<Gilrs>> = RefCell::new(Gilrs::new().ok());
}

const BUTTONS: &[(Button, &str)] = &[
    (Button::South, "GamepadSouth"),
    (Button::East, "GamepadEast"),
    (Button::West, "GamepadWest"),
    (Button::North, "GamepadNorth"),
    (Button::LeftTrigger, "GamepadLeftBumper"),
    (Button::RightTrigger, "GamepadRightBumper"),
    (Button::LeftTrigger2, "GamepadLeftTrigger"),
    (Button::RightTrigger2, "GamepadRightTrigger"),
    (Button::Select, "GamepadSelect"),
    (Button::Start, "GamepadStart"),
    (Button::LeftThumb, "GamepadLeftStick"),
    (Button::RightThumb, "GamepadRightStick"),
    (Button::DPadUp, "GamepadDPadUp"),
    (Button::DPadDown, "GamepadDPadDown"),
    (Button::DPadLeft, "GamepadDPadLeft"),
    (Button::DPadRight, "GamepadDPadRight"),
];

pub fn is_button_key(key: &str) -> bool {
    BUTTONS.iter().any(|&(_, name)| name == key)
}

pub fn held_keys() -> BTreeSet<String> {
    PADS.with_borrow_mut(|pads| {
        let mut keys = BTreeSet::new();
        if let Some(pads) = pads {
            while pads.next_event().is_some() {}
            for (_, pad) in pads.gamepads() {
                for &(button, key) in BUTTONS {
                    if pad.is_pressed(button) {
                        keys.insert(key.to_owned());
                    }
                }
            }
        }
        keys
    })
}
