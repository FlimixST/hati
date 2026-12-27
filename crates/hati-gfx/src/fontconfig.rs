//! Fontconfig family resolution with bounded system font directory fallback.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SCAN_ENTRIES_MAX: usize = 8192;
const SCAN_DEPTH_MAX: usize = 4;

/// Resolves a fontconfig family pattern to a local font file path.
pub fn resolve_font_family(family: &str) -> Option<PathBuf> {
    if family.is_empty() {
        return None;
    }
    if let Some(path) = fc_match_single(family) {
        return Some(path);
    }
    scan_system_font_dirs(family)
}

fn run_fc_match(args: &[&str]) -> Option<String> {
    let output = Command::new("fc-match").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn fc_match_single(pattern: &str) -> Option<PathBuf> {
    let raw = run_fc_match(&["--format=%{file}", "--", pattern])?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    path.is_file().then_some(path)
}

fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::with_capacity(4);
    if let Ok(home) = env::var("HOME")
        && !home.is_empty()
    {
        dirs.push(PathBuf::from(&home).join(".local/share/fonts"));
        dirs.push(PathBuf::from(&home).join(".fonts"));
    }
    dirs.push(PathBuf::from("/usr/local/share/fonts"));
    dirs.push(PathBuf::from("/usr/share/fonts"));
    dirs
}

fn normalize_font_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-' && *c != '_')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn scan_system_font_dirs(needle: &str) -> Option<PathBuf> {
    let needle_norm = normalize_font_name(needle);
    let mut visited = 0usize;
    for dir in system_font_dirs() {
        if let Some(found) = scan_dir_recursive(&dir, &needle_norm, 0, &mut visited) {
            return Some(found);
        }
    }
    None
}

fn scan_dir_recursive(
    dir: &Path,
    needle_norm: &str,
    depth: usize,
    visited: &mut usize,
) -> Option<PathBuf> {
    if depth > SCAN_DEPTH_MAX || *visited >= SCAN_ENTRIES_MAX {
        return None;
    }
    let mut entries: Vec<_> = fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if *visited >= SCAN_ENTRIES_MAX {
            return None;
        }
        *visited += 1;
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if let Some(found) = scan_dir_recursive(&path, needle_norm, depth + 1, visited) {
                return Some(found);
            }
            continue;
        }
        if !file_type.is_file() && !(file_type.is_symlink() && path.is_file()) {
            continue;
        }
        if matches_font_file(&path, needle_norm) {
            return Some(path);
        }
    }
    None
}

fn matches_font_file(path: &Path, needle_norm: &str) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    if !matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc") {
        return false;
    }
    if needle_norm.is_empty() {
        return true;
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| normalize_font_name(stem).contains(needle_norm))
}
