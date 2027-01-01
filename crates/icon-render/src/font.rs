use super::{Icon, MAX_RESOURCE, Raster, vector};
use resvg::tiny_skia::{FillRule, Paint, PathBuilder, Transform};
use std::sync::{Arc, Mutex, Weak};
use ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

const MAX_SFNT: usize = 16 * 1024 * 1024;
const BAD_FONT: &str = "Invalid or oversized icon font";

// Icon themes share one Arc across many definitions. Cache the decoded
// webfont, never a borrowed Face or a font looked up in the OS by name.
struct Cached {
    source: Weak<[u8]>,
    decoded: Arc<[u8]>,
}
static FONTS: Mutex<Vec<Cached>> = Mutex::new(Vec::new());

fn unpack(source: &Arc<[u8]>) -> Result<Arc<[u8]>, String> {
    if source.len() > MAX_RESOURCE {
        return Err(BAD_FONT.into());
    }
    let woff2 = match source.get(..4) {
        Some(b"\x00\x01\x00\x00" | b"OTTO" | b"true") => return Ok(source.clone()),
        Some(b"wOFF") => false,
        Some(b"wOF2") => true,
        _ => return Err(BAD_FONT.into()),
    };
    let key = Arc::downgrade(source);
    {
        let mut cache = FONTS.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|item| item.source.strong_count() > 0);
        if let Some(i) = cache.iter().position(|entry| entry.source.ptr_eq(&key)) {
            let hit = cache.remove(i);
            let decoded = hit.decoded.clone();
            cache.push(hit);
            return Ok(decoded);
        }
    }
    check_tables(source, woff2).ok_or(BAD_FONT)?;
    let decoded = if woff2 {
        wuff::decompress_woff2(source)
    } else {
        wuff::decompress_woff1(source)
    }
    .map_err(|_| BAD_FONT)?;
    if decoded.len() > MAX_SFNT {
        return Err(BAD_FONT.into());
    }
    let decoded: Arc<[u8]> = decoded.into();
    let mut cache = FONTS.lock().unwrap_or_else(|e| e.into_inner());
    cache.retain(|item| !item.source.ptr_eq(&key) && item.source.strong_count() > 0);
    let mut total = decoded.len() + cache.iter().map(|item| item.decoded.len()).sum::<usize>();
    while cache.len() >= 8 || total > MAX_SFNT * 2 {
        total -= cache.remove(0).decoded.len();
    }
    cache.push(Cached {
        source: key,
        decoded: decoded.clone(),
    });
    Ok(decoded)
}

fn field(data: &[u8], offset: usize) -> Option<usize> {
    Some(u32::from_be_bytes(data.get(offset..offset + 4)?.try_into().ok()?) as usize)
}

fn base128(data: &[u8], pos: &mut usize) -> Option<usize> {
    let mut value = 0_usize;
    for _ in 0..5 {
        let byte = *data.get(*pos)?;
        *pos += 1;
        value = value
            .checked_mul(128)?
            .checked_add(usize::from(byte & 127))?;
        if byte & 128 == 0 {
            return Some(value);
        }
    }
    None
}

// The overall header size is only a hint. Limit individual and cumulative
// allocations before invoking zlib/Brotli, including transformed WOFF2 tables.
fn check_tables(data: &[u8], woff2: bool) -> Option<()> {
    if data.get(4..8)? == b"ttcf" || field(data, 8)? != data.len() || field(data, 16)? > MAX_SFNT {
        return None;
    }
    let count = u16::from_be_bytes(data.get(12..14)?.try_into().ok()?);
    if !(1..=256).contains(&count) {
        return None;
    }
    let mut pos = if woff2 { 48 } else { 44 };
    let mut rebuilt = MAX_SFNT;
    let mut decoded = MAX_SFNT;
    for _ in 0..count {
        let (original, transformed) = if woff2 {
            let flags = *data.get(pos)?;
            pos += 1;
            let glyf_or_loca = match flags & 63 {
                10 | 11 => true,
                63 => {
                    let tag = data.get(pos..pos + 4)?;
                    pos += 4;
                    tag == b"glyf" || tag == b"loca"
                }
                _ => false,
            };
            let len = base128(data, &mut pos)?;
            let has_transform = (flags >> 6 == 0) == glyf_or_loca;
            (
                len,
                if has_transform {
                    base128(data, &mut pos)?
                } else {
                    len
                },
            )
        } else {
            let start = field(data, pos + 4)?;
            let stored = field(data, pos + 8)?;
            let len = field(data, pos + 12)?;
            if stored > len || start.checked_add(stored)? > data.len() {
                return None;
            }
            pos += 20;
            (len, len)
        };
        rebuilt = rebuilt.checked_sub(original)?;
        decoded = decoded.checked_sub(transformed)?;
    }
    Some(())
}

struct Outline {
    path: PathBuilder,
    segments: usize,
}

