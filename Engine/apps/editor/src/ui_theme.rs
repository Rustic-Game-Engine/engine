use eframe::egui;

/// Use egui's built-in theme and widget defaults, as in the egui demo.
pub fn apply(context: &egui::Context) {
    context.set_style_of(egui::Theme::Dark, egui::Style::default());
    context.set_style_of(
        egui::Theme::Light,
        egui::Style {
            visuals: egui::Visuals::light(),
            ..Default::default()
        },
    );
}

pub fn workspace<R>(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    // Dock panes are transparent. Paint the standard panel background beneath
    // them instead of exposing eframe's dark clear color in light mode.
    egui::CentralPanel::default().show(ui, add_contents)
}

pub fn section(ui: &mut egui::Ui, title: &str, detail: impl Into<egui::WidgetText>) {
    ui.horizontal(|ui| {
        ui.strong(title);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(detail);
        });
    });
}

pub fn property_table<R>(
    ui: &mut egui::Ui,
    id: impl egui::AsIdSalt,
    add_rows: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    ui.push_id(id, |ui| {
        egui::Grid::new("properties")
            .num_columns(2)
            .striped(true)
            .show(ui, add_rows)
            .inner
    })
    .inner
}

pub fn property_row<R>(
    ui: &mut egui::Ui,
    label: impl Into<egui::WidgetText>,
    add_value: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let label_width = ui.max_rect().intersect(ui.clip_rect()).width().max(0.0) * 0.4;
    ui.vertical(|ui| {
        ui.set_width(label_width);
        ui.add(egui::Label::new(label).wrap());
    });
    let value = ui
        .vertical(|ui| {
            let width = ui
                .available_width()
                .min(ui.clip_rect().right() - ui.cursor().left())
                .max(0.0);
            ui.set_width(width);
            let spacing = ui.spacing();
            let slider_width = (width - spacing.interact_size.x - spacing.item_spacing.x)
                .max(spacing.interact_size.y);
            ui.spacing_mut().slider_width = spacing.slider_width.min(slider_width);
            add_value(ui)
        })
        .inner;
    ui.end_row();
    value
}

pub fn property_widget(
    ui: &mut egui::Ui,
    label: impl Into<egui::WidgetText>,
    widget: impl egui::Widget,
) -> egui::Response {
    property_row(ui, label, |ui| ui.add(widget))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_values_align_and_remain_editable_when_the_pane_narrows() {
        let context = egui::Context::default();
        let mut enabled = false;
        let mut amount = 0.5;
        let mut frame = |width, events| {
            let mut positions = [egui::Rect::NOTHING; 3];
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        property_table(ui, "example", |ui| {
                            positions[0] =
                                property_row(ui, "Name", |ui| ui.label("Example entity").rect);
                            positions[1] = property_widget(
                                ui,
                                "Enable scene environment",
                                egui::Checkbox::new(&mut enabled, ""),
                            )
                            .rect;
                            positions[2] = property_widget(
                                ui,
                                "Intensity",
                                egui::Slider::new(&mut amount, 0.0..=1.0),
                            )
                            .rect;
                        });
                    });
                },
            );
            output.textures_delta.clear();
            positions
        };

        for width in [420.0, 220.0] {
            frame(width, vec![]);
            let [name, checkbox, slider] = frame(width, vec![]);
            assert!((name.left() - checkbox.left()).abs() < 1.0);
            assert!((slider.left() - checkbox.left()).abs() < 1.0);
            assert!(name.bottom() < checkbox.top());
            assert!(checkbox.right() < width);
            assert!(
                slider.right() <= width,
                "slider {slider:?} at width {width}"
            );
        }
        let position = frame(220.0, vec![])[1].center();
        let click = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            220.0,
            vec![egui::Event::PointerMoved(position), click(true)],
        );
        frame(220.0, vec![click(false)]);
        assert!(enabled);
    }

    #[test]
    fn workspace_background_tracks_theme_changes() {
        let context = egui::Context::default();
        apply(&context);
        for theme in [egui::Theme::Dark, egui::Theme::Light, egui::Theme::Dark] {
            context.set_theme(theme);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
            let mut output = context.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    egui::Panel::top("toolbar").show(ui, |ui| {
                        ui.label("View");
                    });
                    let remaining = ui.available_rect_before_wrap();
                    let response = workspace(ui, |ui| {
                        ui.label("Inspector");
                    });
                    assert_eq!(response.response.rect, remaining);
                },
            );
            output.textures_delta.clear();
            let background = theme.default_visuals().panel_fill;
            assert!(
                output.shapes.iter().any(|shape| {
                    matches!(&shape.shape, egui::Shape::Rect(rect)
                    if rect.fill == background && rect.rect.contains(screen.center()))
                }),
                "the dock workspace must paint the {theme:?} panel background"
            );
        }
    }
}
