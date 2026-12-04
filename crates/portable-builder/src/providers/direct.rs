use anyhow::{bail, Result};
use serde_json::{json, Value};

pub fn get_package(config: &Value) -> Result<Value> {
    resolve(DirectParams {
        url: str_field(config, "url"),
        path: str_or_num_field(config, "path")
            .or_else(|| str_or_num_field(config, "installer_path")),
        version: str_field(config, "version"),
        version_regex: str_field(config, "version_regex"),
        file_name: str_field(config, "file_name"),
        verify_ssl: config
            .get("verify_ssl")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        sha256: config
            .get("sha256")
            .filter(|v| !v.is_null())
            .map(Value::to_string_value),
        size: config.get("size").and_then(Value::as_u64),
    })
}

pub struct DirectParams {
    pub url: Option<String>,
    pub path: Option<String>,
    pub version: Option<String>,
    pub version_regex: Option<String>,
    pub file_name: Option<String>,
    pub verify_ssl: bool,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

pub fn resolve(params: DirectParams) -> Result<Value> {
    let DirectParams {
        url,
        path,
        version,
        version_regex,
        file_name,
        verify_ssl,
        sha256,
        size,
    } = params;
    if url.is_none() && path.is_none() {
        bail!("direct provider requires 'url' or 'path'");
    }

    let mut version = version.filter(|v| !v.is_empty());
    if version.is_none() {
        if let (Some(pattern), Some(url)) = (version_regex.as_deref(), url.as_deref()) {
            if let Ok(re) = regex::Regex::new(pattern) {
                if let Some(caps) = re.captures(url) {
                    if let Some(m) = caps.get(1) {
                        version = Some(m.as_str().to_string());
                    }
                }
            }
        }
    }
    let version = version.unwrap_or_else(|| "0.0.0.0".to_string());

    let derived_file_name = url.as_deref().and_then(|u| {
        u.trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
    });
    let file_name = file_name
        .filter(|f| !f.is_empty())
        .or(derived_file_name)
        .unwrap_or_else(|| "browser-installer.exe".to_string());

    let mut package = json!({
        "version": version,
        "file_name": file_name,
        "verify_ssl": verify_ssl,
        "sha256": sha256,
        "size": size,
    });
    if let Some(path) = path {
        package["path"] = json!(path);
    } else {
        package["url"] = json!(url.expect("url present when path absent"));
    }
    Ok(package)
}

fn str_field(config: &Value, key: &str) -> Option<String> {
    config.get(key).and_then(Value::as_str).map(str::to_string)
}

fn str_or_num_field(config: &Value, key: &str) -> Option<String> {
    match config.get(key) {
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

trait ToStringValue {
    fn to_string_value(&self) -> String;
}
impl ToStringValue for Value {
    fn to_string_value(&self) -> String {
        match self {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }
}
