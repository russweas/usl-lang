use crate::span::{Diagnostic, ErrorKind, Result, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Literals
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Null,

    // Identifiers
    Ident(String),

    // Keywords
    Let,
    In,
    Fn,
    If,
    Then,
    Else,
    Match,
    Import,
    From,
    As,
    Type,
    Newtype,
    Struct,
    Enum,
    And,
    Or,
    Not,

    // Punctuation & Operators
    At,           // @
    LParen,       // (
    RParen,       // )
    LBracket,     // [
    RBracket,     // ]
    LBrace,       // {
    RBrace,       // }
    DoubleLBrack, // [[
    DoubleRBrack, // ]]
    Comma,        // ,
    Dot,          // .
    DotDot,       // ..
    Colon,        // :
    ColonColon,   // ::
    Semicolon,    // ;
    Eq,           // =
    EqEq,         // ==
    NotEq,        // !=
    Lt,           // <
    LtEq,         // <=
    Gt,           // >
    GtEq,         // >=
    Arrow,        // ->
    FatArrow,     // =>
    Plus,         // +
    PlusPlus,     // ++
    Minus,        // -
    Star,         // *
    Slash,        // /
    Percent,      // %
    Pipe,         // |
    PipeGt,       // |>
    Question,     // ?
    QuestionQ,    // ??
    SlashSlash,   // //

    Newline,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    pub fn tokenize(src: &'a str) -> Result<Vec<Token>> {
        let mut lexer = Self::new(src);
        let mut tokens = Vec::new();
        loop {
            let tok = lexer.next_token()?;
            let is_eof = tok.kind == TokenKind::Eof;
            tokens.push(tok);
            if is_eof {
                break;
            }
        }
        Ok(tokens)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_horizontal_ws_and_comments(&mut self) {
        loop {
            while let Some(b) = self.peek() {
                if b == b' ' || b == b'\t' || b == b'\r' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.peek() == Some(b'#') {
                while let Some(b) = self.peek() {
                    if b == b'\n' {
                        break;
                    }
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn next_token(&mut self) -> Result<Token> {
        self.skip_horizontal_ws_and_comments();
        let start = self.pos;
        let Some(b) = self.peek() else {
            return Ok(Token {
                kind: TokenKind::Eof,
                span: Span::new(start, start),
            });
        };

        if b == b'\n' {
            self.pos += 1;
            return Ok(Token {
                kind: TokenKind::Newline,
                span: Span::new(start, self.pos),
            });
        }

        if b == b'"' {
            return self.lex_double_string();
        }
        if b == b'\'' {
            return self.lex_single_string();
        }
        if b.is_ascii_digit() {
            return self.lex_number();
        }
        if is_ident_start(b) {
            return Ok(self.lex_ident());
        }

        let two = (b, self.peek_at(1));
        let kind = match two {
            (b'[', Some(b'[')) => {
                self.pos += 2;
                Some(TokenKind::DoubleLBrack)
            }
            (b']', Some(b']')) => {
                self.pos += 2;
                Some(TokenKind::DoubleRBrack)
            }
            (b'.', Some(b'.')) => {
                self.pos += 2;
                Some(TokenKind::DotDot)
            }
            (b':', Some(b':')) => {
                self.pos += 2;
                Some(TokenKind::ColonColon)
            }
            (b'=', Some(b'=')) => {
                self.pos += 2;
                Some(TokenKind::EqEq)
            }
            (b'!', Some(b'=')) => {
                self.pos += 2;
                Some(TokenKind::NotEq)
            }
            (b'<', Some(b'=')) => {
                self.pos += 2;
                Some(TokenKind::LtEq)
            }
            (b'>', Some(b'=')) => {
                self.pos += 2;
                Some(TokenKind::GtEq)
            }
            (b'-', Some(b'>')) => {
                self.pos += 2;
                Some(TokenKind::Arrow)
            }
            (b'=', Some(b'>')) => {
                self.pos += 2;
                Some(TokenKind::FatArrow)
            }
            (b'+', Some(b'+')) => {
                self.pos += 2;
                Some(TokenKind::PlusPlus)
            }
            (b'|', Some(b'>')) => {
                self.pos += 2;
                Some(TokenKind::PipeGt)
            }
            (b'?', Some(b'?')) => {
                self.pos += 2;
                Some(TokenKind::QuestionQ)
            }
            (b'/', Some(b'/')) => {
                self.pos += 2;
                Some(TokenKind::SlashSlash)
            }
            (b'&', Some(b'&')) => {
                self.pos += 2;
                Some(TokenKind::And)
            }
            (b'|', Some(b'|')) => {
                self.pos += 2;
                Some(TokenKind::Or)
            }
            _ => None,
        };
        if let Some(kind) = kind {
            return Ok(Token {
                kind,
                span: Span::new(start, self.pos),
            });
        }

        self.pos += 1;
        let kind = match b {
            b'@' => TokenKind::At,
            b'(' => TokenKind::LParen,
            b')' => TokenKind::RParen,
            b'[' => TokenKind::LBracket,
            b']' => TokenKind::RBracket,
            b'{' => TokenKind::LBrace,
            b'}' => TokenKind::RBrace,
            b',' => TokenKind::Comma,
            b'.' => TokenKind::Dot,
            b':' => TokenKind::Colon,
            b';' => TokenKind::Semicolon,
            b'=' => TokenKind::Eq,
            b'<' => TokenKind::Lt,
            b'>' => TokenKind::Gt,
            b'+' => TokenKind::Plus,
            b'-' => TokenKind::Minus,
            b'*' => TokenKind::Star,
            b'/' => TokenKind::Slash,
            b'%' => TokenKind::Percent,
            b'|' => TokenKind::Pipe,
            b'?' => TokenKind::Question,
            b'!' => TokenKind::Not,
            _ => {
                return Err(Diagnostic::new(
                    ErrorKind::Lex,
                    format!("unexpected character '{}'", b as char),
                    Some(Span::new(start, self.pos)),
                ));
            }
        };

        Ok(Token {
            kind,
            span: Span::new(start, self.pos),
        })
    }

    fn lex_double_string(&mut self) -> Result<Token> {
        let start = self.pos;
        if self.peek() == Some(b'"')
            && self.peek_at(1) == Some(b'"')
            && self.peek_at(2) == Some(b'"')
        {
            self.pos += 3;
            if self.peek() == Some(b'\r') && self.peek_at(1) == Some(b'\n') {
                self.pos += 2;
            } else if self.peek() == Some(b'\n') {
                self.pos += 1;
            }
            let mut out = String::new();
            while self.pos < self.bytes.len() {
                if self.peek() == Some(b'"')
                    && self.peek_at(1) == Some(b'"')
                    && self.peek_at(2) == Some(b'"')
                {
                    self.pos += 3;
                    return Ok(Token {
                        kind: TokenKind::Str(out),
                        span: Span::new(start, self.pos),
                    });
                }
                if self.peek() == Some(b'\\') {
                    self.pos += 1;
                    self.lex_escape(&mut out, start)?;
                } else {
                    let ch = self.next_char();
                    out.push(ch);
                }
            }
            return Err(Diagnostic::new(
                ErrorKind::Lex,
                "unterminated multiline string literal",
                Some(Span::new(start, self.pos)),
            ));
        }

        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            match self.peek() {
                Some(b'"') => {
                    self.pos += 1;
                    return Ok(Token {
                        kind: TokenKind::Str(out),
                        span: Span::new(start, self.pos),
                    });
                }
                Some(b'\\') => {
                    self.pos += 1;
                    self.lex_escape(&mut out, start)?;
                }
                Some(b'\n') => {
                    return Err(Diagnostic::new(
                        ErrorKind::Lex,
                        "unterminated string literal (use \"\"\" or ''' for multiline strings)",
                        Some(Span::new(start, self.pos)),
                    ));
                }
                Some(_) => {
                    let ch = self.next_char();
                    out.push(ch);
                }
                None => break,
            }
        }
        Err(Diagnostic::new(
            ErrorKind::Lex,
            "unterminated string literal",
            Some(Span::new(start, self.pos)),
        ))
    }

    fn lex_escape(&mut self, out: &mut String, str_start: usize) -> Result<()> {
        let Some(esc) = self.bump() else {
            return Err(Diagnostic::new(
                ErrorKind::Lex,
                "unterminated escape sequence",
                Some(Span::new(str_start, self.pos)),
            ));
        };
        match esc {
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'\\' => out.push('\\'),
            b'"' => out.push('"'),
            b'$' => out.push('$'),
            b'0' => out.push('\0'),
            b'u' => {
                let hex = if self.peek() == Some(b'{') {
                    self.pos += 1;
                    let hex_start = self.pos;
                    while let Some(c) = self.peek() {
                        if c == b'}' {
                            break;
                        }
                        self.pos += 1;
                    }
                    let slice = &self.src[hex_start..self.pos];
                    if self.peek() != Some(b'}') {
                        return Err(Diagnostic::new(
                            ErrorKind::Lex,
                            "unterminated unicode escape",
                            Some(Span::new(str_start, self.pos)),
                        ));
                    }
                    self.pos += 1;
                    slice
                } else {
                    let hex_start = self.pos;
                    if self.pos + 4 > self.bytes.len() {
                        return Err(Diagnostic::new(
                            ErrorKind::Lex,
                            "incomplete unicode escape",
                            Some(Span::new(str_start, self.pos)),
                        ));
                    }
                    self.pos += 4;
                    &self.src[hex_start..self.pos]
                };
                let code = u32::from_str_radix(hex, 16).map_err(|_| {
                    Diagnostic::new(
                        ErrorKind::Lex,
                        format!("invalid unicode escape '{}'", hex),
                        Some(Span::new(str_start, self.pos)),
                    )
                })?;
                let ch = char::from_u32(code).ok_or_else(|| {
                    Diagnostic::new(
                        ErrorKind::Lex,
                        format!("invalid unicode scalar value U+{:X}", code),
                        Some(Span::new(str_start, self.pos)),
                    )
                })?;
                out.push(ch);
            }
            other => {
                return Err(Diagnostic::new(
                    ErrorKind::Lex,
                    format!("unknown escape sequence '\\{}'", other as char),
                    Some(Span::new(self.pos.saturating_sub(2), self.pos)),
                ));
            }
        }
        Ok(())
    }

    fn lex_single_string(&mut self) -> Result<Token> {
        let start = self.pos;
        // Triple-single-quoted raw multiline string '''...''' (TOML literal multiline)
        if self.peek() == Some(b'\'')
            && self.peek_at(1) == Some(b'\'')
            && self.peek_at(2) == Some(b'\'')
        {
            self.pos += 3;
            if self.peek() == Some(b'\r') && self.peek_at(1) == Some(b'\n') {
                self.pos += 2;
            } else if self.peek() == Some(b'\n') {
                self.pos += 1;
            }
            let mut out = String::new();
            while self.pos < self.bytes.len() {
                if self.peek() == Some(b'\'')
                    && self.peek_at(1) == Some(b'\'')
                    && self.peek_at(2) == Some(b'\'')
                {
                    self.pos += 3;
                    return Ok(Token {
                        kind: TokenKind::Str(out),
                        span: Span::new(start, self.pos),
                    });
                }
                let ch = self.next_char();
                out.push(ch);
            }
            return Err(Diagnostic::new(
                ErrorKind::Lex,
                "unterminated multiline literal string",
                Some(Span::new(start, self.pos)),
            ));
        }

        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            match self.peek() {
                Some(b'\'') => {
                    self.pos += 1;
                    return Ok(Token {
                        kind: TokenKind::Str(out),
                        span: Span::new(start, self.pos),
                    });
                }
                Some(b'\n') => {
                    return Err(Diagnostic::new(
                        ErrorKind::Lex,
                        "unterminated literal string",
                        Some(Span::new(start, self.pos)),
                    ));
                }
                Some(_) => {
                    let ch = self.next_char();
                    out.push(ch);
                }
                None => break,
            }
        }
        Err(Diagnostic::new(
            ErrorKind::Lex,
            "unterminated literal string",
            Some(Span::new(start, self.pos)),
        ))
    }

    fn lex_number(&mut self) -> Result<Token> {
        let start = self.pos;
        let mut is_float = false;
        while let Some(b) = self.peek() {
            if b.is_ascii_digit() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.peek() == Some(b'.') && self.peek_at(1).is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            self.pos += 1;
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() || b == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while let Some(b) = self.peek() {
                if b.is_ascii_digit() || b == b'_' {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        let raw = self.src[start..self.pos].replace('_', "");
        let span = Span::new(start, self.pos);
        if is_float {
            let val: f64 = raw.parse().map_err(|_| {
                Diagnostic::new(
                    ErrorKind::Lex,
                    format!("invalid float literal '{}'", raw),
                    Some(span),
                )
            })?;
            Ok(Token {
                kind: TokenKind::Float(val),
                span,
            })
        } else {
            let val: i64 = raw.parse().map_err(|_| {
                Diagnostic::new(
                    ErrorKind::Lex,
                    format!("invalid integer literal '{}'", raw),
                    Some(span),
                )
            })?;
            Ok(Token {
                kind: TokenKind::Int(val),
                span,
            })
        }
    }

    fn lex_ident(&mut self) -> Token {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if is_ident_continue(b) {
                self.pos += 1;
            } else {
                break;
            }
        }
        let text = &self.src[start..self.pos];
        let kind = match text {
            "true" => TokenKind::Bool(true),
            "false" => TokenKind::Bool(false),
            "null" => TokenKind::Null,
            "let" => TokenKind::Let,
            "in" => TokenKind::In,
            "fn" => TokenKind::Fn,
            "if" => TokenKind::If,
            "then" => TokenKind::Then,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "import" => TokenKind::Import,
            "from" => TokenKind::From,
            "as" => TokenKind::As,
            "type" => TokenKind::Type,
            "newtype" => TokenKind::Newtype,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "and" => TokenKind::And,
            "not" => TokenKind::Not,
            _ => TokenKind::Ident(text.to_string()),
        };
        Token {
            kind,
            span: Span::new(start, self.pos),
        }
    }

    fn next_char(&mut self) -> char {
        let ch = self.src[self.pos..].chars().next().unwrap();
        self.pos += ch.len_utf8();
        ch
    }
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}
