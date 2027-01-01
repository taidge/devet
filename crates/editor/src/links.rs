//! Ordered non-overlapping document links. Positions are UTF-8 byte offsets.
use regex::Regex;
use std::{borrow::Cow, cmp::Reverse, ops::Range, sync::LazyLock};

const MAX_LINKS: usize = 4096;
const MAX_TARGET: usize = 8192;
const SCAN_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub span: Range<usize>,
    pub target: Option<String>,
    pub tooltip: Option<String>,
    /// Index into the original provider response, absent on locally scanned links.
    pub provider: Option<usize>,
}

/// Resolve shared edges in favor of the link that starts at the caret.
/// Only keyboard navigation also accepts the position just past a link.
pub fn at(links: &[Link], byte: usize, include_end: bool) -> Option<usize> {
    let i = links
        .partition_point(|link| link.span.start <= byte)
        .checked_sub(1)?;
    let end = links[i].span.end;
    (byte < end || (include_end && byte == end)).then_some(i)
}

/// A provider range owns its entire span, even before its target is resolved.
/// For ties within one source, prefer the widest range, then response order.
pub fn merge(mut provider: Vec<Link>, mut local: Vec<Link>) -> Vec<Link> {
    for links in [&mut provider, &mut local] {
        links.retain(|link| !link.span.is_empty());
        links.truncate(MAX_LINKS);
        links.sort_by_key(|link| (link.span.start, Reverse(link.span.end)));
    }
    let mut end = 0;
    provider.retain(|link| {
        if link.span.start < end {
            return false;
        }
        end = link.span.end;
        true
    });
    // Reject overlaps before deduplicating the fallback ranges: a rejected
    // outer link must not suppress an otherwise valid inner link.
    let mut next = 0;
    end = 0;
    local.retain(|link| {
        while next < provider.len() && provider[next].span.end <= link.span.start {
            next += 1;
        }
        if link.span.start < end
            || provider
                .get(next)
                .is_some_and(|p| p.span.start < link.span.end)
        {
            return false;
        }
        end = link.span.end;
        true
    });
    provider.extend(local.into_iter().take(MAX_LINKS - provider.len()));
    provider.sort_unstable_by_key(|link| link.span.start);
    provider
}

fn url_prefix(text: &str) -> bool {
    ["http://", "https://", "file://"].iter().any(|p| {
        text.get(..p.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(p))
    })
}

