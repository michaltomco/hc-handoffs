use crate::util::{file_mtime, vf64, vstr, vu64};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Reply {
    pub text: String,
    pub t: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Transcript {
    pub agent: String,
    pub file: String,
    pub model: Option<String>,
    pub last_reply: Option<Reply>,
    pub replies: Option<usize>,
    pub output_tokens: u64,
    pub input_tokens: u64,
    pub cached_input_tokens: Option<u64>,
    pub peak_context: Option<u64>,
    pub context_window: Option<u64>,
    pub cost_usd: Option<f64>,
    pub started: Option<String>,
    pub ended: Option<String>,
    pub wall_s: i64,
    pub limit: Option<Value>,
    pub error: Option<Value>,
}

pub fn tokens_summary(tr: &Transcript) -> String {
    let mut parts = vec![
        format!("{:.1}k out", tr.output_tokens as f64 / 1000.0),
        format!("{:.0} min", tr.wall_s.max(0) as f64 / 60.0),
    ];
    if let Some(p) = tr.peak_context {
        if p > 0 {
            parts.push(format!("peak {:.0}k", p as f64 / 1000.0));
        }
    }
    parts.join(" · ")
}

pub fn limit_summary(tr: &Transcript) -> String {
    let mut parts = Vec::new();
    if let Some(Value::Object(map)) = &tr.limit {
        for (w, v) in map {
            if let Some(p) = v.get("used_percent").and_then(|x| x.as_f64()) {
                parts.push(format!("{w} {p:.0}%"));
            }
        }
    }
    parts.join(" · ")
}

pub fn limit_hit(tr: &Transcript) -> Option<(String, i64)> {
    let now = Utc::now().timestamp();
    let mut full: Vec<(String, i64)> = Vec::new();
    if let Some(Value::Object(map)) = &tr.limit {
        for (w, v) in map {
            let used = v
                .get("used_percent")
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0);
            let resets = v.get("resets_at").and_then(|x| x.as_i64()).unwrap_or(0);
            if used >= 100.0 && resets > now {
                full.push((w.clone(), resets));
            }
        }
    }
    if let Some(Value::Object(err)) = &tr.error {
        if err.get("kind").and_then(|x| x.as_str()) == Some("usage_limit_exceeded") {
            if let Some(x) = full.into_iter().next() {
                return Some(x);
            }
            let max_reset = tr.limit.as_ref().and_then(|l| l.as_object()).and_then(|m| {
                m.values()
                    .filter_map(|v| v.get("resets_at").and_then(|x| x.as_i64()))
                    .max()
            });
            return Some(("limit".to_string(), max_reset.unwrap_or(0)));
        }
    }
    full.into_iter().next()
}

fn root(env: &str, default_rel: &str) -> PathBuf {
    if let Ok(v) = std::env::var(env) {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string())).join(default_rel)
}

fn iter_json(path: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    let f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return out,
    };
    let reader = BufReader::new(f);
    for line in reader.lines().flatten() {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v.is_object() {
                out.push(v);
            }
        }
    }
    out
}

fn first_json(path: &Path) -> Option<Value> {
    let f = File::open(path).ok()?;
    let mut reader = BufReader::new(f);
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v.is_object() {
                return Some(v);
            }
        }
    }
}

fn cwd_slug(cwd: &str) -> String {
    let trimmed = cwd.trim().trim_matches(|c| c == '/' || c == '\\');
    let mut out = String::new();
    for ch in trimmed.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
        } else {
            out.push('-');
        }
    }
    out
}

fn mtime(path: &Path) -> DateTime<Utc> {
    file_mtime(path).unwrap_or_else(Utc::now)
}

fn since_cutoff(since: Option<&str>) -> Option<DateTime<Utc>> {
    since
        .and_then(crate::util::parse_time)
        .map(|t| t - Duration::minutes(2))
}

fn recent_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.is_file()
                && p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.ends_with(".checkpoints.jsonl"))
                    .unwrap_or(false)
            {
                files.push(p);
            }
        }
    }
    files.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
    files
}

#[derive(Clone, Debug)]
pub struct Candidate {
    pub path: PathBuf,
    pub started: Option<DateTime<Utc>>,
    pub mtime: DateTime<Utc>,
}

pub fn candidate_files(kind: &str, cwd: &str) -> Vec<Candidate> {
    match kind {
        "cmd" => cmd_candidates(cwd),
        "codex" => codex_candidates(cwd),
        _ => Vec::new(),
    }
}

