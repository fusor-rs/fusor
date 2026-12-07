//! Token-aware release compaction for wasm-bindgen entry modules and inlined
//! snippet IIFEs: renames strictly private identifiers and tightens generated
//! `import0` shim wrappers without changing any public API or DOM semantics.
use super::minify::{LastToken, is_expr_keyword, is_ident_continue, is_ident_start, skip_quoted};
use std::collections::{BTreeMap, BTreeSet};

const BINDGEN_INTERNAL_RENAMES: &[(&str, &str)] = &[
    ("cachedUint8ArrayMemory0", "_u"),
    ("getUint8ArrayMemory0", "_U"),
    ("cachedDataViewMemory0", "_d"),
    ("getDataViewMemory0", "_D"),
    ("addToExternrefTable0", "_a"),
    ("takeFromExternrefTable0", "_t"),
    ("getStringFromWasm0", "_s"),
    ("passStringToWasm0", "_p"),
    ("cachedTextDecoder", "_td"),
    ("cachedTextEncoder", "_te"),
    ("MAX_SAFARI_DECODE_BYTES", "_ms"),
    ("numBytesDecoded", "_nb"),
    ("decodeText", "_dt"),
    ("WASM_VECTOR_LEN", "_vl"),
    ("CLOSURE_DTORS", "_cd"),
    ("makeClosure", "_mc"),
    ("handleError", "_he"),
    ("isLikeNone", "_ln"),
    ("__wbg_get_imports", "_gi"),
    ("__wbg_finalize_init", "_fi"),
    ("__wbg_load", "_ld"),
    ("expectedResponseType", "_rt"),
    ("wasmModule", "_wm"),
];

/// Compact wasm-bindgen's generated entry module by renaming strictly internal
/// glue identifiers and shortening simple `__wbg_*` shim functions.
pub(super) fn compact_bindgen_entry(minified: &str) -> String {
    let existing = collect_all_identifiers(minified);
    let mut renames = BTreeMap::new();
    for &(from, to) in BINDGEN_INTERNAL_RENAMES {
        if existing.contains(from) && !existing.contains(to) {
            renames.insert(from.to_owned(), to.to_owned());
        }
    }
    add_closure_wrapper_renames(minified, &existing, &mut renames);
    let renamed = if renames.is_empty() {
        minified.to_owned()
    } else {
        rename_identifiers(minified, &renames)
    };
    let with_helpers = compact_bindgen_helpers(&renamed);
    let with_shims = compact_import_shims(&with_helpers);
    compact_bindgen_glue_locals(&with_shims)
}

/// Rename strictly private top-level declarations and function-local parameters
/// and bindings inside an inlined snippet body. Returns the compacted body and
/// the `original -> short` rename map for top-level exports.
pub(super) fn compact_snippet_body(
    body: &str,
    top_level_names: &[String],
) -> (String, BTreeMap<String, String>) {
    let existing = collect_all_identifiers(body);
    let mut renames = BTreeMap::new();
    let mut next_id = 0usize;
    for name in top_level_names {
        if name.len() <= 2 || renames.contains_key(name) || is_shorthand_ident(body, name) {
            continue;
        }
        let short = fresh_short_name(&existing, &mut next_id);
        renames.insert(name.clone(), short);
    }
    let renamed = if renames.is_empty() {
        body.to_owned()
    } else {
        rename_identifiers(body, &renames)
    };
    (compact_function_locals(&renamed), renames)
}

fn compact_bindgen_glue_locals(source: &str) -> String {
    let Some(pos) = source.find("function _gi()") else {
        return source.to_owned();
    };
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..pos]);
    out.push_str(&compact_function_locals(&source[pos..]));
    out
}