fn url(text: &str) -> bool {
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("file") {
        return !rest.trim_matches('/').is_empty();
    }
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return false;
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let port = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if let Some(addr) = host.strip_prefix('[') {
        let Some((addr, suffix)) = addr.split_once(']') else {
            return false;
        };
        return addr.parse::<std::net::Ipv6Addr>().is_ok()
            && (suffix.is_empty() || suffix.strip_prefix(':').is_some_and(port));
    }
    let domain = match host.split_once(':') {
        Some((domain, suffix)) if port(suffix) => domain,
        Some(_) => return false,
        None => host,
    };
    domain.chars().any(char::is_alphanumeric)
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn relative(text: &str, markdown: bool) -> bool {
    if markdown && let Some(anchor) = text.strip_prefix('#') {
        return !anchor.is_empty() && !anchor.contains(['/', '\\', ':', '#', '?']);
    }
    let path = text.split(['#', '?']).next().unwrap_or_default();
    if path.starts_with(['/', '\\']) || path.contains([':', '<', '>', '|', '*', '"']) {
        return false;
    }
    let Some(name) = path.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()) else {
        return false;
    };
    if !name.chars().any(char::is_alphanumeric) {
        return false;
    }
    // Bare ./ and ../ occur in arithmetic, globs and regular expressions.
    // In prose require a file name, not just a slash between operands.
    markdown && path.contains(['/', '\\'])
        || (name.starts_with('.')
            && name[1..]
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_')))
        || name.rsplit_once('.').is_some_and(|(stem, ext)| {
            !stem.is_empty()
                && ext.chars().any(char::is_alphabetic)
                && ext
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        })
        || matches!(
            name,
            "README" | "LICENSE" | "CHANGELOG" | "Makefile" | "Dockerfile"
        )
}

// Delimiters belong to the destination only in matched pairs. This keeps
// Wikipedia paths, IPv6 and square-bracketed spaces intact while discarding
// the closing punctuation of the surrounding sentence.
fn bare_end(text: &str, before: char) -> usize {
    let mut stack = [(char::default(), 0usize); 32];
    let mut depth = 0;
    let mut end = 0;
    for (i, ch) in text.char_indices() {
        if ch.is_control()
            || (ch.is_whitespace() && !(ch == ' ' && depth > 0 && stack[depth - 1].0 == ']'))
        {
            break;
        }
        if "<>|、。｡､，．：；！？‘〈「『〔（［｛｢｣｝］）〕』」〉’｀～…".contains(ch)
        {
            break;
        }
        if matches!(ch, ',' | ';') && depth == 0 {
            let after = &text[i + 1..];
            if url_prefix(after) || after.starts_with("./") || after.starts_with("../") {
                break;
            }
        }
        match ch {
            '(' | '[' | '{' | '《' | '【' | '“' => {
                if depth == stack.len() {
                    break;
                }
                let close = match ch {
                    '(' => ')',
                    '[' => ']',
                    '{' => '}',
                    '《' => '》',
                    '【' => '】',
                    _ => '”',
                };
                stack[depth] = (close, i);
                depth += 1;
            }
            ')' | ']' | '}' | '》' | '】' | '”' => {
                if depth == 0 || stack[depth - 1].0 != ch {
                    break;
                }
                depth -= 1;
            }
            '"' | '\'' | '\x60' if ch == before || !matches!(before, '"' | '\'' | '\x60') => break,
            '*' if before == '*' => break,
            _ => {}
        }
        end = i + ch.len_utf8();
        if end > MAX_TARGET {
            return end;
        }
    }
    if depth != 0 {
        end = stack[0].1;
    }
    text[..end]
        .trim_end_matches(['.', ',', ';', ':', '!', '?'])
        .len()
}

// Return just the destination, excluding delimiters and any optional title.
// Bound failed parses as well as successful ones on malformed Markdown.
fn destination(text: &str, reference: bool) -> Option<Range<usize>> {
    let text = &text[..text.floor_char_boundary(MAX_TARGET + 512)];
    let body = text.trim_start_matches([' ', '\t']);
    let angle = body.starts_with('<');
    let start = text.len() - body.len() + usize::from(angle);
    let mut end = start;
    let mut escaped = false;
    let mut depth = 0usize;
    for ch in text[start..].chars() {
        if ch.is_control() && ch != '\t' {
            return None;
        }
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '<' {
            return None;
        } else if angle {
            if ch == '>' {
                break;
            }
        } else if ch == ']' && text[end..].starts_with("](") {
            // Do not scan through subsequent Markdown links on a malformed line.
            return None;
        } else if ch.is_whitespace() || (depth == 0 && ch == ')') {
            break;
        } else if ch == '(' {
            depth += 1;
        } else if ch == ')' {
            depth -= 1;
        }
        end += ch.len_utf8();
        if end - start > MAX_TARGET {
            return None;
        }
    }
    if start == end || escaped || depth != 0 {
        return None;
    }
    let rest = if angle {
        text[end..].strip_prefix('>')?
    } else {
        &text[end..]
    };
    let rest = rest.trim_start_matches([' ', '\t']);
    let rest = match rest.chars().next() {
        Some(open @ ('\'' | '"' | '(')) => {
            let close = if open == '(' { ')' } else { open };
            let mut chars = rest[1..].chars();
            loop {
                match chars.next()? {
                    '\\' => {
                        chars.next()?;
                    }
                    c if c == close => break,
                    _ => {}
                }
            }
            chars.as_str().trim_start_matches([' ', '\t'])
        }
        _ => rest,
    };
    if (reference && rest.is_empty()) || (!reference && rest.starts_with(')')) {
        Some(start..end)
    } else {
        None
    }
}

fn unescape(text: &str) -> Cow<'_, str> {
    if !text.contains('\\') {
        return Cow::Borrowed(text);
    }
    let mut chars = text.chars().peekable();
    let mut target = String::with_capacity(text.len());
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && chars
                .peek()
                .is_some_and(|c| c.is_ascii_punctuation() || *c == ' ')
        {
            target.push(chars.next().unwrap());
        } else {
            target.push(ch);
        }
    }
    Cow::Owned(target)
}

