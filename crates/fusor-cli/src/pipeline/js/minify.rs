//! Comment-stripping, ASI-safe JavaScript minifier and safe wasm-bindgen shim
//! tightening.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LastToken {
    None,
    Word,
    ExprKeyword,
    Number,
    StringOrRegex,
    CloseParenOrBracket,
    CloseBrace,
    IncDec,
    Punct(u8),
}

struct Minifier<'a> {
    bytes: &'a [u8],
    pos: usize,
    out: String,
    last: LastToken,
    saw_newline: bool,
    template_braces: Vec<usize>,
}

/// Comment-stripping, ASI-safe JavaScript minifier.
pub(crate) fn minify(source: &str) -> String {
    let mut state = Minifier {
        bytes: source.as_bytes(),
        pos: 0,
        out: String::with_capacity(source.len()),
        last: LastToken::None,
        saw_newline: false,
        template_braces: Vec::new(),
    };
    state.run();
    state.out
}

/// Tighten repetitive patterns in wasm-bindgen's generated JS entry shims.
pub(crate) fn tighten_bindgen_shims(minified: &str) -> String {
    let collapsed_instanceof = collapse_instanceof_shims(minified);
    collapse_const_ret(&collapsed_instanceof)
}

/// Collapse `let result;try{result=EXPR;}catch(_){result=false;}\nconst ret=result;return ret;`
/// emitted by wasm-bindgen's `instanceof` wrappers into `try{return EXPR;}catch(_){return false;}`.
fn collapse_instanceof_shims(source: &str) -> String {
    const PREFIX: &str = "let result;try{result=";
    const MIDDLE: &str = ";}catch(_){result=false;}\nconst ret=result;return ret;";
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find(PREFIX) {
        out.push_str(&rest[..start]);
        let after_prefix = &rest[start + PREFIX.len()..];
        if let Some(mid) = after_prefix.find(MIDDLE) {
            let expr = &after_prefix[..mid];
            if !expr.contains(';') && !expr.contains('\n') {
                out.push_str("try{return ");
                out.push_str(expr);
                out.push_str(";}catch(_){return false;}");
                rest = &after_prefix[mid + MIDDLE.len()..];
                continue;
            }
        }
        out.push_str(PREFIX);
        rest = after_prefix;
    }
    out.push_str(rest);
    out
}

/// Collapse `const ret=EXPR;return ret;` into `return EXPR;` when `EXPR` is a
/// single expression free of statement separators or unmatched delimiters.
fn collapse_const_ret(source: &str) -> String {
    const PREFIX: &str = "const ret=";
    const SUFFIX: &str = ";return ret;";
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(start) = rest.find(PREFIX) {
        out.push_str(&rest[..start]);
        let after_prefix = &rest[start + PREFIX.len()..];
        let preceded_by_ident = start > 0 && is_ident_continue(rest.as_bytes()[start - 1]);
        if !preceded_by_ident {
            if let Some(end) = find_simple_expr_end(after_prefix, SUFFIX) {
                let expr = &after_prefix[..end];
                out.push_str("return");
                if needs_space(LastToken::ExprKeyword, expr.as_bytes()[0]) {
                    out.push(' ');
                }
                out.push_str(expr);
                out.push(';');
                rest = &after_prefix[end + SUFFIX.len()..];
                continue;
            }
        }
        out.push_str(PREFIX);
        rest = after_prefix;
    }
    out.push_str(rest);
    out
}

fn find_simple_expr_end(source: &str, suffix: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut pos = 0;
    let mut depth = 0usize;
    while pos < bytes.len() {
        let byte = bytes[pos];
        if depth == 0 && source[pos..].starts_with(suffix) {
            return (pos > 0).then_some(pos);
        }
        match byte {
            b';' | b'\n' | b'\r' | b'{' | b'}' => return None,
            b'(' | b'[' => {
                depth += 1;
                pos += 1;
            }
            b')' | b']' => {
                depth = depth.checked_sub(1)?;
                pos += 1;
            }
            b'\'' | b'"' => pos = skip_quoted(bytes, pos, byte),
            b'`' => return None,
            _ => pos += 1,
        }
    }
    None
}

