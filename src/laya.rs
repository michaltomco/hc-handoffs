use crate::transcripts::Transcript;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

fn input_path(doc: &Path) -> Result<PathBuf, String> {
    let text = fs::read_to_string(doc).map_err(|e| e.to_string())?;
    let mut paths = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("Laya input:"));
    let path = paths.next().unwrap_or("").trim();
    if path.is_empty() || paths.next().is_some() {
        return Err("include exactly one 'Laya input: jobs.json' line in the handoff".into());
    }
    let input = doc.parent().unwrap_or(Path::new(".")).join(path);
    input
        .canonicalize()
        .map_err(|e| format!("{}: {e}", input.display()))
}

fn validate(input: &[u8]) -> Result<(), String> {
    let value: Value = serde_json::from_slice(input).map_err(|e| format!("Laya input: {e}"))?;
    let jobs = match &value {
        Value::Array(rows) => rows.as_slice(),
        _ => std::slice::from_ref(&value),
    };
    if jobs.is_empty() {
        return Err("empty Laya batch".into());
    }
    for (index, job) in jobs.iter().enumerate() {
        let Some(questions) = job["questions"]
            .as_object()
            .filter(|q| !q.is_empty() && !job["state"].is_null())
        else {
            return Err(format!(
                "Laya job {index} needs state and nonempty questions"
            ));
        };
        for (name, q) in questions {
            let criteria = &q["criteria"];
            let levels = criteria
                .as_array()
                .is_some_and(|a| a.len() >= 2 && a.iter().all(Value::is_string));
            let valid = match q["type"].as_str() {
                Some("choice") => levels || criteria.as_object().is_some_and(|o| o.len() >= 2),
                Some("score") => levels,
                Some("noul") => criteria.is_null() || criteria.is_object(),
                _ => false,
            };
            if !valid
                || q["instructions"]
                    .as_str()
                    .is_none_or(|s| s.trim().is_empty())
            {
                return Err(format!("invalid Laya question {name:?} in job {index}"));
            }
        }
    }
    Ok(())
}

pub fn plan(doc: &Path, args: &[String]) -> Result<String, String> {
    if !args.is_empty() {
        return Err("Laya does not accept interactive CLI arguments".into());
    }
    let input = input_path(doc)?;
    validate(&fs::read(&input).map_err(|e| e.to_string())?)?;
    Ok(format!("Run local Laya decisions for {}", input.display()))
}

pub fn launch(doc: &Path, model: Option<&str>) -> Result<(Vec<String>, PathBuf), String> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("missing HOME")?);
    let module = std::env::var_os("HC_LAYA_MODULE")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("Projects/laya/node_modules/@receptron/laya/dist/index.js"));
    let cache = std::env::var_os("LAYA_CACHE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".cache"))
                .join("receptron-laya")
        });
    let model = model
        .map(PathBuf::from)
        .unwrap_or_else(|| cache.join("receptron--laya-onnx/main"));
    let module = module.canonicalize().map_err(|e| {
        format!("set HC_LAYA_MODULE to the installed @receptron/laya dist/index.js: {e}")
    })?;
    let model = model
        .canonicalize()
        .map_err(|e| format!("set --model to a local Laya ONNX directory: {e}"))?;
    for file in [
        "laya.onnx",
        "laya_config.json",
        "tokenizer/tokenizer.json",
        "tokenizer/tokenizer_config.json",
    ] {
        if !model.join(file).is_file() {
            return Err(format!("missing {file} in {}", model.display()));
        }
    }
    let input = fs::read(input_path(doc)?).map_err(|e| e.to_string())?;
    validate(&input)?;
    let dir = std::env::temp_dir().join(format!(
        "hc-laya-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_micros()
    ));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    let script = dir.join("worker.mjs");
    fs::write(&script, include_str!("laya.mjs"))
        .and_then(|_| fs::write(dir.join("input.json"), input))
        .map_err(|e| e.to_string())?;
    let argv = vec![
        "node".into(),
        script.display().to_string(),
        module.display().to_string(),
        model.display().to_string(),
    ];
    Ok((argv, dir.join("transcript.json")))
}

pub fn transcript(path: &Path) -> Transcript {
    fs::read(path)
        .ok()
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_questions_and_batches() {
        let single = r#"{"state":"hello","questions":{"greeting":{"type":"noul","instructions":"Is this a greeting?"}}}"#;
        assert!(validate(single.as_bytes()).is_ok());
        assert!(validate(format!("[{single},{single}]").as_bytes()).is_ok());
        assert!(validate(single.replace("noul", "score").as_bytes()).is_err());
        assert!(validate(b"[]").is_err());
        assert!(validate(b"{}").is_err());
    }
}
