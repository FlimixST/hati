use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mani::ui::{FontAtlas, FontId};

const FALLBACK_FONTS_MAX: usize = 32;
const SCAN_ENTRIES_MAX: usize = 8192;

/// Resolves a fontconfig family pattern to a font file path.
pub fn resolve_font_family(family: &str) -> Option<PathBuf> {
    if family.is_empty() {
        return None;
    }
    if let Some(path) = fc_match_single(family) {
        return Some(path);
    }
    scan_system_font_dirs(family)
}

/// Loads the system fontconfig fallback chain for `sans-serif` into `fonts`.
/// Sets `default_font` to the first loaded face when it is currently `None`.
pub fn load_fallback_chain(fonts: &mut FontAtlas, default_font: &mut Option<FontId>) {
    let mut seen = HashSet::new();
    let mut loaded = 0usize;

    for path in fc_match_sort("sans-serif") {
        if loaded >= FALLBACK_FONTS_MAX {
            break;
        }
        if seen.contains(&path) {
            continue;
        }
        if let Ok(id) = fonts.load_font_file(&path) {
            if default_font.is_none() {
                *default_font = Some(id);
            }
            loaded += 1;
        }
        seen.insert(path);
    }

    if default_font.is_some() {
        return;
    }

    for candidate in [
        "DejaVuSans",
        "LiberationSans",
        "NotoSans",
        "Cantarell",
        "Inter",
    ] {
        if let Some(path) = scan_system_font_dirs(candidate)
            && let Ok(id) = fonts.load_font_file(&path)
        {
            *default_font = Some(id);
            return;
        }
    }

    if let Some(path) = scan_system_font_dirs("")
        && let Ok(id) = fonts.load_font_file(&path)
    {
        *default_font = Some(id);
    }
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

fn fc_match_sort(pattern: &str) -> Vec<PathBuf> {
    let Some(text) = run_fc_match(&["--sort", "--format=%{file}\n", "--", pattern]) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(FALLBACK_FONTS_MAX);
    let mut seen = HashSet::new();
    for line in text.lines() {
        if out.len() >= FALLBACK_FONTS_MAX {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let path = PathBuf::from(trimmed);
        if !seen.insert(path.clone()) {
            continue;
        }
        if path.is_file() {
            out.push(path);
        }
    }
    out
}

fn system_font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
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
    if depth > 4 || *visited >= SCAN_ENTRIES_MAX {
        return None;
    }
    let mut entries: Vec<_> = fs::read_dir(dir).ok()?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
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
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc") {
            continue;
        }
        if needle_norm.is_empty() {
            return Some(path);
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && normalize_font_name(stem).contains(needle_norm)
        {
            return Some(path);
        }
    }
    None
}
