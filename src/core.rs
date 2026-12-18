use crate::agents::{self, Adapter};
use crate::handoff::{self, Validation};
use crate::hc::{Hc, HcError, Terminal};
use crate::ledger::{self, Entry, Ledger};
use crate::transcripts::{self, Transcript};
use crate::util::{clean_id, fnv1a, now_iso, parse_time, vstr};
use chrono::{Duration as ChronoDuration, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct Config {
    pub launch_timeout_s: f64,
    pub poll_ms: u64,
    pub auto_prompt: bool,
    pub watch_timeout_s: u64,
}

impl Default for Config {
    fn default() -> Self {
        let launch_timeout_s = std::env::var("HC_HANDOFFS_LAUNCH_TIMEOUT_S")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(3.0);
        let poll_ms = std::env::var("HC_HANDOFFS_POLL_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(800);
        let auto_prompt = std::env::var("HC_HANDOFFS_AUTO_PROMPT")
            .map(|s| s != "0" && s.to_lowercase() != "false")
            .unwrap_or(true);
        let watch_timeout_s = std::env::var("HC_HANDOFFS_WATCH_TIMEOUT_S")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1800);
        Config {
            launch_timeout_s,
            poll_ms,
            auto_prompt,
            watch_timeout_s,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub attempt: String,
    pub name: String,
    pub kind: String,
    pub cwd: String,
    pub handoff_doc: String,
    pub prompt: String,
    pub labels: Vec<(String, String)>,
    pub native_args: Vec<String>,
    pub validation: Validation,
    pub role: String,
    pub parent: Option<String>,
    pub model: Option<String>,
}

pub fn is_final(phase: &str) -> bool {
    matches!(phase, "completed" | "gone" | "closed")
}

pub fn attention(phase: &str) -> bool {
    matches!(
        phase,
        "startup_blocked" | "ready" | "needs_user" | "limited" | "completed" | "gone"
    )
}

pub fn phase_priority(phase: &str) -> u8 {
    match phase {
        "needs_user" | "startup_blocked" | "ready" => 0,
        "limited" => 1,
        "completed" => 2,
        "gone" | "closed" => 3,
        "working" | "prompted" | "created" => 4,
        _ => 5,
    }
}

fn expand_home(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

fn usage_value(tr: &Transcript) -> Value {
    json!({
        "model": tr.model,
        "output_tokens": tr.output_tokens,
        "input_tokens": tr.input_tokens,
        "peak_context": tr.peak_context,
        "cost_usd": tr.cost_usd,
        "wall_s": tr.wall_s,
        "started": tr.started,
        "ended": tr.ended,
        "limit": tr.limit,
        "tokens_summary": transcripts::tokens_summary(tr),
        "limit_summary": transcripts::limit_summary(tr),
    })
}

fn reply_after_prompt(entry: &Entry, tr: &Transcript) -> bool {
    let reply = match &tr.last_reply {
        Some(r) if !r.text.trim().is_empty() => r,
        _ => return false,
    };
    let prompted = entry.prompted_at.as_deref().or(entry.created_at.as_deref());
    let Some(prompted) = prompted else {
        return true;
    };
    let Some(pd) = parse_time(prompted) else {
        return true;
    };
    if let Some(t) = reply.t.as_deref().and_then(parse_time) {
        return t >= pd - ChronoDuration::seconds(2);
    }
    if let Some(mt) = crate::util::file_mtime(Path::new(&tr.file)) {
        return mt >= pd - ChronoDuration::seconds(2);
    }
    entry.adopted
}

fn is_gone_error(err: &HcError) -> bool {
    if let Some(code) = &err.code {
        if code.contains("not_found") || code.contains("unknown") {
            return true;
        }
    }
    let msg = err.message.to_ascii_lowercase();
    msg.contains("not found")
        || msg.contains("no such")
        || msg.contains("unknown terminal")
        || msg.contains("not a terminal")
}

fn append_phase(
    ledger: &Ledger,
    attempt: &str,
    phase: &str,
    detail: &str,
    status: Option<&str>,
    usage: Option<&Value>,
) -> Result<(), String> {
    let mut m = Map::new();
    m.insert("phase".to_string(), json!(phase));
    m.insert(
        "detail".to_string(),
        json!(detail.chars().take(300).collect::<String>()),
    );
    if let Some(s) = status {
        m.insert("status".to_string(), json!(s));
    }
    if let Some(u) = usage {
        m.insert("usage".to_string(), u.clone());
    }
    ledger.append("phase", attempt, m)
}

fn send_prompt_raw(hc: &Hc, entry: &Entry, term: &Terminal, prompt: &str) -> Result<(), String> {
    let adapter = agents::get_adapter(&entry.kind)
        .ok_or_else(|| format!("unsupported kind {}", entry.kind))?;
    let app = term.status.as_ref().and_then(|s| s.app.as_deref());
    if !adapter.matches_app(app) {
        return Err(format!(
            "agent is not reporting as {} yet",
            adapter.display_name
        ));
    }
    let st = term
        .status
        .as_ref()
        .and_then(|s| s.state.as_deref())
        .unwrap_or("unknown");
    if st == "blocked" {
        return Err("agent is blocked; answer it in its terminal first".to_string());
    }
    if !matches!(st, "idle" | "done") {
        return Err(format!("agent is not idle ({st})"));
    }
    if prompt.contains('\n') {
        return Err("hand-off prompt must be one line".to_string());
    }
    hc.send(&term.address, prompt).map_err(|e| e.to_string())
}

fn record_transcript_usage(tr: &Transcript) -> Value {
    usage_value(tr)
}

fn bind_transcripts(ledger: &Ledger) -> Result<(), String> {
    let entries = ledger.entries();
    let mut used_paths: HashSet<String> = entries
        .iter()
        .filter_map(|e| e.transcript.clone())
        .collect();
    let mut unbound: Vec<Entry> = entries
        .into_iter()
        .filter(|e| {
            e.transcript.is_none()
                && e.transcript_baseline.is_some()
                && e.cwd.is_some()
                && !e.kind.is_empty()
        })
        .collect();
    if unbound.is_empty() {
        return Ok(());
    }
    let mut cache: HashMap<String, Vec<transcripts::Candidate>> = HashMap::new();
    loop {
        let mut best: Option<(usize, String, i64)> = None;
        for (idx, entry) in unbound.iter().enumerate() {
            let Some(cwd) = entry.cwd.as_deref() else {
                continue;
            };
            let Some(baseline) = entry.transcript_baseline.as_ref() else {
                continue;
            };
            let key = format!("{}|{}", entry.kind, cwd);
            let candidates = cache
                .entry(key)
                .or_insert_with(|| transcripts::candidate_files(&entry.kind, cwd));
            let created = entry.created_at.as_deref().and_then(parse_time);
            for cand in candidates.iter() {
                let path = cand.path.to_string_lossy().to_string();
                if used_paths.contains(&path) || baseline.contains(&path) {
                    continue;
                }
                let when = cand.started.unwrap_or(cand.mtime);
                if let Some(ct) = created {
                    if when < ct - ChronoDuration::seconds(15) {
                        continue;
                    }
                    if when > ct + ChronoDuration::seconds(300) {
                        continue;
                    }
                }
                let dist = match created {
                    Some(ct) => (when - ct).num_milliseconds().abs(),
                    None => i64::MAX,
                };
                if best.as_ref().map(|b| dist < b.2).unwrap_or(true) {
                    best = Some((idx, path, dist));
                }
            }
        }
        let Some((idx, path, _)) = best else { break };
        let attempt = unbound[idx].attempt.clone();
        let mut fields = Map::new();
        fields.insert("path".to_string(), json!(path));
        ledger.append("transcript", &attempt, fields)?;
        used_paths.insert(path);
        unbound.remove(idx);
    }
    Ok(())
}

pub fn refresh_entry(
    hc: &Hc,
    ledger: &Ledger,
    cfg: &Config,
    attempt: &str,
) -> Result<Entry, String> {
    let mut entry = ledger
        .entry(attempt)
        .ok_or_else(|| format!("unknown hand-off {attempt}"))?;
    if entry.transcript.is_none() && entry.transcript_baseline.is_some() {
        let _ = bind_transcripts(ledger);
        entry = ledger.entry(attempt).unwrap_or(entry);
    }
    if entry.is_orchestrator() && entry.adopted {
        return Ok(entry);
    }
    if entry.closed || is_final(&entry.phase) {
        return Ok(entry);
    }
    let terminal_id = match &entry.terminal {
        Some(t) if !t.is_empty() => t.clone(),
        _ => return Ok(entry),
    };
    let term = match hc.get(&terminal_id) {
        Ok(t) => t,
        Err(err) => {
            if is_gone_error(&err) {
                let new_phase = if entry.prompted_at.is_some() || entry.adopted {
                    "gone"
                } else {
                    "startup_blocked"
                };
                let detail = if new_phase == "gone" {
                    "terminal no longer exists"
                } else {
                    "terminal startup prompt / agent not ready"
                };
                if new_phase != entry.phase || detail != entry.detail {
                    append_phase(
                        ledger,
                        attempt,
                        new_phase,
                        detail,
                        entry.status.as_deref(),
                        None,
                    )?;
                    entry = ledger.entry(attempt).unwrap_or(entry);
                }
            }
            return Ok(entry);
        }
    };
    let adapter = match agents::get_adapter(&entry.kind) {
        Some(a) => a,
        None => return Ok(entry),
    };
    let app = term.status.as_ref().and_then(|s| s.app.clone());
    let state = term.status.as_ref().and_then(|s| s.state.clone());
    let matched = adapter.matches_app(app.as_deref());
    let finished = term.state.as_deref() == Some("finished");

    let mut new_phase = entry.phase.clone();
    let mut detail = entry.detail.clone();
    let mut status = entry.status.clone();
    let mut usage = entry.usage.clone();
    let mut transcript: Option<Transcript> = None;

    if entry.kind == "laya" {
        if term.labels.get("hc_handoffs") != Some(&entry.attempt) {
            new_phase = "gone".into();
            detail = "Laya terminal identity changed".into();
        } else if !finished {
            new_phase = "working".into();
            detail = "Running local Laya decisions".into();
        } else {
            let path = entry.transcript.as_deref().ok_or("missing Laya transcript path")?;
            let tr = adapter.parse_path(Path::new(path));
            usage = Some(record_transcript_usage(&tr));
            if delivered_handoff(&entry, &tr).is_some() && term.exit_code == Some(0) {
                new_phase = "completed".into();
                detail = format!("{} input tokens · {}s", tr.input_tokens, tr.wall_s);
            } else {
                new_phase = "gone".into();
                detail = tr.error.as_ref().and_then(|e| e["message"].as_str())
                    .unwrap_or("Laya exited without a valid result handoff").into();
            }
        }
        status = Some(new_phase.clone());
    } else if finished || !matched {
        if entry.prompted_at.is_some() || entry.adopted {
            if finished && matched {
                let since = entry.prompted_at.as_deref().or(entry.created_at.as_deref());
                let cwd = term.cwd.clone().or(entry.cwd.clone());
                transcript = if let Some(tp) = &entry.transcript {
                    Some(adapter.parse_path(Path::new(tp)))
                } else {
                    adapter.locate_transcript(cwd.as_deref(), since)
                };
                if let Some(tr) = &transcript {
                    usage = Some(record_transcript_usage(tr));
                    if reply_after_prompt(&entry, tr) {
                        new_phase = "completed".to_string();
                        detail = transcripts::tokens_summary(tr);
                    } else {
                        new_phase = "gone".to_string();
                        detail = "terminal finished without a reply".to_string();
                    }
                } else {
                    new_phase = "gone".to_string();
                    detail = "terminal finished".to_string();
                }
            } else {
                new_phase = "gone".to_string();
                detail = if finished {
                    "terminal finished".to_string()
                } else {
                    "agent not found in terminal".to_string()
                };
            }
        } else {
            new_phase = "startup_blocked".to_string();
            detail = if finished {
                "terminal exited before the agent started".to_string()
            } else {
                "agent is not reporting yet; answer any startup prompt in its terminal".to_string()
            };
        }
        status = state.clone();
    } else {
        let st = state.clone().unwrap_or_else(|| "unknown".to_string());
        status = Some(st.clone());
        if entry.prompted_at.is_none() && !entry.adopted {
            if st == "blocked" {
                new_phase = "startup_blocked".to_string();
                detail = "agent is blocked; answer the prompt in its terminal".to_string();
            } else if st == "idle" || st == "done" {
                if cfg.auto_prompt {
                    if let Some(prompt) = entry.prompt.clone() {
                        match send_prompt_raw(hc, &entry, &term, &prompt) {
                            Ok(()) => {
                                ledger.append("prompted", attempt, Map::new())?;
                                entry.prompted_at = Some(now_iso());
                                new_phase = "prompted".to_string();
                                detail = "waiting for transcript reply".to_string();
                            }
                            Err(err) => {
                                new_phase = "startup_blocked".to_string();
                                detail = format!("prompt failed: {err}");
                            }
                        }
                    } else {
                        new_phase = "ready".to_string();
                        detail = "agent ready; no stored prompt".to_string();
                    }
                } else {
                    new_phase = "ready".to_string();
                    detail = format!("agent ready; run hc-handoffs prompt {attempt}");
                }
            } else {
                new_phase = "startup_blocked".to_string();
                detail = format!("agent is {st}");
            }
        } else {
            let since = entry.prompted_at.as_deref().or(entry.created_at.as_deref());
            let cwd = term.cwd.clone().or(entry.cwd.clone());
            transcript = if let Some(tp) = &entry.transcript {
                Some(adapter.parse_path(Path::new(tp)))
            } else {
                adapter.locate_transcript(cwd.as_deref(), since)
            };
            if let Some(tr) = &transcript {
                usage = Some(record_transcript_usage(tr));
            }
            let limit = transcript.as_ref().and_then(transcripts::limit_hit);
            if st == "blocked" {
                new_phase = "needs_user".to_string();
                detail = "agent is blocked waiting for you".to_string();
            } else if let Some((w, _)) = limit {
                new_phase = "limited".to_string();
                detail = format!("usage limit ({w})");
            } else if st == "working" {
                new_phase = "working".to_string();
                detail = transcript
                    .as_ref()
                    .map(transcripts::tokens_summary)
                    .unwrap_or_default();
            } else if st == "idle" || st == "done" || st == "error" {
                let replied = transcript
                    .as_ref()
                    .map(|tr| reply_after_prompt(&entry, tr))
                    .unwrap_or(false);
                if replied {
                    new_phase = "completed".to_string();
                    detail = transcript
                        .as_ref()
                        .map(transcripts::tokens_summary)
                        .unwrap_or_default();
                } else if st == "error" {
                    new_phase = "gone".to_string();
                    detail = term
                        .status
                        .as_ref()
                        .and_then(|s| s.message.clone())
                        .unwrap_or_else(|| "agent reported an error".to_string());
                } else {
                    new_phase = "prompted".to_string();
                    detail = "waiting for transcript reply".to_string();
                }
            } else {
                if term.state.as_deref() == Some("finished") {
                    new_phase = "gone".to_string();
                    detail = "terminal finished".to_string();
                }
            }
            if finished && new_phase != "completed" {
                new_phase = "gone".to_string();
                detail = "terminal finished".to_string();
            }
        }
    }

    let phase_changed =
        new_phase != entry.phase || detail != entry.detail || status != entry.status;
    let usage_changed = usage != entry.usage;
    let store_usage = usage.as_ref().is_some()
        && (phase_changed || usage_changed || new_phase == "completed" || new_phase == "working");
    if phase_changed || store_usage {
        let old_usage = if phase_changed && !usage_changed {
            None
        } else {
            usage.as_ref()
        };
        let _ = old_usage;
        append_phase(
            ledger,
            attempt,
            &new_phase,
            &detail,
            status.as_deref(),
            if store_usage { usage.as_ref() } else { None },
        )?;
        entry = ledger.entry(attempt).unwrap_or(entry);
    }
    Ok(entry)
}

pub fn prompt_pending(
    hc: &Hc,
    ledger: &Ledger,
    cfg: &Config,
    target: &str,
) -> Result<Entry, String> {
    let entry = ledger
        .find(target)
        .ok_or_else(|| format!("unknown hand-off {target}"))?;
    if entry.closed {
        return Err("hand-off is closed".to_string());
    }
    if entry.prompted_at.is_some() {
        return Err("already prompted".to_string());
    }
    let terminal_id = entry
        .terminal
        .clone()
        .ok_or_else(|| "hand-off has no terminal".to_string())?;
    let prompt = entry
        .prompt
        .clone()
        .ok_or_else(|| "hand-off has no stored prompt".to_string())?;
    let term = hc.get(&terminal_id).map_err(|e| e.to_string())?;
    send_prompt_raw(hc, &entry, &term, &prompt)?;
    ledger.append("prompted", &entry.attempt, Map::new())?;
    refresh_entry(hc, ledger, cfg, &entry.attempt)
}

pub fn validate_doc(doc: &str) -> Validation {
    handoff::validate(doc)
}

fn date_digits_from(date: &str) -> String {
    let re = Regex::new(r"(20\d{2})[-/.](\d{1,2})[-/.](\d{1,2})").unwrap();
    if let Some(c) = re.captures(date) {
        let y = c.get(1).unwrap().as_str();
        let m: u32 = c.get(2).unwrap().as_str().parse().unwrap_or(1);
        let d: u32 = c.get(3).unwrap().as_str().parse().unwrap_or(1);
        return format!("{y}{m:02}{d:02}");
    }
    Utc::now().format("%Y%m%d").to_string()
}

fn slug_for_doc(doc: &Path) -> String {
    doc.file_stem()
        .and_then(|s| s.to_str())
        .map(clean_id)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "handoff".to_string())
}

fn make_name(kind: &str, attempt: &str, used: &HashSet<String>) -> String {
    let raw = format!("{kind}-{attempt}").to_ascii_lowercase();
    let mut base: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    base = base.trim_matches('-').to_string();
    if base.is_empty() || !base.chars().next().unwrap().is_ascii_lowercase() {
        base = format!("{kind}-handoff");
    }
    base = base
        .chars()
        .take(32)
        .collect::<String>()
        .trim_matches('-')
        .to_string();
    if !used.contains(&base) {
        return base;
    }
    let mut n = 2;
    loop {
        let suffix = format!("-{n}");
        let head: String = base
            .chars()
            .take(32usize.saturating_sub(suffix.len()))
            .collect();
        let cand = format!("{}{}", head.trim_end_matches('-'), suffix);
        if !used.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn normalize_model(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(120).collect())
}

fn resolve_cwd(cwd: Option<&str>) -> Result<PathBuf, String> {
    let cwd_raw = cwd.map(|s| s.to_string()).unwrap_or_else(|| {
        std::env::current_dir()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| ".".to_string())
    });
    let cwd_path = expand_home(&cwd_raw);
    let cwd_abs = cwd_path.canonicalize().unwrap_or(cwd_path.clone());
    if !cwd_abs.is_dir() {
        return Err(format!(
            "working directory does not exist: {}",
            cwd_abs.display()
        ));
    }
    Ok(cwd_abs)
}

fn allocate_identity(
    hc: &Hc,
    ledger: &Ledger,
    adapter_kind: &str,
    slug: &str,
    date: &str,
    name: Option<&str>,
    attempt: Option<&str>,
    name_prefix: Option<&str>,
) -> Result<(String, String), String> {
    let entries = ledger.entries();
    let attempt_re = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$").unwrap();
    let attempt = if let Some(a) = attempt {
        if !attempt_re.is_match(a) {
            return Err(format!("invalid attempt id: {a:?}"));
        }
        if ledger.exists(a) {
            return Err(format!(
                "attempt {a} is already in the ledger: attempt IDs are never reused"
            ));
        }
        a.to_string()
    } else {
        ledger.next_attempt(slug, date)
    };
    let mut used: HashSet<String> = entries.iter().map(|e| e.name.clone()).collect();
    if let Ok(items) = hc.ls() {
        for t in items {
            if let Some(n) = t.name {
                used.insert(n);
            }
        }
    }
    let name_re = Regex::new(r"^[a-z][a-z0-9_-]{0,31}$").unwrap();
    let name = if let Some(n) = name {
        if !name_re.is_match(n) {
            return Err(format!(
                "invalid agent name {n:?}: must match {}",
                name_re.as_str()
            ));
        }
        if used.contains(n) {
            return Err(format!("agent name {n:?} is already in use"));
        }
        n.to_string()
    } else {
        make_name(name_prefix.unwrap_or(adapter_kind), &attempt, &used)
    };
    Ok((attempt, name))
}

fn labels_for(
    _cwd_abs: &Path,
    attempt: &str,
    role: &str,
    parent: Option<&str>,
) -> Vec<(String, String)> {
    let space_id = format!("sp-hc-{:016x}", fnv1a(attempt));
    let tab_id = format!("tb-hc-{:016x}", fnv1a(attempt));
    let mut labels = vec![
        ("herdr.space".to_string(), space_id),
        ("herdr.tab".to_string(), tab_id),
        ("hc_handoffs".to_string(), attempt.to_string()),
        ("hc_role".to_string(), role.to_string()),
    ];
    if let Some(p) = parent {
        labels.push(("hc_orchestrator".to_string(), p.to_string()));
    }
    labels
}

fn move_workspace_under_parent(hc: &Hc, ledger: &Ledger, plan: &Plan) -> Result<(), String> {
    let Some(parent_attempt) = plan.parent.as_deref() else {
        return Ok(());
    };
    let child_space = plan
        .labels
        .iter()
        .find(|(k, _)| k == "herdr.space")
        .map(|(_, v)| v.clone());
    let Some(child_space) = child_space else {
        return Ok(());
    };
    let parent = ledger
        .entry(parent_attempt)
        .ok_or_else(|| format!("unknown parent {parent_attempt}"))?;
    let parent_space = match parent.terminal.as_deref() {
        Some(tid) => hc
            .get(tid)
            .ok()
            .and_then(|term| term.labels.get("herdr.space").cloned()),
        None => None,
    };
    let parent_space = match parent_space {
        Some(id) => id,
        None if parent.is_orchestrator() && parent.created_terminal => {
            format!("sp-hc-{:016x}", fnv1a(&parent.attempt))
        }
        None => return Ok(()),
    };
    if parent_space == child_space {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let ls = Command::new("herdr-app")
            .arg("ls")
            .output()
            .map_err(|e| format!("herdr-app ls: {e}"))?;
        if !ls.status.success() {
            return Err("herdr-app ls failed".to_string());
        }
        let value: Value =
            serde_json::from_slice(&ls.stdout).map_err(|e| format!("herdr-app ls json: {e}"))?;
        let spaces = value
            .get("spaces")
            .and_then(|s| s.as_array())
            .cloned()
            .unwrap_or_default();
        let parent_index = spaces
            .iter()
            .position(|s| s.get("id").and_then(|x| x.as_str()) == Some(parent_space.as_str()));
        let child_index = spaces
            .iter()
            .position(|s| s.get("id").and_then(|x| x.as_str()) == Some(child_space.as_str()));
        let (Some(parent_index), Some(_)) = (parent_index, child_index) else {
            if Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let args = json!({
            "id": child_space,
            "index": parent_index + 2,
        })
        .to_string();
        let moved = Command::new("herdr-app")
            .args(["do", "space.move", &args])
            .output()
            .map_err(|e| format!("herdr-app space.move: {e}"))?;
        if !moved.status.success() {
            return Err(format!(
                "herdr-app space.move failed: {}",
                String::from_utf8_lossy(&moved.stderr).trim()
            ));
        }
        return Ok(());
    }
}

pub fn check_worker_caps(ledger: &Ledger, parent_attempt: &str) -> Result<(), String> {
    let parent = ledger
        .entry(parent_attempt)
        .ok_or_else(|| format!("unknown orchestrator {parent_attempt}"))?;
    if !parent.is_orchestrator() {
        return Err(format!("{parent_attempt} is not an orchestrator"));
    }
    let workers: Vec<Entry> = ledger
        .entries()
        .into_iter()
        .filter(|e| e.role == "worker" && e.parent.as_deref() == Some(parent_attempt))
        .collect();
    let total = workers.len() as u32;
    let active = workers
        .iter()
        .filter(|e| !e.closed && !matches!(e.phase.as_str(), "completed" | "gone" | "closed"))
        .count() as u32;
    let max_total = parent.max_total_effective();
    let max_concurrent = parent.max_concurrent_effective();
    if total >= max_total {
        return Err(format!(
            "worker cap reached: orchestrator {} has {total} total workers (max {max_total}); if the user explicitly asked for more, run `hc-handoffs limits {} --max-total N --max-concurrent N`",
            parent.attempt, parent.attempt
        ));
    }
    if active >= max_concurrent {
        return Err(format!(
            "concurrency cap reached: orchestrator {} has {active} active workers (max {max_concurrent}); if the user explicitly asked for more, run `hc-handoffs limits {} --max-concurrent N`",
            parent.attempt, parent.attempt
        ));
    }
    Ok(())
}

pub fn plan_start(
    hc: &Hc,
    ledger: &Ledger,
    doc_path: &str,
    kind: &str,
    cwd: Option<&str>,
    name: Option<&str>,
    attempt: Option<&str>,
    native_args: &[String],
    model: Option<&str>,
) -> Result<Plan, String> {
    let validation = handoff::validate(doc_path);
    if !validation.ok {
        return Err(format!(
            "invalid handoff document:\n  - {}",
            validation.errors.join("\n  - ")
        ));
    }
    let adapter = agents::get_adapter(kind).ok_or_else(|| {
        format!(
            "kind {kind:?}: supported kinds are {}",
            agents::kinds().join(", ")
        )
    })?;
    let cwd_abs = resolve_cwd(cwd)?;
    let slug = slug_for_doc(Path::new(&validation.path));
    let date = date_digits_from(&validation.date);
    let (attempt, name) =
        allocate_identity(hc, ledger, adapter.kind, &slug, &date, name, attempt, None)?;
    let doc_canon = Path::new(&validation.path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&validation.path));
    let prompt = if adapter.kind == "laya" {
        crate::laya::plan(&doc_canon, native_args)?
    } else {
        handoff::prompt_for(&doc_canon)
    };
    let labels = labels_for(&cwd_abs, &attempt, "worker", None);
    Ok(Plan {
        attempt,
        name,
        kind: adapter.kind.to_string(),
        cwd: cwd_abs.to_string_lossy().to_string(),
        handoff_doc: doc_canon.to_string_lossy().to_string(),
        prompt,
        labels,
        native_args: native_args.to_vec(),
        validation,
        role: "worker".to_string(),
        parent: None,
        model: normalize_model(model),
    })
}

pub fn plan_orchestrator(
    hc: &Hc,
    ledger: &Ledger,
    doc_path: Option<&str>,
    kind: &str,
    cwd: Option<&str>,
    name: Option<&str>,
    attempt: Option<&str>,
    native_args: &[String],
    model: Option<&str>,
    task: Option<&str>,
) -> Result<Plan, String> {
    let adapter = agents::get_adapter(kind).ok_or_else(|| {
        format!(
            "kind {kind:?}: supported kinds are {}",
            agents::kinds().join(", ")
        )
    })?;
    if adapter.kind == "laya" {
        return Err("Laya is a decision worker only".into());
    }
    let (validation, doc_canon, slug, date) = if let Some(doc) = doc_path {
        let validation = handoff::validate(doc);
        if !validation.ok {
            return Err(format!(
                "invalid handoff document:\n  - {}",
                validation.errors.join("\n  - ")
            ));
        }
        let canonical = Path::new(&validation.path)
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from(&validation.path));
        let slug = slug_for_doc(Path::new(&validation.path));
        let date = date_digits_from(&validation.date);
        (validation, Some(canonical), slug, date)
    } else {
        (
            Validation {
                path: String::new(),
                ok: true,
                errors: Vec::new(),
                warnings: Vec::new(),
                title: String::new(),
                date: String::new(),
                size: 0,
            },
            None,
            "orchestrator".to_string(),
            Utc::now().format("%Y%m%d").to_string(),
        )
    };
    let cwd_abs = resolve_cwd(cwd)?;
    let (attempt, name) = allocate_identity(
        hc,
        ledger,
        adapter.kind,
        &slug,
        &date,
        name,
        attempt,
        Some("orch"),
    )?;
    let prompt = handoff::orchestrator_prompt(&attempt, doc_canon.as_deref(), task);
    let labels = labels_for(&cwd_abs, &attempt, "orchestrator", None);
    let handoff_doc = doc_canon
        .as_ref()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(Plan {
        attempt,
        name,
        kind: adapter.kind.to_string(),
        cwd: cwd_abs.to_string_lossy().to_string(),
        handoff_doc,
        prompt,
        labels,
        native_args: native_args.to_vec(),
        validation,
        role: "orchestrator".to_string(),
        parent: None,
        model: normalize_model(model),
    })
}

pub fn plan_spawn(
    hc: &Hc,
    ledger: &Ledger,
    orchestrator_target: &str,
    doc_path: &str,
    kind: &str,
    cwd: Option<&str>,
    name: Option<&str>,
    attempt: Option<&str>,
    native_args: &[String],
    model: Option<&str>,
    slice: Option<&str>,
) -> Result<Plan, String> {
    let parent = ledger
        .find(orchestrator_target)
        .ok_or_else(|| format!("unknown orchestrator {orchestrator_target:?}"))?;
    if !parent.is_orchestrator() {
        return Err(format!("{orchestrator_target:?} is not an orchestrator"));
    }
    if parent.closed {
        return Err("orchestrator is closed".to_string());
    }
    check_worker_caps(ledger, &parent.attempt)?;
    let validation = handoff::validate(doc_path);
    if !validation.ok {
        return Err(format!(
            "invalid handoff document:\n  - {}",
            validation.errors.join("\n  - ")
        ));
    }
    let adapter = agents::get_adapter(kind).ok_or_else(|| {
        format!(
            "kind {kind:?}: supported kinds are {}",
            agents::kinds().join(", ")
        )
    })?;
    let cwd_choice = cwd.or(parent.cwd.as_deref());
    let cwd_abs = resolve_cwd(cwd_choice)?;
    let slug = slug_for_doc(Path::new(&validation.path));
    let date = date_digits_from(&validation.date);
    let (attempt, name) =
        allocate_identity(hc, ledger, adapter.kind, &slug, &date, name, attempt, None)?;
    let doc_canon = Path::new(&validation.path)
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from(&validation.path));
    let prompt = if adapter.kind == "laya" {
        crate::laya::plan(&doc_canon, native_args)?
    } else {
        handoff::worker_prompt(&doc_canon, slice)
    };
    let labels = labels_for(&cwd_abs, &attempt, "worker", Some(&parent.attempt));
    Ok(Plan {
        attempt,
        name,
        kind: adapter.kind.to_string(),
        cwd: cwd_abs.to_string_lossy().to_string(),
        handoff_doc: doc_canon.to_string_lossy().to_string(),
        prompt,
        labels,
        native_args: native_args.to_vec(),
        validation,
        role: "worker".to_string(),
        parent: Some(parent.attempt),
        model: normalize_model(model),
    })
}

pub fn promote(
    hc: &Hc,
    ledger: &Ledger,
    terminal_arg: Option<&str>,
    name: Option<&str>,
    kind: Option<&str>,
    cwd: Option<&str>,
    model: Option<&str>,
) -> Result<Value, String> {
    let env_terminal = std::env::var("HC_TERMINAL_ID")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let terminal_id = terminal_arg.map(|s| s.to_string()).or(env_terminal);
    let term: Option<Terminal> = match terminal_id.as_deref() {
        Some(t) => match hc.get(t) {
            Ok(term) => Some(term),
            Err(err) if terminal_arg.is_some() => return Err(format!("terminal {t:?}: {err}")),
            Err(_) => None,
        },
        None => None,
    };
    let inferred_kind = term
        .as_ref()
        .and_then(|t| t.status.as_ref())
        .and_then(|s| s.app.as_deref())
        .and_then(|app| agents::adapter_for_app(Some(app)).map(|a| a.kind.to_string()));
    let kind_raw = kind
        .map(|k| k.to_string())
        .or(inferred_kind)
        .unwrap_or_else(|| "cmd".to_string());
    let adapter = agents::get_adapter(&kind_raw).ok_or_else(|| {
        format!(
            "kind {kind_raw:?}: supported kinds are {}",
            agents::kinds().join(", ")
        )
    })?;
    if adapter.kind == "laya" {
        return Err("Laya is a decision worker only".into());
    }
    let cwd_abs = if let Some(c) = cwd {
        resolve_cwd(Some(c))?
    } else if let Some(t) = &term {
        resolve_cwd(t.cwd.as_deref())?
    } else {
        resolve_cwd(None)?
    };
    let slug = name
        .map(|n| {
            let cleaned: String = n
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect();
            let trimmed = cleaned.trim_matches('-').to_string();
            if trimmed.is_empty() {
                "orchestrator".to_string()
            } else {
                trimmed
            }
        })
        .unwrap_or_else(|| "orchestrator".to_string());
    let date = Utc::now().format("%Y%m%d").to_string();
    let (attempt, name) = allocate_identity(
        hc,
        ledger,
        adapter.kind,
        &slug,
        &date,
        name,
        None,
        Some("orch"),
    )?;
    let term_addr = term.as_ref().map(|t| t.address.clone());
    let term_name = term
        .as_ref()
        .and_then(|t| t.name.clone())
        .unwrap_or_else(|| name.clone());
    let model_norm = normalize_model(model);
    let mut created = Map::new();
    created.insert("name".to_string(), json!(name));
    created.insert("kind".to_string(), json!(adapter.kind));
    created.insert("terminal".to_string(), json!(term_addr));
    created.insert("terminal_name".to_string(), json!(term_name));
    created.insert(
        "cwd".to_string(),
        json!(cwd_abs.to_string_lossy().to_string()),
    );
    created.insert("handoff_doc".to_string(), json!(""));
    created.insert("prompt".to_string(), Value::Null);
    created.insert("role".to_string(), json!("orchestrator"));
    created.insert("parent".to_string(), Value::Null);
    created.insert("model".to_string(), json!(model_norm));
    created.insert("created_terminal".to_string(), json!(false));
    created.insert("adopted".to_string(), json!(true));
    ledger.append("created", &attempt, created)?;
    append_phase(ledger, &attempt, "working", "promoted session", None, None)?;
    Ok(json!({
        "attempt": attempt,
        "orchestrator": attempt,
        "name": name,
        "role": "orchestrator",
        "kind": adapter.kind,
        "model": model_norm,
        "terminal": term_addr,
        "terminal_name": term_name,
        "cwd": cwd_abs.to_string_lossy().to_string(),
        "max_concurrent": 5,
        "max_total": 5,
    }))
}

pub fn start(hc: &Hc, ledger: &Ledger, cfg: &Config, plan: &Plan) -> Result<Value, String> {
    let adapter =
        agents::get_adapter(&plan.kind).ok_or_else(|| format!("unsupported kind {}", plan.kind))?;
    if ledger.exists(&plan.attempt) {
        return Err(format!("attempt {} is already in the ledger", plan.attempt));
    }
    if plan.role == "worker" {
        if let Some(parent) = &plan.parent {
            check_worker_caps(ledger, parent)?;
        }
    }
    let baseline: Vec<String> = transcripts::candidate_files(&adapter.kind, &plan.cwd)
        .into_iter()
        .map(|c| c.path.to_string_lossy().to_string())
        .collect();
    let (argv, transcript) = if plan.kind == "laya" {
        let (argv, path) = crate::laya::launch(Path::new(&plan.handoff_doc), plan.model.as_deref())?;
        (argv, Some(path))
    } else {
        (adapter.launch_argv(&plan.native_args, plan.model.as_deref()), None)
    };
    let term = hc
        .run_terminal(&plan.name, &plan.cwd, &plan.labels, &argv, transcript.is_none())
        .map_err(|e| format!("starting {}: {e}", adapter.display_name))?;
    let mut created = Map::new();
    created.insert("name".to_string(), json!(plan.name));
    created.insert("kind".to_string(), json!(plan.kind));
    created.insert("terminal".to_string(), json!(term.address));
    created.insert("terminal_name".to_string(), json!(plan.name));
    created.insert("cwd".to_string(), json!(plan.cwd));
    created.insert("handoff_doc".to_string(), json!(plan.handoff_doc));
    created.insert("prompt".to_string(), json!(plan.prompt));
    created.insert("role".to_string(), json!(plan.role));
    created.insert("parent".to_string(), json!(plan.parent));
    created.insert("model".to_string(), json!(plan.model));
    if let Some(path) = transcript {
        created.insert("transcript".into(), json!(path));
    } else {
        created.insert("transcript_baseline".to_string(), json!(baseline));
    }
    created.insert("created_terminal".to_string(), json!(true));
    created.insert("adopted".to_string(), json!(false));
    ledger.append("created", &plan.attempt, created)?;
    if let Err(err) = move_workspace_under_parent(hc, ledger, plan) {
        eprintln!("hc-handoffs: workspace order: {err}");
    }

    let deadline = Instant::now() + Duration::from_secs_f64(cfg.launch_timeout_s.max(0.2));
    let mut entry = ledger.entry(&plan.attempt).unwrap();
    while Instant::now() < deadline {
        entry = refresh_entry(hc, ledger, cfg, &plan.attempt)?;
        if entry.prompted_at.is_some() {
            break;
        }
        if entry.phase == "startup_blocked" && entry.detail.contains("blocked") {
            break;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    let prompted = entry.prompted_at.is_some();
    let note = if prompted {
        String::new()
    } else {
        let hint = format!(
            "not prompted yet: {}; answer any startup prompt in terminal {} (space/tab labels were set), then `hc-handoffs prompt {}`",
            entry.detail, term.address, plan.attempt
        );
        if entry.phase != "startup_blocked" {
            append_phase(
                ledger,
                &plan.attempt,
                "startup_blocked",
                &hint,
                entry.status.as_deref(),
                None,
            )?;
            entry = ledger.entry(&plan.attempt).unwrap_or(entry);
        }
        hint
    };
    Ok(json!({
        "attempt": plan.attempt,
        "name": plan.name,
        "kind": plan.kind,
        "terminal": term.address,
        "terminal_name": plan.name,
        "cwd": plan.cwd,
        "handoff_doc": plan.handoff_doc,
        "role": plan.role,
        "parent": plan.parent,
        "model": plan.model,
        "prompted": prompted,
        "phase": entry.phase,
        "note": note,
    }))
}

pub fn adopt(
    hc: &Hc,
    ledger: &Ledger,
    cfg: &Config,
    target: &str,
    doc: Option<&str>,
    attempt: Option<&str>,
    since: Option<&str>,
) -> Result<Entry, String> {
    let term = hc.get(target).map_err(|e| e.to_string())?;
    let app = term.status.as_ref().and_then(|s| s.app.as_deref());
    let adapter = agents::adapter_for_app(app).ok_or_else(|| {
        format!(
            "unsupported agent {:?}; supported: {}",
            app.unwrap_or("unknown"),
            agents::kinds().join(", ")
        )
    })?;
    let live_name = term.name.clone().unwrap_or_else(|| target.to_string());
    let validation = if let Some(d) = doc {
        let v = handoff::validate(d);
        if !v.ok {
            return Err(format!(
                "invalid handoff document:\n  - {}",
                v.errors.join("\n  - ")
            ));
        }
        Some(v)
    } else {
        None
    };
    let attempt_re = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$").unwrap();
    let attempt = if let Some(a) = attempt {
        if !attempt_re.is_match(a) {
            return Err(format!("invalid attempt id: {a:?}"));
        }
        if ledger.exists(a) {
            return Err(format!("attempt {a} is already in the ledger"));
        }
        a.to_string()
    } else {
        let slug = validation
            .as_ref()
            .map(|v| slug_for_doc(Path::new(&v.path)))
            .unwrap_or_else(|| clean_id(&live_name));
        let date = validation
            .as_ref()
            .map(|v| date_digits_from(&v.date))
            .unwrap_or_else(|| Utc::now().format("%Y%m%d").to_string());
        ledger.next_attempt(&slug, &date)
    };
    let prompt = validation
        .as_ref()
        .map(|v| handoff::prompt_for(Path::new(&v.path)));
    let mut created = Map::new();
    created.insert("name".to_string(), json!(live_name));
    created.insert("kind".to_string(), json!(adapter.kind));
    created.insert("terminal".to_string(), json!(term.address));
    created.insert("terminal_name".to_string(), json!(live_name));
    created.insert("cwd".to_string(), json!(term.cwd));
    created.insert(
        "handoff_doc".to_string(),
        json!(validation.as_ref().map(|v| v.path.clone())),
    );
    created.insert("prompt".to_string(), json!(prompt));
    created.insert("created_terminal".to_string(), json!(false));
    created.insert("adopted".to_string(), json!(true));
    ledger.append("created", &attempt, created)?;
    let mut pm = Map::new();
    if let Some(s) = since {
        pm.insert("ts".to_string(), json!(s));
    }
    ledger.append("prompted", &attempt, pm)?;
    refresh_entry(hc, ledger, cfg, &attempt)
}

pub fn refresh_all(hc: &Hc, ledger: &Ledger, cfg: &Config) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for e in ledger.open_entries() {
        let before = e.phase.clone();
        match refresh_entry(hc, ledger, cfg, &e.attempt) {
            Ok(after) => {
                out.push(json!({
                    "attempt": after.attempt,
                    "phase": after.phase,
                    "changed": after.phase != before,
                }));
            }
            Err(err) => {
                out.push(
                    json!({"attempt": e.attempt, "phase": e.phase, "changed": false, "error": err}),
                );
            }
        }
    }
    Ok(out)
}

pub fn transcript_for(
    hc: &Hc,
    ledger: &Ledger,
    target: Option<&str>,
) -> Result<(Option<Entry>, PathBuf, Transcript), String> {
    let entry = match target {
        Some(t) => ledger.find(t),
        None => ledger.entries().into_iter().last(),
    };
    if let Some(e) = entry {
        let adapter = agents::get_adapter(&e.kind)
            .ok_or_else(|| format!("no adapter for kind {}", e.kind))?;
        let term = e.terminal.as_deref().and_then(|t| hc.get(t).ok());
        let cwd = term
            .as_ref()
            .and_then(|t| t.cwd.clone())
            .or_else(|| e.cwd.clone());
        let since = e.prompted_at.as_deref().or(e.created_at.as_deref());
        if let Some(path) = e
            .transcript
            .as_ref()
            .map(PathBuf::from)
            .filter(|p| p.is_file())
        {
            let tr = adapter.parse_path(&path);
            return Ok((Some(e), path, tr));
        }
        if let Some(path) = adapter.find_path(cwd.as_deref(), since) {
            let tr = adapter.parse_path(&path);
            return Ok((Some(e), path, tr));
        }
        // live fallback: cwd might differ from ledger
        if let Some(t) = &term {
            let adapter2 = agents::get_adapter(&e.kind).unwrap();
            if let Some(p) = adapter2.find_path(t.cwd.as_deref(), None) {
                let tr = adapter2.parse_path(&p);
                return Ok((Some(e), p, tr));
            }
        }
        return Err(format!(
            "no transcript found for {:?}",
            target.unwrap_or("latest hand-off")
        ));
    }
    let t = target.ok_or_else(|| "no hand-off to read".to_string())?;
    let term = hc.get(t).map_err(|e| e.to_string())?;
    let app = term.status.as_ref().and_then(|s| s.app.as_deref());
    let adapter = agents::adapter_for_app(app).ok_or_else(|| "unsupported agent".to_string())?;
    let path = adapter
        .find_path(term.cwd.as_deref(), None)
        .ok_or_else(|| format!("no transcript found for {target:?}"))?;
    let tr = adapter.parse_path(&path);
    Ok((None, path, tr))
}

pub fn reply(hc: &Hc, ledger: &Ledger, target: Option<&str>) -> Result<Value, String> {
    let (entry, path, tr) = transcript_for(hc, ledger, target)?;
    let last = tr
        .last_reply
        .clone()
        .ok_or_else(|| format!("no reply in transcript {}", path.display()))?;
    if last.text.trim().is_empty() {
        return Err(format!("no reply in transcript {}", path.display()));
    }
    let source = format!(
        "transcript {} ({})",
        path.display(),
        last.t.as_deref().unwrap_or("?")
    );
    Ok(json!({
        "attempt": entry.as_ref().map(|e| e.attempt.clone()),
        "source": source,
        "reply": last.text,
        "t": last.t,
    }))
}

pub fn usage_json(hc: &Hc, ledger: &Ledger, target: Option<&str>) -> Result<Value, String> {
    let (_, _, tr) = transcript_for(hc, ledger, target)?;
    serde_json::to_value(tr).map_err(|e| e.to_string())
}

fn delivered_handoff(entry: &Entry, transcript: &Transcript) -> Option<String> {
    if !reply_after_prompt(entry, transcript)
        || transcripts::limit_hit(transcript).is_some()
        || transcript.error.is_some()
    {
        return None;
    }
    let started = parse_time(
        entry
            .prompted_at
            .as_deref()
            .or(entry.created_at.as_deref())?,
    )?;
    let input = entry
        .handoff_doc
        .as_deref()
        .and_then(|path| Path::new(path).canonicalize().ok());
    let reply = &transcript.last_reply.as_ref()?.text;
    let paths = Regex::new(r#"(/[a-zA-Z0-9_./-]+\.md)\b"#).ok()?;
    let document = paths.find_iter(reply).find_map(|m| {
        let path = Path::new(m.as_str()).canonicalize().ok()?;
        if input.as_ref() == Some(&path) || crate::util::file_mtime(&path)? < started {
            return None;
        }
        let validation = handoff::validate(path.to_str()?);
        validation.ok.then_some(validation.path)
    });
    document
}

#[cfg(test)]
mod close_tests {
    use super::*;

    #[test]
    fn closing_requires_a_new_validated_handoff_and_no_transcript_error() {
        let path =
            std::env::temp_dir().join(format!("hc-handoffs-close-test-{}.md", std::process::id()));
        std::fs::write(&path, "# 2026-12-16 12:00 UTC\n\nThese claims may have changed. Check state before acting.\n\n## Suggested skills\n- handoffs\n").unwrap();
        let entry = Entry {
            prompted_at: Some((Utc::now() - ChronoDuration::seconds(30)).to_rfc3339()),
            ..Entry::default()
        };
        let mut transcript = Transcript {
            last_reply: Some(transcripts::Reply {
                text: "Usage limit reached.".into(),
                t: Some(now_iso()),
            }),
            ..Transcript::default()
        };
        assert!(delivered_handoff(&entry, &transcript).is_none());
        transcript.last_reply.as_mut().unwrap().text = format!("Handoff: `{}`", path.display());
        assert_eq!(
            delivered_handoff(&entry, &transcript).as_deref(),
            path.canonicalize().unwrap().to_str()
        );
        let original_input = Entry {
            handoff_doc: Some(path.display().to_string()),
            ..entry.clone()
        };
        assert!(delivered_handoff(&original_input, &transcript).is_none());
        transcript.error = Some(json!({"kind": "usage_limit_exceeded"}));
        assert!(delivered_handoff(&entry, &transcript).is_none());
        std::fs::remove_file(path).unwrap();
    }
}

pub fn close_finished(
    hc: &Hc,
    ledger: &Ledger,
    yes: bool,
    orchestrator: Option<&str>,
) -> Result<Value, String> {
    let scope_id = orchestrator.map(|target| {
        ledger
            .find(target)
            .map(|e| e.attempt)
            .unwrap_or_else(|| target.to_string())
    });
    let mut candidates = Vec::new();
    let mut results = Vec::new();
    for entry in ledger.open_entries().into_iter().filter(|e| {
        e.role != "orchestrator"
            && e.phase == "completed"
            && e.created_terminal
            && !e.adopted
            && scope_id
                .as_deref()
                .is_none_or(|s| e.parent.as_deref() == Some(s))
    }) {
        let Some(id) = entry.terminal.as_deref() else {
            continue;
        };
        let Some(adapter) = agents::get_adapter(&entry.kind) else {
            continue;
        };
        let Ok(term) = hc.get(id) else { continue };
        let ready = if entry.kind == "laya" {
            term.state.as_deref() == Some("finished") && term.exit_code == Some(0)
        } else {
            term.status.as_ref().is_some_and(|status| {
                adapter.matches_app(status.app.as_deref())
                    && matches!(status.state.as_deref(), Some("idle" | "done"))
            })
        };
        if term.labels.get("hc_handoffs") != Some(&entry.attempt) || !ready {
            continue;
        }
        let Some(transcript) = entry
            .transcript
            .as_deref()
            .map(|p| adapter.parse_path(Path::new(p)))
        else {
            continue;
        };
        let Some(document) = delivered_handoff(&entry, &transcript) else {
            continue;
        };
        if !yes {
            candidates.push(json!({"attempt": entry.attempt, "name": entry.name, "terminal": id, "handoff": document}));
            continue;
        }
        let removal = if term.state.as_deref() == Some("finished") {
            hc.rm(id)
        } else {
            hc.kill(id).and_then(|()| hc.rm(id))
        };
        if let Err(error) = removal {
            results.push(json!({"attempt": entry.attempt, "result": "refused", "reason": error.to_string(), "terminal": id}));
            continue;
        }
        append_phase(
            ledger,
            &entry.attempt,
            "closed",
            &format!("terminal {id} closed"),
            None,
            None,
        )?;
        results.push(json!({"attempt": entry.attempt, "result": "closed", "terminal": id, "handoff": document}));
    }
    Ok(json!({"candidates": candidates, "closed": results}))
}

pub fn jump(hc: &Hc, ledger: &Ledger) -> Result<Option<Entry>, String> {
    let _ = hc;
    let mut entries: Vec<Entry> = ledger
        .open_entries()
        .into_iter()
        .filter(|e| {
            e.terminal.is_some() && !matches!(e.phase.as_str(), "working" | "prompted" | "created")
        })
        .collect();
    entries.sort_by_key(|e| {
        (
            phase_priority(&e.phase),
            e.phase_ts.clone().unwrap_or_default(),
        )
    });
    Ok(entries.into_iter().next())
}

pub fn orchestrator_limits(
    ledger: &Ledger,
    target: &str,
    max_concurrent: Option<u32>,
    max_total: Option<u32>,
) -> Result<Value, String> {
    let entry = ledger
        .find(target)
        .ok_or_else(|| format!("unknown orchestrator {target:?}"))?;
    if !entry.is_orchestrator() {
        return Err(format!("{target:?} is not an orchestrator"));
    }
    if max_concurrent.is_none() && max_total.is_none() {
        return Err("pass --max-concurrent and/or --max-total".to_string());
    }
    let mc = max_concurrent
        .map(|v| v.clamp(1, 128))
        .unwrap_or_else(|| entry.max_concurrent_effective());
    let mt = max_total
        .map(|v| v.clamp(1, 256))
        .unwrap_or_else(|| entry.max_total_effective());
    let mut fields = Map::new();
    fields.insert("max_concurrent".to_string(), json!(mc));
    fields.insert("max_total".to_string(), json!(mt));
    ledger.append("limits", &entry.attempt, fields)?;
    Ok(json!({
        "orchestrator": entry.attempt,
        "max_concurrent": mc,
        "max_total": mt,
    }))
}

pub fn reconnect_worker(
    hc: &Hc,
    ledger: &Ledger,
    attempt: &str,
    address: &str,
) -> Result<Value, String> {
    let _guard = ledger.spawn_lock()?;
    let worker = ledger
        .entry(attempt)
        .ok_or_else(|| format!("unknown worker {attempt:?}"))?;
    let parent = worker
        .parent
        .as_deref()
        .ok_or("worker has no orchestrator")?;
    let transcript = worker
        .transcript
        .as_deref()
        .ok_or("worker has no recorded transcript")?;
    if worker.role != "worker"
        || !worker.closed
        || worker.prompted_at.is_none()
        || address.contains('/')
    {
        return Err("expected a closed, previously prompted worker and a local terminal".into());
    }
    let raw = hc
        .run_json(&["get".into(), address.into(), "--json".into()])
        .map_err(|error| error.to_string())?;
    let term: Terminal = serde_json::from_value(raw.clone()).map_err(|error| error.to_string())?;
    let adapter = agents::get_adapter(&worker.kind).ok_or("worker agent is unsupported")?;
    let app = term
        .status
        .as_ref()
        .and_then(|status| status.app.as_deref());
    let saved_session = raw["argv"].as_array().is_some_and(|argv| {
        argv.windows(2).any(|pair| {
            pair[0].as_str() == Some("--session") && pair[1].as_str() == Some(transcript)
        })
    });
    if term.address != address
        || term.state.as_deref() != Some("live")
        || !adapter.matches_app(app)
        || term.labels.get("hc_role").map(String::as_str) != Some("worker")
        || term.labels.get("hc_handoffs").map(String::as_str) != Some(attempt)
        || term.labels.get("hc_orchestrator").map(String::as_str) != Some(parent)
        || !saved_session
    {
        return Err("the terminal does not match the recorded worker session".into());
    }
    ledger.append(
        "worker_reconnected",
        attempt,
        Map::from_iter([("terminal".to_string(), json!(address))]),
    )?;
    Ok(json!({"worker": attempt, "terminal": address}))
}

pub fn notify_when_done(
    ledger: &Ledger,
    target: &str,
    selected: &[String],
) -> Result<Value, String> {
    let _guard = ledger.spawn_lock()?;
    let orchestrator = ledger
        .find(target)
        .ok_or_else(|| format!("unknown orchestrator {target:?}"))?;
    if !orchestrator.is_orchestrator() || orchestrator.closed || orchestrator.terminal.is_none() {
        return Err("completion notifications require an open orchestrator terminal".into());
    }
    let workers: Vec<_> = ledger
        .entries()
        .into_iter()
        .filter(|worker| {
            worker.parent.as_deref() == Some(&orchestrator.attempt)
                && !worker.closed
                && !orchestrator.notified_workers.contains(&worker.attempt)
                && (selected.is_empty() || selected.contains(&worker.attempt))
        })
        .map(|worker| worker.attempt)
        .collect();
    if workers.is_empty() {
        return Err("no new workers to watch".into());
    }
    if selected.iter().any(|attempt| !workers.contains(attempt)) {
        return Err(
            "all selected workers must be open, unnotified members of this orchestrator".into(),
        );
    }
    if orchestrator.pending_batch != workers {
        ledger.append(
            "batch_registered",
            &orchestrator.attempt,
            Map::from_iter([("workers".to_string(), json!(workers))]),
        )?;
    }
    Ok(json!({"orchestrator": orchestrator.attempt, "workers": workers}))
}

fn completed_batch(orchestrator: &Entry, entries: &[Entry]) -> Option<Vec<String>> {
    if orchestrator.pending_batch.is_empty() {
        return None;
    }
    orchestrator
        .pending_batch
        .iter()
        .map(|attempt| {
            let worker = entries.iter().find(|entry| &entry.attempt == attempt)?;
            if !matches!(worker.phase.as_str(), "completed" | "closed") {
                return None;
            }
            let adapter = agents::get_adapter(&worker.kind)?;
            let transcript = adapter.parse_path(Path::new(worker.transcript.as_deref()?));
            delivered_handoff(worker, &transcript)?;
            Some(worker.attempt.clone())
        })
        .collect()
}

fn notify_completed_batches(hc: &Hc, ledger: &Ledger) -> Result<(), String> {
    let entries = ledger.entries();
    if !entries.iter().any(|entry| !entry.pending_batch.is_empty()) {
        return Ok(());
    }
    let _guard = ledger.spawn_lock()?;
    let entries = ledger.entries();
    for orchestrator in entries
        .iter()
        .filter(|entry| entry.is_orchestrator() && !entry.closed)
    {
        let Some(workers) = completed_batch(orchestrator, &entries) else {
            continue;
        };
        let Some(id) = orchestrator.terminal.as_deref() else {
            continue;
        };
        let Ok(term) = hc.get(id) else { continue };
        let Some(status) = term.status.as_ref() else {
            continue;
        };
        let Some(adapter) = agents::get_adapter(&orchestrator.kind) else {
            continue;
        };
        let identity_matches = if orchestrator.adopted && !term.labels.contains_key("hc_handoffs") {
            term.name
                .as_ref()
                .is_none_or(|name| Some(name) == orchestrator.terminal_name.as_ref())
                && term.cwd == orchestrator.cwd
        } else {
            term.labels.get("hc_handoffs") == Some(&orchestrator.attempt)
                && term
                    .labels
                    .get("hc_role")
                    .is_some_and(|role| role == "orchestrator")
        };
        if !identity_matches
            || term.state.as_deref() != Some("live")
            || !matches!(status.state.as_deref(), Some("idle" | "done"))
            || !adapter.matches_app(status.app.as_deref())
        {
            continue;
        }
        let message = format!(
            "Handoffs: all {} workers in your batch delivered validated handoffs ({}). Collect their replies with hc-handoffs reply and continue the original task.",
            workers.len(), workers.join(", ")
        );
        // A finished, unseen turn reports "done". Core's guarded send only
        // accepts "idle", so use ordinary non-forced delivery for that state.
        let delivery = if status.state.as_deref() == Some("done") {
            hc.send(id, &message)
        } else {
            hc.send_if_idle(id, &message)
        };
        if let Err(error) = delivery {
            eprintln!("{}: batch notification: {error}", orchestrator.attempt);
            continue;
        }
        ledger.append("batch_notified", &orchestrator.attempt, Map::new())?;
        eprintln!(
            "{}: notified of {} completed workers",
            orchestrator.attempt,
            workers.len()
        );
    }
    Ok(())
}

pub fn wait_orchestrator(
    hc: &Hc,
    ledger: &Ledger,
    cfg: &Config,
    target: &str,
    until: &str,
    timeout_s: f64,
) -> Result<Value, String> {
    let orch = ledger
        .find(target)
        .ok_or_else(|| format!("unknown orchestrator {target:?}"))?;
    if !orch.is_orchestrator() {
        return Err(format!("{target:?} is not an orchestrator"));
    }
    let until = until.to_ascii_lowercase();
    if until != "any" && until != "all" {
        return Err("--until must be any or all".to_string());
    }
    let deadline = if timeout_s > 0.0 {
        Some(Instant::now() + Duration::from_secs_f64(timeout_s))
    } else {
        None
    };
    let mut baseline: Option<HashMap<String, String>> = None;
    loop {
        let existing = ledger.entries();
        for e in existing.iter() {
            if e.role == "worker"
                && e.parent.as_deref() == Some(orch.attempt.as_str())
                && !e.closed
                && !is_final(&e.phase)
            {
                let _ = refresh_entry(hc, ledger, cfg, &e.attempt);
            }
        }
        let children: Vec<Entry> = ledger
            .entries()
            .into_iter()
            .filter(|e| e.role == "worker" && e.parent.as_deref() == Some(orch.attempt.as_str()))
            .collect();
        if baseline.is_none() {
            let mut map = HashMap::new();
            for e in children.iter() {
                map.insert(e.attempt.clone(), e.phase.clone());
            }
            baseline = Some(map);
        }
        let base = baseline.as_ref().unwrap();
        let mut changed: Vec<String> = Vec::new();
        let mut needs_human: Vec<String> = Vec::new();
        let mut news: Vec<String> = Vec::new();
        let mut active: usize = 0;
        for e in children.iter() {
            if base
                .get(&e.attempt)
                .map(|p| p != e.phase.as_str())
                .unwrap_or(true)
            {
                changed.push(e.attempt.clone());
            }
            let phase = e.phase.as_str();
            if matches!(
                phase,
                "startup_blocked" | "ready" | "needs_user" | "limited"
            ) {
                needs_human.push(e.attempt.clone());
            }
            if matches!(
                phase,
                "completed" | "gone" | "startup_blocked" | "ready" | "needs_user" | "limited"
            ) {
                news.push(e.attempt.clone());
            }
            if matches!(phase, "created" | "prompted" | "working") {
                active += 1;
            }
        }
        let workers: Vec<Value> = children.iter().map(entry_json).collect();
        let mut payload = json!({
            "orchestrator": orch.attempt,
            "until": until,
            "active": active,
            "workers": workers,
            "changed": changed,
            "needs_human": needs_human,
            "news": news,
        });
        let outcome: Option<&str> = if children.is_empty() {
            Some("no_workers")
        } else if until == "any" {
            if !needs_human.is_empty() {
                Some("attention")
            } else if !changed.is_empty() || !news.is_empty() {
                Some("changed")
            } else {
                None
            }
        } else if !needs_human.is_empty() {
            Some("attention")
        } else if active == 0 {
            Some("all_done")
        } else {
            None
        };
        if let Some(value) = outcome {
            payload["outcome"] = json!(value);
            return Ok(payload);
        }
        if let Some(deadline) = deadline {
            if Instant::now() >= deadline {
                payload["outcome"] = json!("timeout");
                return Ok(payload);
            }
        }
        std::thread::sleep(Duration::from_millis(cfg.poll_ms.min(400).max(100)));
    }
}

pub fn docs_json() -> Value {
    let docs = handoff::recent_docs(20, 14);
    json!({
        "docs": docs,
        "default_cwd": handoff::default_cwd(),
        "temp_dir": std::env::temp_dir().to_string_lossy(),
    })
}

fn pid_alive(pid: i32) -> bool {
    pid > 0 && std::path::Path::new(&format!("/proc/{pid}")).exists()
}

pub fn daemon(interval_ms: u64) -> Result<(), String> {
    let cfg = Config::default();
    let hc = Hc::new();
    let ledger = Ledger::new();
    std::fs::create_dir_all(ledger::state_dir()).map_err(|e| format!("state dir: {e}"))?;
    let lock_path = ledger::state_dir().join("daemon.lock");
    let mut acquired = false;
    for _ in 0..2 {
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                acquired = true;
                break;
            }
            Err(_) => {
                if let Ok(s) = std::fs::read_to_string(&lock_path) {
                    if let Ok(pid) = s.trim().parse::<i32>() {
                        if pid_alive(pid) {
                            return Err(format!("daemon already running (pid {pid})"));
                        }
                    }
                }
                let _ = std::fs::remove_file(&lock_path);
            }
        }
    }
    if !acquired {
        return Err("could not acquire daemon lock".to_string());
    }
    eprintln!("hc-handoffs daemon started (pid {})", std::process::id());
    loop {
        let entries = ledger.open_entries();
        for e in entries {
            match refresh_entry(&hc, &ledger, &cfg, &e.attempt) {
                Ok(after) => {
                    if after.phase != e.phase {
                        eprintln!("{}: {} -> {}", after.attempt, e.phase, after.phase);
                    }
                }
                Err(err) => eprintln!("{}: {err}", e.attempt),
            }
        }
        if let Err(error) = notify_completed_batches(&hc, &ledger) {
            eprintln!("batch notification: {error}");
        }
        std::thread::sleep(Duration::from_millis(interval_ms.max(100)));
    }
}

pub fn status_sort(entries: &mut [Entry]) {
    entries.sort_by_key(|e| {
        (
            phase_priority(&e.phase),
            e.phase_ts.clone().unwrap_or_default(),
        )
    });
}

pub fn entry_json(e: &Entry) -> Value {
    serde_json::to_value(e).unwrap_or(Value::Null)
}

pub fn live_names(hc: &Hc) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Ok(items) = hc.ls() {
        for t in items {
            if let Some(n) = t.name {
                out.insert(n);
            }
        }
    }
    out
}

pub fn _unused(_: &Adapter, _: &str) {
    let _ = vstr(&Value::Null, "x");
}
