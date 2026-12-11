//! The `ProbeRunner` Plinth hands an engine that has to ask its build a question.
//!
//! The contract lets a build's own program run only through this value (see
//! [`ProbeRunner`](super::ProbeRunner)): Plinth, not the engine, owns the four rules the trait
//! documents — the executable resolves inside the build folder, the arguments are one argv list (no
//! shell), the child ends within the request's timeout, and the environment is the child's own.
//! A question that cannot be answered is [`ProbeResult::Failed`] or [`ProbeResult::TimedOut`], which
//! every engine reads as "unknown", never as a "no".
//!
//! The runner keeps no state: the answers an engine caches (a build's `--help` and its device list,
//! remembered per build file by `crate::multigpu` / `crate::devices`) are what make a probe once per
//! build rather than once per start.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use super::{ProbeRequest, ProbeResult, ProbeRunner};

/// How often the wait loop looks at the child.
const POLL: Duration = Duration::from_millis(50);

/// Plinth's runner for build probes: starts the build's own program, reads both streams, and never
/// lets it outlive the request's timeout.
pub struct ProcessProbeRunner;

impl ProcessProbeRunner {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ProcessProbeRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl ProbeRunner for ProcessProbeRunner {
    fn run(&self, request: &ProbeRequest) -> ProbeResult {
        if let Err(message) = inside_build(&request.build_dir, &request.executable) {
            return ProbeResult::Failed { message };
        }
        plinth_runtime::dialogs::no_system_error_dialogs();
        let mut command = std::process::Command::new(&request.executable);
        command
            .args(&request.args)
            .envs(&request.env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .current_dir(request.cwd.clone().filter(|d| d.is_dir()).unwrap_or_else(|| request.build_dir.clone()));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                return ProbeResult::Failed {
                    message: format!("{} could not be started: {e}", request.executable.display()),
                }
            }
        };
        let out = child.stdout.take();
        let err = child.stderr.take();
        let out_thread = std::thread::spawn(move || read_stream(out));
        let err_thread = std::thread::spawn(move || read_stream(err));
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = out_thread.join().unwrap_or_default();
                    let stderr = err_thread.join().unwrap_or_default();
                    return ProbeResult::Output {
                        stdout,
                        stderr,
                        exit_code: status.code(),
                    };
                }
                Ok(None) if started.elapsed() < request.timeout => std::thread::sleep(POLL),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let stderr = err_thread.join().unwrap_or_default();
                    return ProbeResult::TimedOut { stderr };
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return ProbeResult::Failed {
                        message: format!("{} could not be waited for: {e}", request.executable.display()),
                    };
                }
            }
        }
    }
}

/// The request's own rule, checked before anything is started: the program must be an absolute path
/// inside the verified build folder. The comparison is on canonical paths, so a link that leads out
/// of the folder is refused too.
fn inside_build(build_dir: &Path, executable: &Path) -> Result<(), String> {
    if !executable.is_absolute() {
        return Err(format!(
            "the probe's program {} is not an absolute path",
            executable.display()
        ));
    }
    let dir = build_dir.canonicalize().map_err(|e| {
        format!(
            "the build folder {} could not be read: {e}",
            build_dir.display()
        )
    })?;
    let exe = executable.canonicalize().map_err(|e| {
        format!(
            "the probe's program {} could not be read: {e}",
            executable.display()
        )
    })?;
    if !exe.starts_with(&dir) {
        return Err(format!(
            "the probe's program {} is not inside the build folder {}",
            executable.display(),
            build_dir.display()
        ));
    }
    Ok(())
}

fn read_stream<R: Read>(stream: Option<R>) -> String {
    let mut text = String::new();
    if let Some(mut stream) = stream {
        let _ = stream.read_to_string(&mut text);
    }
    text
}
