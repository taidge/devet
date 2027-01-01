//! Native vector paths for the terminal's private-use Powerline symbols.
use glory::render::{
    GraphicFit, GraphicPoint, GraphicProps, GraphicStroke, MAX_GRAPHIC_COORDINATE,
    PathCommand::{self, Close, Cubic, Line, Move},
    StrokeCap,
    style::Color,
};

pub(super) fn drawing(ch: char, width: f64, height: f64, color: Color) -> GraphicProps {
    if ![width, height]
        .into_iter()
        .all(|n| n.is_finite() && (0.000001..=MAX_GRAPHIC_COORDINATE).contains(&n))
    {
        return GraphicProps::default();
    }
    // Resolve mirrored pairs in the same cell-local coordinate system.
    // The graphic viewport clips the outer half of strokes at cell edges.
    let mirror = matches!(
        ch,
        '\u{e0b2}'
            | '\u{e0b3}'
            | '\u{e0b6}'
            | '\u{e0b7}'
            | '\u{e0ba}'
            | '\u{e0bb}'
            | '\u{e0bd}'
            | '\u{e0be}'
            | '\u{e0d4}'
    );
    let p = |x: f64, y: f64| {
        GraphicPoint::new(
            if mirror { width - width * x } else { width * x },
            height * y,
        )
    };
    let stroke = matches!(
        ch,
        '\u{e0b1}'
            | '\u{e0b3}'
            | '\u{e0b5}'
            | '\u{e0b7}'
            | '\u{e0b9}'
            | '\u{e0bb}'
            | '\u{e0bd}'
            | '\u{e0bf}'
    );
    let commands = match ch {
        '\u{e0b0}'..='\u{e0b3}' => {
            let mut path = Vec::with_capacity(4);
            path.extend([Move(p(0., 0.)), Line(p(1., 0.5)), Line(p(0., 1.))]);
            if !stroke {
                path.push(Close);
            }
            path
        }
        '\u{e0b4}'..='\u{e0b7}' => {
            let (edge, peak, ctrl, tangent, dy) = if stroke {
                (0.2, 0.78, 0.422, 0.8, 0.326)
            } else {
                (0., 1., 0.552, 1., 0.276)
            };
            let mut path = Vec::with_capacity(4);
            path.extend([
                Move(p(edge, 0.)),
                Cubic {
                    first: p(ctrl, 0.),
                    second: p(tangent, 0.5 - dy),
                    end: p(peak, 0.5),
                },
                Cubic {
                    first: p(tangent, 0.5 + dy),
                    second: p(ctrl, 1.),
                    end: p(edge, 1.),
                },
            ]);
            if !stroke {
                path.push(Close);
            }
            path
        }
        '\u{e0b8}' | '\u{e0ba}' => vec![Move(p(0., 0.)), Line(p(1., 1.)), Line(p(0., 1.)), Close],
        '\u{e0bc}' | '\u{e0be}' => vec![Move(p(0., 0.)), Line(p(1., 0.)), Line(p(0., 1.)), Close],
        '\u{e0b9}' | '\u{e0bb}' | '\u{e0bd}' | '\u{e0bf}' => vec![Move(p(0., 0.)), Line(p(1., 1.))],
        '\u{e0c4}' | '\u{e0c5}' => pixel_grid(
            width,
            height,
            &[0xff, 0xdb, 0x55, 0x22],
            8,
            ch == '\u{e0c5}',
        ),
        '\u{e0c6}' | '\u{e0c7}' => {
            pixel_grid(width, height, &[0x3f, 0x15, 0x2a], 6, ch == '\u{e0c7}')
        }
        '\u{e0d2}' | '\u{e0d4}' => vec![
            Move(p(0.9764, 0.)),
            Line(p(0.3179, 0.4552)),
            Line(p(0., 0.4552)),
            Line(p(0., 0.)),
            Close,
            Move(p(1., 1.)),
            Line(p(0., 1.)),
            Line(p(0., 0.5448)),
            Line(p(0.3091, 0.5448)),
            Close,
        ],
        _ => return GraphicProps::default(),
    };
    GraphicProps {
        width,
        height,
        fit: GraphicFit::Stretch,
        commands,
        fill: (!stroke).then_some(color),
        stroke: stroke.then_some(GraphicStroke {
            color,
            width: (width / 10.).clamp(1., 10_000.),
            cap: StrokeCap::Butt,
        }),
        ..Default::default()
    }
}

