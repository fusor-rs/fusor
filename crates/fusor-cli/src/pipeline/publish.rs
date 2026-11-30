//! A failed build leaves the last successful site serving. The switch is two
//! renames, and a failure between them puts the previous output back.
use crate::{
    context::Context,
    error::{Error, Result},
    layout,
    workspace::Project,
};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Digits of the content hash in a release generation's name.
const GENERATION_HASH_LENGTH: usize = 16;

/// Held across the rename and by the dev server while it reads a file.
/// Compilation runs outside it, so the last site stays responsive.
pub(crate) static OUTPUT_ACCESS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Unique across builds, and URL- and filename-safe.
pub(crate) fn generation() -> Result<String> {
    Ok(format!(
        "g-{}-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(
                |error| Error::project(format!("cannot name a build generation: {error}"))
                    .remedy("set the system clock to a date after the Unix epoch")
            )?
            .as_nanos(),
        std::process::id()
    ))
}

/// Names a build's generation by its files, so a build that changed none of
/// them keeps its URLs, which a host can let browsers keep for good. Every
/// staged reference to the `provisional` name is rewritten.
pub(crate) fn name_by_content(staging: &Path, provisional: &str) -> Result {
    let generated = layout::generated(staging, provisional);
    let mut generated_files = files(&generated)?;
    generated_files.sort();
    let mut digest = Sha256::new();
    for file in generated_files {
        digest.update(
            file.strip_prefix(&generated)?
                .as_os_str()
                .as_encoded_bytes(),
        );
        // The provisional name is unique to this build, so it is left out.
        let contents = match String::from_utf8(fs::read(&file)?) {
            Ok(text) => text.replace(provisional, "").into_bytes(),
            Err(binary) => binary.into_bytes(),
        };
        digest.update((contents.len() as u64).to_le_bytes());
        digest.update(contents);
    }
    let digest = format!("{:x}", digest.finalize());
    let named = format!("g-{}", &digest[..GENERATION_HASH_LENGTH]);
    let target = layout::generated(staging, &named);
    // A retained previous generation of the same name holds the same files.
    if target.exists() {
        fs::remove_dir_all(&generated)?;
    } else {
        fs::rename(&generated, target)?;
    }
    for file in files(staging)? {
        // Only text refers to a generation by name.
        let Ok(text) = String::from_utf8(fs::read(&file)?) else {
            continue;
        };
        if text.contains(provisional) {
            fs::write(&file, text.replace(provisional, &named))?;
        }
    }
    Ok(())
}

pub(crate) fn files(directory: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(files(&path)?);
        } else {
            found.push(path);
        }
    }
    Ok(found)
}

/// A published symlink would escape the site root on some hosts.
pub(crate) fn copy_tree(from: &Path, to: &Path) -> Result {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target)?;
        } else {
            return Err(Error::project(format!(
                "{} is a symlink or special file; published sites contain only files and directories",
                entry.path().display()
            )));
        }
    }
    Ok(())
}

pub(crate) fn publish(cx: &Context, project: &Project, staging: &Path) -> Result {
    let _access = OUTPUT_ACCESS
        .lock()
        .map_err(|_| Error::internal("the output publication lock was poisoned"))?;
    project.validate_output(cx)?;
    swap(cx, &project.output(cx), staging)
}

