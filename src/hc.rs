use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TerminalStatus {
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Terminal {
    pub address: String,
    #[serde(default)]
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<TerminalStatus>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub labels: HashMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LsTerminal {
    pub address: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct LsResult {
    #[serde(default)]
    pub terminals: Vec<LsTerminal>,
}

#[derive(Clone, Debug)]
pub struct HcError {
    pub message: String,
    pub code: Option<String>,
}

impl std::fmt::Display for HcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for HcError {}

pub struct Hc {
    pub bin: String,
}

impl Default for Hc {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_error(text: &str) -> HcError {
    let trimmed = text.trim();
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        if let Some(err) = v.get("error") {
            let msg = err
                .get("message")
                .and_then(|x| x.as_str())
                .or_else(|| err.as_str())
                .unwrap_or(trimmed)
                .to_string();
            let code = err
                .get("code")
                .and_then(|x| x.as_str())
                .map(|s| s.to_string());
            return HcError { message: msg, code };
        }
    }
    HcError {
        message: if trimmed.is_empty() {
            "hc failed".to_string()
        } else {
            trimmed.to_string()
        },
        code: None,
    }
}

impl Hc {
    pub fn new() -> Self {
        Hc { bin: find_bin() }
    }

    pub fn run_raw(&self, args: &[String]) -> Result<(i32, String, String), HcError> {
        let out = Command::new(&self.bin)
            .args(args)
            .output()
            .map_err(|e| HcError {
                message: format!("{} {}: {e}", self.bin, args.join(" ")),
                code: None,
            })?;
        let code = out.status.code().unwrap_or(1);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        Ok((code, stdout, stderr))
    }

    pub fn run_json(&self, args: &[String]) -> Result<Value, HcError> {
        let (code, stdout, stderr) = self.run_raw(args)?;
        if code != 0 {
            let text = if !stderr.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            return Err(parse_error(&text));
        }
        let s = stdout.trim();
        if s.is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(s).map_err(|e| HcError {
            message: format!(
                "parsing hc output: {e}: {}",
                &s.chars().take(200).collect::<String>()
            ),
            code: None,
        })
    }

    pub fn get(&self, target: &str) -> Result<Terminal, HcError> {
        let v = self.run_json(&["get".to_string(), target.to_string(), "--json".to_string()])?;
        serde_json::from_value(v).map_err(|e| HcError {
            message: format!("terminal record: {e}"),
            code: None,
        })
    }

    pub fn ls(&self) -> Result<Vec<LsTerminal>, HcError> {
        let v = self.run_json(&["ls".to_string(), "--json".to_string()])?;
        let parsed: LsResult = serde_json::from_value(v).map_err(|e| HcError {
            message: format!("ls output: {e}"),
            code: None,
        })?;
        Ok(parsed.terminals)
    }

    pub fn run_terminal(
        &self,
        name: &str,
        cwd: &str,
        labels: &[(String, String)],
        argv: &[String],
        keep: bool,
    ) -> Result<Terminal, HcError> {
        let mut args = vec![
            "run".to_string(),
            "--bg".to_string(),
            "--json".to_string(),
            "--no-parent".to_string(),
            "--no-notify".to_string(),
            "--outlive-parent".to_string(),
            "--name".to_string(),
            name.to_string(),
            "--cwd".to_string(),
            cwd.to_string(),
        ];
        if keep {
            args.push("--keep".into());
        }
        for (k, v) in labels {
            args.push("--label".to_string());
            args.push(format!("{k}={v}"));
        }
        args.push("--".to_string());
        args.extend(argv.iter().cloned());
        let v = self.run_json(&args)?;
        serde_json::from_value(v).map_err(|e| HcError {
            message: format!("run output: {e}"),
            code: None,
        })
    }

    pub fn send(&self, target: &str, text: &str) -> Result<(), HcError> {
        self.send_with_args(target, text, &[])
    }

    pub fn send_if_idle(&self, target: &str, text: &str) -> Result<(), HcError> {
        self.send_with_args(target, text, &["--if", "idle"])
    }

    fn send_with_args(&self, target: &str, text: &str, options: &[&str]) -> Result<(), HcError> {
        let args = ["send"]
            .into_iter()
            .chain(options.iter().copied())
            .chain([target, text])
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let (code, stdout, stderr) = self.run_raw(&args)?;
        if code != 0 {
            let text = if !stderr.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            return Err(parse_error(&text));
        }
        Ok(())
    }

    pub fn kill(&self, target: &str) -> Result<(), HcError> {
        let (code, stdout, stderr) = self.run_raw(&["kill".to_string(), target.to_string()])?;
        if code != 0 {
            let text = if !stderr.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            return Err(parse_error(&text));
        }
        Ok(())
    }

    pub fn rm(&self, target: &str) -> Result<(), HcError> {
        let (code, stdout, stderr) = self.run_raw(&["rm".to_string(), target.to_string()])?;
        if code != 0 {
            let text = if !stderr.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            return Err(parse_error(&text));
        }
        Ok(())
    }

    pub fn read(&self, target: &str, lines: usize) -> Result<String, HcError> {
        let (code, stdout, stderr) = self.run_raw(&[
            "read".to_string(),
            "--lines".to_string(),
            lines.to_string(),
            target.to_string(),
        ])?;
        if code != 0 {
            let text = if !stderr.trim().is_empty() {
                stderr
            } else {
                stdout
            };
            return Err(parse_error(&text));
        }
        Ok(stdout)
    }
}

fn find_bin() -> String {
    if let Ok(v) = std::env::var("HC_BIN") {
        if !v.trim().is_empty() {
            return v;
        }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let cand = dir.join("hc");
            if cand.is_file() {
                return cand.to_string_lossy().to_string();
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let cand = PathBuf::from(home).join(".local/bin/hc");
        if cand.is_file() {
            return cand.to_string_lossy().to_string();
        }
    }
    "hc".to_string()
}
