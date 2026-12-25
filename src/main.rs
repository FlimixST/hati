use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use hati::app::{self, RunOptions};
use hati::runtime::builtins::TYPE_FILES;
use serde_json::{Map, Value};

const USAGE: &str = "\
Usage:
  hati [options] [script.luau]
  hati init [dir]
  hati check [script.luau]
  hati types [dir]

Options:
  --no-reload    Disable automatic reload on .luau file changes
  -V, --version  Print version
  -h, --help     Print this help

If no script is given, hati loads $XDG_CONFIG_HOME/hati/main.luau
or ~/.config/hati/main.luau.
If no dir is given to `hati init`, files are written to
$XDG_CONFIG_HOME/hati or ~/.config/hati.
If no dir is given to `hati types`, types are written to
$XDG_DATA_HOME/hati/types or ~/.local/share/hati/types.
";

const STARTER_MAIN_LUAU: &str = "\
--!strict

local m3e = require(\"@hati/m3e\")
local state = require(\"@hati/state\")
local time = require(\"@hati/time\")
local ui = require(\"@hati/ui\")

local theme = m3e.theme({
    seed = \"#6750a4\",
    mode = \"dark\",
})

local clock = state.signal(os.date(\"%H:%M\") :: string)

time.every(1000, function()
    clock:set(os.date(\"%H:%M\") :: string)
end)

ui.window({
    kind = \"layer\",
    layer = \"top\",
    anchor = { \"top\", \"left\", \"right\" },
    height = 40,
    exclusive_zone = 40,
    namespace = \"hati-bar\",
}, function()
    return m3e.with_theme(theme, function()
        return ui.row({
            width = \"100%\",
            height = \"100%\",
            padding_x = 16,
            align = \"center\",
            justify = \"space_between\",
            background = theme.colors.surface_container,
        }, {
            ui.text(\"hati\", {
                font_size = 14,
                color = theme.colors.primary,
            }),
            ui.text(clock:get(), {
                font_size = 14,
                color = theme.colors.on_surface,
            }),
        })
    end)
end)
";

fn default_config_dir() -> Option<PathBuf> {
    let config_dir = env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var("HOME")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;
    Some(config_dir.join("hati"))
}

fn default_config_path() -> Option<String> {
    Some(
        default_config_dir()?
            .join("main.luau")
            .to_string_lossy()
            .into_owned(),
    )
}

fn default_types_dir() -> Option<PathBuf> {
    let data_dir = env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var("HOME")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|home| PathBuf::from(home).join(".local").join("share"))
        })?;
    Some(data_dir.join("hati").join("types"))
}

fn export_types(dir: &Path) -> std::io::Result<()> {
    for (rel, content) in TYPE_FILES {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, content)?;
    }
    Ok(())
}

struct InitReport {
    luaurc_path: PathBuf,
    entry_path: PathBuf,
    created_entry: bool,
}

fn luaurc_alias_path(types_dir: &Path) -> String {
    if let Ok(home) = env::var("HOME")
        && !home.is_empty()
        && let Ok(rel) = types_dir.strip_prefix(&home)
    {
        return format!("~/{}", rel.to_string_lossy());
    }
    types_dir.to_string_lossy().into_owned()
}

fn write_luaurc(dir: &Path, types_dir: &Path) -> Result<PathBuf, String> {
    let luaurc_path = dir.join(".luaurc");
    let mut root = if luaurc_path.exists() {
        let raw = fs::read_to_string(&luaurc_path)
            .map_err(|err| format!("failed to read {}: {err}", luaurc_path.display()))?;
        match serde_json::from_str::<Value>(&raw)
            .map_err(|err| format!("invalid JSON in {}: {err}", luaurc_path.display()))?
        {
            Value::Object(map) => map,
            _ => {
                return Err(format!(
                    "{} must contain a JSON object",
                    luaurc_path.display()
                ));
            }
        }
    } else {
        Map::new()
    };

    root.entry("languageMode".to_owned())
        .or_insert_with(|| Value::String("strict".to_owned()));

    let aliases = root
        .entry("aliases".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let Value::Object(aliases_map) = aliases else {
        return Err(format!(
            "`aliases` in {} must be a JSON object",
            luaurc_path.display()
        ));
    };
    aliases_map.insert(
        "hati".to_owned(),
        Value::String(luaurc_alias_path(types_dir)),
    );

    let mut serialized = serde_json::to_string_pretty(&Value::Object(root))
        .map_err(|err| format!("failed to serialize {}: {err}", luaurc_path.display()))?;
    serialized.push('\n');
    fs::write(&luaurc_path, serialized)
        .map_err(|err| format!("failed to write {}: {err}", luaurc_path.display()))?;
    Ok(luaurc_path)
}

fn init_project(dir: &Path, types_dir: &Path) -> Result<InitReport, String> {
    export_types(types_dir)
        .map_err(|err| format!("types export failed for {}: {err}", types_dir.display()))?;
    fs::create_dir_all(dir).map_err(|err| format!("failed to create {}: {err}", dir.display()))?;

    let luaurc_path = write_luaurc(dir, types_dir)?;
    let entry_path = dir.join("main.luau");
    let created_entry = if entry_path.exists() {
        false
    } else {
        fs::write(&entry_path, STARTER_MAIN_LUAU)
            .map_err(|err| format!("failed to write {}: {err}", entry_path.display()))?;
        true
    };

    Ok(InitReport {
        luaurc_path,
        entry_path,
        created_entry,
    })
}

enum Command {
    Run,
    Init,
    Check,
    Types,
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,wgpu_hal=warn,wgpu_hal::vulkan::conv=error,wgpu_core=warn,naga=warn,usvg=error",
    ))
    .init();

    let mut command = Command::Run;
    let mut hot_reload = true;
    let mut path_arg: Option<String> = None;

    for arg in env::args().skip(1) {
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "-V" | "--version" => {
                println!("hati {}", hati::VERSION);
                return ExitCode::SUCCESS;
            }
            "--no-reload" => {
                hot_reload = false;
            }
            "init" if path_arg.is_none() && matches!(command, Command::Run) => {
                command = Command::Init;
            }
            "check" if path_arg.is_none() && matches!(command, Command::Run) => {
                command = Command::Check;
            }
            "types" if path_arg.is_none() && matches!(command, Command::Run) => {
                command = Command::Types;
            }
            s if s.starts_with('-') || path_arg.is_some() => {
                eprint!("{USAGE}");
                return ExitCode::FAILURE;
            }
            _ => {
                path_arg = Some(arg);
            }
        }
    }

    if !hot_reload && !matches!(command, Command::Run) {
        eprint!("{USAGE}");
        return ExitCode::FAILURE;
    }

    if matches!(command, Command::Init) {
        let Some(dir) = path_arg.map(PathBuf::from).or_else(default_config_dir) else {
            eprint!("No output dir specified and HOME/XDG_CONFIG_HOME is unset.\n{USAGE}");
            return ExitCode::FAILURE;
        };
        let Some(types_dir) = default_types_dir() else {
            eprint!("HOME and XDG_DATA_HOME are unset; cannot locate types directory.\n{USAGE}");
            return ExitCode::FAILURE;
        };
        return match init_project(&dir, &types_dir) {
            Ok(report) => {
                let status = if report.created_entry {
                    "created"
                } else {
                    "exists, kept"
                };
                println!("types:  {}", types_dir.display());
                println!("luaurc: {}", report.luaurc_path.display());
                println!("main:   {} ({status})", report.entry_path.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("init failed: {err}");
                ExitCode::FAILURE
            }
        };
    }

    if matches!(command, Command::Types) {
        let Some(dir) = path_arg.map(PathBuf::from).or_else(default_types_dir) else {
            eprint!("No output dir specified and HOME/XDG_DATA_HOME is unset.\n{USAGE}");
            return ExitCode::FAILURE;
        };
        return match export_types(&dir) {
            Ok(()) => {
                println!("{}", dir.display());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("types export failed: {err}");
                ExitCode::FAILURE
            }
        };
    }

    let Some(script_path) = path_arg.or_else(default_config_path) else {
        eprint!("No script specified and HOME/XDG_CONFIG_HOME is unset.\n{USAGE}");
        return ExitCode::FAILURE;
    };

    match command {
        Command::Check => match app::check_script(&script_path) {
            Ok(()) => {
                println!("OK");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("check failed: {err}");
                ExitCode::FAILURE
            }
        },
        Command::Run => match app::run(RunOptions {
            script_path,
            hot_reload,
        }) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("hati error: {err}");
                ExitCode::FAILURE
            }
        },
        Command::Init | Command::Types => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock before epoch")
            .as_nanos();
        env::temp_dir().join(format!("hati-{label}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn init_project_creates_files_and_preserves_existing_main() {
        let root = unique_temp_dir("init-test");
        let project_dir = root.join("config");
        let types_dir = root.join("types");

        let first = init_project(&project_dir, &types_dir).expect("first init");
        assert!(first.created_entry);
        assert!(types_dir.join("ui.luau").exists());
        assert!(types_dir.join("m3e.luau").exists());

        let expected_alias = luaurc_alias_path(&types_dir);
        let luaurc: Value =
            serde_json::from_str(&fs::read_to_string(&first.luaurc_path).expect("read luaurc"))
                .expect("parse luaurc");
        assert_eq!(luaurc["languageMode"], "strict");
        assert_eq!(luaurc["aliases"]["hati"], expected_alias.as_str());

        fs::write(&first.entry_path, "-- custom config\n").expect("overwrite main");
        fs::write(
            &first.luaurc_path,
            "{\n  \"languageMode\": \"nonstrict\",\n  \"aliases\": {\n    \"local\": \"./lib\"\n  }\n}\n",
        )
        .expect("customize luaurc");

        let second = init_project(&project_dir, &types_dir).expect("second init");
        assert!(!second.created_entry);
        assert_eq!(
            fs::read_to_string(&second.entry_path).expect("read main"),
            "-- custom config\n"
        );

        let merged: Value =
            serde_json::from_str(&fs::read_to_string(&second.luaurc_path).expect("read luaurc"))
                .expect("parse merged luaurc");
        assert_eq!(merged["languageMode"], "nonstrict");
        assert_eq!(merged["aliases"]["local"], "./lib");
        assert_eq!(merged["aliases"]["hati"], expected_alias.as_str());

        let _ = fs::remove_dir_all(&root);
    }
}
