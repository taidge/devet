use super::transform::Transform;
use super::*;

pub(super) fn pop(input: &mut &str) -> Option<char> {
    let ch = input.chars().next()?;
    *input = &input[ch.len_utf8()..];
    Some(ch)
}

fn eat(input: &mut &str, c: char) -> bool {
    if let Some(rest) = input.strip_prefix(c) {
        *input = rest;
        true
    } else {
        false
    }
}

struct Parser<'a> {
    input: &'a str,
    doc: &'a Document,
    at: usize,
    selected: &'a str,
    template: Template,
    markers: usize,
    transforms: usize,
    remaining: usize,
}

pub(super) fn parse(
    doc: &Document,
    at: usize,
    selected: &str,
    source: &str,
    adjust: bool,
) -> Result<Template, String> {
    if source.len() > LIMIT || selected.len() > LIMIT {
        return Err("Snippet too large".into());
    }
    let source = normalized(source);
    let prefix = &doc.text[line_start(&doc.text, at)..at];
    let indent = &prefix[..prefix.len() - prefix.trim_start_matches([' ', '\t']).len()];
    let source = if adjust && !indent.is_empty() && source.contains('\n') {
        if source.matches('\n').count().saturating_mul(indent.len()) > LIMIT - source.len() {
            return Err("Indented snippet too large".into());
        }
        source.replace('\n', &format!("\n{indent}"))
    } else {
        source
    };
    let mut parser = Parser {
        input: &source,
        doc,
        at,
        selected,
        template: Template::default(),
        markers: 0,
        transforms: 0,
        remaining: LIMIT,
    };
    parser.template.root = parser.sequence(0, true)?;
    Ok(parser.template)
}