impl Outline {
    fn accept(&mut self) -> bool {
        self.segments += 1;
        self.segments <= 32_768
    }
}

impl OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.accept() {
            self.path.move_to(x, y);
        }
    }
    fn line_to(&mut self, x: f32, y: f32) {
        if self.accept() {
            self.path.line_to(x, y);
        }
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        if self.accept() {
            self.path.quad_to(x1, y1, x, y);
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        if self.accept() {
            self.path.cubic_to(x1, y1, x2, y2, x, y);
        }
    }
    fn close(&mut self) {
        if self.accept() {
            self.path.close();
        }
    }
}

// A composite can reference the same subglyph many times. Bound the entire
// expansion, not just recursion depth or the number of emitted segments.
fn check_components(face: &Face<'_>, id: GlyphId) -> Option<()> {
    let raw = face.raw_face();
    let Some(glyf) = raw.table(Tag::from_bytes(b"glyf")) else {
        return Some(());
    };
    let loca = ttf_parser::loca::Table::parse(
        face.tables().maxp.number_of_glyphs,
        face.tables().head.index_to_location_format,
        raw.table(Tag::from_bytes(b"loca"))?,
    )?;
    let mut pending = vec![id];
    let mut budget = 512_usize;
    let mut bytes = 512 * 1024_usize;
    while let Some(next) = pending.pop() {
        let Some(range) = loca.glyph_range(next) else {
            continue;
        };
        let data = glyf.get(range)?;
        bytes = bytes.checked_sub(data.len())?;
        if *data.first()? & 128 == 0 {
            continue;
        }
        let mut pos = 10;
        loop {
            budget = budget.checked_sub(1)?;
            let flags = u16::from_be_bytes(data.get(pos..pos + 2)?.try_into().ok()?);
            pending.push(GlyphId(u16::from_be_bytes(
                data.get(pos + 2..pos + 4)?.try_into().ok()?,
            )));
            pos += 4;
            if flags & 2 != 0 {
                pos += if flags & 1 != 0 { 4 } else { 2 };
            }
            pos += if flags & 128 != 0 {
                8
            } else if flags & 64 != 0 {
                4
            } else if flags & 8 != 0 {
                2
            } else {
                0
            };
            if flags & 32 == 0 {
                break;
            }
        }
    }
    Some(())
}

pub(super) enum Layout {
    File { percent: u16 },
    Product,
}

pub(super) fn glyph(icon: &Icon, size: u16) -> Result<Raster, String> {
    let percent = if icon.font_size == 0 {
        150
    } else {
        icon.font_size
    };
    outline(
        icon.font.as_ref().ok_or("Missing icon resource")?,
        icon.character.ok_or("Missing icon character")?,
        size,
        Layout::File { percent },
    )
}

pub(super) fn outline(
    source: &Arc<[u8]>,
    character: char,
    size: u16,
    layout: Layout,
) -> Result<Raster, String> {
    let bytes = unpack(source)?;
    let face = Face::parse(&bytes, 0).map_err(|_| BAD_FONT)?;
    let id = face
        .glyph_index(character)
        .ok_or("Icon font does not contain the selected character")?;
    check_components(&face, id).ok_or(BAD_FONT)?;
    let mut outline = Outline {
        path: PathBuilder::new(),
        segments: 0,
    };
    face.outline_glyph(id, &mut outline)
        .ok_or("Missing glyph outline")?;
    if outline.segments > 32_768 {
        return Err(BAD_FONT.into());
    }
    let path = outline.path.finish().ok_or("Invalid glyph outline")?;
    let bounds = path.bounds();
    if bounds.width() <= 0. || bounds.height() <= 0. {
        return Err("Empty glyph outline".into());
    }
    let em = f32::from(face.units_per_em());
    vector(size, |pixmap| {
        let side = pixmap.width() as f32;
        let (scale, x, y) = match layout {
            Layout::File { percent } => {
                // 13px label text in a 16px icon slot. Fit wide file icons.
                let scale = (side * 13. / 16. * f32::from(percent) / 100. / em)
                    .min(side / bounds.width().max(bounds.height()));
                let x = (side - bounds.width() * scale) / 2. - bounds.left() * scale;
                let y = (side - bounds.height() * scale) / 2. + bounds.bottom() * scale;
                (scale, x, y)
            }
            Layout::Product => {
                // A codicon occupies one em. Preserve bearings and baseline
                // so adjacent glyphs share their original optical alignment.
                let scale = side / em;
                let advance = face.glyph_hor_advance(id).map_or(em, f32::from);
                let ascent = f32::from(face.ascender());
                let descent = f32::from(face.descender());
                let x = (side - advance * scale) / 2.;
                let y = (side - (ascent - descent) * scale) / 2. + ascent * scale;
                (scale, x, y)
            }
        };
        let mut paint = Paint::default();
        paint.set_color_rgba8(255, 255, 255, 255);
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::from_row(scale, 0., 0., -scale, x, y),
            None,
        );
    })
}
