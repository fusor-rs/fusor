//! Release-mode JavaScript post-processing: prune unused wasm-bindgen outputs,
//! tree-shake and inline self-contained snippet modules, tighten wasm-bindgen
//! shims, and minify emitted modules without requiring Node or external tools.
mod compact;
mod minify;
mod shake;

use super::BuildMode;
use crate::error::Result;
use compact::compact_bindgen_entry;
pub(crate) use minify::minify;
use minify::{is_ident_continue, tighten_bindgen_shims};
use shake::{tree_shake_snippet, wasm_module_imports};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// Prune unused generated files, tree-shake and inline snippet modules, and
/// minify JavaScript modules in release builds.
pub(crate) fn optimize_package(package: &Path, entry_name: &str, mode: BuildMode) -> Result {
    if mode != BuildMode::Release {
        return Ok(());
    }
    remove_declarations(package, entry_name)?;
    let entry_path = package.join(entry_name);
    let source = fs::read_to_string(&entry_path)?;
    let deduped = deduplicate_namespace_imports(&source);
    let wasm_imports = read_wasm_imports(package, entry_name);
    let inlined = inline_snippets(package, &deduped, wasm_imports.as_ref())?;
    let referenced = collect_referenced_modules(package, &inlined)?;
    prune_unreferenced_snippets(package, &referenced)?;
    let optimized = minify_entry_module(&inlined);
    fs::write(&entry_path, optimized)?;
    for module in referenced {
        let path = package.join(&module);
        if path.is_file() {
            let content = fs::read_to_string(&path)?;
            fs::write(&path, minify(&content))?;
        }
    }
    Ok(())
}

/// Minify a single standalone JavaScript file in release builds.
pub(crate) fn minify_file(path: &Path, mode: BuildMode) -> Result {
    if mode != BuildMode::Release {
        return Ok(());
    }
    let source = fs::read_to_string(path)?;
    fs::write(path, minify(&source))?;
    Ok(())
}

fn read_wasm_imports(
    package: &Path,
    entry_name: &str,
) -> Option<BTreeMap<String, BTreeSet<String>>> {
    let stem = entry_name.strip_suffix(".js").unwrap_or(entry_name);
    let wasm = fs::read(package.join(format!("{stem}_bg.wasm"))).ok()?;
    wasm_module_imports(&wasm)
}

