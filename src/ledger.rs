use crate::util::{now_iso, vstr};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Entry {
    pub attempt: String,
    pub name: String,
    pub kind: String,
    pub terminal: Option<String>,
    pub terminal_name: Option<String>,
    pub cwd: Option<String>,
    pub handoff_doc: Option<String>,
    pub prompt: Option<String>,
    pub created_at: Option<String>,
    pub prompted_at: Option<String>,
    pub phase: String,
    pub detail: String,
    pub status: Option<String>,
    pub usage: Option<Value>,
    pub phase_ts: Option<String>,
    pub created_terminal: bool,
    pub adopted: bool,
    pub closed: bool,
    pub role: String,
    pub parent: Option<String>,
    pub model: Option<String>,
    pub transcript: Option<String>,
    pub transcript_baseline: Option<Vec<String>>,
    pub max_concurrent: Option<u32>,
    pub max_total: Option<u32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pending_batch: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notified_workers: Vec<String>,
}

impl Entry {
    pub fn is_orchestrator(&self) -> bool {
        self.role == "orchestrator"
    }

    pub fn max_concurrent_effective(&self) -> u32 {
        self.max_concurrent.unwrap_or(5).clamp(1, 128)
    }

    pub fn max_total_effective(&self) -> u32 {
        self.max_total.unwrap_or(5).clamp(1, 256)
    }
}

pub fn state_dir() -> PathBuf {
    if let Ok(v) = std::env::var("HC_HANDOFFS_STATE_DIR") {
        if !v.trim().is_empty() {
            return PathBuf::from(v);
        }
    }
    let base = std::env::var("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".to_string()))
                .join(".local/state")
        });
    base.join("hc-handoffs")
}

pub fn lock_path() -> PathBuf {
    state_dir().join("lock")
}

pub struct Ledger {
    pub path: PathBuf,
    lock_file: PathBuf,
}

impl Ledger {
    pub fn new() -> Self {
        let dir = state_dir();
        Ledger {
            path: dir.join("ledger.jsonl"),
            lock_file: dir.join("ledger.lock"),
        }
    }

    pub fn with_path(path: PathBuf) -> Self {
        let lock_file = path.with_extension("lock");
        Ledger { path, lock_file }
    }

