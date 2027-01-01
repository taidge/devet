//! Incremental styling for one console stream. OSC/DCS payloads are never
//! buffered. Non-SGR controls cannot change the visible text or run actions.
use super::{ConsoleColor, ConsoleStyle};

const MAX_PARAMS: usize = 128;

#[derive(Clone, Copy, Default)]
enum Escape {
    #[default]
    Plain,
    Lead,
    Csi,
    Discard,
    String,
    StringEnd,
}

#[derive(Default)]
pub(super) struct Parser {
    escape: Escape,
    params: String,
    pub(super) style: ConsoleStyle,
}

impl Parser {
    /// A line break always ends a malformed escape. A valid SGR persists
    /// across line breaks, even when all remaining text on a row is clipped.
    pub(super) fn visible(&mut self, ch: char) -> bool {
        use Escape::*;
        self.escape = match (self.escape, ch) {
            (_, '\r' | '\n') => {
                self.escape = Plain;
                return true;
            }
            (String | StringEnd, '\x07' | '\u{9c}') | (StringEnd, '\\') => Plain,
            (String | StringEnd, '\x1b') => StringEnd,
            (String | StringEnd, _) => String,
            (_, '\x1b') => Lead,
            (Lead, '[') | (_, '\u{9b}') => {
                self.params.clear();
                Csi
            }
            (Lead, ']' | 'P' | '^' | '_' | 'X') | (_, '\u{9d}') => String,
            (Lead, ' '..='/') => Lead,
            (Csi, 'm') => {
                if let Some(style) = apply(self.style, &self.params) {
                    self.style = style;
                }
                Plain
            }
            (Lead, _) | (Csi | Discard, '@'..='~') => Plain,
            (Csi, '0'..='9' | ';' | ':') if self.params.len() < MAX_PARAMS => {
                self.params.push(ch);
                Csi
            }
            (Csi | Discard, _) => Discard,
            (Plain, _) => return ch == '\t' || !ch.is_control(),
        };
        false
    }
}

// Consume the whole color tuple, never treating a malformed component as
// another style code. Colon form also allows an omitted/default color space.
fn color<'a>(args: &mut impl Iterator<Item = &'a str>, colon: bool) -> Option<ConsoleColor> {
    match args.next()? {
        "5" => Some(ConsoleColor::Indexed(args.next()?.parse().ok()?)),
        "2" => {
            let mut red = args.next()?;
            let mut green = args.next()?;
            let mut blue = args.next()?;
            if colon && let Some(last) = args.next() {
                if !matches!(red, "" | "0") {
                    return None;
                }
                (red, green, blue) = (green, blue, last);
            }
            Some(ConsoleColor::Rgb(
                red.parse().ok()?,
                green.parse().ok()?,
                blue.parse().ok()?,
            ))
        }
        _ => None,
    }
}

