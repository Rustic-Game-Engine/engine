//! Start the packaged Windows updater independently of the desktop process.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::Path;
use std::path::PathBuf;

/// A verified release waiting for the desktop applications to close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopUpdate {
    pub tag: String,
}

/// File-based coordination with the independently running Windows updater.
pub struct DesktopUpdateClient {
    directory: PathBuf,
    build_commit: String,
    // A close request already present at launch must never close this new window.
    request_at_launch: Option<uuid::Uuid>,
}

impl DesktopUpdateClient {
    /// Returns a client for a packaged Windows installation, if present.
    ///
    /// # Errors
    /// Returns errors discovering the executable or reading its build identity.
    pub fn discover() -> io::Result<Option<Self>> {
        #[cfg(windows)]
        {
            use sha2::{Digest as _, Sha256};
            let executable = std::env::current_exe()?;
            let Some(root) = executable.parent() else {
                return Ok(None);
            };
            if !root.join("tools/update-desktop.ps1").is_file()
                || !root.join("build-commit.txt").is_file()
            {
                return Ok(None);
            }
            let build_commit = fs::read_to_string(root.join("build-commit.txt"))?
                .trim()
                .to_owned();
            let Some(local) = std::env::var_os("LOCALAPPDATA") else {
                return Ok(None);
            };
            let key = format!(
                "{:X}",
                Sha256::digest(root.to_string_lossy().to_lowercase().as_bytes())
            );
            let directory = PathBuf::from(local)
                .join("Rustic Game Engine/updates")
                .join(key);
            let request_at_launch = read_install_request(&directory).map(|(_, id)| id);
            Ok(Some(Self {
                directory,
                build_commit,
                request_at_launch,
            }))
        }
        #[cfg(not(windows))]
        Ok(None)
    }

    /// Reads a verified pending update belonging to this installed build.
    ///
    /// # Errors
    /// Returns filesystem errors other than a missing status file.
    pub fn pending(&self) -> io::Result<Option<DesktopUpdate>> {
        let contents = match fs::read_to_string(self.directory.join("pending-update.txt")) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut lines = contents.lines();
        let commit = lines.next().unwrap_or_default();
        let tag = lines.next().unwrap_or_default();
        if commit != self.build_commit || !valid_tag(tag) {
            return Ok(None);
        }
        Ok(Some(DesktopUpdate {
            tag: tag.to_owned(),
        }))
    }

