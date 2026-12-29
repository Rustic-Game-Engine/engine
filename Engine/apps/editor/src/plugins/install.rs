//! Fetch anonymous HTTPS repositories without checking out or executing repository content.
use super::{EditorApp, Manifest, Plugin, Severity, VirtualDirectory, egui};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    thread::JoinHandle,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Installer {
    url: String,
    fetch: Option<JoinHandle<Result<Package, String>>>,
    status: String,
}

struct Package {
    manifest: String,
    source: String,
    origin: String,
}

fn validate_url(url: &str) -> Result<(), String> {
    let (host, path) = url
        .strip_prefix("https://")
        .and_then(|s| s.split_once('/'))
        .ok_or("Enter a public HTTPS Git repository URL")?;
    if !host.contains('.')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
        || path.is_empty()
        || !path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/~".contains(&b))
        || path.split('/').any(|p| matches!(p, "." | ".."))
    {
        return Err("Use an HTTPS clone URL without credentials, ports or query parameters".into());
    }
    Ok(())
}

fn git(dir: &Path) -> Command {
    let mut git = Command::new("git");
    git.current_dir(dir)
        .env_clear()
        .stdin(Stdio::null())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "https")
        .env("HOME", dir)
        .env("GIT_CEILING_DIRECTORIES", dir);
    for key in [
        "PATH",
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "HTTPS_PROXY",
        "https_proxy",
        "SSL_CERT_FILE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            git.env(key, value);
        }
    }
    git.args([
        "-c",
        "credential.helper=",
        "-c",
        "http.followRedirects=false",
    ]);
    git
}

fn fetch(url: &str) -> Result<Package, String> {
    validate_url(url)?;
    let work = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mut child = git(work.path())
        .args([
            "clone",
            "--quiet",
            "--bare",
            "--depth=1",
            "--no-tags",
            "--template=",
            "--",
            url,
            "repo",
        ])
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Git is required: {e}"))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            if !status.success() {
                return Err(
                    "Could not clone. Check the public HTTPS clone URL and network connection."
                        .into(),
                );
            }
            break;
        }
        if start.elapsed() > Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Git clone timed out".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    package(&work.path().join("repo"), url)
}

fn package(repo: &Path, url: &str) -> Result<Package, String> {
    let output = |args: &[&str]| {
        let result = git(repo).args(args).output().map_err(|e| e.to_string())?;
        if !result.status.success() {
            return Err(format!(
                "Missing Git object: {}",
                args.last().unwrap_or(&"HEAD")
            ));
        }
        String::from_utf8(result.stdout).map_err(|_| "Expected UTF-8 plugin files".to_owned())
    };
    let blob = |name: &str, limit: usize| {
        let object = format!("HEAD:{name}");
        let size = output(&["cat-file", "-s", &object])?;
        if size.trim().parse::<usize>().unwrap_or(usize::MAX) > limit {
            return Err(format!("{name} too large"));
        }
        output(&["cat-file", "blob", &object])
    };
    let manifest = blob("plugin.json", 16 * 1024)?;
    let parsed: Manifest = serde_json::from_str(&manifest).map_err(|e| e.to_string())?;
    parsed.language()?;
    let source = blob(&parsed.entry, 256 * 1024)?;
    let origin = format!("{url}\n{}", output(&["rev-parse", "HEAD"])?);
    Ok(Package {
        manifest,
        source,
        origin,
    })
}

impl Package {
    fn install(&self, root: &Path) -> Result<Plugin, String> {
        let parsed: Manifest = serde_json::from_str(&self.manifest).map_err(|e| e.to_string())?;
        parsed.language()?;
        let staging = tempfile::tempdir_in(root).map_err(|e| e.to_string())?;
        for (name, content) in [
            ("plugin.json", &self.manifest),
            (&parsed.entry, &self.source),
            ("ORIGIN.txt", &self.origin),
        ] {
            fs::write(staging.path().join(name), content).map_err(|e| e.to_string())?;
        }
        let plugin = Plugin::load(staging.path())?;
        let destination = root.join(format!("git-{}", parsed.id));
        if destination.try_exists().map_err(|e| e.to_string())? {
            return Err("Plugin already installed".into());
        }
        fs::rename(staging.path(), destination).map_err(|e| e.to_string())?;
        Ok(plugin)
    }
}

