//! Artifact paths come from Cargo's JSON messages, not guessed profile
//! directories, so a changed profile cannot silently publish a stale site.
use super::{declarations, diagnostics::Diagnostics};
use crate::{
    context::Context,
    error::{Error, Result},
    layout,
    process::cargo,
    workspace::Project,
};
use fusor_build::app::{ArtifactManifest, LibraryManifest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Stdio},
};

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Check,
    Build { release: bool },
}

pub(crate) struct Compilation {
    pub manifest: ArtifactManifest,
    /// Component libraries in the application's dependency graph.
    pub libraries: Vec<Library>,
    pub wasm: Option<PathBuf>,
    /// The native renderer of an islands application.
    pub executable: Option<PathBuf>,
}

pub(crate) fn compile(cx: &Context, project: &Project, mode: Mode) -> Result<Compilation> {
    compile_target(cx, project, mode, None)
}

pub(crate) fn compile_worker(
    cx: &Context,
    project: &Project,
    mode: Mode,
    threaded: bool,
) -> Result<Compilation> {
    compile_target(cx, project, mode, Some(threaded))
}

fn compile_target(
    cx: &Context,
    project: &Project,
    mode: Mode,
    worker: Option<bool>,
) -> Result<Compilation> {
    let mut command = compilation_command(cx, project, mode, worker)?;
    let mut child = command.stdout(Stdio::piped()).spawn().map_err(|error| {
        Error::tooling(format!("could not run cargo: {error}"))
            .remedy("install Rust from https://rustup.rs")
    })?;
    let stdout = child.stdout.take().expect("Cargo stdout was piped");
    let mut diagnostics = Diagnostics::default();
    // Always reap Cargo, even after a malformed message; a compiler left
    // running would block the next build on the lock file.
    let streamed = read_messages(stdout, project, &mut diagnostics);
    let status = reap(&mut child, streamed.is_err())?;
    let streamed = streamed?;
    if !status.success() {
        return Err(Error::compile(
            "Rust compilation failed; see the compiler diagnostics above",
        ));
    }
    let manifest = streamed.artifact.ok_or_else(|| {
        Error::project("the application emitted no Fusor artifact")
            .remedy("call fusor_build::compile_app() from the package's build.rs")
    })?;
    declarations::write(&project.root, &manifest.javascript)?;
    Ok(Compilation {
        manifest,
        libraries: libraries(streamed.libraries)?,
        wasm: streamed.wasm,
        executable: streamed.executable,
    })
}

/// A component library's artifact and the path the application's page reads
/// it from again on a development refresh.
pub(crate) struct Library {
    pub path: PathBuf,
    pub manifest: LibraryManifest,
}

impl Library {
    pub fn read(path: PathBuf) -> Result<Self> {
        let manifest = LibraryManifest::read(&path)?;
        Ok(Self { path, manifest })
    }
}

/// In package order. Libraries in one page must number their components apart.
fn libraries(by_package: BTreeMap<String, Library>) -> Result<Vec<Library>> {
    let mut namespaces = BTreeMap::new();
    for (package, library) in &by_package {
        if let Some(other) = namespaces.insert(library.manifest.library, package) {
            return Err(Error::project(format!(
                "component libraries {other} and {package} share a component namespace"
            ))
            .remedy("rename one of the two packages or change its version"));
        }
    }
    Ok(by_package.into_values().collect())
}

#[derive(Default)]
struct Streamed {
    artifact: Option<ArtifactManifest>,
    libraries: BTreeMap<String, Library>,
    wasm: Option<PathBuf>,
    executable: Option<PathBuf>,
}

