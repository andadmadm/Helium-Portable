//! - str command => shlex.split(posix=False) (Windows rules: quotes retained,
//!   no backslash escapes); list => as-is;

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::tools::normalize_sha256;

pub fn parse_json_output(stdout: &str) -> Result<Value> {
    let text = stdout.trim();
    if text.is_empty() {
        bail!("Script provider returned empty stdout.");
    }

    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return Ok(value);
    }

    for line in text.lines().rev() {
        let line = line.trim();
        if line.starts_with('{') && line.ends_with('}') {
            return serde_json::from_str::<Value>(line).map_err(|exc| {
                anyhow::anyhow!(
                    "Script provider stdout must contain a JSON object. (line parse failed: {exc})"
                )
            });
        }
    }

    bail!("Script provider stdout must contain a JSON object.")
}

/// 与 Windows 命令行分词规则一致（posix=False 语义）：
/// - a quote character at WORDSTART starts a quoted token; the token RETAINS
///   both quotes and the CLOSING quote terminates the whole token
///   ('a "b"c d' => ['a', '"b"', 'c', 'd']);
/// - a quote char mid-token is an ordinary character ('ab"cd"ef' stays one
///   token);
/// - no escape processing, no comment handling ('#' is ordinary);
/// - an unterminated quote raises ValueError("No closing quotation").
pub fn shlex_split_non_posix(command: &str) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut in_token = false;

    for ch in command.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    current.push(ch);
                    tokens.push(std::mem::take(&mut current));
                    quote = None;
                    in_token = false;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' if !in_token => {
                    quote = Some(ch);
                    in_token = true;
                    current.push(ch);
                }
                c if c.is_whitespace() => {
                    if in_token {
                        tokens.push(std::mem::take(&mut current));
                        in_token = false;
                    }
                }
                c => {
                    current.push(c);
                    in_token = true;
                }
            },
        }
    }
    if quote.is_some() {
        bail!("No closing quotation");
    }
    if in_token || !current.is_empty() {
        tokens.push(current);
    }
    Ok(tokens)
}

pub fn get_package(config: &Value) -> Result<Value> {
    let Some(command) = config.get("command").cloned() else {
        bail!("script provider requires 'command'");
    };

    let command_args: Vec<String> = match &command {
        Value::String(s) => shlex_split_non_posix(s)?,
        Value::Array(items) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => bail!("script provider requires 'command'"),
    };
    if command_args.is_empty() {
        bail!("script provider requires 'command'");
    }

    let workdir = config
        .get("_workdir")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(".").to_path_buf());

    println!("[INFO] Running package script: {}", command_args.join(" "));
    let output = Command::new(&command_args[0])
        .args(&command_args[1..])
        .current_dir(&workdir)
        .output()
        .map_err(|exc| anyhow::anyhow!("Script provider failed to spawn: {exc}"))?;
    if !output.stderr.is_empty() {
        print!("{}", String::from_utf8_lossy(&output.stderr));
    }
    if !output.status.success() {
        if !output.stdout.is_empty() {
            print!("{}", String::from_utf8_lossy(&output.stdout));
        }
        bail!(
            "Script provider failed with exit code {}.",
            output.status.code().unwrap_or(-1)
        );
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let data = parse_json_output(&stdout)?;
    let Value::Object(mut map) = data else {
        bail!("Script provider stdout must contain a JSON object.");
    };

    if !map.contains_key("version") {
        bail!("Script provider JSON requires 'version'.");
    }
    let has_url = map.get("url").map(truthy).unwrap_or(false);
    let has_installer_path = map.get("installer_path").map(truthy).unwrap_or(false);
    let has_path = map.get("path").map(truthy).unwrap_or(false);
    if !has_url && !has_installer_path && !has_path {
        bail!("Script provider JSON requires one of 'url', 'installer_path', or 'path'.");
    }

    if map.contains_key("installer_path") && !map.contains_key("path") {
        if let Some(v) = map.get("installer_path") {
            map.insert("path".to_string(), v.clone());
        }
    }

    map.entry("verify_ssl".to_string())
        .or_insert_with(|| config.get("verify_ssl").cloned().unwrap_or(json!(true)));

    if let Some(Value::String(url)) = map.get("url") {
        if !map.contains_key("file_name") {
            let derived = url
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("browser-installer.exe");
            map.insert("file_name".to_string(), json!(derived));
        }
    }

    match map.get("sha256").and_then(Value::as_str) {
        Some(sha) if !sha.is_empty() => {
            normalize_sha256(Some(sha))?;
        }
        _ => {
            println!(
                "[WARN] Script provider returned no 'sha256'; the download will not be verified."
            );
        }
    }

    Ok(Value::Object(map))
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}