impl Parser<'_> {
    fn variable(&self, name: &str) -> Option<String> {
        let text = &self.doc.text;
        let path = self.doc.path.as_deref();
        let file = path
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or(&self.doc.title);
        let word = |c: char| c == '_' || c.is_alphanumeric();
        let value = match name {
            "TM_SELECTED_TEXT" | "SELECTION" => self.selected,
            "TM_CURRENT_LINE" => &text[line_start(text, self.at)..line_end(text, self.at)],
            "TM_CURRENT_WORD" => {
                let start = text[..self.at].trim_end_matches(word).len();
                let end = text.len() - text[self.at..].trim_start_matches(word).len();
                &text[start..end]
            }
            "TM_LINE_INDEX" | "TM_LINE_NUMBER" => {
                let n = self.doc.coordinates(self.at).0;
                return Some((n + usize::from(name == "TM_LINE_NUMBER")).to_string());
            }
            "TM_FILEPATH" => path?.to_str()?,
            "TM_DIRECTORY" => path?.parent()?.to_str()?,
            "TM_FILENAME" => file,
            "TM_FILENAME_BASE" => std::path::Path::new(file).file_stem()?.to_str()?,
            "CURSOR_INDEX" => "0",
            "CURSOR_NUMBER" => "1",
            "LINE_COMMENT" => match self.doc.language.as_str() {
                "Python" | "Shell" | "YAML" | "TOML" | "Ruby" => "#",
                "SQL" | "Lua" => "--",
                _ => "//",
            },
            _ => return None,
        };
        (!value.is_empty()).then(|| value.to_owned())
    }

    fn sequence(&mut self, depth: usize, enabled: bool) -> Result<Vec<Node>, String> {
        if depth > DEPTH {
            return Err("Snippet defaults nested too deeply".into());
        }
        let mut nodes = Vec::new();
        let mut text = String::new();
        while let Some(ch) = pop(&mut self.input) {
            match ch {
                '}' if depth > 0 => {
                    if !text.is_empty() {
                        nodes.push(Node::Text(text));
                    }
                    return Ok(nodes);
                }
                '\\' if self.input.starts_with(['\\', '$', '}']) => {
                    text.push(pop(&mut self.input).unwrap())
                }
                '$' if self
                    .input
                    .starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_' || c == '{') =>
                {
                    self.markers += 1;
                    if self.markers > 4096 {
                        return Err("Too many snippet markers".into());
                    }
                    if !text.is_empty() {
                        nodes.push(Node::Text(std::mem::take(&mut text)));
                    }
                    self.marker(&mut nodes, depth, enabled)?;
                }
                _ => text.push(ch),
            }
        }
        if depth > 0 {
            return Err("Unterminated snippet default".into());
        }
        if !text.is_empty() {
            nodes.push(Node::Text(text));
        }
        Ok(nodes)
    }

    fn marker(&mut self, nodes: &mut Vec<Node>, depth: usize, enabled: bool) -> Result<(), String> {
        let braced = eat(&mut self.input, '{');
        let numeric = self
            .input
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_digit);
        let count = self
            .input
            .bytes()
            .take_while(|b| {
                if numeric {
                    b.is_ascii_digit()
                } else {
                    b.is_ascii_alphanumeric() || *b == b'_'
                }
            })
            .count();
        if count == 0 {
            return Err("Expected a snippet variable or tab stop".into());
        }
        let (name, rest) = self.input.split_at(count);
        self.input = rest;
        let id = numeric
            .then(|| name.parse::<u32>())
            .transpose()
            .map_err(|_| "Snippet tab stop number is too large")?;
        let value = if enabled && !numeric {
            self.variable(name)
        } else {
            None
        };
        let mut fallback = None;
        let mut transform = None;
        if braced {
            if eat(&mut self.input, ':') {
                fallback = Some(self.sequence(depth + 1, enabled && value.is_none())?);
            } else if eat(&mut self.input, '|') {
                let index = id.ok_or("Choices require a numbered tab stop")?;
                let items = self.choices()?;
                fallback = Some(vec![Node::Text(items[0].clone())]);
                if enabled {
                    self.template.choices.entry(index).or_insert(items);
                }
            } else if eat(&mut self.input, '/') {
                self.transforms += 1;
                if self.transforms > 64 {
                    return Err("Too many snippet transforms".into());
                }
                transform = Some(Box::new(Transform::parse(&mut self.input)?));
            } else if !eat(&mut self.input, '}') {
                return Err("Malformed snippet placeholder".into());
            }
        }
        if !enabled {
            return Ok(());
        }
        if let Some(index) = id {
            if let Some(default) = fallback {
                self.template.fields.entry(index).or_insert(default);
            }
            nodes.push(Node::Field(index, transform));
        } else if let Some(transform) = transform {
            let expanded = transform.apply(value.as_deref().unwrap_or(""))?;
            self.variable_text(nodes, expanded)?;
        } else if let Some(value) = value {
            self.variable_text(nodes, value)?;
        } else if let Some(default) = fallback {
            nodes.extend(default);
        }
        Ok(())
    }

    fn variable_text(&mut self, nodes: &mut Vec<Node>, text: String) -> Result<(), String> {
        self.remaining = self
            .remaining
            .checked_sub(text.len())
            .ok_or("Snippet variables too large")?;
        nodes.push(Node::Text(text));
        Ok(())
    }

    fn choices(&mut self) -> Result<Vec<String>, String> {
        let mut options = Vec::new();
        let mut item = String::new();
        while let Some(ch) = pop(&mut self.input) {
            match ch {
                '|' if eat(&mut self.input, '}') => {
                    options.push(item);
                    return Ok(options);
                }
                ',' => {
                    if options.len() >= 1024 {
                        return Err("Too many snippet choices".into());
                    }
                    options.push(std::mem::take(&mut item));
                }
                '\\' if self.input.starts_with(['\\', ',', '|', '$', '}']) => {
                    item.push(pop(&mut self.input).unwrap())
                }
                _ => item.push(ch),
            }
        }
        Err("Unterminated snippet choice".into())
    }
}
