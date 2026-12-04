//! Contract anchors (edge_contract.json):
//! - `verify_ssl` DEFAULTS TO FALSE everywhere (both CDP calls and the
//!   get_package passthrough) - deliberately NOT "fixed": Microsoft's CDN has
//!   a broken certificate chain. `danger_accept_invalid_certs` is only ever
//!   enabled inside this provider (migration doc S3).
//! - UA spoof "Microsoft Edge Update/1.3.183.29;winhttp", timeout 60 both calls.
//! - Digest: Hashes.Sha256 is BASE64 - normalize_sha256's base64 branch
//!   handles it.

use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::versions::compare_versions;

/// UA spoof string, frozen (CDP API contract).
pub const USER_AGENT: &str = "Microsoft Edge Update/1.3.183.29;winhttp";
pub const EDGE_UPDATE_API: &str = "https://msedge.api.cdp.microsoft.com/api/v2/contents/Browser/namespaces/Default/names/{}/versions/latest?action=select";
pub const EDGE_DOWNLOAD_API: &str = "https://msedge.api.cdp.microsoft.com/api/v1.1/internal/contents/Browser/namespaces/Default/names/{}/versions/{}/files?action=GenerateDownloadInfo";

pub type DownloadPick = (Option<String>, String, Option<u64>, Option<String>);

fn verify_ssl(config: &Value) -> bool {
    config
        .get("verify_ssl")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

fn build_client(config: &Value) -> Result<reqwest::blocking::Client> {
    let client = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(!verify_ssl(config))
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    Ok(client)
}

pub fn get_version_from_microsoft_api(config: &Value) -> Result<Option<String>> {
    let app_id = config
        .get("app_id")
        .and_then(Value::as_str)
        .unwrap_or("msedge-stable-win-x64");
    let user_agent = config
        .get("user_agent")
        .and_then(Value::as_str)
        .unwrap_or(USER_AGENT);
    let url = config
        .get("update_api")
        .and_then(Value::as_str)
        .unwrap_or(EDGE_UPDATE_API)
        .replace("{}", app_id);
    let data = json!({
        "targetingAttributes": {
            "IsInternalUser": true,
            "Updater": "MicrosoftEdgeUpdate",
            "UpdaterVersion": "1.3.183.29",
        }
    });
    let client = build_client(config)?;
    let response = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, user_agent)
        .json(&data)
        .send()?
        .error_for_status()?;
    let body: Value = response.json()?;
    Ok(body
        .get("ContentId")
        .and_then(|c| c.get("Version"))
        .and_then(Value::as_str)
        .map(str::to_string))
}

pub fn get_version_from_release_repo(config: &Value) -> Result<Option<String>> {
    let Some(repo) = config.get("installer_repo").and_then(Value::as_str) else {
        return Ok(None);
    };

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let response = client
        .get(format!(
            "https://api.github.com/repos/{repo}/releases/latest"
        ))
        .send()?;
    if response.status().as_u16() != 200 {
        return Ok(None);
    }
    let body: Value = response.json()?;
    let tag_name = body.get("tag_name").and_then(Value::as_str).unwrap_or("");
    let re = regex::Regex::new(r"(\d+\.\d+\.\d+\.\d+)")?;
    Ok(re
        .captures(tag_name)
        .and_then(|caps| caps.get(1))
        .map(|m| m.as_str().to_string()))
}

pub fn pick_download_item(items: &[Value]) -> Result<DownloadPick> {
    if items.is_empty() {
        bail!("Microsoft Edge download API returned no files.");
    }
    let mut sorted: Vec<&Value> = items.iter().collect();
    sorted.sort_by(|a, b| {
        let sa = a.get("SizeInBytes").and_then(Value::as_u64).unwrap_or(0);
        let sb = b.get("SizeInBytes").and_then(Value::as_u64).unwrap_or(0);
        sb.cmp(&sa)
    });
    let item = sorted[0];

    let mut file_name = item
        .get("FileId")
        .and_then(Value::as_str)
        .filter(|f| !f.is_empty())
        .unwrap_or("MicrosoftEdgeSetup.exe")
        .to_string();
    if !file_name.to_lowercase().ends_with(".exe") {
        file_name.push_str(".exe");
    }
    Ok((
        item.get("Url").and_then(Value::as_str).map(str::to_string),
        file_name,
        item.get("SizeInBytes").and_then(Value::as_u64),
        item.get("Hashes")
            .and_then(|h| h.get("Sha256"))
            .and_then(Value::as_str)
            .map(str::to_string),
    ))
}

pub fn get_download_info(config: &Value, version: &str) -> Result<DownloadPick> {
    let app_id = config
        .get("app_id")
        .and_then(Value::as_str)
        .unwrap_or("msedge-stable-win-x64");
    let user_agent = config
        .get("user_agent")
        .and_then(Value::as_str)
        .unwrap_or(USER_AGENT);
    let url = config
        .get("download_api")
        .and_then(Value::as_str)
        .unwrap_or(EDGE_DOWNLOAD_API)
        .replacen("{}", app_id, 1)
        .replacen("{}", version, 1);
    let client = build_client(config)?;
    let response = client
        .post(&url)
        .header(reqwest::header::USER_AGENT, user_agent)
        .send()?
        .error_for_status()?;
    let items: Vec<Value> = response.json()?;
    pick_download_item(&items)
}

pub fn get_package(config: &Value) -> Result<Value> {
    let mut ms_version: Option<String> = None;
    let mut repo_version: Option<String> = None;

    match get_version_from_microsoft_api(config) {
        Ok(v) => {
            println!(
                "[INFO] Microsoft Edge API version: {}",
                v.as_deref().unwrap_or("None")
            );
            ms_version = v;
        }
        Err(exc) => println!("[WARN] Microsoft Edge API failed: {exc}"),
    }

    match get_version_from_release_repo(config) {
        Ok(v) => {
            if v.is_some() {
                println!(
                    "[INFO] Installer repo version: {}",
                    v.as_deref().unwrap_or("None")
                );
            }
            repo_version = v;
        }
        Err(exc) => println!("[WARN] Installer repo check failed: {exc}"),
    }

    let mut version = ms_version.clone().or_else(|| repo_version.clone());
    if let (Some(repo), Some(ms)) = (&repo_version, &ms_version) {
        if compare_versions(repo, ms) > 0 {
            version = Some(repo.clone());
        }
    }

    let Some(version) = version else {
        bail!("Unable to determine Microsoft Edge version.");
    };

    let (url, file_name, size, sha256) = get_download_info(config, &version)?;
    Ok(json!({
        "version": version,
        "url": url,
        "file_name": file_name,
        "verify_ssl": verify_ssl(config),
        "sha256": sha256,
        "size": size,
    }))
}