fn apply(mut style: ConsoleStyle, params: &str) -> Option<ConsoleStyle> {
    use ConsoleColor::Indexed;
    let mut args = params.split(';');
    while let Some(group) = args.next() {
        let mut sub = group.split(':');
        let first = sub.next()?;
        let code = if first.is_empty() {
            0
        } else {
            first.parse::<u16>().ok()?
        };
        let colon = group.contains(':');
        match code {
            38 | 48 | 58 => {
                let value = if colon {
                    let color = color(&mut sub, true)?;
                    if sub.next().is_some() {
                        return None;
                    }
                    color
                } else {
                    color(&mut args, false)?
                };
                match code {
                    38 => style.foreground = Some(value),
                    48 => style.background = Some(value),
                    _ => style.underline_color = Some(value),
                }
            }
            4 if colon => style.underline = sub.next()? != "0",
            _ if colon => continue,
            0 => style = ConsoleStyle::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 | 21 => style.underline = true,
            7 => style.inverse = true,
            8 => style.hidden = true,
            9 => style.strike = true,
            22 => (style.bold, style.dim) = (false, false),
            23 => style.italic = false,
            24 => style.underline = false,
            27 => style.inverse = false,
            28 => style.hidden = false,
            29 => style.strike = false,
            30..=37 => style.foreground = Some(Indexed((code - 30) as u8)),
            39 => style.foreground = None,
            40..=47 => style.background = Some(Indexed((code - 40) as u8)),
            49 => style.background = None,
            59 => style.underline_color = None,
            90..=97 => style.foreground = Some(Indexed((code - 90 + 8) as u8)),
            100..=107 => style.background = Some(Indexed((code - 100 + 8) as u8)),
            _ => {}
        }
    }
    Some(style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ConsoleColor::{Indexed, Rgb};

    fn feed(parser: &mut Parser, input: &str) -> String {
        input.chars().filter(|&ch| parser.visible(ch)).collect()
    }

    #[test]
    fn attributes_and_colors_reset_independently() {
        let mut p = Parser::default();
        feed(&mut p, "\x1b[1;2;3;4;7;7;8;9;91;107;58;5;245m");
        assert_eq!(
            p.style,
            ConsoleStyle {
                bold: true,
                dim: true,
                italic: true,
                underline: true,
                inverse: true,
                hidden: true,
                strike: true,
                foreground: Some(Indexed(9)),
                background: Some(Indexed(15)),
                underline_color: Some(Indexed(245)),
            }
        );
        feed(&mut p, "\x1b[22;23;24;27;28;29;39m");
        assert_eq!(
            p.style,
            ConsoleStyle {
                background: Some(Indexed(15)),
                underline_color: Some(Indexed(245)),
                ..ConsoleStyle::default()
            }
        );
        feed(&mut p, "\x1b[49;59m");
        assert_eq!(p.style, ConsoleStyle::default());
        feed(&mut p, "\x1b[30;43;21m");
        assert!(p.style.underline);
        assert_eq!(p.style.foreground, Some(Indexed(0)));
        assert_eq!(p.style.background, Some(Indexed(3)));
        feed(&mut p, "\x1b[m");
        assert_eq!(p.style, ConsoleStyle::default());
    }

    #[test]
    fn split_extended_colors_accept_semicolon_and_colon_forms() {
        let mut p = Parser::default();
        for chunk in ["\u{9b}1;38;5;", "196;48;2;1;", "2;3;58:2::123:0:255;4:2m"] {
            assert!(feed(&mut p, chunk).is_empty());
        }
        assert_eq!(p.style.foreground, Some(Indexed(196)));
        assert_eq!(p.style.background, Some(Rgb(1, 2, 3)));
        assert_eq!(p.style.underline_color, Some(Rgb(123, 0, 255)));
        assert!(p.style.bold && p.style.underline);
        feed(&mut p, "\x1b[38:2:1:0:3;48:5:255;4:0;58;2;4;5;6m");
        assert_eq!(p.style.foreground, Some(Rgb(1, 0, 3)));
        assert_eq!(p.style.background, Some(Indexed(255)));
        assert_eq!(p.style.underline_color, Some(Rgb(4, 5, 6)));
        assert!(!p.style.underline);
        feed(&mut p, "\x1b[0m");
        assert_eq!(p.style, ConsoleStyle::default());
    }

    #[test]
    fn malformed_control_sequences_are_bounded_and_keep_prior_style() {
        let mut p = Parser::default();
        feed(&mut p, "\x1b[32m");
        let green = p.style;
        for bad in [
            "\x1b[1;38;5;256m",
            "\x1b[0;48;2;2;3m",
            "\x1b[?1m",
            "\x1b[2K",
        ] {
            assert!(feed(&mut p, bad).is_empty());
            assert_eq!(p.style, green);
        }
        feed(&mut p, "\x1b[");
        assert!(feed(&mut p, &"0;".repeat(40_000)).is_empty());
        assert!(p.params.len() <= MAX_PARAMS);
        assert_eq!(feed(&mut p, "m正文\x1b]8;;"), "正文");
        assert!(feed(&mut p, &"x".repeat(50_000)).is_empty());
        assert_eq!(feed(&mut p, "\x1b[0m\x1b\\link\u{9d}8;;\u{9c}"), "link");
        assert_eq!(p.style, green);
        assert_eq!(feed(&mut p, "\x1b[31\nok\x1b[0m"), "\nok");
        assert_eq!(p.style, ConsoleStyle::default());
    }
}
