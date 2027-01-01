//! Measure the face using the same font database and OpenType reader as
//! Glory's native text stack. No font work takes place on the PTY thread.
use crate::{
    terminal_font::Font,
    terminal_metrics::{Metrics, Spacing},
};
use fontique::{
    Attributes, Collection, FontWeight, GenericFamily, QueryFamily, QueryFont, QueryStatus,
    SourceCache,
};
use skrifa::prelude::{FontRef, MetadataProvider, Size};
use std::cell::RefCell;

#[derive(Clone, Copy, Debug)]
struct Em {
    advance: f64,
    height: f64,
}

fn read_face(face: &QueryFont, weight: u16) -> Option<Em> {
    let font = FontRef::from_index(face.blob.as_ref(), face.index).ok()?;
    let chars = font.charmap();
    // Icon-only fonts still belong in the renderer's fallback list, but
    // they cannot be used to size ordinary terminal text.
    chars.map('m')?;
    let w = chars.map('W')?;
    let location = font.axes().location([("wght", f32::from(weight))]);
    let metrics = font.metrics(Size::unscaled(), &location);
    let units = f64::from(metrics.units_per_em);
    let glyphs = font.glyph_metrics(Size::unscaled(), &location);
    let advance = f64::from(glyphs.advance_width(w)?) / units;
    let height = f64::from(metrics.ascent + metrics.descent.abs()) / units;
    (advance.is_finite() && advance > 0. && height.is_finite() && height > 0.)
        .then_some(Em { advance, height })
}

// Cache only the active stack. Its metrics are in em units so zoom and
// scale changes never need to reopen files or resolve font families.
thread_local! {
    static FACE: RefCell<Option<(Font, Option<Em>)>> = const { RefCell::new(None) };
}

fn resolve(font: &Font) -> Option<Em> {
    FACE.with_borrow_mut(|cached| {
        if let Some((old, em)) = cached.as_ref()
            && old.families == font.families
            && old.normal == font.normal
        {
            return *em;
        }
        let mut fonts = Collection::default();
        let mut sources = SourceCache::default();
        let mut query = fonts.query(&mut sources);
        query.set_families(font.families.iter().map(|name| {
            match name.as_str() {
                "monospace" | "serif" | "sans-serif" | "system-ui" | "cursive" | "fantasy" => {
                    GenericFamily::parse(name)
                        .map(QueryFamily::Generic)
                        .unwrap_or(QueryFamily::Named(name))
                }
                _ => QueryFamily::Named(name),
            }
        }));
        query.set_attributes(Attributes {
            weight: FontWeight::new(f32::from(font.normal)),
            ..Default::default()
        });
        let mut found = None;
        query.matches_with(|face| {
            found = read_face(face, font.normal);
            if found.is_some() {
                QueryStatus::Stop
            } else {
                QueryStatus::Continue
            }
        });
        *cached = Some((font.clone(), found));
        found
    })
}

#[cfg(test)]
pub(crate) fn installed(name: &str) -> bool {
    resolve(&Font {
        families: [name.to_owned()].into(),
        ..Default::default()
    })
    .is_some()
}

pub(crate) fn scale_factor(scale: f64) -> f64 {
    if scale.is_finite() && (0.25..=16.).contains(&scale) {
        scale
    } else {
        1.
    }
}

impl Em {
    fn grid(self, font: f64, spacing: Spacing, scale: f64) -> Metrics {
        let scale = scale_factor(scale);
        let pixels = font * scale;
        let advance = (pixels * self.advance).floor().max(1.);
        let row = (pixels * self.height).ceil();
        let width = (advance + spacing.letter_spacing).max(1.);
        Metrics {
            font,
            cw: width / scale,
            rh: (row * spacing.line_height).floor().max(1.) / scale,
            letter_spacing: (width - advance) / scale,
        }
    }
}

pub(crate) fn measure(font: &Font, size: f64, spacing: Spacing, scale: f64) -> Metrics {
    let spacing = spacing.normalized();
    let default = Metrics::with_spacing(size, spacing);
    if font.families.is_empty() {
        return default;
    }
    resolve(font).map_or(default, |em| em.grid(default.font, spacing, scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_occurs_in_device_pixels_and_html_keeps_actual_spacing() {
        let em = Em {
            advance: 0.6,
            height: 1.21,
        };
        let spacing = Spacing {
            letter_spacing: 3.,
            line_height: 1.25,
        };
        let metrics = em.grid(12., spacing, 2.);
        assert_eq!((metrics.cw, metrics.rh), (8.5, 18.5));
        assert_eq!(metrics.html().letter_spacing, 1.5);
        assert_eq!(
            metrics.grid(glory::render::Rect {
                width: 28. + 85.,
                height: 12. + 185.,
                ..Default::default()
            }),
            (10, 10)
        );
        let tight = em.grid(
            12.,
            Spacing {
                letter_spacing: -100.,
                ..spacing
            },
            1.5,
        );
        assert_eq!(tight.cw * 1.5, 1.);
        assert_eq!(tight.letter_spacing, -6.);
        for bad in [0., -1., f64::NAN, f64::INFINITY] {
            assert_eq!(em.grid(12., spacing, bad), em.grid(12., spacing, 1.));
        }
    }

    #[test]
    fn missing_face_falls_through_to_the_first_available_outline() {
        let Some(name) = ["Consolas", "Menlo", "Liberation Mono", "DejaVu Sans Mono"]
            .into_iter()
            .find(|n| installed(n))
        else {
            return;
        };
        let one = Font {
            families: [name.to_owned()].into(),
            ..Default::default()
        };
        let stack = Font {
            families: ["Devet Missing Face 426".into(), name.into()].into(),
            ..Default::default()
        };
        let expected = resolve(&one).unwrap();
        let actual = resolve(&stack).unwrap();
        assert_eq!(expected.advance, actual.advance);
        assert_eq!(expected.height, actual.height);
        let m = measure(&stack, 19., Spacing::default(), 1.25);
        assert_eq!(m.cw * 1.25, (expected.advance * 19. * 1.25).floor());
        assert_eq!(m.rh * 1.25, (expected.height * 19. * 1.25).ceil());
        let none = Font {
            families: ["Devet Missing Face 426".into()].into(),
            ..Default::default()
        };
        assert_eq!(
            measure(&none, 19., Spacing::default(), 1.25),
            Metrics::new(19.)
        );
    }
}
