//! Zero-dependency WASM import discovery and ES-module snippet tree-shaking.
use super::{
    compact::compact_snippet_body,
    minify::{is_expr_keyword, is_ident_continue, is_ident_start, minify},
};
use std::collections::{BTreeMap, BTreeSet};

/// Read the WASM binary import section (id=2) and return `module -> {field}`.
pub(super) fn wasm_module_imports(wasm: &[u8]) -> Option<BTreeMap<String, BTreeSet<String>>> {
    if wasm.len() < 8 || &wasm[..4] != b"\0asm" {
        return None;
    }
    let mut pos = 8;
    let mut modules: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    while pos < wasm.len() {
        let section_id = wasm[pos];
        pos += 1;
        let size = read_uleb(wasm, &mut pos)?;
        let end = pos.checked_add(size)?;
        if end > wasm.len() {
            return None;
        }
        if section_id == 2 {
            read_import_section(wasm, &mut pos, &mut modules)?;
            return Some(modules);
        }
        pos = end;
    }
    Some(modules)
}

fn read_import_section(
    wasm: &[u8],
    pos: &mut usize,
    modules: &mut BTreeMap<String, BTreeSet<String>>,
) -> Option<()> {
    let count = read_uleb(wasm, pos)?;
    for _ in 0..count {
        let module = read_str(wasm, pos)?;
        let field = read_str(wasm, pos)?;
        let kind = *wasm.get(*pos)?;
        *pos += 1;
        match kind {
            0 => {
                let _type_idx = read_uleb(wasm, pos)?;
            }
            1 => {
                *pos = pos.checked_add(1)?;
                skip_limits(wasm, pos)?;
            }
            2 => skip_limits(wasm, pos)?,
            3 => {
                *pos = pos.checked_add(2)?;
            }
            _ => return None,
        }
        modules.entry(module).or_default().insert(field);
    }
    Some(())
}

fn skip_limits(wasm: &[u8], pos: &mut usize) -> Option<()> {
    let flags = *wasm.get(*pos)?;
    *pos += 1;
    let _min = read_uleb(wasm, pos)?;
    if flags & 1 != 0 {
        let _max = read_uleb(wasm, pos)?;
    }
    Some(())
}

fn read_uleb(bytes: &[u8], pos: &mut usize) -> Option<usize> {
    let mut result = 0usize;
    let mut shift = 0u32;
    loop {
        let byte = *bytes.get(*pos)?;
        *pos += 1;
        result |= ((byte & 0x7f) as usize) << shift;
        if byte & 0x80 == 0 {
            return Some(result);
        }
        shift = shift.checked_add(7)?;
        if shift >= usize::BITS {
            return None;
        }
    }
}

fn read_str(bytes: &[u8], pos: &mut usize) -> Option<String> {
    let len = read_uleb(bytes, pos)?;
    let end = pos.checked_add(len)?;
    let slice = bytes.get(*pos..end)?;
    *pos = end;
    std::str::from_utf8(slice).ok().map(str::to_owned)
}

struct Statement<'a> {
    text: &'a str,
    exported: bool,
    names: Vec<String>,
    pure: bool,
    idents: BTreeSet<String>,
}

/// Tree-shake a self-contained ES module snippet to retain only `needed`
/// exports, their transitive dependencies, and any top-level side effects.
/// Returns the body of an IIFE ending with `return { ... };`, or `None` if the
/// module uses imports, `import.meta`, or unsupported export syntax.
pub(super) fn tree_shake_snippet(source: &str, needed: &BTreeSet<String>) -> Option<String> {
    let raw_statements = split_top_level_statements(source)?;
    let mut statements = Vec::with_capacity(raw_statements.len());
    let mut defined_by: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut exported_names = BTreeSet::new();
    for raw in raw_statements {
        let stmt = analyze_statement(raw)?;
        let index = statements.len();
        for name in &stmt.names {
            defined_by.entry(name.clone()).or_default().push(index);
            if stmt.exported {
                exported_names.insert(name.clone());
            }
        }
        statements.push(stmt);
    }
    if !needed.iter().all(|name| exported_names.contains(name)) {
        return None;
    }
    let live = mark_live_statements(&statements, &defined_by, needed);
    emit_shaken_iife(source.len(), &statements, &live, needed)
}