fn compilation_command(
    cx: &Context,
    project: &Project,
    mode: Mode,
    worker: Option<bool>,
) -> Result<std::process::Command> {
    let mut command = if worker == Some(true) {
        let mut command = crate::process::rustup("rustup");
        command.args(["run", layout::WORKER_TOOLCHAIN, "cargo"]);
        command
    } else {
        cargo()
    };
    if let Some(threaded) = worker {
        command.env("FUSOR_WORKER_BUILD", "1");
        if threaded {
            worker_rustflags(&mut command, &project.workspace)?;
        }
    } else {
        command.env_remove("FUSOR_WORKER_BUILD");
    }
    let release_wasm_cdylib = matches!(mode, Mode::Build { release: true })
        && project.config.delivery.is_none()
        && worker.is_none();
    command.current_dir(&project.workspace).arg(match mode {
        Mode::Check => "check",
        Mode::Build { .. } if release_wasm_cdylib => "rustc",
        Mode::Build { .. } => "build",
    });
    if let Some(delivery) = &project.config.delivery {
        command.args(["--bin", delivery.binary.as_deref().unwrap_or(&project.name)]);
    } else {
        command.args(["--lib", "--target", layout::TARGET]);
        if release_wasm_cdylib {
            // Building `rlib` alongside `cdylib` makes Cargo disable cross-crate
            // LTO; emit only `cdylib` for release browser builds.
            command.args(["--crate-type", "cdylib"]);
        }
    }
    if let Some(threaded) = worker {
        command
            .arg("--target-dir")
            .arg(project.target.join(if threaded {
                layout::THREADED_TARGET
            } else {
                layout::WORKER_TARGET
            }));
        if threaded {
            command.args(["-Z", "build-std=std,panic_abort"]);
        }
    }
    command.arg("--message-format=json");
    if matches!(mode, Mode::Build { release: true }) {
        command.arg("--release");
        if release_wasm_cdylib {
            remap_release_paths(&mut command, &project.workspace, &project.target)?;
        }
    }
    project.flags(cx, &mut command);

    Ok(command)
}

/// Strip local machine paths from panic locations in release Wasm binaries.
fn remap_release_paths(
    command: &mut std::process::Command,
    workspace: &Path,
    target: &Path,
) -> Result {
    let remaps = collect_path_remaps(workspace, target);
    if remaps.is_empty() {
        return Ok(());
    }
    if let Ok(mut flags) = std::env::var("CARGO_ENCODED_RUSTFLAGS") {
        for remap in remaps {
            if !flags.is_empty() {
                flags.push('\x1f');
            }
            flags.push_str(&remap);
        }
        command.env("CARGO_ENCODED_RUSTFLAGS", flags);
        return Ok(());
    }
    if std::env::var_os("RUSTFLAGS").is_some()
        || std::env::var_os("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS").is_some()
    {
        return Ok(());
    }
    let key = format!("target.{:?}.rustflags", layout::TARGET);
    command
        .arg("--config")
        .arg(format!("{key}={}", serde_json::to_string(&remaps)?));
    Ok(())
}

fn collect_path_remaps(workspace: &Path, target: &Path) -> Vec<String> {
    let mut remaps = Vec::new();
    let mut push = |from: PathBuf, to: &str| {
        if let Some(from) = from.to_str() {
            remaps.push(format!("--remap-path-prefix={from}={to}"));
        }
    };
    push(workspace.to_path_buf(), ".");
    push(target.to_path_buf(), "t");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if let Some(cargo_home) = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".cargo")))
    {
        let registry_src = cargo_home.join("registry/src");
        push(registry_src.clone(), "c");
        if let Ok(entries) = std::fs::read_dir(&registry_src) {
            for entry in entries.flatten().filter(|e| e.path().is_dir()) {
                push(entry.path(), "c");
            }
        }
    }
    if let Some(rustup_home) = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".rustup")))
    {
        let toolchains = rustup_home.join("toolchains");
        push(toolchains.clone(), "r");
        if let Ok(entries) = std::fs::read_dir(&toolchains) {
            for entry in entries.flatten() {
                let library = entry.path().join("lib/rustlib/src/rust/library");
                if library.is_dir() {
                    push(library, "s");
                }
            }
        }
    }
    remaps
}

#[derive(Default, Deserialize)]
struct CargoFlags {
    #[serde(default)]
    build: FlagConfig,
    #[serde(default)]
    target: BTreeMap<String, FlagConfig>,
}

