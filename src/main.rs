use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use hati::app::{self, RunOptions};

const USAGE: &str = "\
Usage:
  hati [options] [script.luau]
  hati check <script.luau>

Options:
  --no-reload    Disable automatic reload on .luau file changes
  -V, --version  Print version
  -h, --help     Print this help

If no script is given, hati loads $XDG_CONFIG_HOME/hati/init.luau
or ~/.config/hati/init.luau.
";

fn default_config_path() -> Option<String> {
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(
            PathBuf::from(xdg)
                .join("hati")
                .join("init.luau")
                .to_string_lossy()
                .into_owned(),
        );
    }
    if let Ok(home) = env::var("HOME")
        && !home.is_empty()
    {
        return Some(
            PathBuf::from(home)
                .join(".config")
                .join("hati")
                .join("init.luau")
                .to_string_lossy()
                .into_owned(),
        );
    }
    None
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(
        env_logger::Env::default().default_filter_or(
            "info,wgpu_hal=warn,wgpu_hal::vulkan::conv=error,wgpu_core=warn,naga=warn,usvg=error",
        ),
    )
    .init();

    let mut check_only = false;
    let mut hot_reload = true;
    let mut script_arg: Option<String> = None;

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
            "check" if script_arg.is_none() && !check_only => {
                check_only = true;
            }
            "run" if script_arg.is_none() && !check_only => {}
            s if s.starts_with('-') || script_arg.is_some() => {
                eprint!("{USAGE}");
                return ExitCode::FAILURE;
            }
            _ => {
                script_arg = Some(arg);
            }
        }
    }

    let Some(script_path) = script_arg.or_else(default_config_path) else {
        eprint!("No script specified and HOME/XDG_CONFIG_HOME is unset.\n{USAGE}");
        return ExitCode::FAILURE;
    };

    if check_only {
        match app::check_script(&script_path) {
            Ok(()) => {
                println!("OK");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("check failed: {err}");
                ExitCode::FAILURE
            }
        }
    } else {
        match app::run(RunOptions {
            script_path,
            hot_reload,
        }) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("hati error: {err}");
                ExitCode::FAILURE
            }
        }
    }
}