fn mark_live_statements(
    statements: &[Statement<'_>],
    defined_by: &BTreeMap<String, Vec<usize>>,
    needed: &BTreeSet<String>,
) -> Vec<bool> {
    let mut live = vec![false; statements.len()];
    let mut queue = Vec::new();
    for (index, stmt) in statements.iter().enumerate() {
        let needed_export = stmt.exported && stmt.names.iter().any(|name| needed.contains(name));
        if !stmt.pure || needed_export {
            live[index] = true;
            queue.push(index);
        }
    }
    while let Some(index) = queue.pop() {
        for ident in &statements[index].idents {
            for &def in defined_by.get(ident).into_iter().flatten() {
                if !live[def] {
                    live[def] = true;
                    queue.push(def);
                }
            }
        }
    }
    live
}

fn emit_shaken_iife(
    capacity: usize,
    statements: &[Statement<'_>],
    live: &[bool],
    needed: &BTreeSet<String>,
) -> Option<String> {
    let mut body = String::with_capacity(capacity);
    let mut top_level_names = Vec::new();
    for (index, stmt) in statements.iter().enumerate() {
        if !live[index] {
            continue;
        }
        top_level_names.extend(stmt.names.iter().cloned());
        let text = if stmt.exported {
            stmt.text.strip_prefix("export")?.trim_start()
        } else {
            stmt.text
        };
        body.push_str(text);
        body.push('\n');
    }
    let minified = minify(&body);
    let (mut compacted, renames) = compact_snippet_body(&minified, &top_level_names);
    if !compacted.ends_with([';', '}', '\n']) {
        compacted.push('\n');
    }
    compacted.push_str("return{");
    for (idx, name) in needed.iter().enumerate() {
        if idx > 0 {
            compacted.push(',');
        }
        compacted.push_str(name);
        if let Some(short) = renames.get(name) {
            compacted.push(':');
            compacted.push_str(short);
        }
    }
    compacted.push_str("};");
    Some(compacted)
}

fn analyze_statement(raw: &str) -> Option<Statement<'_>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Some(Statement {
            text: trimmed,
            exported: false,
            names: Vec::new(),
            pure: true,
            idents: BTreeSet::new(),
        });
    }
    if contains_import_meta(trimmed) {
        return None;
    }
    let (exported, rest) = match strip_keyword(trimmed, "export") {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    if !exported && strip_keyword(rest, "import").is_some() {
        return None;
    }
    let idents = collect_identifiers(rest);
    if let Some(name) = function_decl_name(rest) {
        return Some(Statement {
            text: trimmed,
            exported,
            names: vec![name.to_owned()],
            pure: true,
            idents,
        });
    }
    for kw in ["const", "let", "var"] {
        if let Some(after_kw) = strip_keyword(rest, kw) {
            let (names, pure) = parse_var_declarators(after_kw)?;
            return Some(Statement {
                text: trimmed,
                exported,
                names,
                pure,
                idents,
            });
        }
    }
    if exported {
        return None;
    }
    Some(Statement {
        text: trimmed,
        exported: false,
        names: Vec::new(),
        pure: false,
        idents,
    })
}

fn function_decl_name(rest: &str) -> Option<&str> {
    let after_fn = strip_keyword(rest, "async")
        .and_then(|after| strip_keyword(after, "function"))
        .or_else(|| strip_keyword(rest, "function"))?;
    leading_ident(after_fn)
}

fn parse_var_declarators(source: &str) -> Option<(Vec<String>, bool)> {
    let trimmed = source.trim_end().trim_end_matches(';').trim();
    let mut names = Vec::new();
    let mut pure = true;
    for part in split_top_level_commas(trimmed)? {
        let part = part.trim();
        let name = leading_ident(part)?;
        names.push(name.to_owned());
        let after_name = part[name.len()..].trim_start();
        if let Some(init) = after_name.strip_prefix('=') {
            if !is_pure_initializer(init.trim()) {
                pure = false;
            }
        }
    }
    (!names.is_empty()).then_some((names, pure))
}

/// Conservative purity check for top-level `const`/`let`/`var` initializers.
fn is_pure_initializer(init: &str) -> bool {
    if init.is_empty() {
        return false;
    }
    let first = init.as_bytes()[0];
    if matches!(first, b'\'' | b'"' | b'`' | b'/' | b'[' | b'{')
        || first.is_ascii_digit()
        || matches!(init, "true" | "false" | "null" | "undefined")
    {
        return !contains_call_outside_functions(init);
    }
    if strip_keyword(init, "function").is_some()
        || strip_keyword(init, "async").is_some()
        || init.contains("=>")
    {
        return true;
    }
    matches!(
        init,
        "new Set()" | "new Map()" | "new WeakSet()" | "new WeakMap()" | "Object.create(null)"
    )
}

