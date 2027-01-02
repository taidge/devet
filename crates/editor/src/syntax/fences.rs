//! Markdown fenced blocks keep only the delimiter and a known dialect.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Fence {
    marker: u8,
    width: usize,
    pub(super) language: &'static str,
}

fn delimiter(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let marker = *trimmed.as_bytes().first()?;
    if !matches!(marker, b'`' | b'~') {
        return None;
    }
    let width = trimmed.bytes().take_while(|&b| b == marker).count();
    (width >= 3).then(|| (marker, width, &trimmed[width..]))
}

impl Fence {
    pub(super) fn open(line: &str) -> Option<Self> {
        let (marker, width, info) = delimiter(line)?;
        if marker == b'`' && info.contains('`') {
            return None;
        }
        let name = info
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(['{', '.', '}']);
        let language = if name.len() <= 32 {
            match name.to_ascii_lowercase().as_str() {
                "rust" | "rs" => "Rust",
                "javascript" | "js" | "mjs" | "cjs" => "JavaScript",
                "typescript" | "ts" | "mts" | "cts" => "TypeScript",
                "jsx" | "javascriptreact" => "JSX",
                "tsx" | "typescriptreact" => "TSX",
                "python" | "py" | "python3" => "Python",
                "go" | "golang" => "Go",
                "java" => "Java",
                "c" | "h" => "C",
                "c++" | "cpp" | "cc" | "cxx" | "hpp" => "C++",
                "c#" | "cs" | "csharp" => "C#",
                "html" | "htm" => "HTML",
                "xml" | "svg" => "XML",
                "css" => "CSS",
                "json" | "jsonc" => "JSON",
                "sql" | "postgresql" | "mysql" => "SQL",
                "toml" => "TOML",
                "yaml" | "yml" => "YAML",
                "bash" | "sh" | "shell" | "zsh" => "Shell",
                "dockerfile" | "docker" | "containerfile" => "Dockerfile",
                "ini" | "cfg" | "systemd" | "editorconfig" | "gitconfig" => "INI",
                "nginx" | "nginxconf" => "Nginx",
                _ => "Plain Text",
            }
        } else {
            "Plain Text"
        };
        Some(Self {
            marker,
            width,
            language,
        })
    }

    pub(super) fn closes(&self, line: &str) -> bool {
        delimiter(line).is_some_and(|(marker, width, rest)| {
            marker == self.marker
                && width >= self.width
                && rest.trim_matches([' ', '\t']).is_empty()
        })
    }
}
