//! A packaged game supervises the native runtime using the same session as editor play.

use engine_play::{
    ControlRequest, PlayMode, PlaySnapshot, RuntimeLaunch, RuntimeState, SupervisedRuntime,
};
use std::path::Path;
use std::time::{Duration, Instant};

pub(super) fn run(executable: &Path) -> Result<(), String> {
    let directory = executable
        .parent()
        .ok_or("game executable has no parent directory")?;
    let data = directory.join("data");
    PlaySnapshot::open(&data).map_err(|e| format!("Could not load packaged game data: {e}"))?;
    let session = tempfile::Builder::new()
        .prefix("rustic-game-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let log_root =
        std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, std::path::PathBuf::from);
    let title = executable.file_stem().unwrap_or_default();
    let mut launch = RuntimeLaunch::new(
        executable,
        &data,
        log_root.join("RusticGames").join(title).join("logs"),
        PlayMode::Standalone,
        session.path(),
    );
    launch.extra_arguments.extend([
        "--native-presentation-only".into(),
        "--game-title".into(),
        title.to_owned(),
    ]);
    let mut runtime = SupervisedRuntime::spawn(&launch).map_err(|e| e.to_string())?;
    let mut shutdown_deadline = None;
    loop {
        if let Some(exit) = runtime.try_wait().map_err(|e| e.to_string())? {
            return if exit.status().success() {
                Ok(())
            } else {
                Err(format!(
                    "Game runtime exited with {}. See the logs in {}.",
                    exit.status(),
                    launch.logs_directory.display()
                ))
            };
        }
        if let Some(deadline) = shutdown_deadline {
            if Instant::now() >= deadline {
                return Err("Game runtime did not exit after stopping".into());
            }
        } else {
            let ack = runtime
                .control(ControlRequest::QueryState, Duration::from_secs(2))
                .map_err(|e| e.to_string())?;
            for event in runtime.drain_console_events() {
                eprintln!("{event:?}");
            }
            if ack.state == RuntimeState::Stopped {
                shutdown_deadline = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_packaged_data_fails_before_starting_a_child() {
        let temp = tempfile::tempdir().unwrap();
        assert!(
            run(&temp.path().join("My Game.exe"))
                .unwrap_err()
                .contains("packaged game data")
        );
    }
}