impl EditorApp {
    pub(crate) fn poll_plugin_install(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.plugins.installer.fetch else {
            return;
        };
        if !job.is_finished() {
            ctx.request_repaint_after(Duration::from_millis(150));
            return;
        }
        let Some(job) = self.plugins.installer.fetch.take() else {
            return;
        };
        let result = job
            .join()
            .unwrap_or_else(|_| Err("Git worker stopped".into()))
            .and_then(|package| {
                if self.document.is_read_only() {
                    return Err("Project is read-only".into());
                }
                let project = self.document.project();
                project.validate().map_err(|e| e.to_string())?;
                let root = project
                    .directory(VirtualDirectory::Plugins)
                    .map_err(|e| e.to_string())?;
                let parsed: Manifest =
                    serde_json::from_str(&package.manifest).map_err(|e| e.to_string())?;
                if self
                    .plugins
                    .tools
                    .iter()
                    .any(|p| p.manifest.id == parsed.id)
                {
                    return Err("Plugin ID already installed".into());
                }
                package.install(&root)
            });
        let (level, message) = match result {
            Ok(plugin) => {
                let message = format!(
                    "Installed {}. Review its source before enabling.",
                    plugin.manifest.id
                );
                self.plugins.tools.push(plugin);
                (Severity::Info, message)
            }
            Err(error) => (Severity::Error, error),
        };
        self.plugins.installer.status.clone_from(&message);
        self.log(level, "plugins", message);
    }
}

impl Installer {
    pub(super) fn busy(&self) -> bool {
        self.fetch.is_some()
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui) {
        ui.label("Public Git repository");
        ui.add(
            egui::TextEdit::singleline(&mut self.url)
                .hint_text("https://github.com/owner/repo.git"),
        );
        if ui
            .add_enabled(
                !self.busy() && !self.url.trim().is_empty(),
                egui::Button::new("Install from Git"),
            )
            .clicked()
        {
            let url = self.url.trim().to_owned();
            self.status = "Cloning repository…".into();
            self.fetch = Some(std::thread::spawn(move || fetch(&url)));
            ui.ctx().request_repaint();
        }
        if !self.status.is_empty() {
            ui.label(&self.status);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_https_only() {
        assert!(validate_url("https://git.example.org/team/tools.git").is_ok());
        for url in [
            "git@host:repo",
            "http://example.org/team",
            "file:///tmp/plugin",
            "https://user:secret@host.io/repo",
            "https://host.io/repo?key=value",
            "https://host.io/../repo",
        ] {
            assert!(validate_url(url).is_err());
        }
    }

    #[test]
    fn install_reads_committed_files_without_running_or_overwriting() {
        let repo = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = repo.path();
        let run = |args: &[&str]| assert!(git(path).args(args).output().unwrap().status.success());
        run(&["init", "--template="]);
        fs::write(
            path.join("plugin.json"),
            r#"{"id":"demo","api":"1","version":"1.0.0","name":"Demo","write_scene":false}"#,
        )
        .unwrap();
        fs::write(path.join("main.lua"), "error('not enabled')").unwrap();
        run(&["add", "plugin.json", "main.lua"]);
        run(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.org",
            "commit",
            "-m",
            "plugin",
        ]);
        fs::write(path.join("main.lua"), "edited").unwrap();
        let package = package(path, "https://example.org/team/demo.git").unwrap();
        let plugin = package.install(root.path()).unwrap();
        assert_eq!(plugin.source, "error('not enabled')");
        assert!(plugin.running.is_none());
        assert!(root.path().join("git-demo/ORIGIN.txt").is_file());
        assert!(package.install(root.path()).is_err());
    }
}