/// Each column mask starts at its top row. Use the same edge calculation
/// for adjacent pixels to avoid hairline seams at fractional cell sizes.
fn pixel_grid(
    width: f64,
    height: f64,
    masks: &[u8],
    rows: usize,
    mirror: bool,
) -> Vec<PathCommand> {
    let pixels: u32 = masks.iter().map(|mask| mask.count_ones()).sum();
    let mut path = Vec::with_capacity(pixels as usize * 5);
    let x = |i: usize| width * (i as f64 / masks.len() as f64);
    let y = |i: usize| height * (i as f64 / rows as f64);
    for (i, &mask) in masks.iter().enumerate() {
        let col = if mirror { masks.len() - 1 - i } else { i };
        for row in 0..rows {
            if mask & (1 << row) != 0 {
                path.extend([
                    Move(GraphicPoint::new(x(col), y(row))),
                    Line(GraphicPoint::new(x(col + 1), y(row))),
                    Line(GraphicPoint::new(x(col + 1), y(row + 1))),
                    Line(GraphicPoint::new(x(col), y(row + 1))),
                    Close,
                ]);
            }
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Color = Color(41, 127, 207, 111);

    fn points(path: &GraphicProps) -> Vec<GraphicPoint> {
        let mut points = Vec::new();
        for &command in &path.commands {
            match command {
                Move(p) | Line(p) => points.push(p),
                Cubic { first, second, end } => points.extend([first, second, end]),
                Close => {}
            }
        }
        points
    }

    #[test]
    fn exactly_the_supported_separators_draw_valid_full_height_graphics() {
        for (w, h) in [(1., 6.), (7.697265625, 20.), (14.25, 31.), (155., 1430.)] {
            let mut count = 0;
            for ch in '\u{e0a0}'..='\u{e0df}' {
                let path = drawing(ch, w, h, INK);
                path.validate().unwrap();
                let supported = matches!(ch, '\u{e0b0}'..='\u{e0bf}' | '\u{e0c4}'..='\u{e0c7}' | '\u{e0d2}' | '\u{e0d4}');
                assert_eq!(!path.commands.is_empty(), supported, "{ch:?}");
                if !supported {
                    continue;
                }
                count += 1;
                assert_eq!(
                    (path.width, path.height, path.fit),
                    (w, h, GraphicFit::Stretch)
                );
                let pts = points(&path);
                assert!(
                    pts.iter()
                        .all(|p| (0.0..=w).contains(&p.x) && (0.0..=h).contains(&p.y))
                );
                assert!(pts.iter().any(|p| p.y == 0.));
                assert!(pts.iter().any(|p| p.y == h));
                if ch <= '\u{e0bf}' && ch as u32 % 2 == 1 {
                    assert_eq!(path.fill, None);
                    let stroke = path.stroke.unwrap();
                    assert_eq!(stroke.color, INK);
                    assert_eq!(stroke.width, (w / 10.).max(1.));
                    assert_eq!(stroke.cap, StrokeCap::Butt);
                    assert!(!path.commands.contains(&Close));
                } else {
                    assert_eq!(path.fill, Some(INK));
                    assert_eq!(path.stroke, None);
                    assert_eq!(path.commands.last(), Some(&Close));
                }
            }
            assert_eq!(count, 22);
        }
    }

    #[test]
    fn paired_arrows_curves_diagonals_and_notches_mirror_their_control_points() {
        for (first, second) in [
            ('\u{e0b0}', '\u{e0b2}'),
            ('\u{e0b1}', '\u{e0b3}'),
            ('\u{e0b4}', '\u{e0b6}'),
            ('\u{e0b5}', '\u{e0b7}'),
            ('\u{e0b8}', '\u{e0ba}'),
            ('\u{e0b9}', '\u{e0bb}'),
            ('\u{e0bc}', '\u{e0be}'),
            ('\u{e0bf}', '\u{e0bd}'),
            ('\u{e0d2}', '\u{e0d4}'),
        ] {
            let left = points(&drawing(first, 13.5, 23., INK));
            let right = points(&drawing(second, 13.5, 23., INK));
            assert_eq!(left.len(), right.len());
            for (a, b) in left.iter().zip(right) {
                assert_eq!(a.y, b.y);
                assert_eq!(13.5 - a.x, b.x);
            }
        }
        let arrow = drawing('\u{e0b0}', 10., 21., INK);
        assert_eq!(points(&arrow)[1], GraphicPoint::new(10., 10.5));
        for ch in ['\u{e0b4}', '\u{e0b5}'] {
            let arc = drawing(ch, 10., 20., INK);
            let pts = points(&arc);
            assert_eq!(pts.len(), 7);
            assert_eq!(pts[3].y, 10.);
            let peak = if ch == '\u{e0b4}' { 10. } else { 7.8 };
            assert!((pts[3].x - peak).abs() < 1e-12);
            assert_eq!(pts[0].x, pts[6].x);
        }
        let notch = drawing('\u{e0d2}', 12., 30., INK);
        assert_eq!(notch.commands.iter().filter(|&&c| c == Close).count(), 2);
        let pts = points(&notch);
        assert!(pts[..4].iter().all(|p| p.y <= 30. * 0.4552));
        assert!(pts[4..].iter().all(|p| p.y >= 30. * 0.5448));
    }

    #[test]
    fn pixel_rectangles_reconstruct_both_patterns_and_their_mirrors() {
        for (ch, width, expected) in [
            (
                '\u{e0c4}',
                4,
                "###.\n##.#\n#.#.\n##..\n###.\n#..#\n###.\n##..",
            ),
            ('\u{e0c6}', 3, "##.\n#.#\n##.\n#.#\n##.\n#.#"),
        ] {
            let height = expected.lines().count();
            for flip in [false, true] {
                let glyph = if flip {
                    char::from_u32(ch as u32 + 1).unwrap()
                } else {
                    ch
                };
                let path = drawing(glyph, width as f64, height as f64, INK);
                let mut pixels = vec![vec!['.'; width]; height];
                for rect in path.commands.chunks(5) {
                    let [Move(a), Line(b), Line(c), Line(d), Close] = rect else {
                        panic!("unclosed pixel")
                    };
                    assert_eq!(*b, GraphicPoint::new(a.x + 1., a.y));
                    assert_eq!(*c, GraphicPoint::new(a.x + 1., a.y + 1.));
                    assert_eq!(*d, GraphicPoint::new(a.x, a.y + 1.));
                    let cell = &mut pixels[a.y as usize][a.x as usize];
                    assert_eq!(*cell, '.');
                    *cell = '#';
                }
                for (mut row, expected_row) in pixels.into_iter().zip(expected.lines()) {
                    if flip {
                        row.reverse();
                    }
                    assert_eq!(row.into_iter().collect::<String>(), expected_row);
                }
            }
        }
    }

    #[test]
    fn invalid_cell_sizes_never_submit_invalid_graphics() {
        for n in [0., -1., f64::NAN, f64::INFINITY, 1_000_001.] {
            for path in [
                drawing('\u{e0b0}', n, 20., INK),
                drawing('\u{e0b1}', 8., n, INK),
            ] {
                path.validate().unwrap();
                assert!(path.commands.is_empty());
            }
        }
    }
}
