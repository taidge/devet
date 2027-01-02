//! Multi-encoding text detection, lossless transcoding, large-file read-only
//! streaming truncation, and binary hex preview formatting.
use crate::MAX_BYTES;
use std::{
    fmt::Write as _,
    fs::{self, File},
    io::{Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;

pub const DEFAULT_MAX_READONLY_BYTES: u64 = 64 * 1024 * 1024;
pub const HARD_MAX_READONLY_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_HEX_PREVIEW_BYTES: usize = 4096;
pub const MAX_HEX_PREVIEW_BYTES: usize = 256 * 1024;

/// Supported text encodings for decoding and lossless re-encoding on save.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16LeBom,
    Utf16BeBom,
    Latin1,
}

impl TextEncoding {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 with BOM",
            Self::Utf16LeBom => "UTF-16 LE",
            Self::Utf16BeBom => "UTF-16 BE",
            Self::Latin1 => "ISO-8859-1",
        }
    }

    /// Encode body `text` into the target wire encoding, keeping BOM metadata
    /// strictly separate from body characters (`text` is never stripped).
    /// Rejects interior NUL scalars, unrepresentable code points, and BOM-less
    /// UTF-8 starting with `U+FEFF` (which would reopen ambiguously as `Utf8Bom`).
    pub fn encode(self, text: &str) -> Result<Vec<u8>, String> {
        if text.contains('\0') {
            return Err("Text files cannot contain NUL characters".into());
        }
        match self {
            Self::Utf8 => {
                if text.starts_with('\u{feff}') {
                    return Err(
                        "BOM-less UTF-8 body cannot begin with U+FEFF; use TextEncoding::Utf8Bom"
                            .into(),
                    );
                }
                Ok(text.as_bytes().to_vec())
            }
            Self::Utf8Bom => {
                let mut out = Vec::with_capacity(3 + text.len());
                out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                out.extend_from_slice(text.as_bytes());
                Ok(out)
            }
            Self::Utf16LeBom => {
                let mut out = Vec::with_capacity(2 + text.len() * 2);
                out.extend_from_slice(&[0xFF, 0xFE]);
                for unit in text.encode_utf16() {
                    out.extend_from_slice(&unit.to_le_bytes());
                }
                Ok(out)
            }
            Self::Utf16BeBom => {
                let mut out = Vec::with_capacity(2 + text.len() * 2);
                out.extend_from_slice(&[0xFE, 0xFF]);
                for unit in text.encode_utf16() {
                    out.extend_from_slice(&unit.to_be_bytes());
                }
                Ok(out)
            }
            Self::Latin1 => {
                let mut out = Vec::with_capacity(text.len());
                for ch in text.chars() {
                    let code = ch as u32;
                    if code > 0xFF {
                        return Err(format!(
                            "Character U+{code:04X} cannot be represented in ISO-8859-1"
                        ));
                    }
                    out.push(code as u8);
                }
                Ok(out)
            }
        }
    }
}

/// Configurable size and fallback thresholds for opening local or remote files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadPolicy {
    /// Maximum byte size of an editable file (`2 MiB` by default).
    pub max_editable_bytes: u64,
    /// Maximum byte prefix read in read-only mode for large logs/dumps (`64 MiB` by default).
    pub max_readonly_bytes: u64,
    /// Maximum number of leading bytes rendered in a binary hex dump (`4 KiB` by default).
    pub hex_preview_bytes: usize,
    /// Fall back to lossless single-byte ISO-8859-1 when non-NUL bytes are not valid UTF-8.
    pub allow_latin1_fallback: bool,
}

impl Default for ReadPolicy {
    fn default() -> Self {
        Self {
            max_editable_bytes: MAX_BYTES,
            max_readonly_bytes: DEFAULT_MAX_READONLY_BYTES,
            hex_preview_bytes: DEFAULT_HEX_PREVIEW_BYTES,
            allow_latin1_fallback: false,
        }
    }
}

impl ReadPolicy {
    fn effective_readonly_cap(&self) -> u64 {
        self.max_readonly_bytes
            .max(self.max_editable_bytes)
            .min(HARD_MAX_READONLY_BYTES)
    }

    fn effective_hex_cap(&self) -> usize {
        self.hex_preview_bytes.min(MAX_HEX_PREVIEW_BYTES)
    }
}

/// Decoded text payload with encoding metadata and optional optimistic save baseline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedText {
    pub text: String,
    pub encoding: TextEncoding,
    pub readonly: bool,
    pub truncated: bool,
    pub total_bytes: u64,
    /// Exact original bytes retained only for editable (`!readonly`) files.
    pub baseline: Option<Vec<u8>>,
}