fn contains_call_outside_functions(expr: &str) -> bool {
    let bytes = expr.as_bytes();
    let mut pos = 0;
    let mut prev_ident = false;
    while pos < bytes.len() {
        let byte = bytes[pos];
        if byte.is_ascii_whitespace() {
            pos += 1;
            continue;
        }
        if matches!(byte, b'\'' | b'"') {
            pos = skip_str(bytes, pos, byte);
            prev_ident = false;
            continue;
        }
        if byte == b'/' && !prev_ident {
            pos = skip_regex(bytes, pos);
            prev_ident = false;
            continue;
        }
        if is_ident_start(byte) {
            while pos < bytes.len() && is_ident_continue(bytes[pos]) {
                pos += 1;
            }
            prev_ident = true;
            continue;
        }
        if byte == b'(' && prev_ident {
            return true;
        }
        prev_ident = false;
        pos += 1;
    }
    false
}

fn contains_import_meta(source: &str) -> bool {
    let mut scanner = Scanner::new(source);
    let mut saw_import = false;
    let mut saw_dot = false;
    while let Some(token) = scanner.next_token() {
        match token {
            Token::Ident("import") => {
                saw_import = true;
                saw_dot = false;
            }
            Token::Punct(b'.') if saw_import => {
                saw_dot = true;
            }
            Token::Ident("meta") if saw_dot => return true,
            _ => {
                saw_import = false;
                saw_dot = false;
            }
        }
    }
    false
}

fn collect_identifiers(source: &str) -> BTreeSet<String> {
    let mut idents = BTreeSet::new();
    let mut scanner = Scanner::new(source);
    while let Some(token) = scanner.next_token() {
        if let Token::Ident(word) = token {
            idents.insert(word.to_owned());
        }
    }
    idents
}

fn strip_keyword<'a>(source: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = source.strip_prefix(keyword)?;
    if rest
        .as_bytes()
        .first()
        .is_some_and(|&b| is_ident_continue(b))
    {
        return None;
    }
    Some(rest.trim_start())
}

fn leading_ident(source: &str) -> Option<&str> {
    let bytes = source.as_bytes();
    if bytes.first().is_none_or(|&b| !is_ident_start(b)) {
        return None;
    }
    let mut end = 1;
    while end < bytes.len() && is_ident_continue(bytes[end]) {
        end += 1;
    }
    Some(&source[..end])
}

/// Split a JS module into top-level statements while respecting comments,
/// strings, template literals, regexes, and balanced `{}`/`()`/`[]`.
fn split_top_level_statements(source: &str) -> Option<Vec<&str>> {
    let bytes = source.as_bytes();
    let mut statements = Vec::new();
    let mut scanner = Scanner::new(source);
    let mut start = skip_ws_and_comments(bytes, 0);
    scanner.pos = start;
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut is_block_decl = false;

    while let Some(token) = scanner.next_token() {
        if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
            if let Token::Ident("function" | "if" | "for" | "while" | "switch" | "try" | "class") =
                token
            {
                is_block_decl = true;
            }
        }
        match token {
            Token::Punct(b'{') => brace_depth += 1,
            Token::Punct(b'}') => {
                brace_depth = brace_depth.checked_sub(1)?;
                if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 && is_block_decl {
                    let end = scanner.pos;
                    statements.push(&source[start..end]);
                    start = skip_ws_and_comments(bytes, end);
                    scanner.pos = start;
                    scanner.can_regex = true;
                    is_block_decl = false;
                }
            }
            Token::Punct(b'(') => paren_depth += 1,
            Token::Punct(b')') => paren_depth = paren_depth.checked_sub(1)?,
            Token::Punct(b'[') => bracket_depth += 1,
            Token::Punct(b']') => bracket_depth = bracket_depth.checked_sub(1)?,
            Token::Punct(b';') if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                let end = scanner.pos;
                statements.push(&source[start..end]);
                start = skip_ws_and_comments(bytes, end);
                scanner.pos = start;
                scanner.can_regex = true;
                is_block_decl = false;
            }
            _ => {}
        }
    }
    if brace_depth != 0 || paren_depth != 0 || bracket_depth != 0 {
        return None;
    }
    if start < bytes.len() {
        let tail = source[start..].trim();
        if !tail.is_empty() {
            statements.push(tail);
        }
    }
    Some(statements)
}

