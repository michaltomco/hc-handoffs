mod agents;
mod core;
mod handoff;
mod hc;
mod ledger;
mod laya;
mod transcripts;
mod util;

use clap::{Parser, Subcommand};
use hc::Hc;
use ledger::Ledger;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
#[command(
    name = "hc-handoffs",
    version,
    about = "Watched hand-offs for herdr-core (hc)"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Validate a Matt-style handoff document
    Validate {
        doc: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Start an agent in herdr-core from a handoff document
    Start {
        /// handoff Markdown document in the temp directory
        #[arg(long = "doc", value_name = "DOC")]
        doc_opt: Option<PathBuf>,
        #[arg(value_name = "DOC_POS")]
        doc_pos: Option<PathBuf>,
        /// agent kind: cmd, codex or laya (typed decisions)
        #[arg(long, default_value = "cmd")]
        kind: String,
        /// model id passed to the agent CLI
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        attempt: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
        #[arg(last = true, allow_hyphen_values = true)]
        native_args: Vec<String>,
    },
    /// Send the stored prompt to a hand-off blocked at startup
    Prompt {
        target: String,
        #[arg(long)]
        json: bool,
    },
    /// Track an agent you started and prompted yourself
    Adopt {
        target: String,
        #[arg(long)]
        doc: Option<PathBuf>,
        #[arg(long)]
        attempt: Option<String>,
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Show tracked hand-offs
    Status {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        all: bool,
        /// only workers of this orchestrator
        #[arg(long)]
        orchestrator: Option<String>,
    },
    /// Exact last reply from the agent transcript
    Reply {
        target: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Tokens, time, model and limits from the agent transcript
    Usage {
        target: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Close completed terminals this tool created
    Close {
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        json: bool,
        /// only workers of this orchestrator
        #[arg(long)]
        orchestrator: Option<String>,
    },
    /// Show the most urgent hand-off terminal
    Jump {
        #[arg(long)]
        json: bool,
    },
    /// Recheck every open hand-off once
    Refresh {
        #[arg(long)]
        json: bool,
    },
    /// List recent handoff documents on this machine
    Docs {
        #[arg(long)]
        json: bool,
    },
    /// Follow one hand-off
    Watch {
        target: String,
        #[arg(long)]
        exit_on: Option<String>,
        #[arg(long)]
        timeout: Option<f64>,
        #[arg(long)]
        json: bool,
    },
    /// Launch an orchestrator agent terminal on this machine
    Orchestrate {
        #[arg(long = "doc", value_name = "DOC")]
        doc: Option<PathBuf>,
        #[arg(long, default_value = "cmd")]
        kind: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        attempt: Option<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
        #[arg(last = true, allow_hyphen_values = true)]
        native_args: Vec<String>,
    },
    /// Promote the current session/terminal into an orchestrator
    Promote {
        #[arg(long)]
        terminal: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Spawn a worker from a handoff document for an orchestrator
    Spawn {
        #[arg(long)]
        orchestrator: String,
        #[arg(long = "doc", value_name = "DOC")]
        doc_opt: Option<PathBuf>,
        #[arg(value_name = "DOC_POS")]
        doc_pos: Option<PathBuf>,
        /// Worker kind: cmd, codex or laya (typed decisions)
        #[arg(long, default_value = "cmd")]
        kind: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        attempt: Option<String>,
        #[arg(long)]
        slice: Option<String>,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
        #[arg(last = true, allow_hyphen_values = true)]
        native_args: Vec<String>,
    },
    /// Change an orchestrator's worker caps
    Limits {
        target: String,
        #[arg(long)]
        max_concurrent: Option<u32>,
        #[arg(long)]
        max_total: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Reconnect a closed worker to its reopened local session
    ReconnectWorker { attempt: String, terminal: String },
    /// Notify the idle orchestrator after every worker in the current batch delivers a handoff
    NotifyWhenDone {
        #[arg(long)]
        orchestrator: String,
        /// Only watch these worker attempts (repeatable)
        #[arg(long = "worker")]
        workers: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Wait for orchestrated workers to change or finish
    Wait {
        #[arg(long)]
        orchestrator: String,
        #[arg(long, default_value = "all")]
        until: String,
        #[arg(long, default_value_t = 180.0)]
        timeout: f64,
        #[arg(long)]
        json: bool,
    },
    /// Run the background reconciler (systemd service)
    Daemon {
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
    },
}

fn print_json(v: &Value) {
    println!(
        "{}",
        serde_json::to_string_pretty(v).unwrap_or_else(|_| "null".to_string())
    );
}

fn main() {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            eprintln!("hc-handoffs: {err}");
            std::process::exit(1);
        }
    }
}

fn run(cli: Cli) -> Result<i32, String> {
    let cfg = core::Config::default();
    let hc = Hc::new();
    let ledger = Ledger::new();
    match cli.cmd {
        Cmd::Validate { doc, json } => {
            let v = core::validate_doc(&doc.to_string_lossy());
            if json {
                print_json(&serde_json::to_value(&v).unwrap_or(Value::Null));
            } else {
                println!("handoff  {}", v.path);
                if v.ok {
                    println!("valid");
                }
                for e in &v.errors {
                    println!("ERROR: {e}");
                }
                for w in &v.warnings {
                    println!("WARNING: {w}");
                }
            }
            Ok(if v.ok { 0 } else { 1 })
        }
        Cmd::Start {
            doc_opt,
            doc_pos,
            kind,
            model,
            cwd,
            name,
            attempt,
            dry_run,
            json,
            native_args,
        } => {
            let doc = doc_opt
                .or(doc_pos)
                .ok_or_else(|| "missing handoff document (pass --doc PATH)".to_string())?;
            let _spawn_guard = if dry_run {
                None
            } else {
                Some(ledger.spawn_lock()?)
            };
            let plan = core::plan_start(
                &hc,
                &ledger,
                &doc.to_string_lossy(),
                &kind,
                cwd.as_deref(),
                name.as_deref(),
                attempt.as_deref(),
                &native_args,
                model.as_deref(),
            )?;
            if dry_run {
                let v = serde_json::to_value(&plan).map_err(|e| e.to_string())?;
                if json {
                    print_json(&json!({"dry_run": true, "plan": v}));
                } else {
                    println!("attempt  {}", plan.attempt);
                    println!("name     {}", plan.name);
                    println!("kind     {}", plan.kind);
                    println!("cwd      {}", plan.cwd);
                    println!("handoff  {}", plan.handoff_doc);
                    println!("prompt   {}", plan.prompt);
                }
                return Ok(0);
            }
            let out = core::start(&hc, &ledger, &cfg, &plan)?;
            if json {
                print_json(&out);
            } else {
                println!("attempt  {}", out["attempt"].as_str().unwrap_or(""));
                println!("name     {}", out["name"].as_str().unwrap_or(""));
                println!("terminal {}", out["terminal"].as_str().unwrap_or(""));
                println!("handoff  {}", out["handoff_doc"].as_str().unwrap_or(""));
                if out["prompted"].as_bool().unwrap_or(false) {
                    println!("prompted");
                } else {
                    println!("NOT PROMPTED: {}", out["note"].as_str().unwrap_or(""));
                }
            }
            Ok(0)
        }
        Cmd::Prompt { target, json } => {
            let e = core::prompt_pending(&hc, &ledger, &cfg, &target)?;
            if json {
                print_json(&json!({"attempt": e.attempt, "phase": e.phase, "prompted": true}));
            } else {
                println!("prompted {} (phase {})", e.attempt, e.phase);
            }
            Ok(0)
        }
        Cmd::Adopt {
            target,
            doc,
            attempt,
            since,
            json,
        } => {
            let e = core::adopt(
                &hc,
                &ledger,
                &cfg,
                &target,
                doc.as_ref()
                    .map(|p| p.to_string_lossy().to_string())
                    .as_deref(),
                attempt.as_deref(),
                since.as_deref(),
            )?;
            if json {
                print_json(&serde_json::to_value(&e).unwrap_or(Value::Null));
            } else {
                println!(
                    "adopted {} as {} ({}, phase {})",
                    e.name, e.attempt, e.kind, e.phase
                );
            }
            Ok(0)
        }
        Cmd::Status {
            json,
            all,
            orchestrator,
        } => {
            let mut entries = ledger.entries();
            if !all {
                entries.retain(|e| !e.closed);
            }
            if let Some(scope) = orchestrator {
                let scope_id = ledger.find(&scope).map(|e| e.attempt).unwrap_or(scope);
                entries.retain(|e| {
                    e.role == "worker" && e.parent.as_deref() == Some(scope_id.as_str())
                });
            }
            core::status_sort(&mut entries);
            if json {
                let arr: Vec<Value> = entries.iter().map(core::entry_json).collect();
                print_json(&Value::Array(arr));
            } else if entries.is_empty() {
                println!("Hand-offs · 0");
            } else {
                let need = entries.iter().filter(|e| core::attention(&e.phase)).count();
                println!("Hand-offs · {} · {} need you", entries.len(), need);
                println!(
                    "{:<34} {:<22} {:<6} {:<10} DETAIL",
                    "ATTEMPT", "NAME", "KIND", "PHASE"
                );
                for e in &entries {
                    println!(
                        "{:<34} {:<22} {:<6} {:<10} {}",
                        e.attempt.chars().take(34).collect::<String>(),
                        e.name.chars().take(22).collect::<String>(),
                        e.kind,
                        e.phase,
                        e.detail.chars().take(80).collect::<String>()
                    );
                }
            }
            Ok(0)
        }
        Cmd::Reply { target, json } => {
            let v = core::reply(&hc, &ledger, target.as_deref())?;
            if json {
                print_json(&v);
            } else {
                println!("{}", v["source"].as_str().unwrap_or(""));
                println!();
                println!("{}", v["reply"].as_str().unwrap_or(""));
            }
            Ok(0)
        }
        Cmd::Usage { target, json } => {
            let v = core::usage_json(&hc, &ledger, target.as_deref())?;
            if json {
                print_json(&v);
            } else {
                println!("file     {}", v["file"].as_str().unwrap_or(""));
                println!("agent    {}", v["agent"].as_str().unwrap_or(""));
                println!("model    {}", v["model"].as_str().unwrap_or(""));
                println!(
                    "tokens   {} out · {} in · peak {}",
                    v["output_tokens"], v["input_tokens"], v["peak_context"]
                );
                println!(
                    "time     {}s ({} → {})",
                    v["wall_s"], v["started"], v["ended"]
                );
                if let Some(c) = v["cost_usd"].as_f64() {
                    println!("cost     ${c:.6}");
                }
                if let Some(l) = v.get("limit").filter(|x| !x.is_null()) {
                    println!("limit    {l}");
                }
            }
            Ok(0)
        }
        Cmd::Close {
            yes,
            json,
            orchestrator,
        } => {
            let v = core::close_finished(&hc, &ledger, yes, orchestrator.as_deref())?;
            if json {
                print_json(&v);
            } else if yes {
                if let Some(arr) = v["closed"].as_array() {
                    for r in arr {
                        println!("{} {}", r["attempt"], r["result"]);
                    }
                }
            } else {
                let c = v["candidates"].as_array().cloned().unwrap_or_default();
                if c.is_empty() {
                    println!("Nothing to close");
                } else {
                    for r in &c {
                        println!("{} {} terminal {}", r["attempt"], r["name"], r["terminal"]);
                    }
                    println!("pass --yes to close");
                }
            }
            Ok(0)
        }
        Cmd::Jump { json } => {
            let e = core::jump(&hc, &ledger)?;
            let v = match e {
                Some(e) => serde_json::to_value(&e).map_err(|e| e.to_string())?,
                None => Value::Null,
            };
            if json {
                print_json(&v);
            } else if v.is_null() {
                println!("nothing needs you");
            } else {
                println!("{} {} {}", v["name"], v["terminal"], v["phase"]);
            }
            Ok(0)
        }
        Cmd::Refresh { json } => {
            let v = core::refresh_all(&hc, &ledger, &cfg)?;
            if json {
                print_json(&Value::Array(v));
            } else {
                for r in v {
                    println!(
                        "{} {}{}",
                        r["attempt"],
                        r["phase"],
                        if r["changed"].as_bool().unwrap_or(false) {
                            " (changed)"
                        } else {
                            ""
                        }
                    );
                }
            }
            Ok(0)
        }
        Cmd::Docs { json } => {
            let v = core::docs_json();
            if json {
                print_json(&v);
            } else {
                println!("default cwd  {}", v["default_cwd"].as_str().unwrap_or(""));
                if let Some(arr) = v["docs"].as_array() {
                    for d in arr {
                        println!(
                            "{}  {}",
                            if d["ok"].as_bool().unwrap_or(false) {
                                "ok  "
                            } else {
                                "BAD "
                            },
                            d["path"].as_str().unwrap_or("")
                        );
                    }
                }
            }
            Ok(0)
        }
        Cmd::Watch {
            target,
            exit_on,
            timeout,
            json,
        } => {
            let entry = ledger
                .find(&target)
                .ok_or_else(|| format!("unknown hand-off {target:?}"))?;
            let attempt = entry.attempt.clone();
            let deadline = timeout.map(|t| Instant::now() + Duration::from_secs_f64(t));
            let mut last: Option<String> = None;
            loop {
                let _ = core::refresh_entry(&hc, &ledger, &cfg, &attempt);
                let e = ledger
                    .entry(&attempt)
                    .ok_or_else(|| "hand-off disappeared".to_string())?;
                if last.as_deref() != Some(e.phase.as_str()) {
                    let line = format!(
                        "{} {:<14} {} {} {}",
                        util::now_iso(),
                        e.phase.to_uppercase(),
                        e.name,
                        attempt,
                        e.detail
                    );
                    if json {
                        eprintln!("{line}");
                    } else {
                        println!("{line}");
                    }
                    last = Some(e.phase.clone());
                    let actionable = core::attention(&e.phase);
                    if exit_on.as_deref() == Some("actionable") && actionable {
                        if json {
                            print_json(
                                &json!({"attempt": attempt, "phase": e.phase, "outcome": "actionable"}),
                            );
                        }
                        return Ok(if e.phase == "completed" { 0 } else { 2 });
                    }
                    if exit_on.as_deref() == Some("done")
                        && matches!(
                            e.phase.as_str(),
                            "completed" | "limited" | "gone" | "closed"
                        )
                    {
                        if json {
                            print_json(
                                &json!({"attempt": attempt, "phase": e.phase, "outcome": e.phase}),
                            );
                        }
                        return Ok(match e.phase.as_str() {
                            "completed" | "closed" => 0,
                            "gone" => 1,
                            _ => 2,
                        });
                    }
                }
                if core::is_final(&e.phase) {
                    if json {
                        print_json(
                            &json!({"attempt": attempt, "phase": e.phase, "outcome": e.phase}),
                        );
                    }
                    return Ok(match e.phase.as_str() {
                        "completed" | "closed" => 0,
                        "gone" => 1,
                        _ => 2,
                    });
                }
                if let Some(d) = deadline {
                    if Instant::now() >= d {
                        if json {
                            print_json(
                                &json!({"attempt": attempt, "phase": e.phase, "outcome": "timeout"}),
                            );
                        } else {
                            println!("TIMEOUT {} {} still {}", e.name, attempt, e.phase);
                        }
                        return Ok(3);
                    }
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        Cmd::Orchestrate {
            doc,
            kind,
            model,
            cwd,
            name,
            attempt,
            task,
            dry_run,
            json,
            native_args,
        } => {
            let doc_s = doc.as_ref().map(|p| p.to_string_lossy().to_string());
            let _spawn_guard = if dry_run {
                None
            } else {
                Some(ledger.spawn_lock()?)
            };
            let plan = core::plan_orchestrator(
                &hc,
                &ledger,
                doc_s.as_deref(),
                &kind,
                cwd.as_deref(),
                name.as_deref(),
                attempt.as_deref(),
                &native_args,
                model.as_deref(),
                task.as_deref(),
            )?;
            if dry_run {
                let v = serde_json::to_value(&plan).map_err(|e| e.to_string())?;
                if json {
                    print_json(&json!({"dry_run": true, "plan": v}));
                } else {
                    println!("attempt  {}", plan.attempt);
                    println!("name     {}", plan.name);
                    println!("kind     {}", plan.kind);
                    println!("cwd      {}", plan.cwd);
                    println!("prompt   {}", plan.prompt);
                }
                return Ok(0);
            }
            let out = core::start(&hc, &ledger, &cfg, &plan)?;
            if json {
                print_json(&out);
            } else {
                println!("orchestrator {}", out["attempt"].as_str().unwrap_or(""));
                println!("name         {}", out["name"].as_str().unwrap_or(""));
                println!("terminal     {}", out["terminal"].as_str().unwrap_or(""));
                if out["prompted"].as_bool().unwrap_or(false) {
                    println!("prompted");
                } else {
                    println!("NOT PROMPTED: {}", out["note"].as_str().unwrap_or(""));
                }
            }
            Ok(0)
        }
        Cmd::Promote {
            terminal,
            name,
            kind,
            cwd,
            model,
            json,
        } => {
            let _spawn_guard = ledger.spawn_lock()?;
            let v = core::promote(
                &hc,
                &ledger,
                terminal.as_deref(),
                name.as_deref(),
                kind.as_deref(),
                cwd.as_deref(),
                model.as_deref(),
            )?;
            if json {
                print_json(&v);
            } else {
                println!(
                    "orchestrator   {}",
                    v["orchestrator"].as_str().unwrap_or("")
                );
                println!("name           {}", v["name"].as_str().unwrap_or(""));
                println!("kind           {}", v["kind"].as_str().unwrap_or(""));
                println!("cwd            {}", v["cwd"].as_str().unwrap_or(""));
                if let Some(t) = v["terminal"].as_str() {
                    println!("terminal       {t}");
                }
                println!("max_concurrent {}", v["max_concurrent"]);
                println!("max_total      {}", v["max_total"]);
            }
            Ok(0)
        }
        Cmd::Spawn {
            orchestrator,
            doc_opt,
            doc_pos,
            kind,
            model,
            cwd,
            name,
            attempt,
            slice,
            dry_run,
            json,
            native_args,
        } => {
            let doc = doc_opt
                .or(doc_pos)
                .ok_or_else(|| "missing handoff document (pass --doc PATH)".to_string())?;
            let _spawn_guard = if dry_run {
                None
            } else {
                Some(ledger.spawn_lock()?)
            };
            let plan = core::plan_spawn(
                &hc,
                &ledger,
                &orchestrator,
                &doc.to_string_lossy(),
                &kind,
                cwd.as_deref(),
                name.as_deref(),
                attempt.as_deref(),
                &native_args,
                model.as_deref(),
                slice.as_deref(),
            )?;
            if dry_run {
                let v = serde_json::to_value(&plan).map_err(|e| e.to_string())?;
                if json {
                    print_json(&json!({"dry_run": true, "plan": v}));
                } else {
                    println!("attempt  {}", plan.attempt);
                    println!("name     {}", plan.name);
                    println!("kind     {}", plan.kind);
                    println!("model    {}", plan.model.as_deref().unwrap_or(""));
                    println!("parent   {}", plan.parent.as_deref().unwrap_or(""));
                    println!("cwd      {}", plan.cwd);
                    println!("prompt   {}", plan.prompt);
                }
                return Ok(0);
            }
            let out = core::start(&hc, &ledger, &cfg, &plan)?;
            if json {
                print_json(&out);
            } else {
                println!("attempt  {}", out["attempt"].as_str().unwrap_or(""));
                println!("name     {}", out["name"].as_str().unwrap_or(""));
                println!("terminal {}", out["terminal"].as_str().unwrap_or(""));
                println!("model    {}", out["model"].as_str().unwrap_or(""));
                println!("parent   {}", out["parent"].as_str().unwrap_or(""));
                if out["prompted"].as_bool().unwrap_or(false) {
                    println!("prompted");
                } else {
                    println!("NOT PROMPTED: {}", out["note"].as_str().unwrap_or(""));
                }
            }
            Ok(0)
        }
        Cmd::Limits {
            target,
            max_concurrent,
            max_total,
            json,
        } => {
            let v = core::orchestrator_limits(&ledger, &target, max_concurrent, max_total)?;
            if json {
                print_json(&v);
            } else {
                println!(
                    "orchestrator   {}",
                    v["orchestrator"].as_str().unwrap_or("")
                );
                println!("max_concurrent {}", v["max_concurrent"]);
                println!("max_total      {}", v["max_total"]);
            }
            Ok(0)
        }
        Cmd::ReconnectWorker { attempt, terminal } => {
            print_json(&core::reconnect_worker(&hc, &ledger, &attempt, &terminal)?);
            Ok(0)
        }
        Cmd::NotifyWhenDone {
            orchestrator,
            workers,
            json,
        } => {
            let value = core::notify_when_done(&ledger, &orchestrator, &workers)?;
            if json {
                print_json(&value);
            } else {
                println!("Registered {} workers. The daemon will notify the orchestrator when all handoffs are ready.",
                    value["workers"].as_array().map_or(0, Vec::len));
            }
            Ok(0)
        }
        Cmd::Wait {
            orchestrator,
            until,
            timeout,
            json,
        } => {
            let v = core::wait_orchestrator(&hc, &ledger, &cfg, &orchestrator, &until, timeout)?;
            if json {
                print_json(&v);
            } else {
                println!(
                    "{} ({})",
                    v["outcome"].as_str().unwrap_or(""),
                    v["orchestrator"].as_str().unwrap_or("")
                );
                if let Some(arr) = v["workers"].as_array() {
                    for e in arr {
                        println!(
                            "{} {:<10} {} {}",
                            e["attempt"].as_str().unwrap_or(""),
                            e["phase"].as_str().unwrap_or(""),
                            e["name"].as_str().unwrap_or(""),
                            e["detail"].as_str().unwrap_or("")
                        );
                    }
                }
            }
            Ok(0)
        }
        Cmd::Daemon { interval_ms } => core::daemon(interval_ms).map(|_| 0),
    }
}

#[allow(dead_code)]
fn _keep_imports() {
    let _ = transcripts::tokens_summary;
}