pub fn cmd_candidates(cwd: &str) -> Vec<Candidate> {
    let root = root("COMMANDCODE_PROJECTS", ".commandcode/projects");
    let slug = cwd_slug(cwd);
    let direct = root.join(&slug);
    let mut files = if direct.is_dir() {
        recent_files(&direct)
    } else {
        let mut all: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    all.extend(recent_files(&p));
                }
            }
        }
        all.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
        all.truncate(200);
        all
    };
    let mut out = Vec::new();
    for p in files.drain(..) {
        let first = match first_json(&p) {
            Some(v) => v,
            None => continue,
        };
        if vstr(&first, "type").as_deref() != Some("session") {
            continue;
        }
        if vstr(&first, "cwd").as_deref() != Some(cwd) {
            continue;
        }
        let started = vstr(&first, "timestamp").and_then(|s| crate::util::parse_time(&s));
        out.push(Candidate {
            mtime: mtime(&p),
            path: p,
            started,
        });
    }
    out
}

pub fn codex_candidates(cwd: &str) -> Vec<Candidate> {
    let root = root("CODEX_SESSIONS", ".codex/sessions");
    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(years) = std::fs::read_dir(&root) {
        for y in years.flatten() {
            if let Ok(months) = std::fs::read_dir(y.path()) {
                for mo in months.flatten() {
                    if let Ok(days) = std::fs::read_dir(mo.path()) {
                        for d in days.flatten() {
                            if let Ok(fs) = std::fs::read_dir(d.path()) {
                                for f in fs.flatten() {
                                    let p = f.path();
                                    if p.is_file()
                                        && p.file_name()
                                            .and_then(|n| n.to_str())
                                            .map(|n| {
                                                n.starts_with("rollout-") && n.ends_with(".jsonl")
                                            })
                                            .unwrap_or(false)
                                    {
                                        files.push(p);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    files.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
    files.truncate(200);
    let mut out = Vec::new();
    for p in files {
        let meta = match first_json(&p) {
            Some(v) => v,
            None => continue,
        };
        if vstr(&meta, "type").as_deref() != Some("session_meta") {
            continue;
        }
        let pl = meta.get("payload").cloned().unwrap_or(Value::Null);
        if vstr(&pl, "cwd").as_deref() != Some(cwd) {
            continue;
        }
        let started = vstr(&pl, "timestamp")
            .or_else(|| vstr(&meta, "timestamp"))
            .and_then(|s| crate::util::parse_time(&s));
        out.push(Candidate {
            mtime: mtime(&p),
            path: p,
            started,
        });
    }
    out
}

pub fn cmd_file(cwd: Option<&str>, since: Option<&str>) -> Option<PathBuf> {
    let cwd = cwd?;
    let root = root("COMMANDCODE_PROJECTS", ".commandcode/projects");
    let cutoff = since_cutoff(since);
    let slug = cwd_slug(cwd);
    let direct = root.join(&slug);
    let mut files = if direct.is_dir() {
        recent_files(&direct)
    } else {
        let mut all: Vec<PathBuf> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&root) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    all.extend(recent_files(&p));
                }
            }
        }
        all.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
        all.truncate(80);
        all
    };
    for p in files.drain(..) {
        let first = match first_json(&p) {
            Some(v) => v,
            None => continue,
        };
        if vstr(&first, "type").as_deref() != Some("session") {
            continue;
        }
        if vstr(&first, "cwd").as_deref() != Some(cwd) {
            continue;
        }
        let t = vstr(&first, "timestamp")
            .and_then(|s| crate::util::parse_time(&s))
            .unwrap_or_else(|| mtime(&p));
        if let Some(c) = cutoff {
            if t < c {
                continue;
            }
        }
        return Some(p);
    }
    None
}

pub fn codex_file(cwd: Option<&str>, since: Option<&str>) -> Option<PathBuf> {
    let cwd = cwd?;
    let root = root("CODEX_SESSIONS", ".codex/sessions");
    let cutoff = since_cutoff(since);
    let mut files: Vec<PathBuf> = Vec::new();
    if let Ok(years) = std::fs::read_dir(&root) {
        for y in years.flatten() {
            if let Ok(months) = std::fs::read_dir(y.path()) {
                for mo in months.flatten() {
                    if let Ok(days) = std::fs::read_dir(mo.path()) {
                        for d in days.flatten() {
                            if let Ok(fs) = std::fs::read_dir(d.path()) {
                                for f in fs.flatten() {
                                    let p = f.path();
                                    if p.is_file()
                                        && p.file_name()
                                            .and_then(|n| n.to_str())
                                            .map(|n| {
                                                n.starts_with("rollout-") && n.ends_with(".jsonl")
                                            })
                                            .unwrap_or(false)
                                    {
                                        files.push(p);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    files.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
    files.truncate(40);
    for p in files {
        let meta = match first_json(&p) {
            Some(v) => v,
            None => continue,
        };
        if vstr(&meta, "type").as_deref() != Some("session_meta") {
            continue;
        }
        let pl = meta.get("payload").cloned().unwrap_or(Value::Null);
        if vstr(&pl, "cwd").as_deref() != Some(cwd) {
            continue;
        }
        let t = vstr(&pl, "timestamp")
            .or_else(|| vstr(&meta, "timestamp"))
            .and_then(|s| crate::util::parse_time(&s));
        if let (Some(c), Some(t)) = (cutoff, t) {
            if t < c {
                continue;
            }
        }
        return Some(p);
    }
    None
}

fn stamp_string(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

pub fn cmd(path: &Path) -> Transcript {
    let recs = iter_json(path);
    let mut last: Option<Reply> = None;
    let mut model: Option<String> = None;
    let mut per: HashMap<String, [f64; 4]> = HashMap::new();
    let mut stamps: Vec<DateTime<Utc>> = Vec::new();
    for r in &recs {
        if let Some(ts) = vstr(r, "timestamp").and_then(|s| crate::util::parse_time(&s)) {
            stamps.push(ts);
        }
        if vstr(r, "type").as_deref() != Some("message") {
            continue;
        }
        let m = match r.get("message") {
            Some(Value::Object(o)) => o,
            _ => continue,
        };
        if m.get("role").and_then(|x| x.as_str()) != Some("assistant") {
            continue;
        }
        let mut texts: Vec<String> = Vec::new();
        if let Some(Value::Array(blocks)) = m.get("content") {
            for b in blocks {
                if b.get("type").and_then(|x| x.as_str()) == Some("text") {
                    if let Some(t) = b.get("text").and_then(|x| x.as_str()) {
                        if !t.trim().is_empty() {
                            texts.push(t.to_string());
                        }
                    }
                }
            }
        }
        if !texts.is_empty() {
            last = Some(Reply {
                text: texts.join("\n").trim().to_string(),
                t: vstr(r, "timestamp"),
            });
        }
        if let Some(md) = vstr(r, "model") {
            model = Some(md);
        }
        if let Some(u) = r.get("usage").filter(|v| v.is_object()) {
            let key = m
                .get("meta")
                .and_then(|x| vstr(x, "messageId"))
                .or_else(|| vstr(&Value::Object(m.clone()), "id"))
                .or_else(|| vstr(r, "id"))
                .unwrap_or_else(|| "unknown".to_string());
            let cur = per.entry(key).or_insert([0.0, 0.0, 0.0, 0.0]);
            cur[0] = cur[0].max(vu64(u, "inputTokens") as f64);
            cur[1] = cur[1].max((vu64(u, "cacheReadTokens") + vu64(u, "cacheWriteTokens")) as f64);
            cur[2] = cur[2].max(vu64(u, "outputTokens") as f64);
            cur[3] = cur[3].max(vf64(u, "costUsd"));
        }
    }
    let total_in: u64 = per.values().map(|v| (v[0] + v[1]) as u64).sum();
    let total_out: u64 = per.values().map(|v| v[2] as u64).sum();
    let peak = per
        .values()
        .map(|v| (v[0] + v[1]) as u64)
        .max()
        .unwrap_or(0);
    let cost = per.values().map(|v| v[3]).sum::<f64>();
    stamps.sort();
    let (t0, t1) = if stamps.is_empty() {
        (None, None)
    } else {
        (Some(stamps[0]), Some(*stamps.last().unwrap()))
    };
    Transcript {
        agent: "cmd".to_string(),
        file: path.to_string_lossy().to_string(),
        model,
        last_reply: last,
        replies: Some(per.len()),
        output_tokens: total_out,
        input_tokens: total_in,
        cached_input_tokens: None,
        peak_context: Some(peak),
        context_window: None,
        cost_usd: Some(cost),
        started: t0.map(stamp_string),
        ended: t1.map(stamp_string),
        wall_s: t0
            .zip(t1)
            .map(|(a, b)| (b - a).num_seconds().max(0))
            .unwrap_or(0),
        limit: None,
        error: None,
    }
}

pub fn codex(path: &Path) -> Transcript {
    let recs = iter_json(path);
    let mut last: Option<Reply> = None;
    let mut err: Option<Value> = None;
    let mut tokens: Option<Value> = None;
    let mut limits: Option<Value> = None;
    let mut model: Option<String> = None;
    let mut effort: Option<String> = None;
    let mut started: Option<String> = None;
    let mut stamps: Vec<DateTime<Utc>> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for r in &recs {
        let pl = r.get("payload").cloned().unwrap_or(Value::Null);
        let typ = if vstr(r, "type").as_deref() == Some("event_msg") {
            vstr(&pl, "type")
        } else {
            vstr(r, "type")
        };
        if let Some(ts) = vstr(r, "timestamp").and_then(|s| crate::util::parse_time(&s)) {
            stamps.push(ts);
        }
        if vstr(r, "type").as_deref() == Some("session_meta") {
            started = vstr(&pl, "timestamp").or_else(|| vstr(r, "timestamp"));
        } else if vstr(r, "type").as_deref() == Some("turn_context") {
            if let Some(m) = vstr(&pl, "model") {
                model = Some(m);
            }
            if let Some(e) = vstr(&pl, "effort") {
                effort = Some(e);
            }
        } else if typ.as_deref() == Some("token_count") {
            if let Some(info) = pl.get("info").filter(|v| v.is_object()) {
                if let Some(t) = info.get("total_token_usage").filter(|v| v.is_object()) {
                    let mut t = t.clone();
                    if let Some(cw) = info.get("model_context_window") {
                        if let Some(obj) = t.as_object_mut() {
                            obj.insert("context_window".to_string(), cw.clone());
                        }
                    }
                    tokens = Some(t);
                }
            }
            if let Some(l) = pl.get("rate_limits").filter(|v| v.is_object()) {
                limits = Some(l.clone());
            }
        } else if typ.as_deref() == Some("task_complete") {
            let e = pl.get("error");
            if let Some(msg) = pl.get("last_agent_message").and_then(|x| x.as_str()) {
                if !msg.is_empty() {
                    last = Some(Reply {
                        text: msg.to_string(),
                        t: vstr(r, "timestamp"),
                    });
                    err = None;
                }
            } else if let Some(e) = e {
                if e.is_object() {
                    err = Some(serde_json::json!({
                        "kind": vstr(e, "codex_error_info"),
                        "message": vstr(e, "message"),
                        "t": vstr(r, "timestamp"),
                    }));
                }
            }
        }
    }
    let lim = limits.map(|l| {
        let mut out = serde_json::Map::new();
        for (key, name) in [("primary", "5h"), ("secondary", "7d")] {
            if let Some(w) = l.get(key).filter(|v| v.is_object()) {
                out.insert(
                    name.to_string(),
                    serde_json::json!({
                        "used_percent": w.get("used_percent"),
                        "resets_at": w.get("resets_at"),
                        "window_minutes": w.get("window_minutes"),
                    }),
                );
            }
        }
        Value::Object(out)
    });
    stamps.sort();
    let mut dedup: Vec<DateTime<Utc>> = Vec::new();
    for s in stamps {
        let key = s.timestamp_millis().to_string();
        if seen.insert(key) {
            dedup.push(s);
        }
    }
    let (t0, t1) = if duplicate_len(&recs) > 0 && dedup.is_empty() {
        (None, None)
    } else if dedup.is_empty() {
        (started.as_deref().and_then(crate::util::parse_time), None)
    } else {
        (Some(dedup[0]), Some(*dedup.last().unwrap()))
    };
    let tokens_ref = tokens.clone().unwrap_or(Value::Null);
    let mut model_str = model.clone();
    if let (Some(m), Some(e)) = (model, effort) {
        if !e.is_empty() {
            model_str = Some(format!("{m} {e}"));
        }
    }
    Transcript {
        agent: "codex".to_string(),
        file: path.to_string_lossy().to_string(),
        model: model_str,
        last_reply: last,
        replies: None,
        output_tokens: vu64(&tokens_ref, "output_tokens"),
        input_tokens: vu64(&tokens_ref, "input_tokens"),
        cached_input_tokens: Some(vu64(&tokens_ref, "cached_input_tokens")),
        peak_context: None,
        context_window: tokens_ref.get("context_window").and_then(|x| x.as_u64()),
        cost_usd: None,
        started: t0.map(stamp_string).or(started),
        ended: t1.map(stamp_string),
        wall_s: t0
            .zip(t1)
            .map(|(a, b)| (b - a).num_seconds().max(0))
            .unwrap_or(0),
        limit: lim,
        error: err,
    }
}

fn duplicate_len(v: &[Value]) -> usize {
    v.len()
}

pub fn parse_cmd(path: &Path) -> Transcript {
    cmd(path)
}
pub fn parse_codex(path: &Path) -> Transcript {
    codex(path)
}
