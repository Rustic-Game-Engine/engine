//! Optional npm projects live outside the portal ZIP and own a copy of the game.
use super::copy_tree;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{fs, path::Path};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(super) enum Language {
    #[default]
    JavaScript,
    TypeScript,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(super) enum Framework {
    #[default]
    Static,
    Next,
    Node,
    Vite,
    React,
    Vue,
}

impl Framework {
    pub(super) const ALL: [Self; 6] = [
        Self::Static,
        Self::Next,
        Self::Node,
        Self::Vite,
        Self::React,
        Self::Vue,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Static => "Static HTML5",
            Self::Next => "Next.js",
            Self::Node => "Node.js (Express)",
            Self::Vite => "Vite",
            Self::React => "Vite + React",
            Self::Vue => "Vite + Vue",
        }
    }
}

pub(super) fn export(output: &Path, app: Framework, language: Language) -> Result<(), String> {
    if app == Framework::Static {
        return Ok(());
    }
    let ts = language == Language::TypeScript;
    let root = output.join("web-app");
    let game = if app == Framework::Node {
        "public"
    } else {
        "public/game"
    };
    copy_tree(&output.join("website"), &root.join(game), &[])?;
    let write = |name: &str, body: &str| {
        fs::write(root.join(name), body).map_err(|e| format!("web-app/{name}: {e}"))
    };
    let ext = if ts { "ts" } else { "js" };
    let mut package = json!({
        "name":"rustic-game", "version":"1.0.0", "private":true, "type":"module",
        "engines":{"node":">=24"},
        "scripts":{"dev":"vite","build":"vite build --base=./","preview":"vite preview"},
        "dependencies":{}, "devDependencies":{}
    });
    if ts {
        package["devDependencies"]["typescript"] = json!("^6.0.0");
        package["devDependencies"]["@types/node"] = json!("^24");
    }
    if matches!(app, Framework::Next | Framework::React) {
        package["dependencies"]["react"] = json!("^19.3.1");
        package["dependencies"]["react-dom"] = json!("^19.3.1");
        if ts {
            package["devDependencies"]["@types/react"] = json!("^19");
            package["devDependencies"]["@types/react-dom"] = json!("^19");
        }
    }
    let deploy = match app {
        Framework::Static => unreachable!(),
        Framework::Node => {
            package["dependencies"]["express"] = json!("^5.3.0");
            if ts {
                package["devDependencies"]["@types/express"] = json!("^5");
            }
            package["scripts"] = json!({
                "dev":format!("node --watch server.{ext}"),
                "start":format!("node server.{ext}")
            });
            write(&format!("server.{ext}"), include_str!("web-app/server.js"))?;
            "Run `npm start` on a Node.js host. Set PORT to change the default port 3000."
        }
        Framework::Next => {
            package["dependencies"]["next"] = json!("^16.5.3");
            package["scripts"] =
                json!({"dev":"next dev","build":"next build","start":"next start"});
            fs::create_dir(root.join("pages")).map_err(|e| e.to_string())?;
            write(
                &format!("pages/index.{ext}x"),
                include_str!("web-app/game.jsx"),
            )?;
            "Use this folder as the Vercel project root or run `npm run build` and `npm start` on a Node.js host."
        }
        Framework::Vite | Framework::React | Framework::Vue => {
            package["devDependencies"]["vite"] = json!("^8.4.6");
            let source = match app {
                Framework::React => {
                    write(&format!("Game.{ext}x"), include_str!("web-app/game.jsx"))?;
                    include_str!("web-app/react.js")
                }
                Framework::Vue => {
                    package["dependencies"]["vue"] = json!("^3.5.48");
                    include_str!("web-app/vue.js")
                }
                _ => include_str!("web-app/main.js"),
            };
            write(&format!("main.{ext}"), source)?;
            write(
                "index.html",
                &include_str!("web-app/index.html").replace("main.js", &format!("main.{ext}")),
            )?;
            "Run `npm run build` and publish dist/ to a static host. Use `npm run preview` to test the build."
        }
    };
    if ts && app != Framework::Next {
        write("tsconfig.json", include_str!("web-app/tsconfig.json"))?;
        package["scripts"]["typecheck"] = json!("tsc --noEmit");
    }
    write(
        "package.json",
        &serde_json::to_string_pretty(&package).map_err(|e| e.to_string())?,
    )?;
    write(".gitignore", "node_modules/\n.next/\ndist/\n.env*\n")?;
    write(
        "README.md",
        &format!(
            "# {} game app\n\nUse Node.js 24. Run `npm install`, then `npm run dev` and open the local URL.\n\n{deploy}\n\nReplace {game}/ with the contents of a new website/ export to update the game. Keep your edits outside {game}/. App changes are separate from website.zip.\n",
            app.label()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_apps_keep_the_game_and_portal_files_separate() {
        for app in Framework::ALL {
            for language in [Language::JavaScript, Language::TypeScript] {
                let ts = language == Language::TypeScript;
                let temp = tempfile::tempdir().unwrap();
                let output = temp.path();
                let site = output.join("website");
                fs::create_dir_all(site.join("data")).unwrap();
                fs::write(site.join("index.html"), "<title>Fixture</title>").unwrap();
                fs::write(site.join("data/test.bin"), b"asset").unwrap();
                export(output, app, language).unwrap();
                assert!(!site.join("package.json").exists());
                let root = output.join("web-app");
                if app == Framework::Static {
                    assert!(!root.exists());
                    continue;
                }
                let package: serde_json::Value =
                    serde_json::from_slice(&fs::read(root.join("package.json")).unwrap()).unwrap();
                assert!(package["scripts"]["dev"].is_string());
                assert_eq!(package["devDependencies"]["typescript"].is_string(), ts);
                let ext = if ts { "ts" } else { "js" };
                let entry = match app {
                    Framework::Next => format!("pages/index.{ext}x"),
                    Framework::Node => format!("server.{ext}"),
                    _ => format!("main.{ext}"),
                };
                assert!(root.join(entry).is_file());
                let game = if app == Framework::Node {
                    "public"
                } else {
                    "public/game"
                };
                assert_eq!(
                    fs::read(root.join(game).join("data/test.bin")).unwrap(),
                    b"asset"
                );
            }
        }
    }
}