#[derive(Default, Deserialize)]
struct FlagConfig {
    rustflags: Option<Flags>,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Flags {
    String(String),
    Array(Vec<String>),
}

fn worker_rustflags(command: &mut std::process::Command, workspace: &Path) -> Result {
    for (key, separator) in [("CARGO_ENCODED_RUSTFLAGS", "\x1f"), ("RUSTFLAGS", " ")] {
        if let Ok(mut flags) = std::env::var(key) {
            if !flags.is_empty() {
                flags.push_str(separator);
            }
            flags.push_str(&layout::WORKER_RUSTFLAGS.replace('\x1f', separator));
            command.env(key, flags);
            return Ok(());
        }
    }
    let output = crate::process::rustup("rustup")
        .args([
            "run",
            layout::WORKER_TOOLCHAIN,
            "cargo",
            "-Z",
            "unstable-options",
            "config",
            "get",
            "--format",
            "json",
        ])
        .current_dir(workspace)
        .output()?;
    if !output.status.success() {
        return Err(Error::tooling(format!(
            "could not read worker Cargo configuration: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let mut config: CargoFlags = serde_json::from_slice(&output.stdout)?;
    if std::env::var_os("CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS").is_some() {
        config
            .target
            .entry(layout::TARGET.into())
            .or_default()
            .rustflags
            .get_or_insert_with(|| Flags::Array(Vec::new()));
    }
    // Extend each existing source; Cargo still chooses matching target rules or
    // the build fallback. Adding a new target rule would hide build.rustflags.
    append_flags(command, "build.rustflags", config.build.rustflags)?;
    for (target, flags) in config.target {
        if flags.rustflags.is_some() {
            append_flags(
                command,
                &format!("target.{target:?}.rustflags"),
                flags.rustflags,
            )?;
        }
    }
    Ok(())
}

fn append_flags(command: &mut std::process::Command, key: &str, flags: Option<Flags>) -> Result {
    let flags = match flags {
        Some(Flags::String(flags)) => Flags::String(format!(
            "{flags} {}",
            layout::WORKER_RUSTFLAGS.replace('\x1f', " ")
        )),
        // Cargo concatenates arrays, so only append the additional flags.
        _ => Flags::Array(
            layout::WORKER_RUSTFLAGS
                .split('\x1f')
                .map(str::to_owned)
                .collect(),
        ),
    };
    command
        .arg("--config")
        .arg(format!("{key}={}", serde_json::to_string(&flags)?));
    Ok(())
}

fn read_messages(
    stdout: ChildStdout,
    project: &Project,
    diagnostics: &mut Diagnostics,
) -> Result<Streamed> {
    let mut streamed = Streamed::default();
    for line in BufReader::new(stdout).lines() {
        let line = line?;
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            // A build script may print to stdout. Forward it verbatim.
            eprintln!("{line}");
            continue;
        };
        let package = message["package_id"].as_str();
        let selected = package == Some(&project.id);
        match message["reason"].as_str() {
            Some("build-script-executed") => {
                if let Some(path) = build_variable(&message, "FUSOR_ARTIFACT_MANIFEST") {
                    let manifest = ArtifactManifest::read(Path::new(path))?;
                    // A diagnostic in a dependency still points at its HTML.
                    diagnostics.register(&manifest.sources, &project.workspace)?;
                    if selected {
                        streamed.artifact = Some(manifest);
                    }
                }
                if let Some(path) = build_variable(&message, "FUSOR_LIBRARY_MANIFEST") {
                    let library = Library::read(path.into())?;
                    diagnostics.register(&library.manifest.sources, &project.workspace)?;
                    let package = package.ok_or_else(|| {
                        Error::internal("Cargo reported a build script without a package")
                    })?;
                    streamed.libraries.insert(package.to_owned(), library);
                }
            }
            Some("compiler-artifact") if selected => {
                if let Some(path) = message["executable"].as_str() {
                    streamed.executable = Some(path.into());
                }
                for file in message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                {
                    if Path::new(file)
                        .extension()
                        .is_some_and(|name| name == "wasm")
                    {
                        streamed.wasm = Some(file.into());
                    }
                }
            }
            Some("compiler-message") => diagnostics.print(&message["message"], &project.workspace),
            _ => {}
        }
    }
    Ok(streamed)
}

/// A `cargo::rustc-env` variable the build script set.
fn build_variable<'a>(message: &'a Value, name: &str) -> Option<&'a str> {
    message["env"].as_array()?.iter().find_map(|pair| {
        (pair[0].as_str() == Some(name))
            .then(|| pair[1].as_str())
            .flatten()
    })
}

fn reap(child: &mut Child, failed: bool) -> Result<std::process::ExitStatus> {
    if failed {
        let _ = child.kill();
    }
    Ok(child.wait()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library(namespace: u32) -> Library {
        Library {
            path: PathBuf::new(),
            manifest: LibraryManifest {
                version: fusor_build::app::ARTIFACT_VERSION,
                templates: PathBuf::new(),
                root: PathBuf::new(),
                library: namespace,
                sources: Vec::new(),
                classes: Default::default(),
            },
        }
    }

    #[test]
    fn libraries_sharing_a_component_namespace_are_rejected_by_package() {
        let distinct = BTreeMap::from([("b".to_owned(), library(1)), ("a".to_owned(), library(2))]);
        let namespaces: Vec<_> = libraries(distinct)
            .unwrap()
            .iter()
            .map(|library| library.manifest.library)
            .collect();
        assert_eq!(namespaces, [2, 1]);
        let shared = BTreeMap::from([("a".to_owned(), library(1)), ("b".to_owned(), library(1))]);
        let error = libraries(shared).err().unwrap().to_string();
        assert!(error.contains("libraries a and b share"), "{error}");
    }
}