/// Scan a bounded prefix without allocating a character table or translating
/// offsets. The extra lookahead prevents a truncated URL at the scan cutoff.
pub fn scan(text: &str) -> Vec<Link> {
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i-u:https?://|file://)|\.\.?/|\[|\][(:]?").unwrap());
    let mut links = Vec::new();
    let mut offset = 0;
    for line in
        text[..text.floor_char_boundary(SCAN_BYTES + MAX_TARGET + 1024)].split_inclusive('\n')
    {
        if offset >= SCAN_BYTES {
            break;
        }
        let line_len = line.len();
        let line = line.trim_end_matches(['\r', '\n']);
        if line.len() < 5 || (!line.contains('/') && !line.contains(']')) {
            offset += line_len;
            continue;
        }
        let mut cursor = 0;
        let mut label = None;
        while let Some(marker) = MARKER.find_at(line, cursor) {
            let mut start = marker.start();
            if offset + start >= SCAN_BYTES || links.len() == MAX_LINKS {
                return links;
            }
            cursor = marker.end();
            let before = line[..start].chars().next_back().unwrap_or_default();
            let (end, target) = match marker.as_str() {
                "[" => {
                    label = (!before.is_ascii_alphanumeric() && !matches!(before, '\\' | '_'))
                        .then_some(start);
                    continue;
                }
                "]" | "](" | "]:" => {
                    let Some(open) = label.take() else {
                        continue;
                    };
                    let reference = marker.as_str() == "]:";
                    if marker.as_str() == "]"
                        || start - open > 4096
                        || reference && (open > 3 || !line[..open].trim().is_empty())
                    {
                        continue;
                    }
                    let Some(range) = destination(&line[cursor..], reference) else {
                        continue;
                    };
                    start = cursor + range.start;
                    cursor += range.end;
                    let raw = &line[start..cursor];
                    let target = unescape(raw);
                    if !url(&target) && !relative(&target, true) {
                        continue;
                    }
                    (cursor, target)
                }
                token => {
                    if before.is_ascii_alphanumeric()
                        || matches!(before, '_' | '.' | '/' | '\\' | '-' | '+')
                    {
                        continue;
                    }
                    let len = bare_end(&line[start..], before);
                    cursor = cursor.max(start + len);
                    if len > MAX_TARGET || len <= token.len() {
                        continue;
                    }
                    let raw = &line[start..start + len];
                    let valid = if token.starts_with('.') {
                        relative(raw, false)
                    } else {
                        url(raw)
                    };
                    if !valid {
                        continue;
                    }
                    (start + len, Cow::Borrowed(raw))
                }
            };
            links.push(Link {
                span: offset + start..offset + end,
                target: Some(target.into_owned()),
                tooltip: None,
                provider: None,
            });
        }
        offset += line_len;
    }
    links
}

#[cfg(test)]
mod tests {
    use super::*;

    fn targets(text: &str) -> Vec<String> {
        let links = scan(text);
        assert!(
            links
                .windows(2)
                .all(|pair| pair[0].span.end <= pair[1].span.start)
        );
        links
            .into_iter()
            .map(|link| {
                assert!(link.provider.is_none() && link.tooltip.is_none());
                assert!(!link.span.is_empty());
                assert!(text.get(link.span).is_some());
                link.target.unwrap()
            })
            .collect()
    }

    #[test]
    fn unicode_crlf_and_balanced_delimiters_keep_original_byte_ranges() {
        let text = "🦀（参考 https://例子.测试/百科/《新青年》）。\r\n(HTTP://[::1]:8000/a(b(c))?x=1), **https://host/wiki/【故事】**";
        let links = scan(text);
        let expected = [
            "https://例子.测试/百科/《新青年》",
            "HTTP://[::1]:8000/a(b(c))?x=1",
            "https://host/wiki/【故事】",
        ];
        assert_eq!(links.len(), expected.len());
        for (index, (link, expected)) in links.iter().zip(expected).enumerate() {
            assert_eq!(&text[link.span.clone()], expected);
            assert_eq!(link.target.as_deref(), Some(expected));
            assert_eq!(at(&links, link.span.start, false), Some(index));
            assert_eq!(at(&links, link.span.end, false), None);
            assert_eq!(at(&links, link.span.end, true), Some(index));
        }
    }

