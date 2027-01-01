//! Keep terminal rendering, wheel input and workspace-local zoom in sync.
use super::*;
use crate::terminal::{colors::Settings as ColorSettings, theme::Themes};
use crate::terminal_metrics::Spacing;
use crate::{
    terminal_font::Font,
    terminal_font_measure::{measure, scale_factor},
};
use devet_storage::TerminalFont;
use serde_json::{Map, Number, Value};

#[derive(Default)]
pub(super) struct Zoom {
    base: Metrics,
    spacing: Spacing,
    scale: f64,
    wheel_enabled: bool,
}

fn terminal_colors(settings: &Map<String, Value>) -> ColorSettings {
    let defaults = ColorSettings::default();
    ColorSettings {
        minimum_contrast_ratio: settings
            .get("terminal.integrated.minimumContrastRatio")
            .and_then(Value::as_f64)
            .unwrap_or(defaults.minimum_contrast_ratio)
            .clamp(1., 21.),
        draw_bold_text_in_bright_colors: settings
            .get("terminal.integrated.drawBoldTextInBrightColors")
            .and_then(Value::as_bool)
            .unwrap_or(defaults.draw_bold_text_in_bright_colors),
    }
}

fn steps(delta: Wheel, remainder: &mut f64) -> f64 {
    match delta {
        Wheel::Lines(y) if y.is_finite() && y != 0. => {
            *remainder = 0.;
            y.signum()
        }
        Wheel::Pixels(y) if y.is_finite() && y != 0. => {
            let mut total = *remainder + y / 5.;
            if (total - total.round()).abs() <= 8. * f64::EPSILON {
                total = total.round();
            }
            *remainder = total.fract();
            total.trunc()
        }
        _ => 0.,
    }
}

impl App {
    pub(in crate::app) fn open_terminal_settings(&mut self) {
        self.dismiss_terminal_decorations();
        self.dismiss_terminal_profiles();
        self.dismiss_terminal_send();
        self.bottom.profiles.preferred = None;
        self.bottom.recent.limit = None;
        self.bottom.zoom = Zoom {
            scale: self.bottom.zoom.scale,
            ..Zoom::default()
        };
        for pane in self.ui.tools.panes {
            pane.set_font(Font::default());
        }
        self.bottom.wheel = Default::default();
        let reset_labels = std::mem::take(&mut self.bottom.labels) != labels::Settings::default();
        self.bottom.smooth_scrolling = false;
        self.bottom.sticky = Default::default();
        self.bottom.guidance.settings = Default::default();
        self.configure_terminal_bells(Default::default());
        self.bottom.slider = Default::default();
        self.set_terminal_notifications(false);
        self.reset_term_suggest_settings();
        self.reset_terminal_gestures();
        self.apply_terminal_metrics(Metrics::default());
        self.read_terminal_settings(true);
        if reset_labels && self.bottom.labels == labels::Settings::default() {
            self.terminal_tabs();
            self.term_frame();
        }
    }

    pub(in crate::app) fn reload_terminal_settings(&mut self) {
        self.read_terminal_settings(false);
    }

    pub(in crate::app) fn current_terminal_theme(&self) -> Themes {
        self.bottom.themes
    }
    pub(in crate::app) fn apply_terminal_theme(&mut self, themes: Themes) {
        self.apply_terminal_colors(self.bottom.colors, themes);
    }
    fn apply_terminal_colors(&mut self, colors: ColorSettings, themes: Themes) {
        if self.bottom.colors != colors || self.bottom.themes != themes {
            if self.bottom.themes != themes {
                self.bottom.themes = themes;
                for tab in &self.bottom.tabs {
                    tab.term.set_palette(themes.at(tab.in_editor));
                }
            }
            // Change the projection of live and frozen cells without
            // resizing the PTY or discarding a selection or scroll offset.
            self.bottom.colors = colors;
            self.term_frame();
        }
    }

