use super::*;
use devet_config::theme::extensions::product::{Glyph, ProductTheme};
use std::sync::Arc;

const WHITE: Rgba = [255; 4];

fn image(source: &str) -> Icon {
    Icon {
        image: Some(Arc::from(source.as_bytes())),
        ..Icon::default()
    }
}

fn at(r: &Raster, x: usize, y: usize) -> Rgba {
    let i = 4 * (y * usize::from(r.size) + x);
    r.rgba[i..i + 4].try_into().unwrap()
}

fn bytes(r: &Raster) -> Arc<[u8]> {
    let url = r.data_url().unwrap();
    STANDARD
        .decode(url.strip_prefix("data:image/png;base64,").unwrap())
        .unwrap()
        .into()
}

#[test]
fn svg_uses_gradients_and_local_references_with_antialiased_transparent_edges() {
    let icon = image(
        r##"<svg viewBox="0 0 16 16" xmlns="http://www.w3.org/2000/svg">
        <defs>
          <linearGradient id="g"><stop stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient>
          <circle id="c" cx="8" cy="8" r="7" fill="url(#g)"/>
        </defs>
        <use href="#c"/>
    </svg>"##,
    );
    let r = raster(&icon, WHITE, 32).unwrap();
    assert_eq!(at(&r, 0, 0), [0; 4]);
    assert!(at(&r, 5, 16)[0] > 180 && at(&r, 26, 16)[2] > 180);
    assert!(r.rgba.chunks_exact(4).any(|p| (1..255).contains(&p[3])));
    let png = Icon {
        image: Some(bytes(&r)),
        ..Icon::default()
    };
    assert_eq!(raster(&png, WHITE, 32).unwrap(), r);
}

#[test]
fn png_resampling_ignores_hidden_rgb_and_letterboxes_non_square_images() {
    let sample = Raster {
        size: 2,
        rgba: vec![255, 0, 0, 255, 0, 0, 255, 0, 255, 0, 0, 255, 0, 0, 255, 0],
    };
    let mut icon = Icon {
        image: Some(bytes(&sample)),
        ..Icon::default()
    };
    assert_eq!(raster(&icon, WHITE, 1).unwrap().rgba, [255, 0, 0, 128]);
    let large = raster(&icon, WHITE, 16).unwrap();
    assert_eq!(at(&large, 7, 5)[0..3], [255, 0, 0]);
    assert_eq!(at(&large, 15, 15), [0; 4]);

    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, 2, 1);
    encoder.set_color(png::ColorType::GrayscaleAlpha);
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&[85, 255, 85, 255])
        .unwrap();
    icon.image = Some(png.into());
    let wide = raster(&icon, WHITE, 8).unwrap();
    assert_eq!(at(&wide, 4, 1), [0; 4]);
    assert_eq!(at(&wide, 4, 2), [85, 85, 85, 255]);
    assert_eq!(at(&wide, 4, 6), [0; 4]);
}