    /// Atomically claims the one-time prompt across windows and app restarts.
    ///
    /// # Errors
    /// Returns filesystem errors saving the prompt decision.
    pub fn claim_prompt(&self, update: &DesktopUpdate) -> io::Result<bool> {
        if !valid_tag(&update.tag) {
            return Err(io::Error::other("Invalid update tag"));
        }
        fs::create_dir_all(&self.directory)?;
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.directory.join(format!("prompted-{}.txt", update.tag)))
        {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Requests a graceful close in windows already open for this installation.
    ///
    /// # Errors
    /// Returns filesystem errors publishing the installation request.
    pub fn request_install(&self, update: &DesktopUpdate) -> io::Result<()> {
        if !valid_tag(&update.tag) {
            return Err(io::Error::other("Invalid update tag"));
        }
        // Joining an existing request must preserve its identity. Otherwise a
        // late participant could close a window the user has just reopened.
        if self.install_requested(update) {
            return Ok(());
        }
        fs::write(
            self.directory.join("install-request.txt"),
            format!("{}\n{}\n", update.tag, uuid::Uuid::new_v4()),
        )
    }

    /// Records this window's project for restoration after a successful update.
    ///
    /// # Errors
    /// Returns filesystem errors or an invalid project path.
    pub fn prepare_restart(
        &self,
        update: &DesktopUpdate,
        project: Option<&Path>,
    ) -> io::Result<()> {
        if !valid_tag(&update.tag) {
            return Err(io::Error::other("Invalid update tag"));
        }
        let session = if let Some(project) = project {
            if !project.is_absolute() {
                return Err(io::Error::other("Project path must be absolute"));
            }
            format!("{}\neditor\n{}\n", update.tag, project.to_string_lossy())
        } else {
            format!("{}\nproject-manager\n", update.tag)
        };
        fs::write(
            self.directory
                .join(format!("resume-{}.txt", std::process::id())),
            session,
        )
    }

    /// Whether another window requested this update after this window launched.
    pub fn install_requested(&self, update: &DesktopUpdate) -> bool {
        read_install_request(&self.directory)
            .is_some_and(|(tag, id)| tag == update.tag && Some(id) != self.request_at_launch)
    }

    /// Cancels the shared graceful-close request without removing the update.
    ///
    /// # Errors
    /// Returns filesystem errors other than a missing request file.
    pub fn cancel_install(&self) -> io::Result<()> {
        for entry in fs::read_dir(&self.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("resume-") && name.ends_with(".txt") {
                fs::remove_file(entry.path())?;
            }
        }
        match fs::remove_file(self.directory.join("install-request.txt")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

fn read_install_request(directory: &Path) -> Option<(String, uuid::Uuid)> {
    let contents = fs::read_to_string(directory.join("install-request.txt")).ok()?;
    let mut lines = contents.lines();
    let tag = lines.next()?;
    if !valid_tag(tag) {
        return None;
    }
    // Legacy tag-only requests caused repeated closes and are deliberately ignored.
    let id = uuid::Uuid::parse_str(lines.next()?).ok()?;
    if lines.next().is_some() {
        return None;
    }
    Some((tag.to_owned(), id))
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.len() <= 80
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

/// Checks for releases in the background when running an installed Windows build.
/// The receiver signals when the initial lookup ends, before any download.
/// Source builds and other platforms return `None` without starting a worker.
///
/// # Errors
/// Returns an error if the packaged updater cannot be launched.
pub fn start_desktop_updater() -> io::Result<Option<std::sync::mpsc::Receiver<()>>> {
    #[cfg(windows)]
    {
        use std::io::Read as _;
        use std::os::windows::process::CommandExt as _;
        use std::process::{Command, Stdio};

        let executable = std::env::current_exe()?;
        let Some(directory) = executable.parent() else {
            return Ok(None);
        };
        let script = directory.join("tools/update-desktop.ps1");
        if !script.is_file() || !directory.join("build-commit.txt").is_file() {
            return Ok(None);
        }
        let windows = std::env::var_os("SystemRoot").ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::NotFound, "SystemRoot is unavailable")
        })?;
        let mut worker = Command::new(
            std::path::PathBuf::from(windows)
                .join("System32/WindowsPowerShell/v1.0/powershell.exe"),
        )
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(script)
        .arg("-InstallDirectory")
        .arg(directory)
        .args(["-StateDirectory"])
        .arg(
            DesktopUpdateClient::discover()?
                .ok_or_else(|| io::Error::other("Could not discover the installed updater"))?
                .directory,
        )
        .arg("-SignalStartup")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        // CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP: survive the desktop exit.
        .creation_flags(0x0800_0200)
        .spawn()?;
        let mut output = worker
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("Missing updater pipe"))?;
        let (done, ready) = std::sync::mpsc::channel();
        // EOF also releases the splash when another window owns the updater lock.
        std::thread::Builder::new().spawn(move || {
            let _ = output.read_exact(&mut [0]);
            let _ = done.send(());
        })?;
        Ok(Some(ready))
    }
    #[cfg(not(windows))]
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_is_claimed_once_and_install_requests_are_release_specific() {
        let temp = tempfile::tempdir().unwrap();
        let client = DesktopUpdateClient {
            directory: temp.path().to_owned(),
            build_commit: "a".repeat(40),
            request_at_launch: None,
        };
        let update = DesktopUpdate {
            tag: "v2.0-Pre-Alpha".into(),
        };
        fs::write(
            temp.path().join("pending-update.txt"),
            format!("{}\n{}\n", "a".repeat(40), update.tag),
        )
        .unwrap();
        assert_eq!(client.pending().unwrap(), Some(update.clone()));
        assert!(client.claim_prompt(&update).unwrap());
        assert!(!client.claim_prompt(&update).unwrap());
        let other_window = DesktopUpdateClient {
            directory: temp.path().to_owned(),
            build_commit: "a".repeat(40),
            request_at_launch: None,
        };
        assert!(!other_window.claim_prompt(&update).unwrap());
        client.prepare_restart(&update, Some(temp.path())).unwrap();
        let resume = temp
            .path()
            .join(format!("resume-{}.txt", std::process::id()));
        let contents = fs::read_to_string(&resume).unwrap();
        assert_eq!(contents.lines().nth(1), Some("editor"));
        assert_eq!(contents.lines().nth(2), Some(temp.path().to_str().unwrap()));
        client.request_install(&update).unwrap();
        assert!(other_window.install_requested(&update));
        let reopened = DesktopUpdateClient {
            directory: temp.path().to_owned(),
            build_commit: "a".repeat(40),
            request_at_launch: read_install_request(temp.path()).map(|(_, id)| id),
        };
        assert!(!reopened.install_requested(&update));
        other_window.request_install(&update).unwrap();
        assert!(!reopened.install_requested(&update));
        // An explicit Update click in the reopened window starts a fresh request.
        reopened.request_install(&update).unwrap();
        assert!(reopened.install_requested(&update));
        assert!(other_window.install_requested(&update));
        assert!(!other_window.install_requested(&DesktopUpdate {
            tag: "v2.1-Pre-Alpha".into()
        }));
        other_window.cancel_install().unwrap();
        assert!(!resume.exists());
        assert!(!client.install_requested(&update));
        let new_build = DesktopUpdateClient {
            directory: temp.path().to_owned(),
            build_commit: "b".repeat(40),
            request_at_launch: None,
        };
        assert_eq!(new_build.pending().unwrap(), None);
    }

    #[test]
    fn malformed_status_cannot_create_paths_or_trigger_updates() {
        let temp = tempfile::tempdir().unwrap();
        let client = DesktopUpdateClient {
            directory: temp.path().to_owned(),
            build_commit: "a".repeat(40),
            request_at_launch: None,
        };
        fs::write(
            temp.path().join("pending-update.txt"),
            format!("{}\n../bad\n", "a".repeat(40)),
        )
        .unwrap();
        assert_eq!(client.pending().unwrap(), None);
        let update = DesktopUpdate {
            tag: "v2.0-Pre-Alpha".into(),
        };
        fs::write(temp.path().join("install-request.txt"), &update.tag).unwrap();
        assert!(!client.install_requested(&update));
        fs::write(
            temp.path().join("install-request.txt"),
            format!("{}\ninvalid-id\n", update.tag),
        )
        .unwrap();
        assert!(!client.install_requested(&update));
        assert!(
            client
                .claim_prompt(&DesktopUpdate {
                    tag: "../bad".into()
                })
                .is_err()
        );
    }
}
