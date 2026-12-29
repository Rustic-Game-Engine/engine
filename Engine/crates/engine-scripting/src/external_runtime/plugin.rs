//! One request per invocation. Native plugins use the same compiler selection as gameplay.
use super::{PreparedProgram, ScriptLanguage, copy_safe_environment, extract_inline_scripts};
use rquickjs::CatchResultExt as _;
use std::io::{Read as _, Seek as _, Write as _};
use std::process::Command;
use std::time::{Duration, Instant};

/// An explicitly enabled, single-source editor plugin.
pub struct PluginProgram(Program);

enum Program {
    JavaScript(String),
    External(PreparedProgram),
}

impl PluginProgram {
    /// # Errors
    /// Returns diagnostics for unsupported languages or compilation errors.
    pub fn build(language: ScriptLanguage, source: &str) -> Result<Self, String> {
        let program = match language {
            ScriptLanguage::Lua54 => return Err("Lua plugins use the editor Lua API".into()),
            ScriptLanguage::JavaScript => Program::JavaScript(source.into()),
            ScriptLanguage::Web => {
                let script = extract_inline_scripts(source).map_err(|e| e.to_string())?;
                if script.trim().is_empty() {
                    return Err("Include an inline script in the HTML plugin".into());
                }
                Program::JavaScript(script)
            }
            _ => {
                let mut program = PreparedProgram::build(language, source.as_bytes(), "plugin")
                    .map_err(|e| e.to_string())?;
                if language == ScriptLanguage::Luau {
                    program.arguments.insert(0, "--plugin".into());
                }
                Program::External(program)
            }
        };
        Ok(Self(program))
    }

    /// # Errors
    /// Reports a failed callback, timeout, or invalid JSON response.
    pub fn invoke(&self, request: &serde_json::Value) -> Result<serde_json::Value, String> {
        let input = request.to_string();
        if input.len() > 8 * 1024 * 1024 {
            return Err("Plugin request exceeds 8 MiB".into());
        }
        let output = match &self.0 {
            Program::JavaScript(source) => {
                let (_runtime, context, _) =
                    crate::javascript::sandbox_runtime(1000).map_err(|e| e.to_string())?;
                context.with(|ctx| {
                    ctx.globals()
                        .set("rusticRequest", input)
                        .map_err(|e| e.to_string())?;
                    ctx.eval::<(), _>(source.as_bytes())
                        .catch(&ctx)
                        .map_err(|e| e.to_string())?;
                    ctx.eval::<String, _>("JSON.stringify(plugin(JSON.parse(rusticRequest)))")
                        .catch(&ctx)
                        .map_err(|e| e.to_string())
                })?
            }
            Program::External(program) => {
                run(program, input.as_bytes()).map_err(|e| e.to_string())?
            }
        };
        if output.len() > 1024 * 1024 {
            return Err("Plugin response exceeds 1 MiB".into());
        }
        serde_json::from_str(&output).map_err(|e| format!("Invalid plugin response: {e}"))
    }
}

// File-backed streams avoid blocking the timeout loop if a plugin stops reading.
fn run(program: &PreparedProgram, input: &[u8]) -> std::io::Result<String> {
    let mut stdin = tempfile::tempfile()?;
    stdin.write_all(input)?;
    stdin.write_all(b"\n")?;
    stdin.rewind()?;
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut command = Command::new(&program.executable);
    command
        .args(&program.arguments)
        .current_dir(program.directory.path())
        .env_clear()
        .stdin(stdin)
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    copy_safe_environment(&mut command);
    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                stderr.rewind()?;
                let mut message = String::new();
                stderr.take(4096).read_to_string(&mut message)?;
                return Err(std::io::Error::other(format!("{status}: {message}")));
            }
            stdout.rewind()?;
            let mut output = String::new();
            stdout.take(1024 * 1024 + 1).read_to_string(&mut output)?;
            return Ok(output);
        }
        if start.elapsed() > Duration::from_secs(3)
            || stdout.metadata()?.len() > 1024 * 1024
            || stderr.metadata()?.len() > 1024 * 1024
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::other(
                "Plugin exceeded time or output limit",
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn available_external_languages_return_plugin_json() {
        let native = r#"#include <stdio.h>
int main(void) { puts("{\"message\":\"OK\"}"); return 0; }"#;
        for (language, source) in [
            (
                ScriptLanguage::Python,
                "import json,sys;print(json.dumps({'message':json.load(sys.stdin)['name']}))",
            ),
            (
                ScriptLanguage::Luau,
                "return function(ctx) return {message=ctx.name} end",
            ),
            (
                ScriptLanguage::Php,
                r#"<?php echo json_encode(["message"=>json_decode(stream_get_contents(STDIN))->name]);"#,
            ),
            (ScriptLanguage::C, native),
            (ScriptLanguage::Cpp, native),
            (
                ScriptLanguage::Java,
                r#"public class RusticBehavior {public static void main(String[] args){System.out.println("{\"message\":\"OK\"}");}}"#,
            ),
            (
                ScriptLanguage::CSharp,
                r#"System.Console.WriteLine("{\"message\":\"OK\"}");"#,
            ),
        ] {
            if !crate::probe_language_toolchain(language).available {
                continue;
            }
            let program = PluginProgram::build(language, source).unwrap();
            assert_eq!(
                program.invoke(&json!({"name":"OK"})).unwrap(),
                json!({"message":"OK"}),
                "{language:?}"
            );
        }
    }
}
