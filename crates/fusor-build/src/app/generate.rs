use super::{
    ARTIFACT_VERSION, AppConfig, ArtifactManifest, HTML_FILE, JavaScriptArtifact,
    LIBRARY_MANIFEST_FILE, LIBRARY_TEMPLATES_FILE, LibraryManifest, MANIFEST_FILE, MODULE_FILE,
    RegistrationArtifact, Result, Source, SourceArtifact, SourceError, SourceKind,
    external::{LinkedSource, Linker},
    includes::{BINDINGS_PREFIX, TEMPLATE_DIRECTORY},
    validate,
};
use crate::{
    Page, RustBlock, SourceMap,
    extract::extract_from,
    html,
    javascript::{self, PlannedModule},
};
use fusor::template::ComponentId;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::{
    collections::BTreeSet,
    fs,
    num::NonZeroU32,
    path::{Path, PathBuf},
};

/// Compile registered sources to a Cargo output directory. No files in the
/// authored application are modified. Useful to hosts and `cargo fusor expand`.
pub fn generate(manifest: &Path, out: &Path) -> Result<ArtifactManifest> {
    let config = AppConfig::load(manifest)?;
    if config.library {
        return Err("[package.metadata.fusor] sets library = true; \
                    call fusor_build::compile_library() from build.rs"
            .into());
    }
    generate_sources(&config, manifest, out, ComponentId::new(0))?.write_application()
}

/// Compile a component library's templates to a Cargo output directory. Its
/// components are numbered in `library`, which must differ from that of every
/// other library in an application.
pub fn generate_library(
    manifest: &Path,
    library: NonZeroU32,
    out: &Path,
) -> Result<LibraryManifest> {
    let config = AppConfig::load(manifest)?;
    if !config.library {
        return Err("compile_library() requires library = true in [package.metadata.fusor]".into());
    }
    let first_component = ComponentId::in_library(library.get(), 0);
    generate_sources(&config, manifest, out, first_component)?.write_library(library)
}

fn generate_sources(
    config: &AppConfig,
    manifest: &Path,
    out: &Path,
    first_component: ComponentId,
) -> Result<Generated> {
    let root = manifest
        .parent()
        .ok_or("manifest has no parent directory")?;
    let package_root = root.canonicalize()?;
    fs::create_dir_all(out)?;
    let out = out.canonicalize()?;
    let templates = out.join(TEMPLATE_DIRECTORY);
    if templates.exists() {
        fs::remove_dir_all(&templates)?;
    }
    let discovered = config.discover_sources(root)?;
    let texts: Vec<(Source, String)> = discovered
        .into_iter()
        .map(|source| {
            let text = fs::read_to_string(&source.canonical)?;
            Ok((source, text))
        })
        .collect::<Result<_>>()?;
    let allow_coherent = config.library || may_use_coherent(&texts);
    let mut generator = Generator {
        config,
        package_root: &package_root,
        out: &out,
        next_component: first_component,
        embedded_templates: false,
        allow_coherent,
        linker: Linker::new(&package_root, &config.output, &out),
    };
    // Compiling a source writes nothing, so a rejected source leaves no new output.
    let sources = texts
        .into_iter()
        .map(|(source, text)| generator.compile(source, text))
        .collect::<Result<Vec<_>>>()?;
    Generated::write(out, package_root, sources)
}

/// Conservative check: skip unreachable coherent renderer emission in standalone
/// applications that never declare an async boundary or invoke external components.
fn may_use_coherent(sources: &[(Source, String)]) -> bool {
    let mut declared = BTreeSet::new();
    let mut invoked = BTreeSet::new();
    for (_, text) in sources {
        if text.contains("rust:async")
            || text.contains("rust:await")
            || text.contains("<Async")
            || text.contains("<Await")
        {
            return true;
        }
        for token in html::tokens(text) {
            let html5gum::Token::StartTag(tag) = token else {
                continue;
            };
            if let Ok(name) = std::str::from_utf8(&tag.name) {
                if name.starts_with(|ch: char| ch.is_ascii_uppercase())
                    && !matches!(
                        name,
                        "App"
                            | "If"
                            | "Else"
                            | "Match"
                            | "Case"
                            | "ForEach"
                            | "Children"
                            | "Router"
                            | "Route"
                    )
                {
                    invoked.insert(name.to_owned());
                }
            }
            if let Some(value) = tag.attributes.get(b"rust:component".as_slice()) {
                if let Ok(name) = std::str::from_utf8(value) {
                    declared.insert(name.trim().to_owned());
                }
            }
        }
    }
    invoked.iter().any(|name| !declared.contains(name))
}

