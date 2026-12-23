use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use mani::ui::{FontAtlas, FontId};

const FALLBACK_FONTS_MAX: usize = 32;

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
        if !seen.insert(path.clone()) {
            continue;
        }
        if let Ok(id) = fonts.load_font_file(&path) {
            if default_font.is_none() {
                *default_font = Some(id);
            }
            loaded += 1;
        }
    }

    if default_font.is_some() {
        return;
    }

    for candidate in ["DejaVuSans", "LiberationSans", "NotoSans", "Cantarell", "Inter"] {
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

fn fc_match_single(pattern: &str) -> Option<PathBuf> {
    let output = Command::new("fc-match")
        .args(["--format=%{file}", pattern])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8(output.stdout).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = PathBuf::from(trimmed);
    path.is_file().then_some(path)
}

fn fc_match_sort(pattern: &str) -> Vec<PathBuf> {
    let Ok(output) = Command::new("fc-match")
        .args(["--sort", "--format=%{file}\n", pattern])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let Ok(text) = String::from_utf8(output.stdout) else {
        return Vec::new();
    };
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .collect()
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

fn scan_system_font_dirs(needle: &str) -> Option<PathBuf> {
    let needle_lower = needle.to_ascii_lowercase();
    for dir in system_font_dirs() {
        if let Some(found) = scan_dir_recursive(&dir, &needle_lower, 0) {
            return Some(found);
        }
    }
    None
}

fn scan_dir_recursive(dir: &Path, needle_lower: &str, depth: usize) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = scan_dir_recursive(&path, needle_lower, depth + 1) {
                return Some(found);
            }
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !matches!(ext.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc") {
            continue;
        }
        if needle_lower.is_empty() {
            return Some(path);
        }
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && stem.to_ascii_lowercase().contains(needle_lower)
        {
            return Some(path);
        }
    }
    None
}
