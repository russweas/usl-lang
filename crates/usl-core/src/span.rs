use std::fmt;

/// Byte offset span in a source file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub const fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub const fn merge(self, other: Span) -> Span {
        Span {
            start: if self.start < other.start {
                self.start
            } else {
                other.start
            },
            end: if self.end > other.end {
                self.end
            } else {
                other.end
            },
        }
    }

    pub fn line_col(&self, source: &str) -> (usize, usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        let target = self.start.min(source.len());
        for (idx, ch) in source.char_indices() {
            if idx >= target {
                break;
            }
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub kind: ErrorKind,
    pub message: String,
    pub span: Option<Span>,
    pub file: Option<String>,
    pub help: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Lex,
    Parse,
    Type,
    Eval,
    Import,
    Schema,
    Emit,
}

impl fmt::Display for ErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorKind::Lex => write!(f, "lex error"),
            ErrorKind::Parse => write!(f, "parse error"),
            ErrorKind::Type => write!(f, "type error"),
            ErrorKind::Eval => write!(f, "eval error"),
            ErrorKind::Import => write!(f, "import error"),
            ErrorKind::Schema => write!(f, "schema error"),
            ErrorKind::Emit => write!(f, "emit error"),
        }
    }
}

impl Diagnostic {
    pub fn new(kind: ErrorKind, message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            kind,
            message: message.into(),
            span,
            file: None,
            help: None,
        }
    }

    pub fn with_file(mut self, file: impl Into<String>) -> Self {
        self.file = Some(file.into());
        self
    }

    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }

    pub fn render(&self, source: Option<&str>) -> String {
        let mut out = String::new();
        out.push_str(&format!("{}: {}", self.kind, self.message));
        if let (Some(span), Some(src)) = (self.span, source) {
            let (line, col) = span.line_col(src);
            let file = self.file.as_deref().unwrap_or("<input>");
            out.push_str(&format!("\n  --> {}:{}:{}", file, line, col));
            if let Some(src_line) = src.lines().nth(line.saturating_sub(1)) {
                out.push_str(&format!("\n   |\n{:>3} | {}\n   |", line, src_line));
                let caret_len = span.end.saturating_sub(span.start).max(1);
                let spaces = " ".repeat(col.saturating_sub(1));
                let max_carets = src_line.len().saturating_sub(col.saturating_sub(1)).max(1);
                let carets = "^".repeat(caret_len.min(max_carets));
                out.push_str(&format!(" {}{}", spaces, carets));
            }
        } else if let Some(file) = &self.file {
            out.push_str(&format!("\n  --> {}", file));
        }
        if let Some(help) = &self.help {
            out.push_str(&format!("\n  help: {}", help));
        }
        out
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.render(None))
    }
}

impl std::error::Error for Diagnostic {}

pub type Result<T> = std::result::Result<T, Diagnostic>;