struct Generator<'a> {
    config: &'a AppConfig,
    package_root: &'a Path,
    out: &'a Path,
    next_component: ComponentId,
    embedded_templates: bool,
    allow_coherent: bool,
    linker: Linker<'a>,
}

struct CompiledSource {
    source: Source,
    page: Page,
    map: String,
    rust_path: PathBuf,
    /// Inline Rust becomes a module of `crate::ui`.
    ui_module: Option<TokenStream>,
    external: Option<LinkedSource>,
    javascript: Vec<PlannedModule>,
}

struct Entry {
    html: String,
    loader_offset: usize,
    managed: bool,
}

impl Generator<'_> {
    fn extract(&mut self, source: &Source, text: &str) -> Result<Page> {
        let html_path = &source.canonical;
        if source.kind == SourceKind::Entry {
            self.embedded_templates = validate::component_file(text).is_ok();
        }
        if source.kind != SourceKind::Entry {
            validate::component_file(text)
                .map_err(|error| SourceError::extracted(html_path, error))?;
        }
        let page = extract_from(
            text,
            self.next_component,
            self.embedded_templates,
            self.allow_coherent,
        )
        .map_err(|error| SourceError::extracted(html_path, error))?;
        let native = page.blocks.is_empty();
        if native && page.component_count == 0 {
            return Err(SourceError::new(
                html_path,
                "native template files require an App boundary or rust:component declarations",
            )
            .into());
        }
        if !native && source.kind == SourceKind::Discovered {
            return Err(SourceError::new(html_path, "discovered HTML uses fusor::template! in an ordinary Rust module; register script-based HTML explicitly in Cargo metadata").into());
        }
        if source.kind != SourceKind::Entry {
            if let Some(offset) = page.app_offset {
                return Err(SourceError::at_offset(
                    html_path,
                    text,
                    offset,
                    "App is only allowed in the entry document",
                )
                .into());
            }
        }
        self.next_component = self.next_component.offset(page.component_count);
        Ok(page)
    }

    fn compile(&mut self, source: Source, text: String) -> Result<CompiledSource> {
        let html_path = &source.canonical;
        let mut page = self.extract(&source, &text)?;
        let native = page.blocks.is_empty();
        let rust_path = if native {
            let path = source.path.to_str().ok_or("template path must be UTF-8")?;
            self.out.join(TEMPLATE_DIRECTORY).join(format!("{path}.rs"))
        } else {
            self.out
                .join(format!("{BINDINGS_PREFIX}{}.rs", source.name))
        };
        let mut ui_module = None;
        let mut external = None;
        // Extraction rejects an external script next to any other Rust block.
        if let Some(RustBlock {
            element,
            external: Some(rust),
            ..
        }) = page.blocks.first()
        {
            let linked = self.linker.link(&source, &text, element.start, rust)?;
            page.rust.push('\n');
            page.rust.push_str(&linked.marker_code);
            external = Some(linked);
        } else if !native {
            let module = format_ident!("{}", source.name);
            let path = rust_path
                .to_str()
                .ok_or("generated module path must be UTF-8")?;
            ui_module = Some(quote! { #[path = #path] pub mod #module; });
        }
        self.check_javascript_support(&page, html_path)?;
        let javascript = javascript::plan(
            self.package_root,
            self.out,
            html_path,
            &page,
            external.as_ref().map(|linked| linked.path.as_path()),
        )?;
        let map = SourceMap::new(page.locations.clone())?.to_string();
        Ok(CompiledSource {
            source,
            page,
            map,
            rust_path,
            ui_module,
            external,
            javascript,
        })
    }

    fn check_javascript_support(&self, page: &Page, html: &Path) -> Result<()> {
        let unsupported = if self.config.library {
            "component JavaScript is unsupported in a component library; move the module into the application"
        } else if self.config.delivery.is_some() {
            "component JavaScript is unsupported in server/island delivery; use a browser application"
        } else {
            return Ok(());
        };
        if let Some(module) = page.javascript.first() {
            return Err(SourceError::at(html, module.line, module.column, unsupported).into());
        }
        Ok(())
    }
}

/// Every source is written; the application page or library templates remain.
struct Generated {
    out: PathBuf,
    package_root: PathBuf,
    module: PathBuf,
    sources: Vec<SourceArtifact>,
    javascript: Vec<JavaScriptArtifact>,
    classes: BTreeSet<String>,
    entry: Option<Entry>,
    /// The `<template>` elements of every source except the entry.
    templates: String,
}

impl Generated {
    fn write(out: PathBuf, package_root: PathBuf, sources: Vec<CompiledSource>) -> Result<Self> {
        let mut ui_modules = Vec::new();
        let mut registrations = Vec::new();
        let mut artifacts = Vec::new();
        let mut javascript = Vec::new();
        let mut classes = BTreeSet::new();
        let mut entry = None;
        let mut templates = String::new();
        for compiled in sources {
            artifacts.push(write_source(&compiled)?);
            ui_modules.extend(compiled.ui_module);
            registrations.extend(compiled.external.map(|linked| linked.registration_item));
            javascript.extend(
                compiled
                    .javascript
                    .into_iter()
                    .map(|module| module.artifact),
            );
            let page = compiled.page;
            classes.extend(page.classes);
            if compiled.source.kind == SourceKind::Entry {
                // A native entry has no script to load next to, so load before </body>.
                let loader_offset = page
                    .loader_offset
                    .unwrap_or_else(|| html::body_end(&page.html));
                entry = Some(Entry {
                    managed: page.app_offset.is_some(),
                    html: page.html,
                    loader_offset,
                });
            } else {
                templates.push_str(&page.html);
                templates.push('\n');
            }
        }
        let module = out.join(MODULE_FILE);
        fs::write(
            &module,
            quote! { pub mod ui { #(#ui_modules)* } #(#registrations)* }.to_string(),
        )?;
        Ok(Self {
            out,
            package_root,
            module,
            sources: artifacts,
            javascript,
            classes,
            entry,
            templates,
        })
    }

    fn write_application(self) -> Result<ArtifactManifest> {
        let mut entry = self
            .entry
            .expect("an application's entry is its first source");
        html::insert_before_body_end(
            &mut entry.html,
            &self.templates,
            Some(&mut entry.loader_offset),
        );
        let html_path = self.out.join(HTML_FILE);
        fs::write(&html_path, entry.html)?;
        let artifact = ArtifactManifest {
            version: ARTIFACT_VERSION,
            html: html_path,
            module: self.module,
            loader_offset: entry.loader_offset,
            managed_entry: entry.managed,
            sources: self.sources,
            javascript: self.javascript,
            classes: self.classes,
        };
        fs::write(
            self.out.join(MANIFEST_FILE),
            serde_json::to_vec_pretty(&artifact)?,
        )?;
        Ok(artifact)
    }

    fn write_library(self, library: NonZeroU32) -> Result<LibraryManifest> {
        let templates = self.out.join(LIBRARY_TEMPLATES_FILE);
        fs::write(&templates, self.templates)?;
        let artifact = LibraryManifest {
            version: ARTIFACT_VERSION,
            templates,
            root: self.package_root,
            library: library.get(),
            sources: self.sources,
            classes: self.classes,
        };
        fs::write(
            self.out.join(LIBRARY_MANIFEST_FILE),
            serde_json::to_vec_pretty(&artifact)?,
        )?;
        Ok(artifact)
    }
}

fn write_source(compiled: &CompiledSource) -> Result<SourceArtifact> {
    let rust_path = &compiled.rust_path;
    fs::create_dir_all(rust_path.parent().expect("generated parent"))?;
    let fingerprint = rust_path.with_extension("fingerprint.rs");
    let map = rust_path.with_extension("map");
    if let Some(linked) = &compiled.external {
        fs::write(&linked.registration_path, &linked.registration_code)?;
    }
    javascript::write(&compiled.javascript)?;
    fs::write(rust_path, &compiled.page.rust)?;
    fs::write(&fingerprint, &compiled.page.fingerprint)?;
    fs::write(&map, &compiled.map)?;
    let linked = compiled.external.as_ref();
    Ok(SourceArtifact {
        name: compiled.source.name.clone(),
        source: compiled.source.canonical.clone(),
        rust: rust_path.clone(),
        fingerprint,
        map,
        external: linked.map(|linked| linked.path.clone()),
        registration: linked.map(|linked| RegistrationArtifact {
            rust: linked.registration_path.clone(),
            line: linked.line,
            column: linked.column,
        }),
    })
}
