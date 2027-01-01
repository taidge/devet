use super::{MAX_RESOURCE, Raster, vector};
use resvg::{
    tiny_skia::Transform,
    usvg::{self, roxmltree},
};
use std::{collections::HashMap, io::Cursor};

pub(super) fn decode(bytes: &[u8], size: u16) -> Result<Raster, String> {
    if bytes.is_empty() || bytes.len() > MAX_RESOURCE {
        return Err("Expected at most 8 MiB of icon data".into());
    }
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes, size)
    } else {
        let source = std::str::from_utf8(bytes).map_err(|_| "Expected an SVG or PNG icon")?;
        svg(source.trim_start_matches('\u{feff}'), size)
    }
}

fn svg(source: &str, size: u16) -> Result<Raster, String> {
    // Parse XML once with DTDs off. Don't pass arbitrary bytes to from_data,
    // which would also accept compressed SVG and enable entity declarations.
    let xml = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 8192,
            ..Default::default()
        },
    )
    .map_err(|e| format!("Invalid icon XML: {e}"))?;
    check_svg(&xml)?;
    let opts = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    };
    let tree = usvg::Tree::from_xmltree(&xml, &opts).map_err(|e| format!("Invalid SVG: {e}"))?;
    let w = tree.size().width();
    let h = tree.size().height();
    if !(0.001..=65_536.).contains(&w) || !(0.001..=65_536.).contains(&h) {
        return Err("Invalid SVG viewport".into());
    }
    vector(size, |pixmap| {
        let extent = pixmap.width() as f32;
        let scale = extent / w.max(h);
        let transform = Transform::from_row(
            scale,
            0.,
            0.,
            scale,
            (extent - w * scale) / 2.,
            (extent - h * scale) / 2.,
        );
        resvg::render(&tree, transform, &mut pixmap.as_mut());
    })
}

// Only fragment references may select gradients, clips, masks and reusable
// shapes. Reject expensive effect surfaces and additional document loaders.
fn check_svg(xml: &roxmltree::Document<'_>) -> Result<(), String> {
    if xml.root_element().tag_name().name() != "svg" {
        return Err("Expected an SVG root".into());
    }
    let mut definitions = HashMap::new();
    let mut uses = Vec::new();
    let mut styles = 0;
    let mut path_bytes = 0;
    let mut surfaces = 0;
    for node in xml.descendants().filter(|n| n.is_element()) {
        let tag = node.tag_name().name();
        if matches!(
            tag,
            "script" | "foreignObject" | "image" | "feImage" | "filter" | "pattern" | "marker"
        ) || node.ancestors().count() > 48
        {
            return Err("Unsupported SVG element or excessive nesting".into());
        }
        if let Some(id) = node.attribute("id") {
            if definitions.insert(id, node).is_some() {
                return Err("Ambiguous SVG element id".into());
            }
        }
        if matches!(tag, "mask" | "clipPath") {
            surfaces += 1;
            if surfaces > 64 {
                return Err("Too many SVG clipping or mask surfaces".into());
            }
        }
        if tag == "style" {
            for content in node.children().filter_map(|n| n.text()) {
                styles += content.len();
                local_urls(content)?;
            }
        }
        for attr in node.attributes() {
            let value = attr.value().trim();
            match attr.name() {
                "href" => {
                    let id = value.strip_prefix('#').ok_or("External SVG reference")?;
                    if tag == "use" {
                        uses.push(id);
                    }
                }
                "d" | "points" => path_bytes += value.len(),
                "base" | "src" => return Err("External SVG source".into()),
                _ => local_urls(value)?,
            }
        }
    }
    if styles > 64 * 1024 || path_bytes > 1024 * 1024 || uses.len() > 512 {
        return Err("SVG complexity limit exceeded".into());
    }
    // usvg expands <use> while parsing. Bound the expanded tree, not only
    // the small source document that may describe it.
    let mut expanded = 0;
    for id in uses {
        let target = definitions.get(id).ok_or("Missing SVG reference")?;
        for node in target.descendants().filter(|n| n.is_element()) {
            expanded += 1;
            path_bytes += node
                .attribute("d")
                .or_else(|| node.attribute("points"))
                .map_or(0, str::len);
            if node.tag_name().name() == "use" || expanded > 8192 || path_bytes > 2 * 1024 * 1024 {
                return Err("Nested or excessive SVG references".into());
            }
        }
    }
    Ok(())
}

