//! Parallel traversal of a drawing folder, shared by `cad attrs` and `cad grep`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use anyhow::{Context, Result};
use bitefoundry_runtime::PathScope;
use serde::{Deserialize, Serialize};

use crate::load::load_drawing;
use crate::model::{Drawing, Unit};

/// A drawing that could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileError {
    pub file: String,
    pub error: String,
}

/// `root` itself when it is a file, else every `.dwg` / `.dxf` below it, sorted by path.
/// Linked directories are not entered, so a link cycle cannot trap the walk.
pub fn collect_cad_files(root: &Path) -> Result<Vec<PathBuf>> {
    collect(root, |_| true)
}

/// [`collect_cad_files`] confined to `scope`: links leading out of it are skipped.
pub fn collect_cad_files_in_scope(root: &Path, scope: &PathScope) -> Result<Vec<PathBuf>> {
    collect(&scope.resolve(root, true)?, |path| {
        scope.resolve(path, true).is_ok()
    })
}

fn collect(root: &Path, keep: impl Fn(&Path) -> bool) -> Result<Vec<PathBuf>> {
    let unreadable = |path: &Path| format!("cannot read {}", path.display());
    let meta = fs::metadata(root).with_context(|| unreadable(root))?;
    if !meta.is_dir() {
        return Ok(vec![root.to_path_buf()]);
    }
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).with_context(|| unreadable(&dir))? {
            let entry = entry.with_context(|| unreadable(&dir))?;
            let path = entry.path();
            let is_cad = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("dwg") || e.eq_ignore_ascii_case("dxf"));
            if entry.file_type()?.is_dir() {
                dirs.push(path);
            } else if is_cad && keep(&path) {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Load `files` on all cores and apply `f` to each drawing. Results and errors keep the order of
/// `files`, and an unreadable file does not stop the others.
pub fn map_cad_files<T, F>(
    files: &[PathBuf],
    input_unit: Option<Unit>,
    f: F,
) -> (Vec<T>, Vec<FileError>)
where
    F: Fn(&Path, &Drawing) -> T + Sync,
    T: Send,
{
    let named: Vec<(PathBuf, String)> = files
        .iter()
        .map(|path| (path.clone(), path.display().to_string()))
        .collect();
    map_named_cad_files(&named, input_unit, |_, drawing| {
        f(&drawing.source_path, drawing)
    })
}

/// [`map_cad_files`] over `(path, name)` pairs. `f` and the errors get the name, and an error
/// message says the name wherever it would say the path.
pub fn map_named_cad_files<T, F>(
    entries: &[(PathBuf, String)],
    input_unit: Option<Unit>,
    f: F,
) -> (Vec<T>, Vec<FileError>)
where
    F: Fn(&str, &Drawing) -> T + Sync,
    T: Send,
{
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(entries.len().max(1));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            let Some((path, name)) = entries.get(i) else {
                return done;
            };
            let result = load_drawing(path, input_unit).map(|drawing| f(name, &drawing));
            done.push((i, result));
        }
    };
    let mut results: Vec<(usize, Result<T>)> = thread::scope(|s| {
        let handles: Vec<_> = (0..workers).map(|_| s.spawn(work)).collect();
        let joined = handles.into_iter().map(|h| h.join());
        joined
            .flat_map(|done| done.unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
            .collect()
    });
    results.sort_by_key(|(i, _)| *i);

    let (mut values, mut errors) = (Vec::new(), Vec::new());
    for (i, result) in results {
        match result {
            Ok(value) => values.push(value),
            Err(e) => {
                let (path, name) = &entries[i];
                errors.push(FileError {
                    file: name.clone(),
                    error: format!("{e:#}").replace(&path.display().to_string(), name),
                });
            }
        }
    }
    (values, errors)
}

/// `path` relative to `base` when it lies below it, else `path` as given.
pub fn display_name(path: &Path, base: Option<&Path>) -> String {
    let relative = base.and_then(|base| path.strip_prefix(base).ok());
    relative.unwrap_or(path).display().to_string()
}