/// Read-only summary and canonical hex dump for binary files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BinaryPreview {
    pub total_bytes: u64,
    pub preview_bytes: usize,
    pub truncated: bool,
    pub hex_dump: String,
}

/// Result of opening a file or byte stream under a `ReadPolicy`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadedFile {
    Text(DecodedText),
    Binary(BinaryPreview),
}

/// Format up to `limit` leading bytes as a canonical 16-byte-per-row hex + ASCII dump.
pub fn format_hex_preview(bytes: &[u8], limit: usize) -> String {
    let cap = limit.min(MAX_HEX_PREVIEW_BYTES).min(bytes.len());
    let slice = &bytes[..cap];
    if slice.is_empty() {
        return String::new();
    }
    let rows = slice.len().div_ceil(16);
    let mut out = String::with_capacity(rows * 78);
    for (row_idx, chunk) in slice.chunks(16).enumerate() {
        if row_idx > 0 {
            out.push('\n');
        }
        let _ = write!(out, "{:08x}  ", row_idx * 16);
        for i in 0..16 {
            if i == 8 {
                out.push(' ');
            }
            if let Some(&b) = chunk.get(i) {
                let _ = write!(out, "{b:02x} ");
            } else {
                out.push_str("   ");
            }
        }
        out.push_str(" |");
        for &b in chunk {
            out.push(if (0x20..=0x7E).contains(&b) {
                char::from(b)
            } else {
                '.'
            });
        }
        out.push('|');
    }
    out
}

fn decode_utf16(bytes: &[u8], little_endian: bool, truncated: bool) -> Option<String> {
    let even_len = if truncated {
        bytes.len() & !1
    } else if bytes.len().is_multiple_of(2) {
        bytes.len()
    } else {
        return None;
    };
    let mut units: Vec<u16> = bytes[..even_len]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[a, b]| {
            if little_endian {
                u16::from_le_bytes([a, b])
            } else {
                u16::from_be_bytes([a, b])
            }
        })
        .collect();
    if truncated
        && units
            .last()
            .is_some_and(|&u| (0xD800..=0xDBFF).contains(&u))
    {
        units.pop();
    }
    let mut out = String::with_capacity(units.len());
    for decoded in char::decode_utf16(units) {
        let ch = decoded.ok()?;
        if ch == '\0' {
            return None;
        }
        out.push(ch);
    }
    Some(out)
}

fn decode_utf8_prefix(bytes: &[u8], truncated: bool) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    match std::str::from_utf8(bytes) {
        Ok(valid) => Some(valid.to_owned()),
        Err(err) if truncated && err.error_len().is_none() => {
            std::str::from_utf8(&bytes[..err.valid_up_to()])
                .ok()
                .map(str::to_owned)
        }
        Err(_) => None,
    }
}

/// Classify and decode an in-memory byte prefix of a file of `total_bytes`.
pub fn decode_bytes(
    raw: &[u8],
    total_bytes: u64,
    truncated: bool,
    policy: &ReadPolicy,
) -> LoadedFile {
    let total = total_bytes.max(raw.len() as u64);
    let readonly = truncated || total > policy.max_editable_bytes;

    let decoded = if let Some(body) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        decode_utf8_prefix(body, truncated).map(|text| (text, TextEncoding::Utf8Bom))
    } else if let Some(body) = raw.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(body, true, truncated).map(|text| (text, TextEncoding::Utf16LeBom))
    } else if let Some(body) = raw.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(body, false, truncated).map(|text| (text, TextEncoding::Utf16BeBom))
    } else if let Some(text) = decode_utf8_prefix(raw, truncated) {
        Some((text, TextEncoding::Utf8))
    } else if policy.allow_latin1_fallback && !raw.contains(&0) {
        let text: String = raw.iter().map(|&b| char::from(b)).collect();
        Some((text, TextEncoding::Latin1))
    } else {
        None
    };

    if let Some((text, encoding)) = decoded {
        LoadedFile::Text(DecodedText {
            text,
            encoding,
            readonly,
            truncated,
            total_bytes: total,
            baseline: (!readonly).then(|| raw.to_vec()),
        })
    } else {
        let hex_cap = policy.effective_hex_cap();
        let preview_bytes = raw.len().min(hex_cap);
        LoadedFile::Binary(BinaryPreview {
            total_bytes: total,
            preview_bytes,
            truncated: total > preview_bytes as u64,
            hex_dump: format_hex_preview(raw, hex_cap),
        })
    }
}

