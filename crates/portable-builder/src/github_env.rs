//! 把检查/构建结果写进 GitHub Actions 的 `GITHUB_ENV` / `GITHUB_OUTPUT`。
//!
//! heredoc 分隔符 `PORTABLE_BUILDER_EOF` 只在值里含换行时才出现，
//! 其余一律是 `KEY=value` 单行，下游步骤和本地 shell 都能直接读。

use std::io::Write;
use std::path::Path;

const DELIMITER: &str = "PORTABLE_BUILDER_EOF";

pub fn format_pair(key: &str, value: Option<&str>) -> Vec<String> {
    let text = value.unwrap_or("");
    if text.contains('\n') {
        vec![
            format!("{key}<<{DELIMITER}"),
            text.to_string(),
            DELIMITER.to_string(),
        ]
    } else {
        vec![format!("{key}={text}")]
    }
}

/// 统一写 LF：Windows 上文本模式会把 `\n` 变成 CRLF，而 Actions 两种行尾都接受，
/// 保持 LF 可以让本地（Linux/macOS）与 CI 的字节完全一致。
pub fn append_lines(path: impl AsRef<Path>, lines: &[String]) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    let mut payload = lines.join("\n");
    payload.push('\n');
    file.write_all(payload.as_bytes())
}

pub fn build_run_url() -> String {
    let repo = non_empty_env("GITHUB_REPOSITORY");
    let run_id = non_empty_env("GITHUB_RUN_ID");
    let (Some(repo), Some(run_id)) = (repo, run_id) else {
        return String::new();
    };
    let server =
        std::env::var("GITHUB_SERVER_URL").unwrap_or_else(|_| "https://github.com".to_string());
    format!("{server}/{repo}/actions/runs/{run_id}")
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// 值一律由调用方先转成字符串，`None` 渲染成空串。
/// 切片顺序即写入顺序。设置了 `GITHUB_OUTPUT` 时会额外追加一行 `env_json`，
/// 把所有键打包成一个紧凑 JSON，供下游按需整体恢复（含由配置决定、无法在
/// workflow 里枚举的 per-target 键）。
pub fn write_env(values: &[(String, String)]) -> anyhow::Result<()> {
    let env_file = non_empty_env("GITHUB_ENV");
    let output_file = non_empty_env("GITHUB_OUTPUT");

    if env_file.is_none() && output_file.is_none() {
        for line in stdout_lines(values) {
            println!("{line}");
        }
        return Ok(());
    }

    let lines = build_lines(values);

    if let Some(env_file) = &env_file {
        append_lines(env_file, &lines)?;
    }

    if let Some(output_file) = output_file {
        let mut output_lines = lines;
        output_lines.extend(format_pair("env_json", Some(&env_json_blob(values))));
        append_lines(output_file, &output_lines)?;
    }

    Ok(())
}

fn stdout_lines(values: &[(String, String)]) -> Vec<String> {
    values
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect()
}

fn build_lines(values: &[(String, String)]) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, value) in values {
        lines.extend(format_pair(key, Some(value)));
    }
    lines
}

fn env_json_blob(values: &[(String, String)]) -> String {
    let body = values
        .iter()
        .map(|(key, value)| {
            let key_json = json_string(key);
            let value_json = json_string(value);
            format!("{key_json}:{value_json}")
        })
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{body}}}")
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).expect("serializing a string cannot fail")
}
