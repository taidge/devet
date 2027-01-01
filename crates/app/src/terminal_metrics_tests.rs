use super::*;
use serde_json::json;

fn spacing(line_height: f64, letter_spacing: f64) -> Spacing {
    Spacing {
        line_height,
        letter_spacing,
    }
}

fn load(settings: Value) -> Spacing {
    Spacing::load(settings.as_object().unwrap())
}

#[test]
fn unconfigured_monospace_metrics_keep_the_original_cell_dimensions() {
    assert_eq!(Spacing::default(), spacing(1., 0.));
    assert_eq!(load(json!({})), Spacing::default());
    assert_eq!(
        Metrics::default(),
        Metrics::new(if cfg!(target_os = "macos") { 12. } else { 14. })
    );
    for font in [6., 12., 14., 17.5, 21., 28., 100.] {
        let m = Metrics::new(font);
        assert_eq!(m, Metrics::with_spacing(font, Spacing::default()));
        assert_eq!(m.cw, font * 1126. / 2048.);
        assert_eq!(m.rh, (font * 20. / 14.).round());
    }
}

#[test]
fn numeric_settings_are_independent_and_rounded_only_where_needed() {
    for (factor, pixels, expected) in [
        (1.33, 2.49, spacing(1.33, 2.)),
        (1.25, -2.5, spacing(1.25, -3.)),
        (0., 3.5, spacing(1., 4.)),
        (-1., -0.49, spacing(1., 0.)),
        (0.01, -888., spacing(0.5, -100.)),
        (1000., 201., spacing(10., 100.)),
    ] {
        let actual = load(json!({
            "terminal.integrated.lineHeight": factor,
            "terminal.integrated.letterSpacing": pixels,
        }));
        assert_eq!(actual, expected);
    }
    assert_eq!(
        load(json!({
            "terminal.integrated.lineHeight": "2",
            "terminal.integrated.letterSpacing": null,
            "editor.lineHeight": 32,
            "editor.letterSpacing": 3
        })),
        Spacing::default()
    );
    assert_eq!(
        load(json!({
            "terminal.integrated.lineHeight": false,
            "terminal.integrated.letterSpacing": 5,
        })),
        spacing(1., 5.)
    );
    assert_eq!(
        load(json!({
            "terminal.integrated.lineHeight": 2,
            "terminal.integrated.letterSpacing": [4],
        })),
        spacing(2., 0.)
    );
}

#[test]
fn zoom_scales_the_base_row_but_keeps_absolute_letter_spacing() {
    let s = spacing(1.25, 2.);
    for (font, expected_height) in [
        (6., 11.),
        (12., 21.),
        (14., 25.),
        (17.5, 31.),
        (28., 50.),
        (100., 178.),
    ] {
        let m = Metrics::with_spacing(font, s);
        assert_eq!(m.rh, expected_height);
        assert_eq!(m.cw, Metrics::new(font).cw + 2.);
        let compact = Metrics::with_spacing(font, spacing(0.5, -100.));
        assert_eq!(compact.rh, font.ceil());
        assert_eq!(compact.cw, 1.);
    }
    let original = Metrics::new(14.);
    let expanded = Metrics::with_spacing(14., spacing(1.5, 2.));
    let bounds = Rect {
        x: 0.,
        y: 0.,
        width: 828.,
        height: 612.,
    };
    assert_eq!(original.grid(bounds), (30, 103));
    assert_eq!(expanded.grid(bounds), (20, 82));
}

#[test]
fn invalid_or_extreme_metrics_stay_finite_and_preserve_pty_limits() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            Metrics::with_spacing(bad, spacing(bad, bad)),
            Metrics::new(14.)
        );
    }
    let big = Metrics::with_spacing(f64::MAX, spacing(f64::MAX, f64::MAX));
    assert_eq!(big.font, 100.);
    assert_eq!(big.cw, Metrics::new(100.).cw + 100.);
    assert_eq!(big.rh, 1430.);
    let small = Metrics::with_spacing(-f64::MAX, spacing(f64::MIN_POSITIVE, -f64::MAX));
    assert_eq!(
        small,
        Metrics {
            font: 6.,
            cw: 1.,
            letter_spacing: 1. - 6. * 1126. / 2048.,
            rh: 6.
        }
    );
    for m in [small, big] {
        for extent in [f64::NAN, f64::NEG_INFINITY, -10., 0., 1.] {
            assert_eq!(
                m.grid(Rect {
                    x: 0.,
                    y: 0.,
                    width: extent,
                    height: extent
                }),
                (2, 10)
            );
        }
        for extent in [f64::MAX, f64::INFINITY] {
            assert_eq!(
                m.grid(Rect {
                    x: 0.,
                    y: 0.,
                    width: extent,
                    height: extent
                }),
                (200, 500)
            );
        }
    }
}

#[test]
fn grid_edges_and_mouse_hit_testing_agree_across_zoom_and_horizontal_scroll() {
    for (font, s) in [
        (6., spacing(0.5, -20.)),
        (12., spacing(1., 0.)),
        (14., spacing(1.35, 1.7)),
        (17.5, spacing(0.9, -2.)),
        (100., spacing(10., 100.)),
    ] {
        let m = Metrics::with_spacing(font, s);
        let bounds = Rect {
            x: 85.5,
            y: 40.25,
            width: 28. + m.cw * 40.,
            height: 12. + m.rh * 12.,
        };
        assert_eq!(m.grid(bounds), (12, 40));
        assert_eq!(
            m.grid(Rect {
                width: bounds.width - 0.01,
                height: bounds.height - 0.01,
                ..bounds
            }),
            (11, 39)
        );
        let x = bounds.x + 14. + 9. * m.cw;
        let y = bounds.y + 6. + 3. * m.rh;
        assert_eq!(m.mouse_cell(bounds, (x - 0.01, y - 0.01), 12, 40), (2, 8));
        assert_eq!(m.mouse_cell(bounds, (x, y), 12, 40), (3, 9));
        let shifted = Rect {
            x: bounds.x - 8. * m.cw,
            ..bounds
        };
        assert_eq!(m.mouse_cell(shifted, (x, y), 12, 40), (3, 17));
        assert_eq!(m.mouse_cell(bounds, (bounds.x, bounds.y), 12, 40), (0, 0));
        let outside = (bounds.x + bounds.width, bounds.y + bounds.height);
        assert_eq!(m.mouse_cell(bounds, outside, 12, 40), (11, 39));
        assert_eq!(m.mouse_cell(bounds, outside, 0, 0), (0, 0));
    }
}
