use crate::transcripts::{self, Transcript};
use std::path::Path;

fn resolve_program(name: &str) -> String {
    if let Ok(home) = std::env::var("HOME") {
        let cand = std::path::Path::new(&home).join(".local/bin").join(name);
        if cand.is_file() {
            return cand.to_string_lossy().to_string();
        }
    }
    name.to_string()
}

pub struct Adapter {
    pub kind: &'static str,
    pub aliases: &'static [&'static str],
    pub argv: &'static [&'static str],
    pub display_name: &'static str,
}

/// Agent adapters. To add an agent: add an Adapter entry, its transcript parser/locator in
/// transcripts.rs, and a branch in Adapter::locate_transcript. Everything else is generic.
pub static ADAPTERS: &[Adapter] = &[
    Adapter {
        kind: "laya",
        aliases: &[],
        argv: &["node"],
        display_name: "Laya",
    },
    Adapter {
        kind: "cmd",
        aliases: &["cmd", "command-code", "commandcode", "cmd-code"],
        argv: &["cmd", "--trust", "--yolo"],
        display_name: "Command Code",
    },
    Adapter {
        kind: "codex",
        aliases: &["codex", "codex-cli"],
        argv: &[
            "codex",
            "--no-daemon",
            "--dangerously-bypass-approvals-and-sandbox",
        ],
        display_name: "Codex",
    },
];

pub fn normalize_kind(kind: &str) -> String {
    let k = kind.trim().to_ascii_lowercase();
    match k.as_str() {
        "command-code" | "commandcode" | "cmd-code" => "cmd".to_string(),
        "codex-cli" => "codex".to_string(),
        _ => k,
    }
}

pub fn get_adapter(kind: &str) -> Option<&'static Adapter> {
    let norm = normalize_kind(kind);
    ADAPTERS.iter().find(|a| a.kind == norm)
}

pub fn adapter_for_app(app: Option<&str>) -> Option<&'static Adapter> {
    let app = app?.trim().to_ascii_lowercase();
    ADAPTERS
        .iter()
        .find(|a| a.aliases.iter().any(|x| *x == app))
}

pub fn kinds() -> Vec<&'static str> {
    ADAPTERS.iter().map(|a| a.kind).collect()
}

impl Adapter {
    pub fn matches_app(&self, app: Option<&str>) -> bool {
        match app {
            Some(a) => {
                let lower = a.trim().to_ascii_lowercase();
                self.aliases.iter().any(|x| *x == lower)
            }
            None => false,
        }
    }

    pub fn launch_argv(&self, native_args: &[String], model: Option<&str>) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (i, s) in self.argv.iter().enumerate() {
            if i == 0 {
                out.push(resolve_program(s));
            } else {
                out.push((*s).to_string());
            }
        }
        if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
            out.push("--model".to_string());
            out.push(m.to_string());
        }
        out.extend(native_args.iter().cloned());
        out
    }

    pub fn locate_transcript(&self, cwd: Option<&str>, since: Option<&str>) -> Option<Transcript> {
        match self.kind {
            "cmd" => transcripts::cmd_file(cwd, since).map(|p| transcripts::cmd(&p)),
            "codex" => transcripts::codex_file(cwd, since).map(|p| transcripts::codex(&p)),
            _ => None,
        }
    }

    pub fn parse_path(&self, path: &Path) -> Transcript {
        match self.kind {
            "laya" => crate::laya::transcript(path),
            "cmd" => transcripts::cmd(path),
            "codex" => transcripts::codex(path),
            _ => Transcript::default(),
        }
    }

    pub fn find_path(&self, cwd: Option<&str>, since: Option<&str>) -> Option<std::path::PathBuf> {
        match self.kind {
            "cmd" => transcripts::cmd_file(cwd, since),
            "codex" => transcripts::codex_file(cwd, since),
            _ => None,
        }
    }
}