    fn read_terminal_settings(&mut self, new_workspace: bool) {
        // A settings file being edited can temporarily be invalid. Keep
        // the last valid configuration without interrupting live shells.
        let Ok(settings) = devet_config::settings::load(&self.root) else {
            if new_workspace {
                // The previous workspace is not a valid fallback.
                self.configure_terminal_signals(Default::default(), true);
                self.apply_terminal_colors(ColorSettings::default(), Themes::default());
                for pane in self.ui.tools.panes {
                    pane.set_custom_glyphs(true);
                }
            }
            // Unlike display preferences, automatic input must not keep
            // sending an obsolete response when settings cannot be read.
            self.reconcile_auto_replies(&Default::default());
            self.set_terminal_notifications(false);
            return;
        };
        self.configure_terminal_signals(
            crate::terminal::bell::SignalSettings::load(&settings),
            new_workspace,
        );
        self.set_terminal_notifications(
            settings
                .get(notifications::SETTING)
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
        );
        // A redundant settings notification must not undo a live preview.
        if self.theme_picker.watching(&settings, self.host_theme) != Some(true) {
            let effective = self.host_theme.effective(&settings);
            let themes = self
                .theme_library
                .terminal(&effective)
                .unwrap_or_else(|error| {
                    self.status(format!("Cannot load color theme · {error}"));
                    if new_workspace {
                        Themes::from_settings(&effective)
                    } else {
                        self.bottom.themes
                    }
                });
            self.apply_terminal_colors(terminal_colors(&settings), themes);
        }
        // Both panes outlive their PTYs. Apply this to hidden panes as well
        // so moving a terminal or creating a split uses the current preference.
        let custom_glyphs = settings
            .get("terminal.integrated.customGlyphs")
            .and_then(Value::as_bool)
            .unwrap_or(true)
            && settings
                .get("terminal.integrated.gpuAcceleration")
                .and_then(Value::as_str)
                != Some("off");
        for pane in self.ui.tools.panes {
            pane.set_custom_glyphs(custom_glyphs);
        }
        self.configure_scrollback(&settings);
        self.configure_terminal_interaction(&settings);
        let rules =
            crate::terminal::auto_replies::Rules::from_setting(settings.get(auto_replies::SETTING));
        self.reconcile_auto_replies(&rules.unwrap_or_default());
        let modern = settings
            .get("workbench.experimental.modernUI")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        if self.bottom.slider.modern != modern {
            self.bottom.slider.modern = modern;
            self.end_terminal_slider_drag();
            self.term_frame();
        }
        self.configure_terminal_decorations(&settings);
        let labels = labels::Settings::load(&settings);
        self.term_suggest_settings(&settings);
        self.configure_terminal_guidance(&settings);
        self.configure_terminal_bells(crate::terminal::bell::Settings::load(&settings));
        if self.bottom.sticky.reload(&settings) {
            self.close_sticky_menu();
            self.term_frame();
        }
        let limit = settings
            .get("terminal.integrated.shellIntegration.history")
            .and_then(serde_json::Value::as_u64)
            .map(|value| value.min(1000) as usize)
            .unwrap_or(devet_storage::recent::DEFAULT_LIMIT);
        self.terminal_recent_limit(limit);
        if labels != self.bottom.labels {
            self.bottom.labels = labels;
            self.terminal_tabs();
            self.term_frame();
        }
        let number = |key: &str| settings.get(key).and_then(serde_json::Value::as_f64);
        let spacing = Spacing::load(&settings);
        let typeface = Font::load(&settings);
        let scale = scale_factor(self.bottom.zoom.scale);
        let base = measure(
            &typeface,
            number("terminal.integrated.fontSize").unwrap_or_else(|| Metrics::default().font),
            spacing,
            scale,
        );
        let enabled = settings
            .get("terminal.integrated.mouseWheelZoom")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        // A changed preference affects the next gesture. Don't interrupt
        // an animation in flight just because the settings file was saved.
        self.bottom.smooth_scrolling = settings
            .get("terminal.integrated.smoothScrolling")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let defaults = mouse::WheelSettings::default();
        let wheel = mouse::WheelSettings {
            normal: number("terminal.integrated.mouseWheelScrollSensitivity")
                .unwrap_or(defaults.normal),
            fast: number("terminal.integrated.fastScrollSensitivity").unwrap_or(defaults.fast),
        };
        let font_changed = base.font != self.bottom.zoom.base.font;
        let face_changed = self.ui.tools.panes[0].font() != typeface;
        let changed = font_changed || spacing != self.bottom.zoom.spacing || face_changed;
        if face_changed {
            for pane in self.ui.tools.panes {
                pane.set_font(typeface.clone());
            }
        }
        if changed || enabled != self.bottom.zoom.wheel_enabled || self.bottom.wheel != wheel {
            self.reset_terminal_gestures();
        }
        self.bottom.zoom = Zoom {
            base,
            spacing,
            scale,
            wheel_enabled: enabled,
        };
        self.bottom.wheel = wheel;
        if changed {
            // A spacing edit is independent of the per-window font zoom.
            // Only an explicit change to the base size replaces that zoom.
            let effective = if font_changed {
                base
            } else {
                measure(&typeface, self.bottom.metrics.font, spacing, scale)
            };
            self.apply_terminal_metrics(effective);
        }
    }

