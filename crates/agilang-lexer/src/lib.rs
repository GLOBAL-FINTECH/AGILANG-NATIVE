//! Native indentation-aware lexer for the initial AGILANG compiler subset.

use agilang_diagnostics::Diagnostic;
use agilang_source::{SourceFile, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    Fn,
    Module,
    Import,
    Use,
    Struct,
    Enum,
    Type,
    Class,
    Extends,
    Let,
    Const,
    Return,
    If,
    Elif,
    Else,
    Match,
    While,
    For,
    In,
    Break,
    Continue,
    Throw,
    True,
    False,
    And,
    Or,
    Not,
    Identifier(String),
    Integer(i64),
    Float(f64),
    String(String),
    Colon,
    Comma,
    Dot,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LParen,
    RParen,
    Arrow,
    FatArrow,
    Equal,
    PlusEqual,
    MinusEqual,
    StarEqual,
    SlashEqual,
    EqualEqual,
    BangEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Ampersand,
    Pipe,
    Question,
    Caret,
    Tilde,
    ShiftLeft,
    ShiftRight,
    Newline,
    Indent,
    Dedent,
    Eof,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub fn lex(source: &SourceFile) -> Result<Vec<Token>, Vec<Diagnostic>> {
    let file = source.file_id();
    match Lexer::new(source).run() {
        Ok(mut tokens) => {
            if file != 0 {
                for token in &mut tokens {
                    token.span = token.span.in_file(file);
                }
            }
            Ok(tokens)
        }
        Err(mut errors) => {
            if file != 0 {
                for error in &mut errors {
                    error.span = error.span.in_file(file);
                }
            }
            Err(errors)
        }
    }
}

struct Lexer<'a> {
    source: &'a SourceFile,
    bytes: &'a [u8],
    cursor: usize,
    tokens: Vec<Token>,
    errors: Vec<Diagnostic>,
    indents: Vec<usize>,
    at_line_start: bool,
    /// How many `(` are open.
    parens: usize,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a SourceFile) -> Self {
        Self {
            source,
            bytes: source.text().as_bytes(),
            cursor: 0,
            tokens: Vec::new(),
            errors: Vec::new(),
            indents: vec![0],
            at_line_start: true,
            parens: 0,
        }
    }

    fn run(mut self) -> Result<Vec<Token>, Vec<Diagnostic>> {
        while self.cursor < self.bytes.len() {
            if self.at_line_start && self.scan_indent() {
                continue;
            }
            let start = self.cursor;
            match self.bytes[self.cursor] {
                b' ' | b'\t' | b'\r' => self.cursor += 1,
                // Lines inside `(...)` belong together. A line that begins at
                // the left edge ends a `(` that was never closed.
                b'\n' if self.parens > 0 && !self.at_left_edge() => self.cursor += 1,
                b'\n' => {
                    self.parens = 0;
                    self.cursor += 1;
                    // Blank and comment-only lines carry no meaning, so a run of
                    // them collapses into the newline that ended the last line.
                    if !matches!(
                        self.tokens.last().map(|t| &t.kind),
                        Some(TokenKind::Newline)
                    ) {
                        self.push(TokenKind::Newline, start);
                    }
                    self.at_line_start = true;
                }
                b'#' => self.skip_comment(),
                b':' => self.single(TokenKind::Colon),
                b',' => self.single(TokenKind::Comma),
                b'.' => self.single(TokenKind::Dot),
                b'{' => self.single(TokenKind::LBrace),
                b'}' => self.single(TokenKind::RBrace),
                b'[' => self.single(TokenKind::LBracket),
                b']' => self.single(TokenKind::RBracket),
                b'(' => {
                    self.parens += 1;
                    self.single(TokenKind::LParen);
                }
                b')' => {
                    self.parens = self.parens.saturating_sub(1);
                    self.single(TokenKind::RParen);
                }
                b'=' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::EqualEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'=' if self.peek(1) == Some(b'>') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::FatArrow,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'=' => self.single(TokenKind::Equal),
                b'+' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::PlusEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'!' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::BangEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'<' if self.peek(1) == Some(b'<') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::ShiftLeft,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'>' if self.peek(1) == Some(b'>') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::ShiftRight,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'<' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::LessEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'>' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::GreaterEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'<' => self.single(TokenKind::Less),
                b'>' => self.single(TokenKind::Greater),
                b'+' => self.single(TokenKind::Plus),
                b'*' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::StarEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'*' => self.single(TokenKind::Star),
                b'/' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::SlashEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'/' => self.single(TokenKind::Slash),
                b'%' => self.single(TokenKind::Percent),
                b'&' => self.single(TokenKind::Ampersand),
                b'|' => self.single(TokenKind::Pipe),
                b'?' => self.single(TokenKind::Question),
                b'^' => self.single(TokenKind::Caret),
                b'~' => self.single(TokenKind::Tilde),
                b'-' if self.peek(1) == Some(b'>') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::Arrow,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'-' if self.peek(1) == Some(b'=') => {
                    self.cursor += 2;
                    self.tokens.push(Token {
                        kind: TokenKind::MinusEqual,
                        span: Span::new(start, self.cursor),
                    });
                }
                b'-' => self.single(TokenKind::Minus),
                b'"' | b'\'' => self.scan_string(),
                b'0'..=b'9' => self.scan_number(),
                b if is_ident_start(b) => self.scan_identifier(),
                _ => {
                    self.cursor += 1;
                    self.errors.push(Diagnostic::error(
                        "E001",
                        format!(
                            "unexpected character {:?}",
                            self.source
                                .slice(Span::new(start, self.cursor))
                                .unwrap_or("?")
                        ),
                        Span::new(start, self.cursor),
                    ));
                }
            }
        }
        if !matches!(
            self.tokens.last().map(|t| &t.kind),
            Some(TokenKind::Newline)
        ) {
            self.tokens.push(Token {
                kind: TokenKind::Newline,
                span: Span::empty(self.cursor),
            });
        }
        while self.indents.len() > 1 {
            self.indents.pop();
            self.tokens.push(Token {
                kind: TokenKind::Dedent,
                span: Span::empty(self.cursor),
            });
        }
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span: Span::empty(self.cursor),
        });
        if self.errors.is_empty() {
            Ok(self.tokens)
        } else {
            Err(self.errors)
        }
    }

    fn scan_indent(&mut self) -> bool {
        let start = self.cursor;
        let mut width = 0;
        while let Some(b) = self.bytes.get(self.cursor).copied() {
            match b {
                b' ' => {
                    width += 1;
                    self.cursor += 1;
                }
                b'\t' => {
                    width += 4;
                    self.cursor += 1;
                }
                _ => break,
            }
        }
        if matches!(
            self.bytes.get(self.cursor),
            None | Some(b'\n') | Some(b'\r') | Some(b'#')
        ) {
            self.at_line_start = false;
            return false;
        }
        let current = *self.indents.last().unwrap();
        if width > current {
            self.indents.push(width);
            self.tokens.push(Token {
                kind: TokenKind::Indent,
                span: Span::new(start, self.cursor),
            });
        } else if width < current {
            while width < *self.indents.last().unwrap() {
                self.indents.pop();
                self.tokens.push(Token {
                    kind: TokenKind::Dedent,
                    span: Span::new(start, self.cursor),
                });
            }
            if width != *self.indents.last().unwrap() {
                self.errors.push(Diagnostic::error(
                    "E002",
                    "inconsistent indentation",
                    Span::new(start, self.cursor),
                ));
            }
        }
        self.at_line_start = false;
        false
    }

    fn scan_identifier(&mut self) {
        let start = self.cursor;
        self.cursor += 1;
        while self
            .bytes
            .get(self.cursor)
            .copied()
            .is_some_and(is_ident_continue)
        {
            self.cursor += 1;
        }
        let text = &self.source.text()[start..self.cursor];
        let kind = match text {
            "fn" => TokenKind::Fn,
            "module" => TokenKind::Module,
            "import" => TokenKind::Import,
            "use" => TokenKind::Use,
            "struct" => TokenKind::Struct,
            "enum" => TokenKind::Enum,
            "type" => TokenKind::Type,
            "class" => TokenKind::Class,
            "extends" => TokenKind::Extends,
            "let" => TokenKind::Let,
            "const" => TokenKind::Const,
            "return" => TokenKind::Return,
            "if" => TokenKind::If,
            "elif" => TokenKind::Elif,
            "else" => TokenKind::Else,
            "match" => TokenKind::Match,
            "while" => TokenKind::While,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "throw" => TokenKind::Throw,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "and" => TokenKind::And,
            "or" => TokenKind::Or,
            "not" => TokenKind::Not,
            _ => TokenKind::Identifier(text.to_owned()),
        };
        self.tokens.push(Token {
            kind,
            span: Span::new(start, self.cursor),
        });
    }

    /// `0x1F` literals. The value must fit a signed 64-bit integer.
    fn scan_hex(&mut self) {
        let start = self.cursor;
        self.cursor += 2;
        while self
            .peek(0)
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            self.cursor += 1;
        }
        let span = Span::new(start, self.cursor);
        let digits = self.source.text()[start + 2..self.cursor].replace('_', "");
        match i64::from_str_radix(&digits, 16) {
            Ok(value) => self.tokens.push(Token {
                kind: TokenKind::Integer(value),
                span,
            }),
            Err(_) => self.errors.push(Diagnostic::error(
                "E003",
                "invalid hexadecimal literal",
                span,
            )),
        }
    }

    fn scan_number(&mut self) {
        if self.peek(0) == Some(b'0') && matches!(self.peek(1), Some(b'x' | b'X')) {
            self.scan_hex();
            return;
        }
        let start = self.cursor;
        while matches!(self.bytes.get(self.cursor), Some(b'0'..=b'9') | Some(b'_')) {
            self.cursor += 1;
        }
        let mut float = false;
        if self.bytes.get(self.cursor) == Some(&b'.')
            && matches!(self.bytes.get(self.cursor + 1), Some(b'0'..=b'9'))
        {
            float = true;
            self.cursor += 1;
            while matches!(self.bytes.get(self.cursor), Some(b'0'..=b'9') | Some(b'_')) {
                self.cursor += 1;
            }
        }
        if matches!(self.peek(0), Some(b'e' | b'E')) {
            float = true;
            self.cursor += 1;
            if matches!(self.peek(0), Some(b'+' | b'-')) {
                self.cursor += 1;
            }
            if !matches!(self.peek(0), Some(b'0'..=b'9')) {
                self.errors.push(Diagnostic::error(
                    "E003",
                    "expected digits in exponent",
                    Span::new(start, self.cursor),
                ));
                return;
            }
            while matches!(self.peek(0), Some(b'0'..=b'9')) {
                self.cursor += 1;
                if self.peek(0) == Some(b'_') && matches!(self.peek(1), Some(b'0'..=b'9')) {
                    self.cursor += 1;
                }
            }
        }
        let raw = self.source.text()[start..self.cursor].replace('_', "");
        if float {
            match raw.parse::<f64>() {
                Ok(value) if value.is_finite() => self.tokens.push(Token {
                    kind: TokenKind::Float(value),
                    span: Span::new(start, self.cursor),
                }),
                _ => self.errors.push(Diagnostic::error(
                    "E003",
                    "invalid or non-finite numeric literal",
                    Span::new(start, self.cursor),
                )),
            }
        } else {
            match raw.parse::<i64>() {
                Ok(value) => self.tokens.push(Token {
                    kind: TokenKind::Integer(value),
                    span: Span::new(start, self.cursor),
                }),
                Err(_) => self.errors.push(Diagnostic::error(
                    "E003",
                    "invalid numeric literal",
                    Span::new(start, self.cursor),
                )),
            }
        }
    }

    // The source is UTF-8. Keep spans in bytes, but consume complete scalars.
    fn push_scalar(&mut self, value: &mut String) {
        let ch = self.source.text()[self.cursor..].chars().next().unwrap();
        value.push(ch);
        self.cursor += ch.len_utf8();
    }

    fn scan_string(&mut self) {
        let start = self.cursor;
        let quote = self.bytes[self.cursor];
        // `"""` begins text of several lines.
        let long = self.peek(1) == Some(quote) && self.peek(2) == Some(quote);
        self.cursor += if long { 3 } else { 1 };
        let mut value = String::new();
        // `{...}` in `f"..."` can hold text of its own.
        let filled = matches!(self.tokens.last(), Some(Token { kind: TokenKind::Identifier(f), span })
            if f == "f" && span.end == start);
        let mut depth = 0usize;
        while let Some(&b) = self.bytes.get(self.cursor) {
            if filled && (b == b'{' || b == b'}') {
                if depth == 0 && self.peek(1) == Some(b) {
                    self.cursor += 2;
                    value.push(b.into());
                    value.push(b.into());
                    continue;
                }
                depth = match b {
                    b'{' => depth + 1,
                    _ => depth.saturating_sub(1),
                };
            } else if depth > 0 && (b == b'"' || b == b'\'') && self.inner_text(&mut value) {
                continue;
            }
            if b == quote && (!long || self.peek(1) == Some(quote) && self.peek(2) == Some(quote)) {
                self.cursor += if long { 3 } else { 1 };
                self.tokens.push(Token {
                    kind: TokenKind::String(value),
                    span: Span::new(start, self.cursor),
                });
                return;
            }
            // Text has the same line ends whatever the file has.
            if long && b == b'\r' && self.peek(1) == Some(b'\n') {
                self.cursor += 1;
                continue;
            }
            if b == b'\n' && !long {
                break;
            }
            if b == b'\\' {
                self.cursor += 1;
                match self.bytes.get(self.cursor).copied() {
                    Some(b'n') => value.push('\n'),
                    Some(b'r') => value.push('\r'),
                    Some(b't') => value.push('\t'),
                    Some(b'\\') => value.push('\\'),
                    Some(b'"') => value.push('"'),
                    Some(b'\'') => value.push('\''),
                    Some(_) => {
                        self.push_scalar(&mut value);
                        continue;
                    }
                    None => break,
                }
                self.cursor += 1;
            } else {
                self.push_scalar(&mut value);
            }
        }
        self.errors.push(Diagnostic::error(
            "E004",
            "unterminated string literal",
            Span::new(start, self.cursor),
        ));
    }
    /// Whether the next line with text begins in the first column.
    fn at_left_edge(&self) -> bool {
        self.bytes[self.cursor..]
            .split(|b| *b == b'\n')
            .skip(1)
            .find(|line| line.iter().any(|b| !b.is_ascii_whitespace()))
            .map_or(true, |line| {
                !line[0].is_ascii_whitespace() && !matches!(line[0], b')' | b'#')
            })
    }
    /// Copies text inside `{...}` as it is written. Nothing if it does not end
    /// on this line: then the quote ends the outer text.
    fn inner_text(&mut self, value: &mut String) -> bool {
        let quote = self.bytes[self.cursor];
        let mut end = self.cursor + 1;
        loop {
            match self.bytes.get(end) {
                None | Some(b'\n') => return false,
                Some(b'\\') => end += 2,
                Some(b) if *b == quote => break,
                Some(_) => end += 1,
            }
        }
        let Some(text) = self.source.slice(Span::new(self.cursor, end + 1)) else {
            return false;
        };
        value.push_str(text);
        self.cursor = end + 1;
        true
    }
    fn skip_comment(&mut self) {
        while self.bytes.get(self.cursor).is_some_and(|b| *b != b'\n') {
            self.cursor += 1;
        }
    }
    fn single(&mut self, kind: TokenKind) {
        let start = self.cursor;
        self.cursor += 1;
        self.tokens.push(Token {
            kind,
            span: Span::new(start, self.cursor),
        });
    }
    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(Token {
            kind,
            span: Span::new(start, self.cursor),
        });
    }
    fn peek(&self, n: usize) -> Option<u8> {
        self.bytes.get(self.cursor + n).copied()
    }
}
fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}
fn is_ident_continue(b: u8) -> bool {
    is_ident_start(b) || b.is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exponent_literals_and_remainder() {
        let source = SourceFile::new("numbers.agi", "1.0e300 1E-3 2e+0 5 % 2");
        let tokens = lex(&source).unwrap();
        assert_eq!(tokens[0].kind, TokenKind::Float(1.0e300));
        assert_eq!(tokens[1].kind, TokenKind::Float(0.001));
        assert_eq!(tokens[2].kind, TokenKind::Float(2.0));
        assert_eq!(tokens[4].kind, TokenKind::Percent);
        for bad in ["1e", "2E+", "1.0e-", "4e_2", "1e999"] {
            assert!(lex(&SourceFile::new("bad.agi", bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn bitwise_operators() {
        let source = SourceFile::new("bits.agi", "a & b | c ^ ~d << 2 >> 1 <= 3 >= 4");
        let kinds: Vec<TokenKind> = lex(&source).unwrap().into_iter().map(|t| t.kind).collect();
        assert_eq!(kinds[1], TokenKind::Ampersand);
        assert_eq!(kinds[3], TokenKind::Pipe);
        assert_eq!(kinds[5], TokenKind::Caret);
        assert_eq!(kinds[6], TokenKind::Tilde);
        assert_eq!(kinds[8], TokenKind::ShiftLeft);
        assert_eq!(kinds[10], TokenKind::ShiftRight);
        assert_eq!(kinds[12], TokenKind::LessEqual);
        assert_eq!(kinds[14], TokenKind::GreaterEqual);
    }

    #[test]
    fn emits_indent_and_dedent() {
        let s = SourceFile::new("x.agi", "fn main():\n    return 0\n");
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Indent));
        assert!(t.iter().any(|x| x.kind == TokenKind::Dedent));
    }

    #[test]
    fn comment_and_blank_lines_before_a_body_add_no_newlines() {
        let kinds = |text: &str| -> Vec<TokenKind> {
            lex(&SourceFile::new("x.agi", text))
                .unwrap()
                .into_iter()
                .map(|t| t.kind)
                .collect()
        };
        let plain = kinds("fn main():\n    return 0\n");
        assert_eq!(kinds("fn main():\n    # note\n    return 0\n"), plain);
        assert_eq!(kinds("fn main():\n\n# note\n\n    return 0\n"), plain);
        assert_eq!(
            kinds("fn main():\r\n    # note\r\n\r\n    return 0\r\n"),
            plain
        );
    }

    #[test]
    fn lexes_hexadecimal_integers() {
        let kinds = |text: &str| lex(&SourceFile::new("x.agi", text)).map(|t| t[0].kind.clone());
        assert_eq!(kinds("0x1F").unwrap(), TokenKind::Integer(31));
        assert_eq!(
            kinds("0XFFFF_0000").unwrap(),
            TokenKind::Integer(0xFFFF_0000)
        );
        assert_eq!(
            kinds("0x7FFFFFFFFFFFFFFF").unwrap(),
            TokenKind::Integer(i64::MAX)
        );
        for bad in ["0x", "0xG1", "0x8000000000000000"] {
            assert!(kinds(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lexes_modern_postfix_and_comparisons() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let ok = values[0].score >= 1.0 and values[1] != 0.0\n    return 0\n",
        );
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::LBracket));
        assert!(t.iter().any(|x| x.kind == TokenKind::RBracket));
        assert!(t.iter().any(|x| x.kind == TokenKind::Dot));
        assert!(t.iter().any(|x| x.kind == TokenKind::GreaterEqual));
        assert!(t.iter().any(|x| x.kind == TokenKind::BangEqual));
        assert!(t.iter().any(|x| x.kind == TokenKind::And));
    }

    #[test]
    fn lexes_elif_and_compound_assignments() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    let value = 1\n    if value == 1:\n        value += 1\n    elif value == 2:\n        value -= 1\n    else:\n        value *= 2\n    value /= 2\n    return value\n",
        );
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Elif));
        assert!(t.iter().any(|x| x.kind == TokenKind::PlusEqual));
        assert!(t.iter().any(|x| x.kind == TokenKind::MinusEqual));
        assert!(t.iter().any(|x| x.kind == TokenKind::StarEqual));
        assert!(t.iter().any(|x| x.kind == TokenKind::SlashEqual));
    }

    #[test]
    fn lexes_break_and_continue() {
        let s = SourceFile::new(
            "x.agi",
            "fn main() -> i32:\n    while true:\n        continue\n        break\n    return 0\n",
        );
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Continue));
        assert!(t.iter().any(|x| x.kind == TokenKind::Break));
    }

    #[test]
    fn lexes_struct_keyword() {
        let s = SourceFile::new("x.agi", "struct Point:\n    x: i32\n    y: i32\n");
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Struct));
    }

    #[test]
    fn lexes_enum_keyword() {
        let s = SourceFile::new("x.agi", "enum Status:\n    Pending\n    Active\n");
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Enum));
    }

    #[test]
    fn lexes_match_keyword() {
        let s = SourceFile::new(
            "x.agi",
            "match status:\n    Status.Active:\n        return 1\n    _:\n        return 0\n",
        );
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Match));
    }

    #[test]
    fn lexes_type_alias_keyword() {
        let s = SourceFile::new("x.agi", "type UserId = i64\n");
        let t = lex(&s).unwrap();
        assert!(t.iter().any(|x| x.kind == TokenKind::Type));
    }

    #[test]
    fn long_text_has_the_same_line_ends_everywhere() {
        for source in ["\"\"\"a\nb\"\"\"", "\"\"\"a\r\nb\"\"\""] {
            let tokens = lex(&SourceFile::new("t.agi", source)).unwrap();
            assert_eq!(tokens[0].kind, TokenKind::String("a\nb".into()));
        }
    }
}