fn remove_declarations(package: &Path, entry_name: &str) -> Result {
    let stem = entry_name.strip_suffix(".js").unwrap_or(entry_name);
    for file in [format!("{stem}.d.ts"), format!("{stem}_bg.wasm.d.ts")] {
        let path = package.join(file);
        if path.is_file() {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Collapse duplicate `import * as importN from "./snippets/..."` bindings
/// emitted by wasm-bindgen for the same snippet module.
fn deduplicate_namespace_imports(source: &str) -> String {
    let mut first_by_specifier: BTreeMap<String, String> = BTreeMap::new();
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut lines = Vec::new();
    for line in source.lines() {
        if let Some((name, specifier)) = parse_namespace_import(line) {
            if let Some(canonical) = first_by_specifier.get(specifier) {
                aliases.insert(name.to_owned(), canonical.clone());
                continue;
            }
            first_by_specifier.insert(specifier.to_owned(), name.to_owned());
        }
        lines.push(line);
    }
    if aliases.is_empty() {
        return source.to_owned();
    }
    let mut out = String::with_capacity(source.len());
    for line in lines {
        if is_aliased_import_entry(line, &aliases) {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[derive(Default)]
struct SnippetUsage {
    named: Vec<(String, String)>,
    namespace: Option<String>,
}

/// Tree-shake and inline self-contained `./snippets/.../*.js` modules into the
/// entry module so release apps ship a single JS bundle with zero dead exports.
fn inline_snippets(
    package: &Path,
    source: &str,
    wasm_imports: Option<&BTreeMap<String, BTreeSet<String>>>,
) -> Result<String> {
    let usage = collect_snippet_usage(source);
    if usage.is_empty() {
        return Ok(source.to_owned());
    }
    let (inlined_defs, inlined_specs, namespace_renames) =
        build_inlined_snippets(package, &usage, wasm_imports);
    if inlined_specs.is_empty() {
        return Ok(source.to_owned());
    }
    Ok(splice_inlined_snippets(
        source,
        &inlined_defs,
        &inlined_specs,
        &namespace_renames,
    ))
}

fn collect_snippet_usage(source: &str) -> BTreeMap<String, SnippetUsage> {
    let mut usage: BTreeMap<String, SnippetUsage> = BTreeMap::new();
    for line in source.lines() {
        if let Some((names, specifier)) = parse_named_snippet_import(line) {
            usage
                .entry(specifier.to_owned())
                .or_default()
                .named
                .extend(names);
        } else if let Some((ident, specifier)) = parse_namespace_import(line) {
            usage.entry(specifier.to_owned()).or_default().namespace = Some(ident.to_owned());
        }
    }
    usage
}

fn build_inlined_snippets(
    package: &Path,
    usage: &BTreeMap<String, SnippetUsage>,
    wasm_imports: Option<&BTreeMap<String, BTreeSet<String>>>,
) -> (String, BTreeSet<String>, BTreeMap<String, String>) {
    let mut inlined_defs = String::new();
    let mut inlined_specs = BTreeSet::new();
    let mut namespace_renames = BTreeMap::new();
    let mut counter = 0usize;
    for (specifier, info) in usage {
        let Some(needed) = needed_exports(specifier, info, wasm_imports) else {
            continue;
        };
        let path = package.join(specifier.trim_start_matches("./"));
        let Ok(content) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(body) = tree_shake_snippet(&content, &needed) else {
            continue;
        };
        let binding = format!("__s{counter}");
        counter += 1;
        inlined_specs.insert(specifier.clone());
        append_inlined_binding(
            &mut inlined_defs,
            &binding,
            &body,
            info,
            &mut namespace_renames,
        );
    }
    (inlined_defs, inlined_specs, namespace_renames)
}

fn needed_exports(
    specifier: &str,
    info: &SnippetUsage,
    wasm_imports: Option<&BTreeMap<String, BTreeSet<String>>>,
) -> Option<BTreeSet<String>> {
    let mut needed: BTreeSet<String> = info
        .named
        .iter()
        .map(|(exported, _)| exported.clone())
        .collect();
    if info.namespace.is_some() {
        let wasm_fields = wasm_imports?.get(specifier)?;
        needed.extend(wasm_fields.iter().cloned());
    }
    Some(needed)
}

fn append_inlined_binding(
    out: &mut String,
    binding: &str,
    body: &str,
    info: &SnippetUsage,
    namespace_renames: &mut BTreeMap<String, String>,
) {
    if let Some(ns_ident) = &info.namespace {
        out.push_str(&format!("const {binding}=(()=>{{{body}}})();\n"));
        if !info.named.is_empty() {
            out.push_str(&format!(
                "const{{{}}}={binding};\n",
                format_destructure(&info.named)
            ));
        }
        namespace_renames.insert(ns_ident.clone(), binding.to_owned());
    } else {
        out.push_str(&format!(
            "const{{{}}}=(()=>{{{body}}})();\n",
            format_destructure(&info.named)
        ));
    }
}

fn splice_inlined_snippets(
    source: &str,
    inlined_defs: &str,
    inlined_specs: &BTreeSet<String>,
    namespace_renames: &BTreeMap<String, String>,
) -> String {
    let mut remaining_imports = String::new();
    let mut body = String::with_capacity(source.len());
    for line in source.lines() {
        let is_inlined = parse_named_snippet_import(line)
            .map(|(_, spec)| spec)
            .or_else(|| parse_namespace_import(line).map(|(_, spec)| spec))
            .is_some_and(|spec| inlined_specs.contains(spec));
        if is_inlined {
            continue;
        }
        if line.starts_with("import ") && line.contains(" from ") {
            remaining_imports.push_str(line);
            remaining_imports.push('\n');
        } else {
            body.push_str(&rewrite_namespace_entry(line, namespace_renames));
            body.push('\n');
        }
    }
    let mut out = String::with_capacity(remaining_imports.len() + inlined_defs.len() + body.len());
    out.push_str(&remaining_imports);
    out.push_str(inlined_defs);
    out.push_str(&body);
    out
}

fn format_destructure(named: &[(String, String)]) -> String {
    let mut out = String::new();
    for (idx, (exported, local)) in named.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        if exported == local {
            out.push_str(exported);
        } else {
            out.push_str(exported);
            out.push(':');
            out.push_str(local);
        }
    }
    out
}

fn rewrite_namespace_entry(line: &str, renames: &BTreeMap<String, String>) -> String {
    if renames.is_empty() {
        return line.to_owned();
    }
    let trimmed = line.trim();
    if let Some((prefix, value)) = trimmed.split_once("\": ") {
        let ident = value.trim_end_matches(',').trim();
        if let Some(replacement) = renames.get(ident) {
            let comma = if value.trim_end().ends_with(',') {
                ","
            } else {
                ""
            };
            return format!("{prefix}\": {replacement}{comma}");
        }
    }
    line.to_owned()
}

fn parse_named_snippet_import(line: &str) -> Option<(Vec<(String, String)>, &str)> {
    let rest = line.strip_prefix("import {")?;
    let (names_part, source) = rest.split_once("} from ")?;
    let specifier = parse_snippet_specifier(source)?;
    let mut pairs = Vec::new();
    for item in names_part.split(',') {
        let item = item.trim();
        if item.is_empty() {
            continue;
        }
        let (exported, local) = match item.split_once(" as ") {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (item, item),
        };
        if exported.is_empty()
            || local.is_empty()
            || !exported.bytes().all(is_ident_continue)
            || !local.bytes().all(is_ident_continue)
        {
            return None;
        }
        pairs.push((exported.to_owned(), local.to_owned()));
    }
    (!pairs.is_empty()).then_some((pairs, specifier))
}

fn parse_namespace_import(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("import * as ")?;
    let (name, source) = rest.split_once(" from ")?;
    if name.is_empty() || !name.bytes().all(is_ident_continue) {
        return None;
    }
    let specifier = parse_snippet_specifier(source)?;
    Some((name, specifier))
}

fn parse_snippet_specifier(source: &str) -> Option<&str> {
    let specifier = source.trim().trim_end_matches(';');
    let specifier = ['"', '\'']
        .into_iter()
        .find_map(|quote| specifier.strip_prefix(quote)?.strip_suffix(quote))?;
    (specifier.starts_with("./snippets/")
        && !specifier.contains("..")
        && specifier.ends_with(".js"))
    .then_some(specifier)
}

fn is_aliased_import_entry(line: &str, aliases: &BTreeMap<String, String>) -> bool {
    let trimmed = line.trim();
    let Some((_, value)) = trimmed.split_once("\": ") else {
        return false;
    };
    let ident = value.trim_end_matches(',').trim();
    aliases.contains_key(ident)
}

fn collect_referenced_modules(package: &Path, entry_source: &str) -> Result<BTreeSet<String>> {
    let mut seen = BTreeSet::new();
    let mut queue: Vec<String> = local_js_imports(entry_source)
        .into_iter()
        .map(str::to_owned)
        .collect();
    while let Some(module) = queue.pop() {
        if !seen.insert(module.clone()) {
            continue;
        }
        let path = package.join(&module);
        if path.is_file() {
            let content = fs::read_to_string(&path)?;
            for nested in local_js_imports(&content) {
                if let Some(resolved) = resolve_relative(&module, nested) {
                    queue.push(resolved);
                }
            }
        }
    }
    Ok(seen)
}

fn local_js_imports(source: &str) -> Vec<&str> {
    source
        .lines()
        .filter_map(|line| {
            let rest = line.strip_prefix("import ")?;
            let source = rest[rest.rfind(" from ")? + 6..]
                .trim()
                .trim_end_matches(';');
            let specifier = ['"', '\'']
                .into_iter()
                .find_map(|quote| source.strip_prefix(quote)?.strip_suffix(quote))?;
            let local = specifier.starts_with("./") && !specifier.contains("..");
            (local && specifier.ends_with(".js")).then_some(specifier.trim_start_matches("./"))
        })
        .collect()
}

fn resolve_relative(base_file: &str, relative: &str) -> Option<String> {
    let parent = Path::new(base_file).parent()?;
    let joined = parent.join(relative);
    joined.to_str().map(str::to_owned)
}

fn prune_unreferenced_snippets(package: &Path, referenced: &BTreeSet<String>) -> Result {
    let snippets = package.join("snippets");
    if !snippets.is_dir() {
        return Ok(());
    }
    prune_dir(package, &snippets, referenced)?;
    Ok(())
}

fn prune_dir(package: &Path, dir: &Path, referenced: &BTreeSet<String>) -> Result<bool> {
    let mut has_entries = false;
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<_>>()?;
    entries.sort();
    for path in entries {
        if path.is_dir() {
            if prune_dir(package, &path, referenced)? {
                has_entries = true;
            }
        } else {
            let relative = path
                .strip_prefix(package)
                .ok()
                .and_then(|rel| rel.to_str())
                .map(|rel| rel.replace('\\', "/"));
            let keep = relative
                .as_deref()
                .is_some_and(|rel| referenced.contains(rel));
            if keep {
                has_entries = true;
            } else {
                fs::remove_file(&path)?;
            }
        }
    }
    if !has_entries {
        fs::remove_dir(dir)?;
    }
    Ok(has_entries)
}

/// Minify an entry ES module while keeping top-level static `import` lines
/// recognizable to `html::entry_modules`, and tightening wasm-bindgen shims.
fn minify_entry_module(source: &str) -> String {
    let mut imports = String::new();
    let mut body = String::with_capacity(source.len());
    for line in source.lines() {
        if line.starts_with("import ") && line.contains(" from ") {
            imports.push_str(line);
            imports.push('\n');
        } else {
            body.push_str(line);
            body.push('\n');
        }
    }
    let minified_body = compact_bindgen_entry(&tighten_bindgen_shims(&minify(&body)));
    if imports.is_empty() {
        return minified_body;
    }
    imports.push_str(&minified_body);
    imports
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minifier_strips_comments_and_whitespace_safely() {
        let input = r#"
// line comment
export function add(a, b) {
    /* block
       comment */
    const msg = "a // b /* c */";
    const re = /foo\/bar/gi;
    return a + +b + (re.test(msg) ? 1 : 0);
}
"#;
        let out = minify(input);
        assert_eq!(
            out,
            "export function add(a,b){const msg=\"a // b /* c */\";const re=/foo\\/bar/gi;return a+ +b+(re.test(msg)?1:0);}"
        );
    }

    #[test]
    fn minifier_preserves_asi_and_template_literals() {
        let input = "function f(x) {\n  return\n  x\n}\nconst s = `a ${/*c*/ x + 1} // keep`;\n";
        let out = minify(input);
        assert_eq!(out, "function f(x){return\nx}\nconst s=`a ${x+1} // keep`;");
    }

    #[test]
    fn tightens_bindgen_return_and_instanceof_shims() {
        let input = concat!(
            "function(arg0){const ret=arg0.checked;return ret;}",
            "function(arg0){let result;try{result=arg0 instanceof Element;}catch(_){result=false;}\n",
            "const ret=result;return ret;}"
        );
        let out = tighten_bindgen_shims(input);
        assert_eq!(
            out,
            "function(arg0){return arg0.checked;}function(arg0){try{return arg0 instanceof Element;}catch(_){return false;}}"
        );
    }

    #[test]
    fn deduplicates_repeated_snippet_namespace_imports() {
        let input = concat!(
            "import { a } from './snippets/x/strings.js';\n",
            "import * as import1 from \"./snippets/x/strings.js\"\n",
            "import * as import2 from \"./snippets/x/strings.js\"\n",
            "function __wbg_get_imports() {\n",
            "    return {\n",
            "        \"./app_bg.js\": import0,\n",
            "        \"./snippets/x/strings.js\": import1,\n",
            "        \"./snippets/x/strings.js\": import2,\n",
            "    };\n",
            "}\n",
        );
        let deduped = deduplicate_namespace_imports(input);
        assert!(deduped.contains("import * as import1"));
        assert!(!deduped.contains("import2"));
        assert_eq!(
            deduped.matches("./snippets/x/strings.js\": import").count(),
            1
        );
    }

    #[test]
    fn tree_shakes_unused_snippet_exports_and_helpers() {
        let snippet = r#"
const USED = 'ok';
const UNUSED = 'nope';
function helper() { return USED; }
function deadHelper() { return UNUSED; }
export function keep() { return helper(); }
export function dropMe() { return deadHelper(); }
"#;
        let needed = BTreeSet::from(["keep".to_owned()]);
        let shaken = tree_shake_snippet(snippet, &needed).expect("tree-shake succeeds");
        assert!(shaken.contains("'ok'"));
        assert!(!shaken.contains("'nope'"));
        assert!(!shaken.contains("deadHelper"));
        assert!(!shaken.contains("dropMe"));
        assert!(shaken.contains("return{keep:"));
    }

    #[test]
    fn tree_shaker_bails_on_import_meta_and_preserves_side_effects() {
        let with_meta = "export function url() { return import.meta.url; }\n";
        let needed = BTreeSet::from(["url".to_owned()]);
        assert!(tree_shake_snippet(with_meta, &needed).is_none());

        let with_effect = r#"
const listeners = [];
function onUnload() { listeners.length = 0; }
if (typeof window !== 'undefined') { window.addEventListener('unload', onUnload); }
export function keep() { return listeners.length; }
export function unused() { return 42; }
"#;
        let shaken = tree_shake_snippet(with_effect, &BTreeSet::from(["keep".to_owned()])).unwrap();
        assert!(shaken.contains("addEventListener('unload',"));
        assert!(shaken.contains(".length=0"));
        assert!(!shaken.contains("42"));
    }

    #[test]
    fn compacts_bindgen_glue_and_import_shims_safely() {
        let source = r#"
function __wbg_get_imports() {
    const import0 = {
        __proto__: null,
        __wbg_get_1: function(arg0, arg1) { return arg0[arg1 >>> 0]; },
        __wbg_err_2: function() { return handleError(function(arg0) { return arg0.x; }, arguments); },
        __wbg_cast_3: function(arg0, arg1) { return makeClosure(arg0, arg1, wasm_bindgen_0123456789abcdef___convert__closures__invoke); },
    };
    return { "./app_bg.js": import0 };
}
function wasm_bindgen_0123456789abcdef___convert__closures__invoke(a, b) {
    wasm.wasm_bindgen_0123456789abcdef___convert__closures__invoke(a, b);
}
function handleError(f, args) { return f.apply(this, args); }
function makeClosure(a, b, f) { return f; }
"#;
        let out = compact_bindgen_entry(&tighten_bindgen_shims(&minify(source)));
        assert!(out.contains("__wbg_get_1:(a,b)=>a[b>>>0]"));
        assert!(out.contains("__wbg_err_2:a=>_he(()=>a.x)"));
        assert!(out.contains("wasm.wasm_bindgen_0123456789abcdef___convert__closures__invoke"));
        assert!(out.contains("function _c0("));
        assert!(out.contains("_mc(a,b,_c0)"));
    }

    #[test]
    fn parses_wasm_import_section() {
        // Minimal valid WASM with import section: ("./snippets/a.js", "fnA", func type 0)
        let mut wasm = vec![0x00, b'a', b's', b'm', 1, 0, 0, 0];
        let mut sec = vec![1]; // 1 import
        let m = b"./snippets/a.js";
        sec.push(m.len() as u8);
        sec.extend_from_slice(m);
        let f = b"fnA";
        sec.push(f.len() as u8);
        sec.extend_from_slice(f);
        sec.push(0); // func
        sec.push(0); // type 0
        wasm.push(2); // import section id
        wasm.push(sec.len() as u8);
        wasm.extend_from_slice(&sec);

        let imports = wasm_module_imports(&wasm).unwrap();
        assert_eq!(
            imports.get("./snippets/a.js"),
            Some(&BTreeSet::from(["fnA".to_owned()]))
        );
    }
}