    pub(in crate::app) fn saved_terminal_font(&self) -> Option<TerminalFont> {
        let base = self.bottom.zoom.base.font;
        let size = self.bottom.metrics.font;
        if base == size {
            return None;
        }
        Some(TerminalFont {
            base: Number::from_f64(base)?,
            size: Number::from_f64(size)?,
        })
    }

    pub(in crate::app) fn restore_terminal_font(&mut self, saved: Option<TerminalFont>) {
        if let Some(font) = saved
            && font.base.as_f64() == Some(self.bottom.zoom.base.font)
            && let Some(size) = font.size.as_f64().filter(|v| (6.0..=100.).contains(v))
        {
            self.apply_terminal_metrics(self.terminal_metrics_at(size));
        }
    }

    fn terminal_metrics_at(&self, size: f64) -> Metrics {
        let zoom = &self.bottom.zoom;
        measure(
            &self.ui.tools.panes[0].font(),
            size,
            zoom.spacing,
            zoom.scale,
        )
    }

    pub(in crate::app) fn terminal_display_scale(&mut self, scale: f64) {
        let scale = scale_factor(scale);
        if scale == self.bottom.zoom.scale {
            return;
        }
        self.bottom.zoom.scale = scale;
        self.bottom.zoom.base = self.terminal_metrics_at(self.bottom.zoom.base.font);
        self.apply_terminal_metrics(self.terminal_metrics_at(self.bottom.metrics.font));
    }

    fn reset_terminal_gestures(&mut self) {
        for tab in &mut self.bottom.tabs {
            tab.mouse.reset_wheel();
            tab.zoom_remainder = 0.;
        }
    }

    fn apply_terminal_metrics(&mut self, metrics: Metrics) {
        if self.bottom.metrics == metrics {
            return;
        }
        self.close_terminal_menu();
        self.hide_term_suggest();
        self.hover_terminal_link(None);
        self.clear_term_selection();
        self.end_terminal_slider_drag();
        self.bottom.metrics = metrics;
        for tab in &mut self.bottom.tabs {
            tab.mouse.reset_wheel();
            tab.term.cancel_smooth_scroll();
            tab.navigation.clear();
            tab.flash = None;
        }
        for (side, pane) in self.ui.tools.panes.into_iter().enumerate() {
            pane.set_metrics(metrics);
            self.bottom.resize(side);
        }
        self.schedule_terminal_timeout();
        self.term_frame();
    }

    fn set_terminal_font(&mut self, size: f64) {
        let metrics = self.terminal_metrics_at(size);
        self.apply_terminal_metrics(metrics);
        self.status(format!("Terminal font size · {} px", metrics.font));
    }

    pub(in crate::app) fn zoom_terminal_font(&mut self, delta: f64) {
        if delta.is_finite() && delta != 0. {
            self.reset_terminal_gestures();
            self.set_terminal_font(self.bottom.metrics.font + delta);
        }
    }