pub(super) fn skip_quoted(bytes: &[u8], mut pos: usize, quote: u8) -> usize {
    pos += 1;
    while pos < bytes.len() {
        let current = bytes[pos];
        pos += 1;
        if current == b'\\' && pos < bytes.len() {
            pos += 1;
        } else if current == quote {
            break;
        }
    }
    pos
}

impl Minifier<'_> {
    fn run(&mut self) {
        while self.pos < self.bytes.len() {
            let byte = self.bytes[self.pos];
            if byte.is_ascii_whitespace() {
                if byte == b'\n' || byte == b'\r' {
                    self.saw_newline = true;
                }
                self.pos += 1;
                continue;
            }
            if byte == b'/' && self.skip_comment() {
                continue;
            }
            self.emit_token(byte);
        }
    }

    fn skip_comment(&mut self) -> bool {
        let next = self.bytes.get(self.pos + 1).copied();
        match next {
            Some(b'/') => {
                self.pos += 2;
                while self.pos < self.bytes.len()
                    && self.bytes[self.pos] != b'\n'
                    && self.bytes[self.pos] != b'\r'
                {
                    self.pos += 1;
                }
                true
            }
            Some(b'*') => {
                self.pos += 2;
                while self.pos + 1 < self.bytes.len() {
                    if self.bytes[self.pos] == b'\n' || self.bytes[self.pos] == b'\r' {
                        self.saw_newline = true;
                    }
                    if self.bytes[self.pos] == b'*' && self.bytes[self.pos + 1] == b'/' {
                        self.pos += 2;
                        return true;
                    }
                    self.pos += 1;
                }
                self.pos = self.bytes.len();
                true
            }
            _ => false,
        }
    }

    fn emit_token(&mut self, byte: u8) {
        if byte == b'\'' || byte == b'"' {
            self.emit_separator(byte);
            let start = self.pos;
            self.pos = skip_quoted(self.bytes, self.pos, byte);
            self.push_slice(start, self.pos);
            self.last = LastToken::StringOrRegex;
        } else if byte == b'`' {
            self.emit_separator(byte);
            self.copy_template_part();
        } else if byte == b'}' && self.template_braces.last() == Some(&0) {
            self.template_braces.pop();
            self.saw_newline = false;
            self.copy_template_part();
        } else if byte == b'/' && self.can_start_regex() {
            self.emit_separator(byte);
            self.copy_regex();
            self.last = LastToken::StringOrRegex;
        } else if is_ident_start(byte) {
            self.emit_separator(byte);
            self.copy_ident();
        } else if byte.is_ascii_digit() {
            self.emit_separator(byte);
            self.copy_number();
        } else {
            self.copy_punct(byte);
        }
    }

    fn emit_separator(&mut self, next: u8) {
        if self.saw_newline && needs_newline(self.last, next) {
            self.out.push('\n');
        } else if needs_space(self.last, next) {
            self.out.push(' ');
        }
        self.saw_newline = false;
    }

    fn copy_template_part(&mut self) {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let current = self.bytes[self.pos];
            if current == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 2;
            } else if current == b'$' && self.bytes.get(self.pos + 1) == Some(&b'{') {
                self.pos += 2;
                self.template_braces.push(0);
                self.push_slice(start, self.pos);
                self.last = LastToken::Punct(b'{');
                return;
            } else if current == b'`' {
                self.pos += 1;
                break;
            } else {
                self.pos += 1;
            }
        }
        self.push_slice(start, self.pos);
        self.last = LastToken::StringOrRegex;
    }

    fn copy_regex(&mut self) {
        let start = self.pos;
        self.pos += 1;
        let mut in_class = false;
        while self.pos < self.bytes.len() {
            let current = self.bytes[self.pos];
            self.pos += 1;
            if current == b'\\' && self.pos < self.bytes.len() {
                self.pos += 1;
            } else if current == b'[' {
                in_class = true;
            } else if current == b']' {
                in_class = false;
            } else if current == b'/' && !in_class {
                break;
            }
        }
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
            self.pos += 1;
        }
        self.push_slice(start, self.pos);
    }

    fn copy_ident(&mut self) {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.bytes.len() && is_ident_continue(self.bytes[self.pos]) {
            self.pos += 1;
        }
        let word = &self.bytes[start..self.pos];
        self.push_slice(start, self.pos);
        self.last = if is_expr_keyword(word) {
            LastToken::ExprKeyword
        } else {
            LastToken::Word
        };
    }

    fn copy_number(&mut self) {
        let start = self.pos;
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let current = self.bytes[self.pos];
            let exponent_sign =
                matches!(current, b'+' | b'-') && matches!(self.bytes[self.pos - 1], b'e' | b'E');
            if current.is_ascii_alphanumeric()
                || current == b'_'
                || current == b'.'
                || exponent_sign
            {
                self.pos += 1;
            } else {
                break;
            }
        }
        self.push_slice(start, self.pos);
        self.last = LastToken::Number;
    }

    fn copy_punct(&mut self, byte: u8) {
        let doubled = self.bytes.get(self.pos + 1) == Some(&byte);
        if matches!(byte, b'+' | b'-') && doubled {
            self.emit_separator(byte);
            self.out.push(byte as char);
            self.out.push(byte as char);
            self.pos += 2;
            self.last = LastToken::IncDec;
            return;
        }
        self.emit_separator(byte);
        self.out.push(byte as char);
        self.pos += 1;
        if byte == b'{' {
            if let Some(depth) = self.template_braces.last_mut() {
                *depth += 1;
            }
        } else if byte == b'}' {
            if let Some(depth) = self.template_braces.last_mut() {
                *depth = depth.saturating_sub(1);
            }
        }
        self.last = match byte {
            b')' | b']' => LastToken::CloseParenOrBracket,
            b'}' => LastToken::CloseBrace,
            other => LastToken::Punct(other),
        };
    }

    fn can_start_regex(&self) -> bool {
        matches!(
            self.last,
            LastToken::None | LastToken::ExprKeyword | LastToken::CloseBrace | LastToken::Punct(_)
        )
    }

    fn push_slice(&mut self, start: usize, end: usize) {
        if let Ok(text) = std::str::from_utf8(&self.bytes[start..end]) {
            self.out.push_str(text);
        }
    }
}

