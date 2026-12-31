//! Embedded Lucide interface icons shared by the editor and project manager.

use eframe::egui;

/// Registers image loaders for the embedded SVG interface assets.
pub fn install_loaders(context: &egui::Context) {
    egui_extras::install_image_loaders(context);
}

/// A bundled interface icon; script-language branding uses its existing assets.
#[derive(Clone, Copy)]
pub enum Icon {
    Move3d,
    Mountain,
    Rotate3d,
    Scaling,
    Folder,
    Globe,
    Sun,
    Sunrise,
    Cloud,
    CloudFog,
    Wind,
    Map,
    Image,
    Box,
    Boxes,
    Cuboid,
    Layers2,
    Cylinder,
    Pill,
    Cone,
    Donut,
    RectangleHorizontal,
    Triangle,
    Video,
    Lightbulb,
    Flashlight,
    SwatchBook,
    Crosshair,
    Volleyball,
    SunDim,
    Group,
    Route,
    Sparkles,
    Zap,
    Radio,
    Component,
    Ribbon,
    Magnet,
    Scan,
    MoveRight,
    Sticker,
    CloudRain,
    Droplet,
    ThermometerSun,
    LampCeiling,
    Trees,
    Eraser,
    PanelsTopLeft,
    Aperture,
    Activity,
    SlidersHorizontal,
    SquareDashed,
    VideoOff,
    MonitorUp,
    ScanEye,
    FileMusic,
    FileCog,
    FileText,
    Play,
    Square,
    Pause,
    StepForward,
    Circle,
    ChevronDown,
    Plus,
    X,
    Maximize,
    Minus,
}