fn split_top_level_commas(source: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    let mut scanner = Scanner::new(source);
    let mut start = 0;
    let mut depth = 0usize;
    while let Some(token) = scanner.next_token() {
        match token {
            Token::Punct(b'{' | b'(' | b'[') => depth += 1,
            Token::Punct(b'}' | b')' | b']') => depth = depth.checked_sub(1)?,
            Token::Punct(b',') if depth == 0 => {
                parts.push(&source[start..scanner.pos - 1]);
                start = scanner.pos;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return None;
    }
    parts.push(&source[start..]);
    Some(parts)
}

fn skip_ws_and_comments(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() {
        if bytes[pos].is_ascii_whitespace() {
            pos += 1;
        } else if bytes[pos] == b'/' && bytes.get(pos + 1) == Some(&b'/') {
            pos += 2;
            while pos < bytes.len() && bytes[pos] != b'\n' && bytes[pos] != b'\r' {
                pos += 1;
            }
        } else if bytes[pos] == b'/' && bytes.get(pos + 1) == Some(&b'*') {
            pos += 2;
            while pos + 1 < bytes.len() && !(bytes[pos] == b'*' && bytes[pos + 1] == b'/') {
                pos += 1;
            }
            pos = (pos + 2).min(bytes.len());
        } else {
            break;
        }
    }
    pos
}

fn skip_str(bytes: &[u8], mut pos: usize, quote: u8) -> usize {
    pos += 1;
    while pos < bytes.len() {
        let b = bytes[pos];
        pos += 1;
        if b == b'\\' && pos < bytes.len() {
            pos += 1;
        } else if b == quote {
            break;
        }
    }
    pos
}

fn skip_regex(bytes: &[u8], mut pos: usize) -> usize {
    pos += 1;
    let mut in_class = false;
    while pos < bytes.len() {
        let b = bytes[pos];
        pos += 1;
        if b == b'\\' && pos < bytes.len() {
            pos += 1;
        } else if b == b'[' {
            in_class = true;
        } else if b == b']' {
            in_class = false;
        } else if b == b'/' && !in_class {
            break;
        }
    }
    while pos < bytes.len() && bytes[pos].is_ascii_alphabetic() {
        pos += 1;
    }
    pos
}

enum Token<'a> {
    Ident(&'a str),
    Punct(u8),
    Literal,
}

struct Scanner<'a> {
    source: &'a str,
    bytes: &'a [u8],
    pos: usize,
    can_regex: bool,
    template_braces: Vec<usize>,
}

impl<'a> Scanner<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            bytes: source.as_bytes(),
            pos: 0,
            can_regex: true,
            template_braces: Vec::new(),
        }
    }

    fn next_token(&mut self) -> Option<Token<'a>> {
        self.pos = skip_ws_and_comments(self.bytes, self.pos);
        let byte = *self.bytes.get(self.pos)?;
        if byte == b'\'' || byte == b'"' {
            self.pos = skip_str(self.bytes, self.pos, byte);
            self.can_regex = false;
            return Some(Token::Literal);
        }
        if byte == b'`' {
            self.skip_template_part();
            return Some(Token::Literal);
        }
        if byte == b'}' && self.template_braces.last() == Some(&0) {
            self.template_braces.pop();
            self.skip_template_part();
            return Some(Token::Literal);
        }
        if byte == b'/' && self.can_regex {
            self.pos = skip_regex(self.bytes, self.pos);
            self.can_regex = false;
            return Some(Token::Literal);
        }
        if is_ident_start(byte) {
            let start = self.pos;
            self.pos += 1;
            while self.pos < self.bytes.len() && is_ident_continue(self.bytes[self.pos]) {
                self.pos += 1;
            }
            let word = &self.source[start..self.pos];
            self.can_regex = is_expr_keyword(word.as_bytes());
            return Some(Token::Ident(word));
        }
        if byte.is_ascii_digit() {
            self.pos += 1;
            while self.pos < self.bytes.len()
                && (self.bytes[self.pos].is_ascii_alphanumeric()
                    || matches!(self.bytes[self.pos], b'_' | b'.'))
            {
                self.pos += 1;
            }
            self.can_regex = false;
            return Some(Token::Literal);
        }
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
        self.can_regex = !matches!(byte, b')' | b']');
        Some(Token::Punct(byte))
    }

    fn skip_template_part(&mut self) {
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 2;
            } else if b == b'$' && self.bytes.get(self.pos + 1) == Some(&b'{') {
                self.pos += 2;
                self.template_braces.push(0);
                self.can_regex = true;
                return;
            } else if b == b'`' {
                self.pos += 1;
                self.can_regex = false;
                return;
            } else {
                self.pos += 1;
            }
        }
        self.can_regex = false;
    }
}
