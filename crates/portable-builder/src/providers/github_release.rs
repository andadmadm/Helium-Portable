use anyhow::{bail, Result};
use serde_json::{json, Value};

use crate::release::github_headers;

/// GitHub asset digests arrive as "sha256:<hex>"; lowercase the hex half.
pub fn expected_hex_digest(value: Option<&str>) -> Option<String> {
    let text = value?.trim();
    if text.is_empty() {
        return None;
    }
    match text.split_once(':') {
        Some((_, hex)) => Some(hex.trim().to_lowercase()),
        None => Some(text.to_lowercase()),
    }
}

fn pick_release<'a>(releases: &'a [Value], channel: &str) -> Result<&'a Value> {
    // Draft releases are visible to authenticated callers only; a maintainer's PAT
    // in CI would otherwise let an unpublished nightly pass as the newest build.
    let published: Vec<&Value> = releases
        .iter()
        .filter(|release| {
            !release
                .get("draft")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .collect();
    match channel {
        "latest" => published.first().copied().ok_or_else(|| {
            anyhow::anyhow!("No releases found in repository.")
        }),
        "stable" | "prerelease" => {
            let want = channel == "prerelease";
            for release in published {
                if release.get("prerelease").and_then(Value::as_bool).unwrap_or(false) == want {
                    return Ok(release);
                }
            }
            bail!("No {channel} release found in repository.");
        }
        other => bail!("github_release channel '{other}' is not configured. Use stable, prerelease, or latest."),
    }
}

pub fn pick_asset<'a>(release: &'a Value, pattern: &str) -> Result<(String, &'a Value)> {
    let anchored = regex::Regex::new(&format!("^(?:{pattern})$"))?;
    for asset in release
        .get("assets")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let name = asset.get("name").and_then(Value::as_str).unwrap_or("");
        if let Some(caps) = anchored.captures(name) {
            let version = caps
                .name("version")
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            if asset.get("browser_download_url").is_some() {
                return Ok((version, asset));
            }
        }
    }
    bail!(
        "No asset matching '{pattern}' found in release {}.",
        release
            .get("tag_name")
            .and_then(Value::as_str)
            .unwrap_or("?")
    );
}

/// Config keys consumed (all optional except repo/asset_pattern):
/// repo, channel (stable|prerelease|latest, default stable), asset_pattern,
/// version_source ("tag"|"asset", default tag), require_digest (default true),
/// verify_ssl (default true), file_name (default: asset name).
pub fn get_package(config: &Value) -> Result<Value> {
    let repo = str_field(config, "repo").filter(|r| !r.is_empty());
    let Some(repo) = repo else {
        bail!("github_release provider requires 'repo'");
    };
    let pattern = str_field(config, "asset_pattern").filter(|p| !p.is_empty());
    let Some(pattern) = pattern else {
        bail!("github_release provider requires 'asset_pattern'");
    };
    let channel = str_field(config, "channel").unwrap_or_else(|| "stable".to_string());
    let version_source = str_field(config, "version_source").unwrap_or_else(|| "tag".to_string());
    let require_digest = config
        .get("require_digest")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let verify_ssl = config
        .get("verify_ssl")
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let releases = list_releases(&repo, &channel, verify_ssl)?;

    let release = pick_release(&releases, &channel)?;
    let (asset_version, asset) = pick_asset(release, &pattern)?;

    if require_digest && expected_hex_digest(asset.get("digest").and_then(Value::as_str)).is_none()
    {
        bail!(
            "Release asset {} has no digest; refusing to publish an unverifiable download.",
            asset.get("name").and_then(Value::as_str).unwrap_or("?")
        );
    }

    let tag_version = release
        .get("tag_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim_start_matches('v')
        .to_string();
    let version = match version_source.as_str() {
        "asset" => {
            if asset_version.is_empty() {
                bail!("Asset '{}' captured no version group; version_source=asset requires a (?P<version>...) group.", asset.get("name").and_then(Value::as_str).unwrap_or("?"))
            }
            asset_version
        }
        _ => {
            if !tag_version.is_empty() {
                tag_version
            } else if !asset_version.is_empty() {
                asset_version
            } else {
                bail!("Neither the release tag nor the asset name yielded a version.")
            }
        }
    };

    let url = asset
        .get("browser_download_url")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let file_name = str_field(config, "file_name").unwrap_or_else(|| {
        asset
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("browser-installer.zip")
            .to_string()
    });

    Ok(json!({
        "version": version,
        "url": url,
        "file_name": file_name,
        "sha256": expected_hex_digest(asset.get("digest").and_then(Value::as_str)),
        "size": asset.get("size").and_then(Value::as_u64),
        "verify_ssl": verify_ssl,
    }))
}

fn list_releases(repo: &str, channel: &str, verify_ssl: bool) -> Result<Vec<Value>> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(crate::release::DEFAULT_USER_AGENT)
        .danger_accept_invalid_certs(!verify_ssl)
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let url = if channel == "latest" {
        format!("https://api.github.com/repos/{repo}/releases/latest")
    } else {
        format!("https://api.github.com/repos/{repo}/releases?per_page=20")
    };
    let mut request = client.get(&url);
    for (name, value) in github_headers() {
        request = request.header(name, value);
    }
    let response = request.send()?.error_for_status()?;
    if channel == "latest" {
        Ok(vec![response.json::<Value>()?])
    } else {
        Ok(response.json::<Vec<Value>>()?)
    }
}

fn str_field(config: &Value, key: &str) -> Option<String> {
    config.get(key).and_then(Value::as_str).map(str::to_string)
}
