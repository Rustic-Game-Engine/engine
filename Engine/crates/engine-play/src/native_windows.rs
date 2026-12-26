//! Script window settings and the exchange between simulation and the desktop event loop.

use std::collections::BTreeMap;

use engine_world::SceneId;
use serde::{Deserialize, Serialize};

pub type GameWindowId = u32;
pub const PRIMARY_WINDOW: GameWindowId = 0;

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum WindowMode {
    #[default]
    Windowed,
    BorderlessWindowed,
    Fullscreen,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowOptions {
    pub mode: WindowMode,
    pub aspect_ratio: Option<f64>,
    pub min_size: Option<[u32; 2]>,
    pub max_size: Option<[u32; 2]>,
    pub span_displays: bool,
}

impl WindowOptions {
    pub(crate) fn updated(self, value: &serde_json::Value) -> Result<Self, String> {
        // Lua/Luau and PHP serialize their empty table/array as a JSON array.
        if value.as_array().is_some_and(Vec::is_empty) {
            return Ok(self);
        }
        let object = value
            .as_object()
            .ok_or("window options must be an object")?;
        let mut options = self;
        for (name, value) in object {
            match name.as_str() {
                "mode" => {
                    options.mode = serde_json::from_value(value.clone())
                        .map_err(|_| "mode must be windowed, borderlessWindowed, or fullscreen")?;
                }
                "aspectRatio" => {
                    options.aspect_ratio = if value == false {
                        None
                    } else {
                        let [width, height]: [f64; 2] = serde_json::from_value(value.clone())
                            .map_err(|_| "aspectRatio must be [width, height] or false")?;
                        let aspect = width / height;
                        if width <= 0.0 || height <= 0.0 || !(1.0 / 32.0..=32.0).contains(&aspect) {
                            return Err(
                                "aspectRatio must be positive and between 1:32 and 32:1".into()
                            );
                        }
                        Some(aspect)
                    };
                }
                "minSize" => options.min_size = parse_size(value)?,
                "maxSize" => options.max_size = parse_size(value)?,
                "spanDisplays" => {
                    options.span_displays =
                        value.as_bool().ok_or("spanDisplays must be a boolean")?;
                }
                _ => return Err(format!("unknown window option `{name}`")),
            }
        }
        if let (Some([min_width, min_height]), Some([max_width, max_height])) =
            (options.min_size, options.max_size)
            && (min_width > max_width || min_height > max_height)
        {
            return Err("minSize must fit within maxSize".into());
        }
        if let Some(aspect) = options.aspect_ratio {
            let [min_width, min_height] = options.min_size.unwrap_or([1, 1]).map(f64::from);
            let [max_width, max_height] = options.max_size.unwrap_or([u32::MAX; 2]).map(f64::from);
            if (min_width / aspect).max(min_height) > (max_width / aspect).min(max_height) {
                return Err("the aspect ratio must fit between minSize and maxSize".into());
            }
        }
        Ok(options)
    }
}

fn parse_size(value: &serde_json::Value) -> Result<Option<[u32; 2]>, String> {
    if value == false {
        return Ok(None);
    }
    let size: [u32; 2] = serde_json::from_value(value.clone())
        .map_err(|_| "window size must be [width, height] or false")?;
    if !size.iter().all(|dimension| (1..=32768).contains(dimension)) {
        return Err("window dimensions must be between 1 and 32768 logical pixels".into());
    }
    Ok(Some(size))
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowView {
    pub scene: String,
    pub options: WindowOptions,
    pub default_aspect: Option<f64>,
    pub minimize_request: Option<(u64, bool)>,
}

impl WindowView {
    pub fn aspect_override(&self) -> Option<f64> {
        self.options
            .aspect_ratio
            .or(self.default_aspect.filter(|_| !self.options.span_displays))
    }

    pub fn aspect(&self, [width, height]: [u32; 2]) -> f64 {
        self.aspect_override()
            .unwrap_or_else(|| f64::from(width.max(1)) / f64::from(height.max(1)))
    }
}

#[derive(Default)]
pub(crate) struct WindowState {
    pub secondary: BTreeMap<GameWindowId, String>,
    pub settings: BTreeMap<Option<SceneId>, WindowOptions>,
    pub minimize_requests: BTreeMap<GameWindowId, (u64, bool)>,
    pub close_game: bool,
    next_window: GameWindowId,
    next_request: u64,
}

impl WindowState {
    pub fn open(&mut self, scene: String) -> Result<GameWindowId, String> {
        if self.secondary.len() >= 8 {
            return Err("a game can open up to eight secondary windows".into());
        }
        self.next_window = self
            .next_window
            .checked_add(1)
            .ok_or("window IDs exhausted")?;
        self.secondary.insert(self.next_window, scene);
        Ok(self.next_window)
    }

    pub fn minimize(&mut self, id: GameWindowId, minimized: bool) {
        self.next_request = self.next_request.wrapping_add(1);
        self.minimize_requests
            .insert(id, (self.next_request, minimized));
    }

    pub fn close(&mut self, id: GameWindowId) -> Option<String> {
        self.minimize_requests.remove(&id);
        if id == PRIMARY_WINDOW {
            self.close_game = true;
        }
        self.secondary.remove(&id)
    }

    pub fn secondary_id(&self, scene: &str) -> Option<GameWindowId> {
        self.secondary
            .iter()
            .find_map(|(id, current)| (current == scene).then_some(*id))
    }

    #[cfg(feature = "native")]
    pub fn views(
        &self,
        active: Option<&str>,
        primary_aspect: Option<f64>,
        scene_id: impl Fn(&str) -> Option<SceneId>,
    ) -> BTreeMap<GameWindowId, WindowView> {
        std::iter::once((PRIMARY_WINDOW, active.unwrap_or_default()))
            .chain(
                self.secondary
                    .iter()
                    .map(|(id, scene)| (*id, scene.as_str())),
            )
            .map(|(id, scene)| {
                (
                    id,
                    WindowView {
                        scene: scene.into(),
                        options: self
                            .settings
                            .get(&scene_id(scene))
                            .copied()
                            .unwrap_or_default(),
                        default_aspect: if id == PRIMARY_WINDOW {
                            primary_aspect
                        } else {
                            None
                        },
                        minimize_request: self.minimize_requests.get(&id).copied(),
                    },
                )
            })
            .collect()
    }
}

/// Desktop event-loop feedback for one window.
#[cfg(feature = "native")]
#[derive(Default)]
pub struct WindowFeedback {
    pub scene: String,
    pub extent: [u32; 2],
    pub input: Vec<crate::window_input::WindowInputEvent>,
    pub pointer: Vec<crate::pointer_input::PointerEvent>,
    pub reset_pointer: bool,
    pub closed: bool,
}

/// Native render targets and presentation textures both use RGBA8. Only the
/// editor protocol needs BGRA8, so convert at that boundary.
#[cfg(feature = "native")]
#[derive(Clone)]
pub struct RgbaFrame {
    pub sequence: u64,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub pixels: Vec<u8>,
}

#[cfg(feature = "native")]
fn swap_red_blue(mut pixels: Vec<u8>) -> Vec<u8> {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    pixels
}

#[cfg(feature = "native")]
impl From<RgbaFrame> for crate::BgraFrame {
    fn from(frame: RgbaFrame) -> Self {
        Self {
            sequence: frame.sequence,
            width: frame.width,
            height: frame.height,
            stride_bytes: frame.stride_bytes,
            pixels: swap_red_blue(frame.pixels),
        }
    }
}

#[cfg(feature = "native")]
impl From<crate::BgraFrame> for RgbaFrame {
    fn from(frame: crate::BgraFrame) -> Self {
        Self {
            sequence: frame.sequence,
            width: frame.width,
            height: frame.height,
            stride_bytes: frame.stride_bytes,
            pixels: swap_red_blue(frame.pixels),
        }
    }
}

/// Shared by the native host and authenticated simulation. Each window retains
/// at most one unread frame and only the latest resize and keyboard state.
#[cfg(feature = "native")]
#[derive(Default)]
pub struct WindowExchange {
    /// Packaged launchers only consume control replies. Editor previews need pixels too.
    pub native_presentation_only: bool,
    pub views: BTreeMap<GameWindowId, WindowView>,
    pub frames: BTreeMap<GameWindowId, RgbaFrame>,
    pub feedback: BTreeMap<GameWindowId, WindowFeedback>,
    pub errors: Vec<String>,
}