/// Read a local file using `policy`, supporting UTF-8/UTF-16 BOM transcoding,
/// bounded read-only streaming for large logs (>2 MiB up to `max_readonly_bytes`),
/// and read-only hex dump previews for binary files.
pub fn read_with_policy(path: &Path, policy: &ReadPolicy) -> Result<LoadedFile, String> {
    let error = |e| format!("{}: {e}", path.display());
    let meta = fs::symlink_metadata(path).map_err(error)?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    let cap = policy.effective_readonly_cap();
    let mut bytes = Vec::with_capacity(meta.len().min(cap) as usize);
    File::open(path)
        .map_err(error)?
        .take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    let truncated = bytes.len() as u64 > cap;
    if truncated {
        bytes.truncate(cap as usize);
    }
    let total = meta.len().max(bytes.len() as u64 + u64::from(truncated));
    Ok(decode_bytes(&bytes, total, truncated, policy))
}

fn read_exact_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let error = |e| format!("{}: {e}", path.display());
    let meta = fs::symlink_metadata(path).map_err(error)?;
    if !meta.is_file() {
        return Err(format!("{} is not a regular file", path.display()));
    }
    if meta.len() > limit {
        return Err(format!(
            "{} exceeds the editable file limit",
            path.display()
        ));
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .map_err(error)?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 > limit {
        return Err(format!(
            "{} exceeds the editable file limit",
            path.display()
        ));
    }
    Ok(bytes)
}

