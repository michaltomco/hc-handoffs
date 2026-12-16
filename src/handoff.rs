use crate::util::{file_mtime, now_iso};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Validation {
    pub path: String,
    pub ok: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub title: String,
    pub date: String,
    pub size: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentDoc {
    #[serde(flatten)]
    pub validation: Validation,
    pub mtime: Option<i64>,
}

fn date_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(20\d{2})[-/.](\d{1,2})[-/.](\d{1,2})").unwrap())
}
fn time_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\d{1,2}:\d{2}").unwrap())
}
fn stale_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\bcheck\b|\bverify\b|\bstale\b|may have (changed|moved|drifted|advanced)|true (at|when|then|as of)|as of the time|before acting|moved on)").unwrap()
    })
}
fn skills_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?im)^\s{0,3}(?:#{1,6}\s*|\*\*|__)?\s*suggested skills\b[^\n]*$").unwrap()
    })
}
fn heading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s{0,3}#{1,6}\s+").unwrap())
}
fn secret_patterns() -> &'static Vec<(&'static str, Regex)> {
    static RE: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    RE.get_or_init(|| {
        vec![
            ("private key", Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").unwrap()),
            ("aws access key", Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap()),
            ("github token", Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b").unwrap()),
            ("provider api key", Regex::new(r"\bsk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}\b").unwrap()),
            ("slack token", Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b").unwrap()),
            ("google api key", Regex::new(r"\bAIza[0-9A-Za-z_-]{35}\b").unwrap()),
            ("jwt", Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b").unwrap()),
            ("credential assignment", Regex::new(r#"(?i)\b(?:api[_-]?key|secret|password|passwd|access[_-]?token|refresh[_-]?token)\s*[:=]\s*['"]?[A-Za-z0-9_\-./+]{12,}"#).unwrap()),
        ]
    })
}

pub fn validate(doc_path: &str) -> Validation {
    let mut res = Validation {
        path: doc_path.to_string(),
        ok: false,
        errors: Vec::new(),
        warnings: Vec::new(),
        title: String::new(),
        date: String::new(),
        size: 0,
    };
    let expanded = if let Some(rest) = doc_path.strip_prefix("~/") {
        std::env::var("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|_| PathBuf::from(doc_path))
    } else {
        PathBuf::from(doc_path)
    };
    let canonical = expanded.canonicalize().unwrap_or(expanded.clone());
    res.path = canonical.to_string_lossy().to_string();
    if !expanded.exists() {
        res.errors
            .push(format!("handoff document does not exist: {}", doc_path));
        return res;
    }
    if !expanded.is_file() {
        res.errors
            .push(format!("handoff document is not a file: {}", res.path));
        return res;
    }
    if canonical
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("md"))
        != Some(true)
    {
        res.errors
            .push("handoff document must be a Markdown (.md) file".to_string());
    }
    let temp_root = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    if !canonical.starts_with(&temp_root) {
        res.errors.push(format!(
            "handoff document must live in the OS temp directory ({}); copy it there if it was saved elsewhere",
            temp_root.display()
        ));
    }
    let text = match std::fs::read_to_string(&canonical) {
        Ok(t) => t,
        Err(e) => {
            res.errors
                .push(format!("cannot read handoff document: {e}"));
            return res;
        }
    };
    res.size = text.len();
    if text.trim().is_empty() {
        res.errors.push("handoff document is empty".to_string());
    }
    if text.contains('\0') {
        res.errors
            .push("handoff document contains NUL bytes".to_string());
    }
    if res.size > 32768 {
        res.warnings.push(format!(
            "handoff document is {} bytes; keep it compact and reference artifacts by path/URL",
            res.size
        ));
    }
    let lines: Vec<&str> = text.lines().collect();
    let nonempty: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let head: Vec<&str> = nonempty.iter().take(5).copied().collect();
    if !head
        .iter()
        .any(|l| date_re().is_match(l) && time_re().is_match(l))
    {
        res.errors
            .push("handoff document must start with the date and time it was written".to_string());
    }
    if !lines.iter().take(40).any(|l| stale_re().is_match(l)) {
        res.errors.push(
            "handoff document must tell the next agent the claims were true when written but may have changed, and to check state (branches, PRs, issues) before acting".to_string(),
        );
    }
    if let Some(m) = skills_re().find(&text) {
        let after = &text[m.end()..];
        let mut body_ok = false;
        for ln in after.lines() {
            if heading_re().is_match(ln) {
                break;
            }
            let t = ln.trim();
            if !t.is_empty() && !t.chars().all(|c| "-*_` ".contains(c)) {
                body_ok = true;
                break;
            }
        }
        if !body_ok {
            res.errors.push(
                "the 'Suggested skills' section must name the skills the next agent should use"
                    .to_string(),
            );
        }
    } else {
        res.errors
            .push("handoff document must include a 'Suggested skills' section".to_string());
    }
    for (i, line) in lines.iter().enumerate() {
        for (name, rx) in secret_patterns() {
            if rx.is_match(line) {
                res.errors.push(format!(
                    "possible {name} on line {}; redact sensitive information",
                    i + 1
                ));
            }
        }
    }
    for ln in lines.iter().take(4) {
        if ln.trim_start().starts_with('#') {
            res.title = ln
                .trim()
                .trim_start_matches('#')
                .trim()
                .chars()
                .take(120)
                .collect();
            break;
        }
    }
    if let Some(d) = date_re().find(&text.chars().take(2000).collect::<String>()) {
        let mut s = d.as_str().to_string();
        if let Some(t) = time_re().find(&text.chars().take(2000).collect::<String>()) {
            s.push(' ');
            s.push_str(t.as_str());
        }
        res.date = s;
    }
    res.ok = res.errors.is_empty();
    res
}

pub fn prompt_for(path: &Path) -> String {
    let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let quoted = serde_json::to_string(&p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "\"?\"".to_string());
    format!("Read the handoff document at {quoted} and continue the work described in it.")
}

fn one_line(text: &str, max_chars: usize) -> String {
    let flat: String = text
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .collect();
    let trimmed = flat.split_whitespace().collect::<Vec<_>>().join(" ");
    trimmed.chars().take(max_chars).collect()
}

fn quoted_path(path: &Path) -> String {
    let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    serde_json::to_string(&p.to_string_lossy().to_string()).unwrap_or_else(|_| "\"?\"".to_string())
}

pub fn orchestrator_prompt(attempt: &str, doc: Option<&Path>, task: Option<&str>) -> String {
    let mut parts = vec![format!(
        "Read and follow the handoffs-orchestrator skill. You are the handoffs orchestrator on this machine with id {attempt}."
    )];
    if let Some(d) = doc {
        parts.push(format!(
            "Start from the handoff document at {}.",
            quoted_path(d)
        ));
    }
    if let Some(t) = task.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!("Task: {}.", one_line(t, 2000)));
    }
    one_line(&parts.join(" "), 6000)
}

pub fn worker_prompt(doc_path: &Path, slice: Option<&str>) -> String {
    let slice_text = slice
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("Do only this slice: {}.", one_line(s, 1500)))
        .unwrap_or_else(|| "Do only the slice described in the document.".to_string());
    format!(
        "Read the handoff document at {}. {} Do not start other agents. Before stopping, write the next handoff document as a new temp .md file following the handoffs skill, validate it with hc-handoffs validate, and reply with a short summary and that file path.",
        quoted_path(doc_path),
        slice_text
    )
}

pub fn recent_docs(limit: usize, max_age_days: i64) -> Vec<RecentDoc> {
    let root = std::env::temp_dir();
    let cutoff = chrono::Utc::now().timestamp() - max_age_days * 86400;
    let mut found: Vec<(PathBuf, i64)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&root) {
        for ent in rd.flatten() {
            let p = ent.path();
            if !p.is_file() {
                continue;
            }
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("md"))
                != Some(true)
            {
                continue;
            }
            if let Some(m) = file_mtime(&p) {
                let sec = m.timestamp();
                if sec >= cutoff {
                    found.push((p, sec));
                }
            }
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found.truncate(limit);
    found
        .into_iter()
        .map(|(p, sec)| {
            let mut v = validate(&p.to_string_lossy());
            if v.ok && v.date.is_empty() {
                v.date = now_iso();
            }
            RecentDoc {
                validation: v,
                mtime: Some(sec),
            }
        })
        .collect()
}

pub fn default_cwd() -> String {
    if let Ok(home) = std::env::var("HOME") {
        let projects = PathBuf::from(&home).join("Projects");
        if projects.is_dir() {
            return projects.to_string_lossy().to_string();
        }
        return home;
    }
    std::env::current_dir()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|_| "/".to_string())
}