/// The caller has already checked that `site` is ours to replace.
pub(crate) fn swap(cx: &Context, site: &Path, staging: &Path) -> Result {
    let previous = staging.with_extension("previous");
    if site.exists() {
        fs::rename(site, &previous)?;
    }
    if let Err(error) = fs::rename(staging, site) {
        if previous.exists() {
            fs::rename(&previous, site)?;
        }
        return Err(error.into());
    }
    if previous.exists() {
        if let Err(error) = fs::remove_dir_all(&previous) {
            // The new site is live; failing now would wrongly suggest the
            // previous output was kept.
            cx.reporter.warn(format!(
                "could not remove the previous output {}: {error}",
                previous.display()
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{context::Context, layout, workspace::Project};

    fn project(root: std::path::PathBuf) -> Project {
        Project {
            id: "test".into(),
            name: "test".into(),
            manifest: root.join("Cargo.toml"),
            workspace: root.clone(),
            target: root.join("target"),
            watch_roots: vec![root.clone()],
            config: toml::from_str("").unwrap(),
            root,
        }
    }

    #[test]
    fn corrupt_output_metadata_fails_retention_and_source_watching() {
        let cx = Context::default();
        let root = std::env::temp_dir().join(format!("fusor-corrupt-{}", generation().unwrap()));
        let _cleanup = crate::transaction::Staging(root.clone());
        let project = project(root);
        let site = project.output(&cx);
        fs::create_dir_all(&site).unwrap();
        fs::write(site.join(layout::OUTPUT_MANIFEST), "{broken").unwrap();
        fs::write(site.join("index.html"), "previous").unwrap();
        let publication = crate::pipeline::Publication::begin(
            &cx,
            &project,
            crate::pipeline::BuildMode::Development,
            None,
        )
        .unwrap();
        assert!(
            publication
                .retain_previous()
                .unwrap_err()
                .to_string()
                .contains(".fusor-output.json")
        );
        assert!(
            crate::dev::sources::snapshot(&cx, &project, &crate::dev::sources::Snapshot::new())
                .unwrap_err()
                .to_string()
                .contains(".fusor-output.json")
        );
        assert_eq!(
            fs::read_to_string(site.join("index.html")).unwrap(),
            "previous"
        );
    }

    #[test]
    fn a_generation_is_named_by_its_files_and_every_reference_follows_it() {
        let root = std::env::temp_dir().join(format!("fusor-named-{}", generation().unwrap()));
        let _cleanup = crate::transaction::Staging(root.clone());
        let publish = |staging: &str, provisional: &str, module: &str| {
            let staging = root.join(staging);
            let generated = layout::generated(&staging, provisional);
            fs::create_dir_all(&generated).unwrap();
            let import = format!("import '/__fusor/{provisional}/{module}';");
            fs::write(generated.join("app.js"), import).unwrap();
            let script = format!("<script src=\"/__fusor/{provisional}/app.js\">");
            fs::write(staging.join("index.html"), script).unwrap();
            name_by_content(&staging, provisional).unwrap();
            let named = fs::read_dir(staging.join(layout::GENERATED))
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect::<Vec<_>>();
            (staging, named)
        };
        let (first, named) = publish("first", "g-1-1", "a.js");
        let [name] = named.as_slice() else {
            panic!("one generation is published, not {named:?}");
        };
        assert_eq!(publish("second", "g-2-2", "a.js").1, named);
        assert_ne!(publish("third", "g-3-3", "b.js").1, named);
        assert_eq!(
            fs::read_to_string(first.join("index.html")).unwrap(),
            format!("<script src=\"/__fusor/{name}/app.js\">")
        );
        assert_eq!(
            fs::read_to_string(layout::generated(&first, name).join("app.js")).unwrap(),
            format!("import '/__fusor/{name}/a.js';")
        );
    }

    #[test]
    fn dropping_a_source_watcher_joins_it_and_releases_its_project() {
        let cx = Context::default();
        let root = std::env::temp_dir().join(format!("fusor-watcher-{}", generation().unwrap()));
        fs::create_dir(&root).unwrap();
        let _cleanup = crate::transaction::Staging(root.clone());
        let project = project(root);
        let current = std::sync::Arc::new(std::sync::RwLock::new(project.clone()));
        let released = std::sync::Arc::downgrade(&current);
        let watcher = crate::dev::watch::start(&cx, project, current).unwrap();
        assert!(released.upgrade().is_some());
        drop(watcher);
        assert!(released.upgrade().is_none());
    }

    #[test]
    fn a_failed_swap_restores_the_previous_output_and_allows_a_retry() {
        let cx = Context::default();
        let root = std::env::temp_dir().join(format!("fusor-publish-{}", generation().unwrap()));
        fs::create_dir(&root).unwrap();
        let _cleanup = crate::transaction::Staging(root.clone());
        let project = project(root);
        let site = project.output(&cx);
        fs::create_dir(&site).unwrap();
        fs::write(site.join(layout::OUTPUT_MANIFEST), "{}").unwrap();
        fs::write(site.join("index.html"), "previous").unwrap();

        // The old output moves aside successfully, then the missing stage fails.
        let staging = project.root.join("next");
        publish(&cx, &project, &staging).unwrap_err();
        assert_eq!(
            fs::read_to_string(site.join("index.html")).unwrap(),
            "previous"
        );
        assert!(site.join(layout::OUTPUT_MANIFEST).is_file());
        assert!(!staging.with_extension("previous").exists());

        fs::create_dir(&staging).unwrap();
        fs::write(staging.join(layout::OUTPUT_MANIFEST), "{}").unwrap();
        fs::write(staging.join("index.html"), "next").unwrap();
        publish(&cx, &project, &staging).unwrap();
        assert_eq!(fs::read_to_string(site.join("index.html")).unwrap(), "next");
        assert!(!staging.exists());
        assert!(!staging.with_extension("previous").exists());
    }
}