/// Atomically encode and persist `text` in `encoding` (up to `max_editable_bytes`),
/// verifying `expected_baseline` immediately before the rename and returning the
/// newly persisted byte baseline.
pub fn save_encoded(
    path: &Path,
    text: &str,
    encoding: TextEncoding,
    max_editable_bytes: u64,
    expected_baseline: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
    let limit = max_editable_bytes.min(HARD_MAX_READONLY_BYTES);
    let encoded = encoding.encode(text)?;
    if encoded.len() as u64 > limit {
        return Err(format!(
            "Encoded file exceeds the {limit}-byte editable limit"
        ));
    }
    let parent = path
        .parent()
        .ok_or_else(|| format!("Invalid path: {}", path.display()))?;
    let error = |e| format!("{}: {e}", path.display());
    let mut stage = NamedTempFile::new_in(parent).map_err(error)?;
    stage.write_all(&encoded).map_err(error)?;
    if expected_baseline.is_some() {
        let meta = fs::symlink_metadata(path).map_err(error)?;
        if !meta.is_file() || meta.permissions().readonly() {
            return Err(format!("Cannot replace {}", path.display()));
        }
        #[cfg(unix)]
        stage
            .as_file()
            .set_permissions(meta.permissions())
            .map_err(error)?;
    }
    stage.as_file().sync_all().map_err(error)?;
    if let Some(original) = expected_baseline {
        let check_cap = limit.max(original.len() as u64);
        let mut delays = [4, 12, 32].into_iter();
        loop {
            if read_exact_bounded(path, check_cap)? != original {
                return Err(format!(
                    "{} changed on disk. Save as a different file.",
                    path.display()
                ));
            }
            let Err(failed) = stage.persist(path) else {
                break;
            };
            if cfg!(windows)
                && matches!(failed.error.raw_os_error(), Some(5 | 32 | 33))
                && let Some(ms) = delays.next()
            {
                stage = failed.file;
                std::thread::sleep(std::time::Duration::from_millis(ms));
                let meta = fs::symlink_metadata(path).map_err(error)?;
                if !meta.is_file() || meta.permissions().readonly() {
                    return Err(format!("Cannot replace {}", path.display()));
                }
                continue;
            }
            return Err(format!("{}: {}", path.display(), failed.error));
        }
    } else {
        stage.persist_noclobber(path).map_err(|e| error(e.error))?;
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn utf16_and_utf8_bom_round_trip_atomically_and_detect_disk_drift() {
        let dir = tempdir().unwrap();
        for encoding in [
            TextEncoding::Utf8,
            TextEncoding::Utf8Bom,
            TextEncoding::Utf16LeBom,
            TextEncoding::Utf16BeBom,
        ] {
            let path = dir.path().join(format!("sample-{:?}.txt", encoding));
            let initial = "Windows 注册表 🦀\r\nLine 2\r\n";
            let baseline = save_encoded(&path, initial, encoding, MAX_BYTES, None).unwrap();
            let LoadedFile::Text(loaded) = read_with_policy(&path, &ReadPolicy::default()).unwrap()
            else {
                panic!("expected decoded text for {encoding:?}");
            };
            assert_eq!(loaded.encoding, encoding);
            assert_eq!(loaded.text, initial);
            assert!(!loaded.readonly);
            assert!(!loaded.truncated);
            assert_eq!(loaded.baseline.as_deref(), Some(baseline.as_slice()));

            let updated = "Updated 配置 🚀\r\n";
            let next_base = save_encoded(
                &path,
                updated,
                encoding,
                MAX_BYTES,
                loaded.baseline.as_deref(),
            )
            .unwrap();
            // Stale baseline fails closed without clobbering disk.
            assert!(save_encoded(&path, "stale", encoding, MAX_BYTES, Some(&baseline)).is_err());
            assert_eq!(fs::read(&path).unwrap(), next_base);
        }
    }

    #[test]
    fn large_logs_open_readonly_on_scalar_boundaries_without_retaining_duplicate_baselines() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("nginx-access.log");
        // Build a UTF-8 log whose truncation boundary lands mid-CJK scalar ("界" = 3 bytes).
        let content = format!("{}界tail\n", "a".repeat(1023));
        fs::write(&log_path, content.as_bytes()).unwrap();

        let policy = ReadPolicy {
            max_editable_bytes: 512,
            max_readonly_bytes: 1025, // cuts 2 bytes into 3-byte "界"
            ..ReadPolicy::default()
        };
        let LoadedFile::Text(loaded) = read_with_policy(&log_path, &policy).unwrap() else {
            panic!("expected read-only text");
        };
        assert!(loaded.readonly);
        assert!(loaded.truncated);
        assert_eq!(loaded.total_bytes, content.len() as u64);
        assert_eq!(loaded.text.len(), 1023);
        assert!(loaded.baseline.is_none());
    }

    #[test]
    fn binary_files_produce_bounded_hex_previews_while_latin1_fallback_is_opt_in() {
        let elf = [
            0x7F, b'E', b'L', b'F', 0x02, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0xDE, 0xAD,
            0xBE, 0xEF, 0x41,
        ];
        let LoadedFile::Binary(bin) = decode_bytes(&elf, 8192, true, &ReadPolicy::default()) else {
            panic!("expected binary preview");
        };
        assert_eq!(bin.total_bytes, 8192);
        assert!(bin.truncated);
        assert!(bin.hex_dump.starts_with(
            "00000000  7f 45 4c 46 02 01 01 00  00 00 00 00 de ad be ef  |.ELF............|"
        ));
        assert!(bin.hex_dump.contains("00000010  41"));

        let legacy = [b'c', b'a', b'f', 0xE9]; // "café" in ISO-8859-1
        assert!(matches!(
            decode_bytes(&legacy, 4, false, &ReadPolicy::default()),
            LoadedFile::Binary(_)
        ));
        let latin1_policy = ReadPolicy {
            allow_latin1_fallback: true,
            ..ReadPolicy::default()
        };
        let LoadedFile::Text(decoded) = decode_bytes(&legacy, 4, false, &latin1_policy) else {
            panic!("expected Latin-1 fallback");
        };
        assert_eq!(decoded.encoding, TextEncoding::Latin1);
        assert_eq!(decoded.text, "café");
        assert_eq!(TextEncoding::Latin1.encode("café").unwrap(), legacy);
        assert!(TextEncoding::Latin1.encode("🦀").is_err());
    }

    #[test]
    fn bom_metadata_is_strictly_separated_from_leading_feff_in_body() {
        let body_with_feff = "\u{feff}leading ZWNBSP 正文\n";
        for encoding in [
            TextEncoding::Utf8Bom,
            TextEncoding::Utf16LeBom,
            TextEncoding::Utf16BeBom,
        ] {
            let wire = encoding.encode(body_with_feff).unwrap();
            let LoadedFile::Text(decoded) =
                decode_bytes(&wire, wire.len() as u64, false, &ReadPolicy::default())
            else {
                panic!("expected decoded text for {encoding:?}");
            };
            assert_eq!(decoded.encoding, encoding);
            assert_eq!(decoded.text, body_with_feff);
            // Re-encoding decoded.text must reproduce the exact wire bytes without losing U+FEFF.
            assert_eq!(decoded.encoding.encode(&decoded.text).unwrap(), wire);
        }
        // BOM-less UTF-8 rejects a leading U+FEFF because reopening would consume it as a BOM.
        assert!(TextEncoding::Utf8.encode(body_with_feff).is_err());
    }
}