    fn with_lock<T, F: FnOnce() -> Result<T, String>>(&self, f: F) -> Result<T, String> {
        if let Some(parent) = self.lock_file.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("state dir: {e}"))?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&self.lock_file)
            .map_err(|e| format!("lock file: {e}"))?;
        lock.lock_exclusive().map_err(|e| format!("lock: {e}"))?;
        let res = f();
        let _ = lock.unlock();
        res
    }

    pub fn spawn_lock(&self) -> Result<File, String> {
        let lock_path = self.path.with_extension("spawn.lock");
        if let Some(parent) = lock_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("state dir: {e}"))?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&lock_path)
            .map_err(|e| format!("spawn lock file: {e}"))?;
        lock.lock_exclusive()
            .map_err(|e| format!("spawn lock: {e}"))?;
        Ok(lock)
    }

    fn read_records(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let f = match File::open(&self.path) {
            Ok(f) => f,
            Err(_) => return out,
        };
        for line in BufReader::new(f).lines().flatten() {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                if v.is_object() && v.get("attempt").and_then(|x| x.as_str()).is_some() {
                    out.push(v);
                }
            }
        }
        out
    }

    pub fn append(
        &self,
        event_type: &str,
        attempt: &str,
        mut fields: Map<String, Value>,
    ) -> Result<(), String> {
        self.with_lock(|| {
            let recs = self.read_records();
            let seq = recs
                .iter()
                .filter_map(|r| r.get("seq").and_then(|x| x.as_u64()))
                .max()
                .unwrap_or(0)
                + 1;
            let ts = fields.remove("ts").unwrap_or_else(|| json!(now_iso()));
            let mut obj = Map::new();
            obj.insert("schema".to_string(), json!(1));
            obj.insert("seq".to_string(), json!(seq));
            obj.insert("type".to_string(), json!(event_type));
            obj.insert("attempt".to_string(), json!(attempt));
            obj.insert("ts".to_string(), ts);
            for (k, v) in fields {
                obj.insert(k, v);
            }
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("state dir: {e}"))?;
            }
            let mut f = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)
                .map_err(|e| format!("ledger open: {e}"))?;
            writeln!(f, "{}", Value::Object(obj)).map_err(|e| format!("ledger write: {e}"))?;
            f.flush().map_err(|e| format!("ledger flush: {e}"))?;
            Ok(())
        })
    }

    fn replay(attempt: &str, records: &[Value]) -> Entry {
        let mut e = Entry {
            attempt: attempt.to_string(),
            phase: "created".to_string(),
            role: "worker".to_string(),
            ..Default::default()
        };
        for r in records {
            let typ = r.get("type").and_then(|x| x.as_str()).unwrap_or("");
            let ts = vstr(r, "ts");
            match typ {
                "created" => {
                    e.name = vstr(r, "name").unwrap_or_default();
                    e.kind = vstr(r, "kind").unwrap_or_default();
                    e.terminal = vstr(r, "terminal");
                    e.terminal_name = vstr(r, "terminal_name");
                    e.cwd = vstr(r, "cwd");
                    e.handoff_doc = vstr(r, "handoff_doc");
                    e.prompt = vstr(r, "prompt");
                    e.role = vstr(r, "role").unwrap_or_else(|| "worker".to_string());
                    e.parent = vstr(r, "parent");
                    e.model = vstr(r, "model");
                    if e.kind == "laya" {
                        e.transcript = vstr(r, "transcript");
                        e.prompted_at = ts.clone();
                    }
                    if let Some(arr) = r.get("transcript_baseline").and_then(|v| v.as_array()) {
                        e.transcript_baseline = Some(
                            arr.iter()
                                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                                .collect(),
                        );
                    }
                    e.created_terminal = r
                        .get("created_terminal")
                        .and_then(|x| x.as_bool())
                        .unwrap_or(false);
                    e.adopted = r.get("adopted").and_then(|x| x.as_bool()).unwrap_or(false);
                    e.created_at = ts.clone();
                    e.phase = "created".to_string();
                    e.phase_ts = ts;
                }
                "prompted" => {
                    e.prompted_at = ts.clone();
                    if matches!(e.phase.as_str(), "created" | "startup_blocked" | "ready") {
                        e.phase = "prompted".to_string();
                        e.detail.clear();
                        e.phase_ts = ts;
                    }
                }
                "phase" => {
                    e.phase = vstr(r, "phase").unwrap_or_else(|| e.phase.clone());
                    e.detail = vstr(r, "detail").unwrap_or_default();
                    e.status = vstr(r, "status");
                    if r.get("usage").map(|u| !u.is_null()).unwrap_or(false) {
                        e.usage = r.get("usage").cloned();
                    }
                    e.phase_ts = ts;
                    if e.phase == "closed" {
                        e.closed = true;
                    }
                }
                "transcript" => {
                    e.transcript = vstr(r, "path");
                }
                "worker_reconnected" => {
                    e.terminal = vstr(r, "terminal");
                    e.closed = false;
                    e.phase = "prompted".to_string();
                    e.phase_ts = ts;
                    e.detail.clear();
                }
                "batch_registered" => {
                    e.pending_batch = r["workers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                }
                "batch_notified" => {
                    e.notified_workers.append(&mut e.pending_batch);
                }
                "limits" => {
                    e.max_concurrent = r
                        .get("max_concurrent")
                        .and_then(|x| x.as_u64())
                        .map(|x| x as u32);
                    e.max_total = r
                        .get("max_total")
                        .and_then(|x| x.as_u64())
                        .map(|x| x as u32);
                }
                _ => {}
            }
        }
        if e.role.is_empty() {
            e.role = "worker".to_string();
        }
        e
    }

    pub fn entries(&self) -> Vec<Entry> {
        let recs = self.read_records();
        let mut order: Vec<String> = Vec::new();
        let mut by: std::collections::HashMap<String, Vec<Value>> =
            std::collections::HashMap::new();
        for r in recs {
            let a = r
                .get("attempt")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if a.is_empty() {
                continue;
            }
            if !by.contains_key(&a) {
                order.push(a.clone());
            }
            by.entry(a).or_default().push(r);
        }
        order
            .into_iter()
            .filter_map(|a| by.get(&a).map(|rs| Self::replay(&a, rs)))
            .collect()
    }

    pub fn entry(&self, attempt: &str) -> Option<Entry> {
        let recs: Vec<Value> = self
            .read_records()
            .into_iter()
            .filter(|r| r.get("attempt").and_then(|x| x.as_str()) == Some(attempt))
            .collect();
        if recs.is_empty() {
            None
        } else {
            Some(Self::replay(attempt, &recs))
        }
    }

    pub fn find(&self, target: &str) -> Option<Entry> {
        let entries = self.entries();
        if let Some(e) = entries.iter().find(|e| e.attempt == target) {
            return Some(e.clone());
        }
        let tail = target.rsplit('/').next().unwrap_or(target);
        for e in entries.iter().rev() {
            if e.name == target {
                return Some(e.clone());
            }
            if let Some(t) = &e.terminal {
                if t == target || t == tail {
                    return Some(e.clone());
                }
            }
            if let Some(t) = &e.terminal_name {
                if t == target || t == tail {
                    return Some(e.clone());
                }
            }
        }
        None
    }

    pub fn open_entries(&self) -> Vec<Entry> {
        self.entries().into_iter().filter(|e| !e.closed).collect()
    }

    pub fn next_attempt(&self, slug: &str, date_digits: &str) -> String {
        let base_raw: String = slug
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_uppercase()
                } else {
                    '-'
                }
            })
            .collect();
        let trimmed = base_raw.trim_matches('-');
        let stem: String = if trimmed.is_empty() {
            "HANDOFF".to_string()
        } else {
            trimmed.chars().take(32).collect()
        };
        let existing: std::collections::HashSet<String> =
            self.entries().into_iter().map(|e| e.attempt).collect();
        let mut n = 1;
        loop {
            let cand = format!("{stem}-{date_digits}.a{n}");
            if !existing.contains(&cand) {
                return cand;
            }
            n += 1;
        }
    }

    pub fn exists(&self, attempt: &str) -> bool {
        self.entry(attempt).is_some()
    }
}

pub fn path_join(dir: &Path, name: &str) -> PathBuf {
    dir.join(name)
}
