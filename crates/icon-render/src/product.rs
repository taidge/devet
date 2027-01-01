//! Product icons use registry aliases and font metrics rather than a file label's ink bounds.
use super::{MAX_RESOURCE, MAX_SIZE, Raster, font};
use devet_config::theme::{
    Rgba,
    extensions::product::{Glyph, ProductTheme, builtin_alias, registered},
};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, Weak};

/// Missing fonts and characters fall through to the next source, then the
/// next icon. None allows the host to retain its own default artwork.
pub fn raster(
    theme: &ProductTheme,
    id: &str,
    foreground: Rgba,
    size: u16,
) -> Result<Option<Raster>, String> {
    if !(1..=MAX_SIZE).contains(&size) {
        return Err("Expected an icon size from 1 to 512 pixels".into());
    }
    if theme.definitions.is_empty() && theme.contributed.is_empty() {
        return Ok(None);
    }
    let mut chain = [""; 64];
    let mut len = 0;
    let mut current = id;
    while len < chain.len() {
        // A modifier such as ~spin is a presentation hint, not a font ID.
        let name = current.split_once('~').map_or(current, |(name, _)| name);
        if name.is_empty() || chain[..len].contains(&name) {
            break;
        }
        chain[len] = name;
        len += 1;
        if let Some(&glyph) = theme.definitions.get(name)
            && let Some(image) = draw(theme, glyph, foreground, size)
        {
            return Ok(Some(image));
        }
        if let Some(next) = builtin_alias(name) {
            current = next;
        } else if !registered(name)
            && let Some(next) = theme.aliases.get(name)
        {
            current = next;
        } else {
            break;
        }
    }
    // A theme override anywhere in the chain beats an extension's default
    // on the original ID. Built-ins cannot be re-registered by extensions.
    for &name in &chain[..len] {
        if let Some(&glyph) = theme.contributed.get(name)
            && !registered(name)
            && let Some(image) = draw(theme, glyph, foreground, size)
        {
            return Ok(Some(image));
        }
    }
    Ok(None)
}

fn draw(theme: &ProductTheme, glyph: Glyph, foreground: Rgba, size: u16) -> Option<Raster> {
    for source in theme.fonts.get(glyph.font)?.iter().take(16) {
        if let Some(mask) = coverage(source, glyph.character, size) {
            let rgba = mask
                .iter()
                .flat_map(|&a| super::tinted(a, foreground))
                .collect();
            return Some(Raster { size, rgba });
        }
    }
    None
}

// Keep reusable coverage, independent of hover/selection colors. A weak key
// distinguishes replaced font data without comparing megabytes at each paint.
struct Entry {
    source: Weak<[u8]>,
    character: char,
    size: u16,
    mask: Option<Arc<[u8]>>,
}

static MASKS: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

fn coverage(source: &Arc<[u8]>, character: char, size: u16) -> Option<Arc<[u8]>> {
    if source.len() > MAX_RESOURCE {
        return None;
    }
    let key = Arc::downgrade(source);
    let matches = |e: &Entry| e.character == character && e.size == size && e.source.ptr_eq(&key);
    if size <= 128 {
        let mut cache = MASKS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = cache.iter().rposition(matches) {
            let entry = cache.remove(i)?;
            let result = entry.mask.clone();
            cache.push_back(entry);
            return result;
        }
    }
    let mask = font::outline(source, character, size, font::Layout::Product)
        .ok()
        .filter(|r| r.rgba.chunks_exact(4).any(|pixel| pixel[3] != 0))
        .map(|r| Arc::<[u8]>::from(r.rgba.into_iter().skip(3).step_by(4).collect::<Vec<_>>()));
    if size <= 128 {
        // At most 4 MiB of coverage. Remember misses as well, particularly
        // when several font sources share an incomplete first choice.
        let mut cache = MASKS.lock().unwrap_or_else(|e| e.into_inner());
        cache.retain(|e| e.source.strong_count() > 0 && !matches(e));
        if cache.len() >= 256 {
            cache.pop_front();
        }
        cache.push_back(Entry {
            source: key,
            character,
            size,
            mask: mask.clone(),
        });
    }
    mask
}