    pub(in crate::app) fn reset_terminal_font(&mut self) {
        self.reset_terminal_gestures();
        self.set_terminal_font(Metrics::default().font);
    }

    pub(in crate::app) fn terminal_scroll_lines(&self, wheel: Wheel, alt: bool) -> f64 {
        self.bottom.wheel.lines(wheel, self.bottom.metrics, alt)
    }

    pub(in crate::app) fn terminal_zoom_modifier(&self, mods: Modifiers, platform: bool) -> bool {
        (platform || mods.control) && !mods.shift && !mods.alt && self.bottom.zoom.wheel_enabled
    }

    pub(in crate::app) fn terminal_wheel(
        &mut self,
        side: usize,
        point: (f64, f64),
        wheel: Wheel,
        mods: Modifiers,
        platform: bool,
    ) {
        let Some(index) = self.visible_terminal_index(side) else {
            return;
        };
        if self.terminal_zoom_modifier(mods, platform) {
            let delta = steps(wheel, &mut self.bottom.tabs[index].zoom_remainder);
            if delta != 0. {
                self.set_terminal_font(self.bottom.metrics.font + delta);
            }
            return;
        }
        let lines = self.terminal_scroll_lines(wheel, mods.alt);
        if lines != 0. {
            self.bottom.tabs[index].zoom_remainder = 0.;
            let smooth = self.bottom.smooth_scrolling && matches!(wheel, Wheel::Lines(_));
            self.apply_term_wheel(side, point, lines, mods, smooth);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn powerline_settings_reach_both_panes_and_obey_workspace_boundaries() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let a = first.path().join(".vscode/settings.json");
        let b = second.path().join(".vscode/settings.json");
        fs::create_dir(a.parent().unwrap()).unwrap();
        fs::create_dir(b.parent().unwrap()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, first.path());
        let enabled = |app: &App| app.ui.tools.panes.map(|p| p.custom_glyphs_enabled());
        assert_eq!(enabled(&app), [true; TERM_SIDES]);
        for (input, expected) in [
            (r#"{"terminal.integrated.customGlyphs": false,}"#, false),
            ("{", false),
            (r#"{"terminal.integrated.customGlyphs": "false"}"#, true),
            (
                r#"{"terminal.integrated.customGlyphs":true, "terminal.integrated.gpuAcceleration":"off"}"#,
                false,
            ),
            (r#"{"terminal.integrated.gpuAcceleration":"auto"}"#, true),
            (
                r#"{"terminal.integrated.customGlyphs":false,"terminal.integrated.gpuAcceleration":"on"}"#,
                false,
            ),
            (r#"{"terminal.integrated.gpuAcceleration":"on"}"#, true),
            (r#"{"terminal.integrated.customGlyphs": false}"#, false),
            (
                r#"{"[rust]":{"terminal.integrated.customGlyphs":false}}"#,
                true,
            ),
            (r#"{"terminal.integrated.customGlyphs": false}"#, false),
        ] {
            fs::write(&a, input).unwrap();
            app.reload_terminal_settings();
            assert_eq!(enabled(&app), [expected; TERM_SIDES], "{input}");
        }
        fs::write(&b, "{").unwrap();
        app.root = second.path().to_owned();
        app.open_terminal_settings();
        assert_eq!(enabled(&app), [true; TERM_SIDES]);
        assert!(app.bottom.tabs.is_empty());
    }

    #[test]
    fn terminal_color_settings_clamp_numbers_without_coercing_other_types() {
        let defaults = ColorSettings::default();
        assert_eq!(defaults.minimum_contrast_ratio, 4.5);
        assert!(defaults.draw_bold_text_in_bright_colors);
        assert_eq!(terminal_colors(&Map::new()), defaults);
        for (input, ratio) in [
            (serde_json::json!(-3), 1.),
            (serde_json::json!(1), 1.),
            (serde_json::json!(7.125), 7.125),
            (serde_json::json!(21), 21.),
            (serde_json::json!(50), 21.),
            (serde_json::json!("7"), 4.5),
            (Value::Bool(false), 4.5),
            (Value::Null, 4.5),
        ] {
            let mut settings = Map::new();
            settings.insert("terminal.integrated.minimumContrastRatio".into(), input);
            let bold = "terminal.integrated.drawBoldTextInBrightColors";
            settings.insert(bold.into(), Value::Bool(false));
            assert_eq!(
                terminal_colors(&settings),
                ColorSettings {
                    minimum_contrast_ratio: ratio,
                    draw_bold_text_in_bright_colors: false,
                }
            );
            settings.insert(bold.into(), Value::String("false".into()));
            assert_eq!(
                terminal_colors(&settings),
                ColorSettings {
                    minimum_contrast_ratio: ratio,
                    ..defaults
                }
            );
        }
    }

    #[test]
    fn colors_are_scoped_to_the_active_workspace_even_during_a_partial_save() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let a = first.path().join(".vscode/settings.json");
        let b = second.path().join(".vscode/settings.json");
        fs::create_dir(a.parent().unwrap()).unwrap();
        fs::create_dir(b.parent().unwrap()).unwrap();
        let jsonc = r#"{
            // Values for language-specific settings must not leak into the terminal.
            "terminal.integrated.minimumContrastRatio": 5.75,
            "terminal.integrated.drawBoldTextInBrightColors": false,
            "[rust]": { "terminal.integrated.minimumContrastRatio": 1 },
            "terminal": { "integrated": { "drawBoldTextInBrightColors": true } },
        }"#;
        fs::write(&a, jsonc).unwrap();
        fs::write(&b, "{").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, first.path());
        let expected = ColorSettings {
            minimum_contrast_ratio: 5.75,
            draw_bold_text_in_bright_colors: false,
        };
        app.open_terminal_settings();
        assert_eq!(app.bottom.colors, expected);
        assert_eq!(fs::read_to_string(&a).unwrap(), jsonc);
        fs::write(&a, "{").unwrap();
        app.reload_terminal_settings();
        assert_eq!(app.bottom.colors, expected);
        app.root = second.path().to_owned();
        app.open_terminal_settings();
        assert_eq!(app.bottom.colors, ColorSettings::default());
        fs::write(&b, r#"{"terminal.integrated.minimumContrastRatio": 1}"#).unwrap();
        app.reload_terminal_settings();
        assert_eq!(app.bottom.colors.minimum_contrast_ratio, 1.);
        assert!(app.bottom.colors.draw_bold_text_in_bright_colors);
        fs::remove_file(&b).unwrap();
        app.reload_terminal_settings();
        assert_eq!(app.bottom.colors, ColorSettings::default());
        assert!(app.bottom.tabs.is_empty());
    }

    #[test]
    fn color_only_reload_preserves_scrolled_selection_and_local_zoom() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(".vscode/settings.json");
        fs::create_dir(file.parent().unwrap()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.reload_terminal_settings();
        app.zoom_terminal_font(2.);
        let metrics = app.bottom.metrics;
        let buffer = crate::terminal::Buffer::from_ansi(
            2,
            20,
            12,
            b"\x1b[1;31mfirst\x1b[0m\r\nmiddle\r\nlast",
            40,
            3,
        );
        let mut selection = ui::TerminalSelection::with_metrics(
            buffer,
            Rect::default(),
            (15., 7.),
            Kind::Simple,
            metrics,
        );
        assert!(selection.scroll(1, (15., 7.)));
        selection.select_all();
        let text = selection.text();
        let html = selection.html().unwrap();
        let frame = selection.frame.clone();
        assert!(text.contains("first") && frame.scrollback > 0);
        app.bottom.selection = Some(selection);
        fs::write(
            &file,
            r#"{
            "terminal.integrated.minimumContrastRatio": 21,
            "terminal.integrated.drawBoldTextInBrightColors": false
        }"#,
        )
        .unwrap();
        app.reload_terminal_settings();
        assert_eq!(app.bottom.colors.minimum_contrast_ratio, 21.);
        assert!(!app.bottom.colors.draw_bold_text_in_bright_colors);
        assert_eq!(app.bottom.metrics, metrics);
        let selection = app.bottom.selection.as_mut().unwrap();
        assert_eq!(selection.frame, frame);
        assert_eq!(selection.text(), text);
        assert_eq!(selection.html().unwrap(), html);
    }

    #[test]
    fn zoom_distinguishes_notches_fractional_pixels_and_horizontal_scroll() {
        let mut rest = 0.;
        for _ in 0..9 {
            assert_eq!(steps(Wheel::Pixels(0.5), &mut rest), 0.);
        }
        assert_eq!(steps(Wheel::Pixels(0.5), &mut rest), 1.);
        for (wheel, expected) in [
            (Wheel::Lines(4.), 1.),
            (Wheel::Lines(-0.1), -1.),
            (Wheel::Pixels(4.), 0.),
            (Wheel::Lines(0.), 0.),
            (Wheel::Pixels(f64::NAN), 0.),
            (Wheel::Pixels(7.), 2.),
            (Wheel::Pixels(-7.), -1.),
            (Wheel::Pixels(-4.1), -1.),
        ] {
            assert_eq!(steps(wheel, &mut rest), expected);
        }
    }

    #[test]
    fn restored_zoom_uses_the_current_workspace_spacing() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join(".vscode/settings.json");
        fs::create_dir(settings.parent().unwrap()).unwrap();
        fs::write(
            &settings,
            r#"{"terminal.integrated.fontSize":17,"terminal.integrated.letterSpacing":-1}"#,
        )
        .unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.reload_terminal_settings();
        app.zoom_terminal_font(2.);
        let saved = app.saved_terminal_font();
        fs::write(&settings,r#"{"terminal.integrated.fontSize":17,"terminal.integrated.lineHeight":1.5,"terminal.integrated.letterSpacing":3}"#).unwrap();
        app.open_terminal_settings();
        let spacing = Spacing {
            line_height: 1.5,
            letter_spacing: 3.,
        };
        assert_eq!(app.bottom.metrics, Metrics::with_spacing(17., spacing));
        app.restore_terminal_font(saved);
        assert_eq!(app.bottom.metrics, Metrics::with_spacing(19., spacing));
        fs::write(&settings, "{").unwrap();
        app.open_terminal_settings();
        assert_eq!(app.bottom.metrics, Metrics::default());
        app.zoom_terminal_font(1.);
        assert_eq!(
            app.bottom.metrics,
            Metrics::new(Metrics::default().font + 1.)
        );
    }

    #[test]
    fn zoom_round_trips_locally_until_workspace_font_changes() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join(".vscode/settings.json");
        std::fs::create_dir(settings.parent().unwrap()).unwrap();
        let config = r#"{"terminal.integrated.fontSize": 17.5}"#;
        std::fs::write(&settings, config).unwrap();
        let store = devet_storage::Store::at(dir.path().join("private"));
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.store = Some(store.clone());
        app.reload_terminal_settings();
        app.cmd("termFontZoomIn").unwrap();
        app.remember_checked().unwrap();
        let restored = || {
            let win = WindowApp::new();
            let mut app = create(&win, dir.path());
            app.store = Some(store.clone());
            app.reload_terminal_settings();
            app.restore(false);
            app.bottom.metrics.font
        };
        assert_eq!(restored(), 18.5);
        assert_eq!(std::fs::read_to_string(&settings).unwrap(), config);
        std::fs::write(&settings, r#"{"terminal.integrated.fontSize": 21}"#).unwrap();
        assert_eq!(restored(), 21.);
        app.reload_terminal_settings();
        app.cmd("termFontZoomOut").unwrap();
        assert_eq!(app.bottom.metrics.font, 20.);
        app.cmd("termFontZoomReset").unwrap();
        assert_eq!(app.bottom.metrics, Metrics::default());
        assert!(app.bottom.tabs.is_empty());
    }
}