    #[test]
    fn url_delimiters_and_explicit_paths_preserve_escaping() {
        assert_eq!(
            targets(
                "GET|https://site/a/[two words]|here\n\"https://host/f('arg')\",file:///./docs/x%20y.md#L12\n<file:///C:/目录/文件.rs> ./src/lib.rs,../tests/t.rs; ./.gitignore"
            ),
            [
                "https://site/a/[two words]",
                "https://host/f('arg')",
                "file:///./docs/x%20y.md#L12",
                "file:///C:/目录/文件.rs",
                "./src/lib.rs",
                "../tests/t.rs",
                "./.gitignore"
            ]
        );
    }

    #[test]
    fn markdown_titles_spaces_references_images_and_escaped_parens() {
        let text = r#"[文档](<docs/入门 指南.md#L3> "说明") ![x](images/icon(2).svg)
[index]: ../guide/README.md 'read this'
[escaped](a\ b\(1\).txt) [code](src/lib.rs#L1-L3) [root](Cargo.toml)
[web](https://host/path(foo) "label")"#;
        assert_eq!(
            targets(text),
            [
                "docs/入门 指南.md#L3",
                "images/icon(2).svg",
                "../guide/README.md",
                "a b(1).txt",
                "src/lib.rs#L1-L3",
                "Cargo.toml",
                "https://host/path(foo)"
            ]
        );
        let links = scan(text);
        assert_eq!(&text[links[3].span.clone()], r"a\ b\(1\).txt");
        assert_eq!(at(&links, text.find("说明").unwrap(), true), None);
    }

    #[test]
    fn reject_code_expressions_unsupported_schemes_and_malformed_targets() {
        let text = r#"object.field obj[0](value.field) path./fake.txt x../y.md 1./2 5../10 ../2 ./3.14
let r = /.*\/foo/; ./ ../ .// index[i](v) list[2](foo.bar)
xhttps://host/a ftp://host/x https:// /http://other https:///bad http://:80
[empty]() [fragment](#) [remote](//share/file.txt) [bad](command:hello.txt)
[link](javascript:alert(1)) [root](/system/file) [not link](obj + other)
[open](missing.md"#;
        assert!(scan(text).is_empty());
        assert_eq!(
            scan("[fragment](#here)")[0].target.as_deref(),
            Some("#here")
        );
    }

    fn item(span: Range<usize>, provider: Option<usize>) -> Link {
        Link {
            span,
            target: provider.is_none().then(|| "local".to_string()),
            provider,
            tooltip: None,
        }
    }

    #[test]
    fn provider_wins_even_when_unresolved_and_shared_edges_prefer_right() {
        let provider = vec![
            item(18..20, Some(0)),
            item(4..7, Some(1)),
            item(4..9, Some(2)),
            item(4..9, Some(3)),
            item(6..10, Some(4)),
            item(14..14, Some(5)),
        ];
        let local = vec![
            item(20..25, None),
            item(3..14, None),
            item(0..4, None),
            item(9..12, None),
            item(17..21, None),
            item(18..20, None),
        ];
        let links = merge(provider, local);
        assert_eq!(
            links,
            vec![
                item(0..4, None),
                item(4..9, Some(2)),
                item(9..12, None),
                item(18..20, Some(0)),
                item(20..25, None)
            ]
        );
        for include_end in [false, true] {
            assert_eq!(at(&links, 4, include_end), Some(1));
            assert_eq!(at(&links, 9, include_end), Some(2));
            assert_eq!(at(&links, 20, include_end), Some(4));
            assert_eq!(at(&links, 13, include_end), None);
            assert_eq!(at(&links, usize::MAX, include_end), None);
            assert_eq!(at(&[], 0, include_end), None);
        }
        assert_eq!(at(&links, 25, true), Some(4));
        assert_eq!(at(&links, 25, false), None);
    }

    #[test]
    fn bounded_targets_and_provider_reservation() {
        let huge = format!("https://host/{} https://ok", "界".repeat(MAX_TARGET));
        assert_eq!(targets(&huge), ["https://ok"]);
        let text = "https://ok\n".repeat(MAX_LINKS + 10);
        let local = scan(&text);
        assert_eq!(local.len(), MAX_LINKS);
        let last = item(text.len()..text.len() + 5, Some(42));
        let result = merge(vec![last.clone()], local);
        assert_eq!(result.len(), MAX_LINKS);
        assert_eq!(result.last(), Some(&last));
    }
}