fn fresh_short_name(existing: &BTreeSet<String>, next_id: &mut usize) -> String {
    const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    loop {
        let mut n = *next_id;
        *next_id += 1;
        let mut candidate = String::from("_");
        loop {
            candidate.push(ALPHABET[n % ALPHABET.len()] as char);
            n /= ALPHABET.len();
            if n == 0 {
                break;
            }
        }
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
}

fn add_closure_wrapper_renames(
    source: &str,
    existing: &BTreeSet<String>,
    renames: &mut BTreeMap<String, String>,
) {
    let mut count = 0usize;
    let mut rest = source;
    while let Some(pos) = rest.find("function wasm_bindgen_") {
        let after = &rest[pos + "function ".len()..];
        let end = after
            .bytes()
            .position(|b| !is_ident_continue(b))
            .unwrap_or(after.len());
        let name = &after[..end];
        if name.len() > 24 && !renames.contains_key(name) {
            while existing.contains(&format!("_c{count}")) {
                count += 1;
            }
            renames.insert(name.to_owned(), format!("_c{count}"));
            count += 1;
        }
        rest = &after[end..];
    }
}

/// Tighten `_he` for zero-arg thunks and factor repeated option/string shims.
fn compact_bindgen_helpers(source: &str) -> String {
    const OLD_HE: &str = "function _he(f,args){try{return f.apply(this,args);}catch(e){const idx=_a(e);wasm.__wbindgen_exn_store(idx);}}";
    const NEW_HE: &str = "function _he(f,a){try{return a?f.apply(this,a):f();}catch(e){wasm.__wbindgen_exn_store(_a(e));}}";
    let mut out = source.replace(OLD_HE, NEW_HE);
    let existing = collect_all_identifiers(&out);
    let mut extra = String::new();
    if !existing.contains("_o") {
        let (rewritten, count) =
            replace_ret_pattern(&out, ";return _ln(ret)?0:_a(ret);", "return _o(", ");");
        if count >= 2 {
            out = rewritten;
            extra.push_str("const _o=r=>r==null?0:_a(r);");
        }
    }
    if !existing.contains("_w") {
        let (rewritten, count) = replace_ret_pattern(
            &out,
            ";const ptr1=_p(ret,wasm.__wbindgen_malloc,wasm.__wbindgen_realloc);const len1=_vl;_D().setInt32(arg0+4*1,len1,true);_D().setInt32(arg0+4*0,ptr1,true);",
            "_w(arg0,",
            ");",
        );
        if count >= 2 {
            out = rewritten;
            extra.push_str(
                "const _w=(p,s)=>{const q=_p(s,wasm.__wbindgen_malloc,wasm.__wbindgen_realloc),v=_D();v.setInt32(p+4,_vl,true);v.setInt32(p,q,true);};",
            );
        }
    }
    if !extra.is_empty() {
        if let Some(pos) = out.find("function _gi()") {
            out.insert_str(pos, &extra);
        }
    }
    out
}

fn replace_ret_pattern(source: &str, suffix: &str, open: &str, close: &str) -> (String, usize) {
    const PREFIX: &str = "const ret=";
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    let mut count = 0;
    while let Some(start) = rest.find(PREFIX) {
        out.push_str(&rest[..start]);
        let after = &rest[start + PREFIX.len()..];
        let matched = after
            .find(suffix)
            .map(|end| (&after[..end], end))
            .filter(|(expr, _)| !expr.contains([';', '\n', '{']));
        if let Some((expr, end)) = matched {
            out.push_str(open);
            out.push_str(expr);
            out.push_str(close);
            rest = &after[end + suffix.len()..];
            count += 1;
        } else {
            out.push_str(PREFIX);
            rest = after;
        }
    }
    out.push_str(rest);
    (out, count)
}

/// Convert simple `__wbg_*:function(arg0,...){...}` shims inside `import0` into
/// arrow functions with single-letter parameters (`a..j`).
fn compact_import_shims(source: &str) -> String {
    const MARKER: &str = ":function(";
    let mut out = String::with_capacity(source.len());
    let mut pos = 0;
    let bytes = source.as_bytes();
    while let Some(rel) = source[pos..].find(MARKER) {
        let colon = pos + rel;
        let params_start = colon + MARKER.len();
        if !is_wbg_import_key(bytes, colon) {
            out.push_str(&source[pos..params_start]);
            pos = params_start;
            continue;
        }
        let Some((params_end, body_close)) = shim_bounds(source, params_start) else {
            out.push_str(&source[pos..params_start]);
            pos = params_start;
            continue;
        };
        let params = &source[params_start..params_end];
        let body = &source[params_end + 2..body_close];
        let compact =
            rewrite_handle_error_shim(params, body).or_else(|| rewrite_shim_arrow(params, body));
        if let Some(compact) = compact {
            out.push_str(&source[pos..colon]);
            out.push(':');
            out.push_str(&compact);
        } else {
            out.push_str(&source[pos..body_close + 1]);
        }
        pos = body_close + 1;
    }
    out.push_str(&source[pos..]);
    out
}

fn shim_bounds(source: &str, params_start: usize) -> Option<(usize, usize)> {
    let params_end = params_start + source[params_start..].find("){")?;
    let body_close = find_matching_brace(source, params_end + 1)?;
    Some((params_end, body_close))
}

fn is_wbg_import_key(bytes: &[u8], colon: usize) -> bool {
    let mut start = colon;
    while start > 0 && is_ident_continue(bytes[start - 1]) {
        start -= 1;
    }
    let key = &bytes[start..colon];
    key.starts_with(b"__wbg_") || key.starts_with(b"__wbindgen_")
}

fn rewrite_handle_error_shim(params: &str, body: &str) -> Option<String> {
    if !params.is_empty() {
        return None;
    }
    let rest = body.strip_prefix("return _he(function(")?;
    let inner = rest.strip_suffix("},arguments);")?;
    let (inner_params, inner_body) = inner.split_once("){")?;
    let arrow = rewrite_shim_arrow(inner_params, inner_body)?;
    let (p_str, rhs) = arrow.split_once("=>")?;
    Some(format!("{p_str}=>_he(()=>{rhs})"))
}

fn rewrite_shim_arrow(params: &str, body: &str) -> Option<String> {
    let body_idents = collect_all_identifiers(body);
    if body_idents.contains("arguments") || body_idents.contains("this") {
        return None;
    }
    let raw_params: Vec<&str> = if params.is_empty() {
        Vec::new()
    } else {
        params.split(',').collect()
    };
    if raw_params.len() > 10 {
        return None;
    }
    let mut param_renames = BTreeMap::new();
    let mut compact_params = Vec::with_capacity(raw_params.len());
    for (idx, &param) in raw_params.iter().enumerate() {
        let short = ((b'a' + idx as u8) as char).to_string();
        if param.starts_with("arg") && !body_idents.contains(&short) {
            param_renames.insert(param.to_owned(), short.clone());
            compact_params.push(short);
        } else {
            compact_params.push(param.to_owned());
        }
    }
    let new_body = if param_renames.is_empty() {
        body.to_owned()
    } else {
        rename_identifiers(body, &param_renames)
    };
    let param_str = if compact_params.len() == 1 {
        compact_params[0].clone()
    } else {
        format!("({})", compact_params.join(","))
    };
    if let Some(expr) = single_return_expr(&new_body) {
        if !expr.starts_with('{') {
            return Some(format!("{param_str}=>{expr}"));
        }
    }
    Some(format!("{param_str}=>{{{new_body}}}"))
}

fn single_return_expr(body: &str) -> Option<&str> {
    let rest = body.strip_prefix("return")?;
    let first = *rest.as_bytes().first()?;
    let expr = if first == b' ' {
        &rest[1..]
    } else if !is_ident_continue(first) {
        rest
    } else {
        return None;
    };
    let expr = expr.strip_suffix(';').unwrap_or(expr);
    if expr.is_empty() || contains_stmt_sep(expr) {
        return None;
    }
    Some(expr)
}

fn contains_stmt_sep(source: &str) -> bool {
    let mut lexer = JsLexer::new(source);
    while let Some(tok) = lexer.next_token() {
        if matches!(
            tok.kind,
            TokKind::Punct(b';' | b'{' | b'}') | TokKind::Template
        ) {
            return true;
        }
        if tok.kind == TokKind::Whitespace && source[tok.start..tok.end].contains(['\n', '\r']) {
            return true;
        }
    }
    false
}

/// Shorten parameters and simple `const`/`let` locals inside top-level
/// functions that contain no nested `function`, `eval`, `with`, or `arguments`.
fn compact_function_locals(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut lexer = JsLexer::new(source);
    let mut brace_depth = 0usize;
    while let Some(tok) = lexer.next_token() {
        if brace_depth == 0
            && tok.kind == TokKind::Ident
            && &source[tok.start..tok.end] == "function"
        {
            if let Some((end, rewritten)) = try_compact_function(source, tok.start) {
                out.push_str(&rewritten);
                lexer.reset_at(end, LastToken::CloseBrace);
                continue;
            }
        }
        if tok.kind == TokKind::Punct(b'{') {
            brace_depth += 1;
        } else if tok.kind == TokKind::Punct(b'}') {
            brace_depth = brace_depth.saturating_sub(1);
        }
        out.push_str(&source[tok.start..tok.end]);
    }
    out
}

fn try_compact_function(source: &str, start: usize) -> Option<(usize, String)> {
    let after_kw = source[start..].strip_prefix("function ")?;
    let name_len = after_kw
        .bytes()
        .take_while(|&b| is_ident_continue(b))
        .count();
    let name_end = start + "function ".len() + name_len;
    if name_len == 0 || source.as_bytes().get(name_end) != Some(&b'(') {
        return None;
    }
    let (params_end, body_close) = shim_bounds(source, name_end + 1)?;
    let fn_tail = &source[name_end..=body_close];
    let mut used = collect_all_identifiers(fn_tail);
    if ["function", "eval", "with", "arguments"]
        .iter()
        .any(|kw| used.contains(*kw))
    {
        return None;
    }
    let mut locals = parse_simple_params(&source[name_end + 1..params_end])?;
    let body_str = &source[params_end + 2..body_close];
    collect_local_bindings(body_str, &mut locals);
    let renames = assign_local_renames(body_str, locals, &mut used);
    if renames.is_empty() {
        return None;
    }
    let compacted = rename_identifiers(fn_tail, &renames);
    Some((
        body_close + 1,
        format!("{}{compacted}", &source[start..name_end]),
    ))
}

fn parse_simple_params(params: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for param in params.split(',') {
        let param = param.trim();
        if param.is_empty() {
            continue;
        }
        if !param.bytes().all(is_ident_continue) {
            return None;
        }
        out.push(param.to_owned());
    }
    Some(out)
}

fn assign_local_renames(
    body: &str,
    locals: Vec<String>,
    used: &mut BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut renames = BTreeMap::new();
    let mut next_short = 0usize;
    for local in locals {
        if local.len() <= 2 || renames.contains_key(&local) || is_shorthand_ident(body, &local) {
            continue;
        }
        renames.insert(local, fresh_local_name(used, &mut next_short));
    }
    renames
}

fn fresh_local_name(used: &mut BTreeSet<String>, next: &mut usize) -> String {
    const LETTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    loop {
        let idx = *next;
        *next += 1;
        let candidate = if idx < LETTERS.len() {
            (LETTERS[idx] as char).to_string()
        } else {
            let off = idx - LETTERS.len();
            format!(
                "{}{}",
                LETTERS[off / LETTERS.len()] as char,
                LETTERS[off % LETTERS.len()] as char
            )
        };
        if !matches!(candidate.as_str(), "in" | "of" | "do" | "if")
            && used.insert(candidate.clone())
        {
            return candidate;
        }
    }
}

fn collect_local_bindings(body: &str, out: &mut Vec<String>) {
    let mut lexer = JsLexer::new(body);
    let mut prev = LastToken::None;
    while let Some(tok) = lexer.next_token() {
        if tok.kind == TokKind::Whitespace {
            continue;
        }
        if tok.kind == TokKind::Ident
            && prev != LastToken::Punct(b'.')
            && matches!(&body[tok.start..tok.end], "const" | "let" | "var")
        {
            parse_binding_list(body, &mut lexer, out);
        }
        prev = tok.last_after;
    }
}

fn parse_binding_list(body: &str, lexer: &mut JsLexer<'_>, out: &mut Vec<String>) {
    let mut expect_name = true;
    let mut depth = 0usize;
    while let Some(tok) = lexer.next_token() {
        if tok.kind == TokKind::Whitespace {
            if depth == 0 && body[tok.start..tok.end].contains(['\n', '\r']) {
                break;
            }
            continue;
        }
        match tok.kind {
            TokKind::Punct(b';' | b')') if depth == 0 => break,
            TokKind::Punct(b',') if depth == 0 => expect_name = true,
            TokKind::Punct(b'=') if depth == 0 => expect_name = false,
            TokKind::Punct(b'(' | b'[' | b'{') => {
                if depth == 0 {
                    expect_name = false;
                }
                depth += 1;
            }
            TokKind::Punct(b')' | b']' | b'}') => depth = depth.saturating_sub(1),
            TokKind::Ident if depth == 0 => {
                let word = &body[tok.start..tok.end];
                if expect_name {
                    out.push(word.to_owned());
                    expect_name = false;
                } else if matches!(word, "of" | "in") {
                    break;
                }
            }
            _ => expect_name = false,
        }
    }
}

fn find_matching_brace(source: &str, open: usize) -> Option<usize> {
    let mut lexer = JsLexer::new(&source[open..]);
    let mut depth = 0usize;
    while let Some(tok) = lexer.next_token() {
        match tok.kind {
            TokKind::Punct(b'{') => depth += 1,
            TokKind::Punct(b'}') => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + tok.start);
                }
            }
            _ => {}
        }
    }
    None
}