fn local_urls(value: &str) -> Result<(), String> {
    if !value.contains(['(', '@']) {
        return Ok(());
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("@import")
        || lower.split("url(").skip(1).any(|part| {
            !part
                .trim_start()
                .trim_start_matches(['"', '\''])
                .starts_with('#')
        })
    {
        return Err("External SVG resource".into());
    }
    Ok(())
}

fn decode_png(bytes: &[u8], size: u16) -> Result<Raster, String> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_limits(png::Limits {
        bytes: 72 * 1024 * 1024,
    });
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let info = decoder.read_header_info().map_err(|e| e.to_string())?;
    if info.width > 4096 || info.height > 4096 {
        return Err("PNG icon dimensions exceed 4096 pixels".into());
    }
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    if reader.info().animation_control.is_some() {
        return Err("Animated PNG icons are not supported".into());
    }
    let mut data = vec![0; reader.output_buffer_size().ok_or("PNG icon too large")?];
    let frame = reader.next_frame(&mut data).map_err(|e| e.to_string())?;
    reader.finish().map_err(|e| e.to_string())?;
    let (width, height, n) = (
        frame.width as usize,
        frame.height as usize,
        usize::from(size),
    );
    if width == n && height == n && frame.color_type == png::ColorType::Rgba {
        return Ok(Raster { size, rgba: data });
    }
    let channels = frame.color_type.samples();
    let scale = n as f32 / width.max(height) as f32;
    let xs = samples(width, n, scale);
    let ys = samples(height, n, scale);
    let mut rgba = Vec::with_capacity(n * n * 4);
    for row in &ys {
        for col in &xs {
            // A single thumbnail pixel can represent millions of PNG pixels.
            let mut sum = [0_f64; 4];
            for &(y, wy) in row {
                for &(x, wx) in col {
                    let index = (y * width + x) * channels;
                    let pixel = &data[index..index + channels];
                    let a = if channels % 2 == 0 {
                        pixel[channels - 1]
                    } else {
                        255
                    };
                    let alpha = f64::from(wx) * f64::from(wy) * f64::from(a);
                    sum[3] += alpha;
                    for c in 0..3 {
                        sum[c] += alpha * f64::from(pixel[if channels < 3 { 0 } else { c }]);
                    }
                }
            }
            if sum[3] >= 0.5 {
                for c in 0..3 {
                    rgba.push((sum[c] / sum[3]).round() as u8);
                }
                rgba.push(sum[3].round() as u8);
            } else {
                rgba.extend_from_slice(&[0; 4]);
            }
        }
    }
    Ok(Raster { size, rgba })
}

/// Pixel-area integration on reduction, bilinear interpolation on enlargement.
/// Fractional borders include the uncovered transparent part of the pixel.
fn samples(len: usize, size: usize, scale: f32) -> Vec<Vec<(usize, f32)>> {
    let origin = (size as f32 - len as f32 * scale) * 0.5;
    (0..size)
        .map(|i| {
            let lo = ((i as f32 - origin) / scale).max(0.);
            let hi = ((i as f32 + 1. - origin) / scale).min(len as f32);
            if hi <= lo {
                Vec::new()
            } else if scale > 1. {
                let x = ((lo + hi - 1.) * 0.5).clamp(0., (len - 1) as f32);
                let coverage = (hi - lo) * scale;
                vec![
                    (x.floor() as usize, coverage * (1. - x.fract())),
                    (x.ceil() as usize, coverage * x.fract()),
                ]
            } else {
                (lo.floor() as usize..hi.ceil() as usize)
                    .map(|src| {
                        let overlap = hi.min(src as f32 + 1.) - lo.max(src as f32);
                        (src, overlap * scale)
                    })
                    .collect()
            }
        })
        .collect()
}