#[test]
fn masks_composite_over_image_or_use_just_the_image_alpha() {
    let mut icon = image(
        r##"<svg width="10" height="10"><rect width="10" height="10" fill="#ff0000"/></svg>"##,
    );
    icon.mask = image(r#"<svg width="10" height="10"><rect width="5" height="10"/></svg>"#).image;
    let fg = [0, 255, 0, 128];
    let composite = raster(&icon, fg, 10).unwrap();
    assert_eq!(at(&composite, 2, 4), [127, 128, 0, 255]);
    assert_eq!(at(&composite, 8, 4), [255, 0, 0, 255]);
    icon.use_current_color = true;
    let tinted = raster(&icon, fg, 10).unwrap();
    assert_eq!(at(&tinted, 8, 4), fg);
    icon.image = None;
    icon.use_current_color = false;
    let mask = raster(&icon, fg, 10).unwrap();
    assert_eq!(at(&mask, 2, 4), fg);
    assert_eq!(at(&mask, 8, 4), [0; 4]);
}

#[test]
fn rejects_external_or_expanding_svg_resources_and_invalid_buffers() {
    for bad in [
        r#"<svg><image href="file:///icon.png"/></svg>"#,
        r#"<svg><use href="other.svg#id"/></svg>"#,
        r#"<svg><path fill="url(https://example.invalid/gradient)"/></svg>"#,
        r#"<svg><style>@import "file.css";</style></svg>"#,
        r#"<svg><script>alert()</script></svg>"#,
        r##"<svg><g id="p"><use href="#p"/></g></svg>"##,
        r#"<!DOCTYPE svg [<!ENTITY e SYSTEM "file:///secret">]><svg>&e;</svg>"#,
        "not an image",
    ] {
        assert!(raster(&image(bad), WHITE, 16).is_err(), "{bad}");
    }
    assert!(raster(&image("<svg/>"), WHITE, 0).is_err());
    assert!(raster(&image("<svg/>"), WHITE, 513).is_err());
    assert!(
        Raster {
            size: 16,
            rgba: vec![0; 40]
        }
        .data_url()
        .is_err()
    );
    assert!(raster(&Icon::default(), WHITE, 16).is_err());
}

// An original triangular glyph mapped to U+E001. Build both table directories
// with the same inline glyph, independent of installed fonts and font files.
fn triangle(woff: bool) -> Arc<[u8]> {
    metric_triangle(woff, 0xe001, 900)
}

fn metric_triangle(woff: bool, code: u16, advance: u16) -> Arc<[u8]> {
    fn words(values: &[u16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&1000_u16.to_be_bytes());
    let mut hhea = vec![0; 36];
    hhea[4..8].copy_from_slice(&words(&[900, (-300_i16) as u16]));
    hhea[34..36].copy_from_slice(&2_u16.to_be_bytes());
    let mut glyph = words(&[1, 0, 0, 800, 800, 2, 0]);
    glyph.extend([1, 1, 1]); // on-curve points, signed deltas
    glyph.extend(words(&[0, 800, (-400_i16) as u16, 0, 0, 800]));
    glyph.push(0);
    let tables = [
        (b"cmap", words(&[0, 1, 3, 1, 0, 12, 6, 12, 0, code, 1, 1])),
        (b"glyf", glyph),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", words(&[1000, 0, advance, 0])),
        (b"loca", words(&[0, 0, 15])),
        (b"maxp", words(&[1, 0, 2])),
    ];
    let (header, stride) = if woff { (44, 20) } else { (12, 16) };
    let mut result = vec![0; header + stride * tables.len()];
    if woff {
        result[..4].copy_from_slice(b"wOFF");
        result[4..8].copy_from_slice(&0x10000_u32.to_be_bytes());
        result[12..14].copy_from_slice(&7_u16.to_be_bytes());
    } else {
        result[..12].copy_from_slice(&words(&[1, 0, 7, 64, 2, 48]));
    }
    for (i, (tag, bytes)) in tables.into_iter().enumerate() {
        let start = header + i * stride;
        let position = (result.len() as u32).to_be_bytes();
        let length = (bytes.len() as u32).to_be_bytes();
        let offset = start + if woff { 4 } else { 8 };
        result[start..start + 4].copy_from_slice(tag);
        result[offset..offset + 4].copy_from_slice(&position);
        result[offset + 4..offset + 8].copy_from_slice(&length);
        if woff {
            result[start + 12..start + 16].copy_from_slice(&length);
        }
        result.extend(bytes);
        result.resize(result.len().next_multiple_of(4), 0);
    }
    if woff {
        let length = result.len() as u32;
        result[8..12].copy_from_slice(&length.to_be_bytes());
        result[16..20].copy_from_slice(&(length - 60).to_be_bytes());
    }
    result.into()
}

#[test]
fn ttf_and_woff_glyphs_are_upright_and_honor_scale_and_color() {
    let mut icon = Icon {
        font: Some(triangle(false)),
        character: Some('\u{e001}'),
        ..Icon::default()
    };
    let color = [18, 52, 86, 173];
    let expected = raster(&icon, color, 32).unwrap();
    assert_eq!(at(&expected, 16, 12), color);
    assert_eq!(at(&expected, 4, 4), [0; 4]);
    assert_eq!(at(&expected, 4, 29), color);
    icon.font = Some(triangle(true));
    icon.color = Some(color);
    assert_eq!(raster(&icon, WHITE, 32).unwrap(), expected);
    icon.font_size = 75;
    let small = raster(&icon, WHITE, 32).unwrap();
    assert_eq!(at(&small, 16, 12), color);
    assert_eq!(at(&small, 4, 29), [0; 4]);
    icon.character = Some('z');
    assert!(raster(&icon, WHITE, 32).is_err());
    let mut oversized = triangle(true).to_vec();
    oversized[56..60].copy_from_slice(&u32::MAX.to_be_bytes());
    icon.font = Some(oversized.into());
    icon.character = Some('\u{e001}');
    assert!(raster(&icon, WHITE, 32).is_err());
}

const TRIANGLE: Glyph = Glyph {
    font: 0,
    character: '\u{e001}',
};

#[test]
fn product_metrics_keep_advance_and_baseline_while_file_icons_fit_the_slot() {
    let fg = [24, 52, 153, 185];
    let mut theme = ProductTheme::default();
    theme.fonts.push(vec![triangle(false)]);
    theme.definitions.insert("files".into(), TRIANGLE);
    let render =
        |theme: &ProductTheme, fg| product::raster(theme, "files", fg, 40).unwrap().unwrap();
    let normal = render(&theme, fg);
    // 1000 units/em, 900 advance, 900/-300 ascent/descent give a 32px
    // triangle with tip at (18, 0) and baseline from (2, 32) to (34, 32).
    assert_eq!(at(&normal, 18, 3), fg);
    assert_eq!(at(&normal, 3, 31), fg);
    assert!((1..fg[3]).contains(&at(&normal, 33, 31)[3]));
    assert_eq!(at(&normal, 34, 31), [0; 4]);
    assert_eq!(at(&normal, 18, 33), [0; 4]);
    let file = Icon {
        font: Some(theme.fonts[0][0].clone()),
        character: Some(TRIANGLE.character),
        ..Icon::default()
    };
    assert_eq!(at(&raster(&file, fg, 40).unwrap(), 18, 33), fg);
    assert_eq!(at(&render(&theme, WHITE), 18, 3), WHITE);
    theme.fonts[0][0] = triangle(true);
    assert_eq!(render(&theme, fg), normal);
    theme.fonts[0][0] = metric_triangle(true, 0xe001, 400);
    assert_eq!(at(&render(&theme, fg), 3, 31), [0; 4]);
}

#[test]
fn product_sources_fall_back_in_order_on_missing_characters_or_invalid_webfonts() {
    let mut theme = ProductTheme::default();
    theme.definitions.insert("search".into(), TRIANGLE);
    theme.fonts.push(vec![
        Arc::from(&b"wOFFbad"[..]),
        metric_triangle(false, 0xe002, 400),
        triangle(true),
        metric_triangle(false, 0xe001, 400),
    ]);
    let draw = |theme: &ProductTheme| product::raster(theme, "search", WHITE, 40).unwrap();
    assert_eq!(at(&draw(&theme).unwrap(), 3, 31), WHITE);
    theme.fonts[0].remove(2);
    assert_eq!(at(&draw(&theme).unwrap(), 3, 31), [0; 4]);
    theme.fonts[0].pop();
    assert_eq!(draw(&theme), None);
    theme.fonts.clear();
    assert_eq!(draw(&theme), None);
    assert!(product::raster(&theme, "search", WHITE, 0).is_err());
    assert!(product::raster(&theme, "search", WHITE, 513).is_err());
}

#[test]
fn product_aliases_try_all_theme_ids_before_contributed_defaults_and_stop_on_cycles() {
    let mut theme = ProductTheme::default();
    theme.fonts.push(vec![triangle(true)]);
    theme.fonts.push(vec![metric_triangle(false, 0xe001, 400)]);
    let shifted = Glyph {
        font: 1,
        ..TRIANGLE
    };
    let missing = Glyph {
        character: 'x',
        ..TRIANGLE
    };
    theme
        .aliases
        .insert("ext-start".into(), "ext-alias~spin".into());
    theme
        .aliases
        .insert("ext-alias".into(), "explorer-view-icon".into());
    theme.definitions.insert("files".into(), TRIANGLE);
    theme
        .definitions
        .insert("explorer-view-icon".into(), missing);
    theme.contributed.insert("ext-start".into(), shifted);
    let draw = |theme: &ProductTheme, id: &str| product::raster(theme, id, WHITE, 40).unwrap();
    let expected = draw(&theme, "files").unwrap();
    assert_eq!(draw(&theme, "ext-start~spin").unwrap(), expected);
    theme.definitions.insert("ext-alias".into(), shifted);
    let direct = draw(&theme, "ext-start").unwrap();
    assert_ne!(direct, expected);
    theme.definitions.clear();
    assert_eq!(draw(&theme, "ext-start").unwrap(), direct);
    theme.aliases.insert("ext-loop".into(), "ext-self".into());
    theme
        .aliases
        .insert("ext-self".into(), "ext-loop~spin".into());
    assert_eq!(draw(&theme, "ext-loop"), None);
    theme.contributed.insert("ext-self".into(), TRIANGLE);
    assert_eq!(draw(&theme, "ext-loop").unwrap(), expected);
    theme.aliases.insert("files".into(), "ext-self".into());
    assert_eq!(draw(&theme, "files"), None);
    assert_eq!(draw(&theme, "unknown-id"), None);
}

#[test]
#[ignore = "Optional external codicon.woff2 fixture"]
fn real_codicon_woff2() {
    let Some(path) = std::env::var_os("DEVET_TEST_ICON_WOFF2") else {
        return;
    };
    let font: Arc<[u8]> = std::fs::read(path).unwrap().into();
    for ch in ['\u{eb05}', '\u{eaa4}', '\u{eb59}', '\u{eaf2}'] {
        let icon = Icon {
            font: Some(font.clone()),
            character: Some(ch),
            ..Icon::default()
        };
        let rendered = raster(&icon, WHITE, 32).unwrap();
        assert!(rendered.rgba.chunks_exact(4).any(|px| px[3] != 0));
    }
    let mut theme = ProductTheme::default();
    theme.fonts.push(vec![font]);
    theme.definitions.insert(
        "files".into(),
        Glyph {
            font: 0,
            character: '\u{eb05}',
        },
    );
    for size in [16, 24] {
        let files = product::raster(&theme, "files", WHITE, size)
            .unwrap()
            .unwrap();
        let alias = product::raster(&theme, "explorer-view-icon~spin", WHITE, size)
            .unwrap()
            .unwrap();
        assert_eq!(files, alias);
        assert!(files.rgba.chunks_exact(4).any(|px| px[3] != 0));
    }
}