impl Icon {
    /// Returns the embedded SVG, without accessing the network.
    pub fn source(self) -> egui::ImageSource<'static> {
        match self {
            Self::Move3d => egui::include_image!("../../../assets/icons/lucide/move-3d.svg"),
            Self::Mountain => egui::include_image!("../../../assets/icons/lucide/mountain.svg"),
            Self::Rotate3d => egui::include_image!("../../../assets/icons/lucide/rotate-3d.svg"),
            Self::Scaling => egui::include_image!("../../../assets/icons/lucide/scaling.svg"),
            Self::Folder => egui::include_image!("../../../assets/icons/lucide/folder.svg"),
            Self::Globe => egui::include_image!("../../../assets/icons/lucide/globe.svg"),
            Self::Sun => egui::include_image!("../../../assets/icons/lucide/sun.svg"),
            Self::Sunrise => egui::include_image!("../../../assets/icons/lucide/sunrise.svg"),
            Self::Cloud => egui::include_image!("../../../assets/icons/lucide/cloud.svg"),
            Self::CloudFog => egui::include_image!("../../../assets/icons/lucide/cloud-fog.svg"),
            Self::Wind => egui::include_image!("../../../assets/icons/lucide/wind.svg"),
            Self::Map => egui::include_image!("../../../assets/icons/lucide/map.svg"),
            Self::Image => egui::include_image!("../../../assets/icons/lucide/image.svg"),
            Self::Box => egui::include_image!("../../../assets/icons/lucide/box.svg"),
            Self::Boxes => egui::include_image!("../../../assets/icons/lucide/boxes.svg"),
            Self::Cuboid => egui::include_image!("../../../assets/icons/lucide/cuboid.svg"),
            Self::Layers2 => egui::include_image!("../../../assets/icons/lucide/layers-2.svg"),
            Self::Cylinder => egui::include_image!("../../../assets/icons/lucide/cylinder.svg"),
            Self::Pill => egui::include_image!("../../../assets/icons/lucide/pill.svg"),
            Self::Cone => egui::include_image!("../../../assets/icons/lucide/cone.svg"),
            Self::Donut => egui::include_image!("../../../assets/icons/lucide/donut.svg"),
            Self::RectangleHorizontal => {
                egui::include_image!("../../../assets/icons/lucide/rectangle-horizontal.svg")
            }
            Self::Triangle => egui::include_image!("../../../assets/icons/lucide/triangle.svg"),
            Self::Video => egui::include_image!("../../../assets/icons/lucide/video.svg"),
            Self::Lightbulb => egui::include_image!("../../../assets/icons/lucide/lightbulb.svg"),
            Self::Flashlight => egui::include_image!("../../../assets/icons/lucide/flashlight.svg"),
            Self::SwatchBook => {
                egui::include_image!("../../../assets/icons/lucide/swatch-book.svg")
            }
            Self::Crosshair => egui::include_image!("../../../assets/icons/lucide/crosshair.svg"),
            Self::Volleyball => egui::include_image!("../../../assets/icons/lucide/volleyball.svg"),
            Self::SunDim => egui::include_image!("../../../assets/icons/lucide/sun-dim.svg"),
            Self::Group => egui::include_image!("../../../assets/icons/lucide/group.svg"),
            Self::Route => egui::include_image!("../../../assets/icons/lucide/route.svg"),
            Self::Sparkles => egui::include_image!("../../../assets/icons/lucide/sparkles.svg"),
            Self::Zap => egui::include_image!("../../../assets/icons/lucide/zap.svg"),
            Self::Radio => egui::include_image!("../../../assets/icons/lucide/radio.svg"),
            Self::Component => egui::include_image!("../../../assets/icons/lucide/component.svg"),
            Self::Ribbon => egui::include_image!("../../../assets/icons/lucide/ribbon.svg"),
            Self::Magnet => egui::include_image!("../../../assets/icons/lucide/magnet.svg"),
            Self::Scan => egui::include_image!("../../../assets/icons/lucide/scan.svg"),
            Self::MoveRight => egui::include_image!("../../../assets/icons/lucide/move-right.svg"),
            Self::Sticker => egui::include_image!("../../../assets/icons/lucide/sticker.svg"),
            Self::CloudRain => egui::include_image!("../../../assets/icons/lucide/cloud-rain.svg"),
            Self::Droplet => egui::include_image!("../../../assets/icons/lucide/droplet.svg"),
            Self::ThermometerSun => {
                egui::include_image!("../../../assets/icons/lucide/thermometer-sun.svg")
            }
            Self::LampCeiling => {
                egui::include_image!("../../../assets/icons/lucide/lamp-ceiling.svg")
            }
            Self::Trees => egui::include_image!("../../../assets/icons/lucide/trees.svg"),
            Self::Eraser => egui::include_image!("../../../assets/icons/lucide/eraser.svg"),
            Self::PanelsTopLeft => {
                egui::include_image!("../../../assets/icons/lucide/panels-top-left.svg")
            }
            Self::Aperture => egui::include_image!("../../../assets/icons/lucide/aperture.svg"),
            Self::Activity => egui::include_image!("../../../assets/icons/lucide/activity.svg"),
            Self::SlidersHorizontal => {
                egui::include_image!("../../../assets/icons/lucide/sliders-horizontal.svg")
            }
            Self::SquareDashed => {
                egui::include_image!("../../../assets/icons/lucide/square-dashed.svg")
            }
            Self::VideoOff => egui::include_image!("../../../assets/icons/lucide/video-off.svg"),
            Self::MonitorUp => egui::include_image!("../../../assets/icons/lucide/monitor-up.svg"),
            Self::ScanEye => egui::include_image!("../../../assets/icons/lucide/scan-eye.svg"),
            Self::FileMusic => egui::include_image!("../../../assets/icons/lucide/file-music.svg"),
            Self::FileCog => egui::include_image!("../../../assets/icons/lucide/file-cog.svg"),
            Self::FileText => egui::include_image!("../../../assets/icons/lucide/file-text.svg"),
            Self::Play => egui::include_image!("../../../assets/icons/lucide/play.svg"),
            Self::Square => egui::include_image!("../../../assets/icons/lucide/square.svg"),
            Self::Pause => egui::include_image!("../../../assets/icons/lucide/pause.svg"),
            Self::StepForward => {
                egui::include_image!("../../../assets/icons/lucide/step-forward.svg")
            }
            Self::Circle => egui::include_image!("../../../assets/icons/lucide/circle.svg"),
            Self::ChevronDown => {
                egui::include_image!("../../../assets/icons/lucide/chevron-down.svg")
            }
            Self::Plus => egui::include_image!("../../../assets/icons/lucide/plus.svg"),
            Self::X => egui::include_image!("../../../assets/icons/lucide/x.svg"),
            Self::Maximize => egui::include_image!("../../../assets/icons/lucide/maximize.svg"),
            Self::Minus => egui::include_image!("../../../assets/icons/lucide/minus.svg"),
        }
    }

    /// Uses a white SVG stroke so image tint matches the UI foreground.
    pub fn image(self, color: egui::Color32, size: f32) -> egui::Image<'static> {
        egui::Image::new(self.source())
            .fit_to_exact_size(egui::vec2(size, size))
            .tint(color)
    }

    /// Keeps the text label available to accessibility tools.
    pub fn button(self, label: &str) -> egui::Button<'static> {
        egui::Button::image_and_text(self.image(egui::Color32::WHITE, 16.0), label.to_owned())
            .image_tint_follows_text_color(true)
    }
}