/// Check whether `target` appears in an object-shorthand or destructuring
/// position (`{ name }` / `{ name, ... }`), excluding template `${name}`.
fn is_shorthand_ident(source: &str, target: &str) -> bool {
    let mut lexer = JsLexer::new(source);
    let mut prev = LastToken::None;
    while let Some(tok) = lexer.next_token() {
        if tok.kind == TokKind::Whitespace {
            continue;
        }
        if tok.kind == TokKind::Ident && &source[tok.start..tok.end] == target {
            let next = next_non_ws(source.as_bytes(), tok.end);
            let after_obj = !tok.in_template_expr && matches!(prev, LastToken::Punct(b'{' | b','));
            if after_obj && matches!(next, Some(b'}' | b',' | b'=')) {
                return true;
            }
        }
        prev = tok.last_after;
    }
    false
}

fn collect_all_identifiers(source: &str) -> BTreeSet<String> {
    let mut idents = BTreeSet::new();
    let mut lexer = JsLexer::new(source);
    while let Some(tok) = lexer.next_token() {
        if tok.kind == TokKind::Ident {
            idents.insert(source[tok.start..tok.end].to_owned());
        }
    }
    idents
}

/// Token-aware identifier renaming that skips strings, template raw text,
/// regex literals, `.property` accesses, and object literal keys.
pub(super) fn rename_identifiers(source: &str, renames: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(source.len());
    let mut lexer = JsLexer::new(source);
    let mut prev = LastToken::None;
    while let Some(tok) = lexer.next_token() {
        let slice = &source[tok.start..tok.end];
        if tok.kind == TokKind::Ident {
            let prop_access = prev == LastToken::Punct(b'.');
            let obj_key = !tok.in_template_expr
                && matches!(prev, LastToken::Punct(b'{' | b','))
                && next_non_ws(source.as_bytes(), tok.end) == Some(b':');
            if !prop_access && !obj_key {
                out.push_str(renames.get(slice).map_or(slice, String::as_str));
            } else {
                out.push_str(slice);
            }
        } else {
            out.push_str(slice);
        }
        if tok.kind != TokKind::Whitespace {
            prev = tok.last_after;
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TokKind {
    Whitespace,
    Ident,
    String,
    Template,
    Regex,
    Punct(u8),
}

struct Token {
    kind: TokKind,
    start: usize,
    end: usize,
    in_template_expr: bool,
    last_after: LastToken,
}

struct JsLexer<'a> {
    bytes: &'a [u8],
    pos: usize,
    last: LastToken,
    template_braces: Vec<usize>,
}

impl<'a> JsLexer<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            bytes: source.as_bytes(),
            pos: 0,
            last: LastToken::None,
            template_braces: Vec::new(),
        }
    }

    fn reset_at(&mut self, pos: usize, last: LastToken) {
        self.pos = pos;
        self.last = last;
        self.template_braces.clear();
    }

    fn next_token(&mut self) -> Option<Token> {
        let start = self.pos;
        let byte = *self.bytes.get(start)?;
        let in_template_expr = self.template_braces.last() == Some(&0);
        let kind = if byte.is_ascii_whitespace() {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            TokKind::Whitespace
        } else if byte == b'\'' || byte == b'"' {
            self.pos = skip_quoted(self.bytes, start, byte);
            self.last = LastToken::StringOrRegex;
            TokKind::String
        } else if byte == b'`' || (byte == b'}' && in_template_expr) {
            if byte == b'}' {
                self.template_braces.pop();
            }
            self.scan_template_chunk();
            TokKind::Template
        } else if byte == b'/' && can_start_regex(self.last) {
            self.scan_regex();
            self.last = LastToken::StringOrRegex;
            TokKind::Regex
        } else if is_ident_start(byte) {
            self.pos += 1;
            while self.pos < self.bytes.len() && is_ident_continue(self.bytes[self.pos]) {
                self.pos += 1;
            }
            self.last = if is_expr_keyword(&self.bytes[start..self.pos]) {
                LastToken::ExprKeyword
            } else {
                LastToken::Word
            };
            TokKind::Ident
        } else {
            self.pos += 1;
            update_brace_depth(byte, &mut self.template_braces);
            self.last = punct_token(byte);
            TokKind::Punct(byte)
        };
        Some(Token {
            kind,
            start,
            end: self.pos,
            in_template_expr,
            last_after: self.last,
        })
    }

    fn scan_template_chunk(&mut self) {
        self.pos += 1;
        while self.pos < self.bytes.len() {
            let current = self.bytes[self.pos];
            if current == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 2;
            } else if current == b'$' && self.bytes.get(self.pos + 1) == Some(&b'{') {
                self.pos += 2;
                self.template_braces.push(0);
                self.last = LastToken::Punct(b'{');
                return;
            } else if current == b'`' {
                self.pos += 1;
                break;
            } else {
                self.pos += 1;
            }
        }
        self.last = LastToken::StringOrRegex;
    }

    fn scan_regex(&mut self) {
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
    }
}

fn next_non_ws(bytes: &[u8], mut pos: usize) -> Option<u8> {
    while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
        pos += 1;
    }
    bytes.get(pos).copied()
}

fn update_brace_depth(byte: u8, template_braces: &mut [usize]) {
    if byte == b'{' {
        if let Some(depth) = template_braces.last_mut() {
            *depth += 1;
        }
    } else if byte == b'}' {
        if let Some(depth) = template_braces.last_mut() {
            *depth = depth.saturating_sub(1);
        }
    }
}

fn can_start_regex(last: LastToken) -> bool {
    matches!(
        last,
        LastToken::None | LastToken::ExprKeyword | LastToken::CloseBrace | LastToken::Punct(_)
    )
}

fn punct_token(byte: u8) -> LastToken {
    match byte {
        b')' | b']' => LastToken::CloseParenOrBracket,
        b'}' => LastToken::CloseBrace,
        other => LastToken::Punct(other),
    }
}
