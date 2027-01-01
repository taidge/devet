//! In-memory file and product icon rasterization. No extension code, font lookup or I/O.
use base64::{Engine, engine::general_purpose::STANDARD};
use devet_config::theme::{Rgba, extensions::icons::Icon};
use resvg::tiny_skia::Pixmap;

mod font;
mod image;
pub mod product;
#[cfg(test)]
mod tests;

const MAX_SIZE: u16 = 512;
const MAX_RESOURCE: usize = 8 * 1024 * 1024;

fn tinted(coverage: u8, mut color: Rgba) -> Rgba {
    color[3] = ((u16::from(coverage) * u16::from(color[3]) + 127) / 255) as u8;
    if color[3] == 0 { [0; 4] } else { color }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Raster {
    pub size: u16,
    /// Unpremultiplied sRGB, row major.
    pub rgba: Vec<u8>,
}

impl Raster {
    pub fn data_url(&self) -> Result<String, String> {
        if !(1..=MAX_SIZE).contains(&self.size)
            || self.rgba.len() != usize::from(self.size).pow(2) * 4
        {
            return Err("Invalid icon extent or pixel count".into());
        }
        let mut bytes = Vec::new();
        let side = u32::from(self.size);
        let mut encoder = png::Encoder::new(&mut bytes, side, side);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
        writer
            .write_image_data(&self.rgba)
            .map_err(|e| e.to_string())?;
        writer.finish().map_err(|e| e.to_string())?;
        Ok(format!("data:image/png;base64,{}", STANDARD.encode(bytes)))
    }

    fn tint(&mut self, color: Rgba) {
        for px in self.rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&tinted(px[3], color));
        }
    }

    fn over(&mut self, base: &Self) {
        for (top, bottom) in self.rgba.chunks_exact_mut(4).zip(base.rgba.chunks_exact(4)) {
            let a = u32::from(top[3]) * 255;
            let b = u32::from(bottom[3]) * (255 - u32::from(top[3]));
            if a + b != 0 {
                for c in 0..3 {
                    top[c] = ((a * u32::from(top[c]) + b * u32::from(bottom[c]) + (a + b) / 2)
                        / (a + b)) as u8;
                }
                top[3] = ((a + b + 127) / 255) as u8;
            }
        }
    }
}

pub fn raster(icon: &Icon, foreground: Rgba, size: u16) -> Result<Raster, String> {
    if !(1..=MAX_SIZE).contains(&size) {
        return Err("Expected an icon size from 1 to 512 pixels".into());
    }
    if icon.use_current_color {
        if let Some(source) = icon.image.as_ref().or(icon.mask.as_ref()) {
            let mut result = image::decode(source, size)?;
            result.tint(foreground);
            return Ok(result);
        }
    } else if let Some(mask) = &icon.mask {
        let mut result = image::decode(mask, size)?;
        result.tint(foreground);
        if let Some(base) = &icon.image {
            result.over(&image::decode(base, size)?);
        }
        return Ok(result);
    } else if let Some(source) = &icon.image {
        return image::decode(source, size);
    }
    let mut result = font::glyph(icon, size)?;
    result.tint(icon.color.unwrap_or(foreground));
    Ok(result)
}

/// Supersample small paths. Average in premultiplied space, then convert
/// once to straight RGBA so translucent outlines don't acquire a dark fringe.
fn vector(size: u16, paint: impl FnOnce(&mut Pixmap)) -> Result<Raster, String> {
    let n = usize::from(size);
    let scale = if n <= 128 {
        4
    } else if n <= 256 {
        2
    } else {
        1
    };
    let side = n * scale;
    let mut pixmap = Pixmap::new(side as u32, side as u32).ok_or("Invalid icon extent")?;
    paint(&mut pixmap);
    let pixels = pixmap.data();
    let mut rgba = vec![0; n * n * 4];
    let samples = (scale * scale) as u32;
    for (i, target) in rgba.chunks_exact_mut(4).enumerate() {
        let start = ((i / n) * side + (i % n)) * scale * 4;
        let mut sum = [0_u32; 4];
        for y in 0..scale {
            let row = start + y * side * 4;
            for pixel in pixels[row..row + scale * 4].chunks_exact(4) {
                for c in 0..4 {
                    sum[c] += u32::from(pixel[c]);
                }
            }
        }
        target[3] = ((sum[3] + samples / 2) / samples) as u8;
        if target[3] != 0 {
            for c in 0..3 {
                target[c] = ((sum[c] * 255 + sum[3] / 2) / sum[3]).min(255) as u8;
            }
        }
    }
    Ok(Raster { size, rgba })
}