pub(super) fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$' || byte >= 0x80
}

pub(super) fn is_ident_continue(byte: u8) -> bool {
    is_ident_start(byte) || byte.is_ascii_digit()
}

pub(super) fn is_expr_keyword(word: &[u8]) -> bool {
    matches!(
        word,
        b"return"
            | b"throw"
            | b"case"
            | b"in"
            | b"of"
            | b"instanceof"
            | b"typeof"
            | b"void"
            | b"delete"
            | b"new"
            | b"yield"
            | b"await"
            | b"else"
            | b"do"
    )
}

fn needs_newline(last: LastToken, next: u8) -> bool {
    if matches!(next, b'}' | b')' | b']' | b';' | b',') {
        return false;
    }
    !matches!(
        last,
        LastToken::None
            | LastToken::Punct(
                b';' | b'{'
                    | b','
                    | b'('
                    | b'['
                    | b':'
                    | b'?'
                    | b'='
                    | b'+'
                    | b'-'
                    | b'*'
                    | b'/'
                    | b'%'
                    | b'&'
                    | b'|'
                    | b'^'
                    | b'!'
                    | b'~'
                    | b'<'
                    | b'>'
            )
    )
}

fn needs_space(last: LastToken, next: u8) -> bool {
    match last {
        LastToken::Word | LastToken::ExprKeyword | LastToken::Number => {
            is_ident_start(next) || next.is_ascii_digit()
        }
        LastToken::Punct(b'+') | LastToken::IncDec if next == b'+' => true,
        LastToken::Punct(b'-') | LastToken::IncDec if next == b'-' => true,
        LastToken::Punct(b'/') if matches!(next, b'/' | b'*') => true,
        LastToken::Punct(b'<') if next == b'!' => true,
        _ => false,
    }
}
