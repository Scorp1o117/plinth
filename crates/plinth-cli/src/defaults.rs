//! What a command uses when the caller says nothing: the library folder and the gateway address of the Plinth desktop app.
//!
//! The command line and the app are one installation (they share `%APPDATA%\Plinth\settings.json`, or `PLINTH_DATA_DIR`), so an agent
//! can run `plinth models list` or `plinth serve` with no flags and get the app's library and the app's gateway port. A flag or
//! the environment always wins. Nothing here creates a folder: when the app has not picked a library, the command fails with the
//! usual "no library folder" usage error that now also names the settings file.

use std::net::SocketAddr;
use std::path::PathBuf;

use serde_json::json;

use crate::out;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// Where a library path came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// `--library`
    Flag,
    /// `PLINTH_LIBRARY`
    Env,
    /// `active_library` in the shared `settings.json` (the library the desktop app uses)
    Settings,
}

impl Source {
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Flag => "flag",
            Source::Env => "env",
            Source::Settings => "settings",
        }
    }
}

/// `--library` and `PLINTH_LIBRARY` arrive merged in `given`; the command line tells which one it was.
fn given_source(args: &[String]) -> Source {
    if args.iter().any(|a| a == "--library" || a.starts_with("--library=")) {
        Source::Flag
    } else {
        Source::Env
    }
}

/// The library for a command: `--library`, else `PLINTH_LIBRARY`, else the desktop app's library from the shared settings.
/// The result is remembered, so `--json` output says which folder was used and where it came from (`library_used`).
pub fn library(given: &Option<PathBuf>) -> Res<PathBuf> {
    resolve(given, plinth_runtime::settings::configured_library(), &std::env::args().collect::<Vec<_>>())
}

fn resolve(given: &Option<PathBuf>, from_settings: Option<PathBuf>, args: &[String]) -> Res<PathBuf> {
    let (mut path, source) = match (given, from_settings) {
        (Some(p), _) => (p.clone(), given_source(args)),
        (None, Some(p)) => (p, Source::Settings),
        (None, None) => {
            let file = plinth_runtime::settings::data_dir().map(|d| d.join("settings.json").display().to_string()).unwrap_or_else(|_| "settings.json".into());
            return Err(out::usage(format!(
                "no library folder: pass --library <dir>, set PLINTH_LIBRARY, or choose a library in the Plinth app (it is saved as active_library in {file})"
            )));
        }
    };
    // A relative `--library` (or environment/settings library) names a folder from where the command was
    // started; resolve it now so every later step and child process uses the same folder.
    if path.is_relative() {
        path = std::path::absolute(&path).unwrap_or_else(|_| std::env::current_dir().map(|cwd| cwd.join(&path)).unwrap_or(path));
    }
    out::set_library_used(&path, source);
    if source == Source::Settings && !out::json() {
        eprintln!("Using the library of the Plinth app: {}", path.display());
    }
    Ok(path)
}

/// The address `run`, `serve` and `gateway` listen on: `--listen`, else the app's saved gateway port on loopback.
pub fn listen(given: Option<SocketAddr>) -> SocketAddr {
    given.unwrap_or_else(plinth_runtime::settings::default_gateway_listen)
}

/// Whether an API request that says nothing about reasoning gets no thinking, from the app's settings (`api`), the same
/// switch the desktop app's Settings page shows. Off unless the person turned it on.
pub fn api_thinking_off() -> bool {
    plinth_runtime::settings::configured_api_thinking_off()
}

/// The gateway port `plinth net` checks: `--port`, else the app's saved one.
pub fn port(given: Option<u16>) -> u16 {
    given.unwrap_or_else(plinth_runtime::settings::configured_gateway_port)
}

/// The `library_used` object a result carries.
pub fn library_used_json(path: &std::path::Path, source: Source) -> serde_json::Value {
    json!({ "path": path.display().to_string(), "source": source.as_str() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn flag_and_env_win_over_the_apps_library() {
        let app = Some(PathBuf::from("C:/app-lib"));
        let r = resolve(&Some(PathBuf::from("C:/mine")), app.clone(), &argv(&["plinth", "models", "list", "--library", "C:/mine"])).unwrap();
        assert_eq!(r, PathBuf::from("C:/mine"));
        let r = resolve(&Some(PathBuf::from("C:/env")), app, &argv(&["plinth", "models", "list"])).unwrap();
        assert_eq!(r, PathBuf::from("C:/env"));
    }

    #[test]
    fn the_apps_library_is_used_when_nothing_is_given_and_a_missing_one_is_a_usage_error() {
        let r = resolve(&None, Some(PathBuf::from("C:/app-lib")), &argv(&["plinth"])).unwrap();
        assert_eq!(r, PathBuf::from("C:/app-lib"));
        let e = resolve(&None, None, &argv(&["plinth"])).unwrap_err().to_string();
        assert!(e.contains("no library folder") && e.contains("PLINTH_LIBRARY") && e.contains("active_library"), "{e}");
        assert_eq!(given_source(&argv(&["plinth", "x", "--library=C:/a"])), Source::Flag);
    }

    #[test]
    fn a_relative_library_is_resolved_from_the_calling_directory() {
        let cwd = std::env::current_dir().unwrap();
        let r = resolve(&Some(PathBuf::from("lib")), None, &argv(&["plinth", "engine", "update", "basalt", "--library", "lib"])).unwrap();
        assert!(r.is_absolute(), "relative --library resolves to an absolute path: {}", r.display());
        assert_eq!(r, cwd.join("lib"));
        let r = resolve(&Some(PathBuf::from(".")), None, &argv(&["plinth", "engine", "list", "--library", "."])).unwrap();
        assert_eq!(r, cwd);
    }
}
