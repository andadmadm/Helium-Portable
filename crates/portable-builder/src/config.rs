//! 构建配置（`browser.json` / `browser.toml`）的读取与校验。
//!
//! 下表是 target 的全部可选键与默认值 —— 它就是配置文档，改默认值前先看这里：
//!
//! | key | 默认值 | 说明 |
//! | --- | --- | --- |
//! | `target` | `""` | 目标名，由 targets 的 key 自动注入 |
//! | `name` | `name → display_name → ""` | 程序名 |
//! | `display_name` | `display_name → name → ""` | 展示名 |
//! | `product` | `false` | 是否作为正式产品发布 |
//! | `output_dir` | `output_dir → name → "Browser"` | 产物目录，可含相对路径 |
//! | `exe_name` | 无 | 相对版本目录的主程序名 |
//! | `architecture` | `"x64"` | `x64` / `arm64` |
//! | `layout` | `"move_version_root"` | 上游包的解包布局 |
//! | `inner_archive` | 无 | 包里还套一层压缩包时指定其名称 |
//! | `version_root` | `"Chrome-bin"` | 版本根目录名 |
//! | `provider` | 空 | 上游来源：`github_release` / `google_omaha` / `direct` / `script` … |
//! | `chrome_plus_dir` | `"chrome++"` | Chrome++ 覆盖层所在目录 |
//! | `ini_name` | `"chrome++.ini"` | 合并后的配置文件 |
//! | `ini_override_name` | `"chrome++.override.ini"` | 只写差异的覆盖层 |
//! | `version_dll_name` | `version-<arch>.dll` | 注入用的 DLL |
//! | `setdll_name` | `setdll-<arch>.exe` | 注入工具 |
//! | `version_dll_location` | `"app_root"` | `app_root` / `version_dir` |
//! | `inject_target` | 无 | 改注入哪个模块，默认注入主程序 |
//! | `ini_location` | `"app_root"` | 配置文件落点 |
//! | `allow_7z_download` | 跟随 layout | 是否允许下载 7zr |
//! | `allow_7z_system_install` | 跟随 layout | 是否允许装系统 7-Zip |
//! | `verify_architecture` | `true` | 校验 PE 机器类型 |
//! | `forbidden_file_names` | `[]` | 必须从产物中剔除的文件名 |
//! | `smoke_data_dir` | `"Data"` | 冒烟测试期望生成的数据目录 |
//! | `smoke_timeout` | `120`（--version）/ `180`（GUI） | 秒 |
//! | `smoke_data_timeout` | `60` | 秒 |
//! | `smoke_args` | `DEFAULT_SMOKE_ARGS` | 冒烟启动参数 |
//! | `start_script` | `"开始.bat"` | 随包分发的启动脚本 |
//! | `archive_name` | `"{display_name}_Portable_{version}_{date}.7z"` | 产物文件名 |
//! | `repack_layout` | 无 | 上游 zip 的结构重排方式 |
//! | `repack_exe_name` | 无 | 重排后主程序名 |
//! | `release` | 空 | Release 模板：`tag` / `title` / `body` / `version_pattern` … |
//! | `env_prefix` | 由 target 名推导 | CI 环境变量前缀 |
//! | `remove_setdll` | `true` | 打包后删掉 setdll.exe |
//!

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

pub const SUPPORTED_FORMATS: &str = ".json, .toml";

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read config file '{path}': {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("failed to parse '{path}' as {format}: {detail}")]
    Parse {
        path: String,
        format: &'static str,
        detail: String,
    },
    #[error("Unsupported config format: {suffix} in '{path}' (supported: {supported}; YAML support was dropped in the Rust port)")]
    UnsupportedFormat {
        path: String,
        suffix: String,
        supported: &'static str,
    },
    #[error("Target '{name}' not found. Available targets: {available}")]
    UnknownTarget { name: String, available: String },
    #[error("target '{name}' does not match the Target schema: {detail}")]
    Schema { name: String, detail: String },
}

pub fn load_config(path: impl AsRef<Path>) -> Result<Value, ConfigError> {
    let path = path.as_ref();
    let path_str = path.to_string_lossy().into_owned();
    let suffix = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();

    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path_str.clone(),
        source,
    })?;

    match suffix.to_lowercase().as_str() {
        ".json" => serde_json::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path_str,
            format: "JSON",
            detail: source.to_string(),
        }),
        ".toml" => toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path_str,
            format: "TOML",
            detail: source.to_string(),
        }),
        _ => Err(ConfigError::UnsupportedFormat {
            path: path_str,
            suffix,
            supported: SUPPORTED_FORMATS,
        }),
    }
}

/// `load_config` plus a schema check of every target mapping.
pub fn load_validated_config(path: impl AsRef<Path>) -> Result<Value, ConfigError> {
    let config = load_config(path)?;
    validate_targets(&config)?;
    Ok(config)
}

pub fn validate_targets(config: &Value) -> Result<(), ConfigError> {
    let Some(targets) = config.get("targets").and_then(Value::as_object) else {
        return Ok(());
    };
    for name in targets.keys() {
        Target::from_config(config, name)?;
    }
    Ok(())
}

/// The returned
/// mapping is a **copy** with a `"target"` key injected via setdefault
/// semantics; the loaded `config` is left untouched (see module docs).
pub fn get_target(config: &Value, target_name: &str) -> Result<Value, ConfigError> {
    let targets = config.get("targets").and_then(Value::as_object);

    let source = match targets.and_then(|t| t.get(target_name)) {
        Some(source) => source,
        None => {
            let mut available: Vec<&str> = targets
                .map(|t| t.keys().map(String::as_str).collect())
                .unwrap_or_default();
            available.sort_unstable();
            let available = if available.is_empty() {
                "(none)".to_string()
            } else {
                available.join(", ")
            };
            return Err(ConfigError::UnknownTarget {
                name: target_name.to_string(),
                available,
            });
        }
    };

    let mut target = source.clone();
    match &mut target {
        Value::Object(map) => {
            map.entry("target".to_string())
                .or_insert_with(|| Value::String(target_name.to_string()));
        }
        other => {
            return Err(ConfigError::Schema {
                name: target_name.to_string(),
                detail: format!(
                    "target entry must be a mapping (object), got {}",
                    match other {
                        Value::Null => "null".to_string(),
                        Value::Bool(b) => format!("boolean {b}"),
                        Value::Number(n) => format!("number {n}"),
                        Value::String(s) => format!("string {s:?}"),
                        Value::Array(_) => "array".to_string(),
                        Value::Object(_) => unreachable!(),
                    }
                ),
            });
        }
    }
    Ok(target)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    /// Injected by get_target.
    #[serde(default = "default_empty_string")]
    pub target: String,
    /// Chain `name → display_name → ""`.
    #[serde(default)]
    pub name: Option<String>,
    /// Chain `display_name → name → ""`.
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_false")]
    pub product: bool,
    /// Chain `output_dir → name → "Browser"`. May contain path separators when
    /// the browser's own logic depends on the exe's path shape: Edge only
    /// reports the Stable channel when the path looks like
    /// `...\Microsoft\Edge\Application\...`, so its target stages the version
    /// directory under that prefix instead of a single folder name.
    #[serde(default)]
    pub output_dir: Option<String>,
    #[serde(default)]
    pub exe_name: Option<String>,
    #[serde(default = "default_architecture")]
    pub architecture: String,
    #[serde(default = "default_layout")]
    pub layout: String,
    #[serde(default)]
    pub inner_archive: Option<String>,
    #[serde(default = "default_version_root")]
    pub version_root: String,
    #[serde(default)]
    pub provider: Option<Value>,
    #[serde(default = "default_chrome_plus_dir")]
    pub chrome_plus_dir: String,
    #[serde(default = "default_ini_name")]
    pub ini_name: String,
    #[serde(default = "default_ini_override_name")]
    pub ini_override_name: String,
    /// Default depends on architecture,
    /// so `None` means "compute from `architecture`".
    #[serde(default)]
    pub version_dll_name: Option<String>,
    #[serde(default)]
    pub setdll_name: Option<String>,
    #[serde(default = "default_version_dll_location")]
    pub version_dll_location: String,
    /// Module whose import table gets the injected payload. Absent means the
    /// browser executable itself (Chrome, Helium). Edge sets `msedge_elf.dll`
    /// so `msedge.exe` keeps its Authenticode signature: setdll only rewrites
    /// the named module's import descriptor.
    #[serde(default)]
    pub inject_target: Option<String>,
    #[serde(default = "default_ini_location")]
    pub ini_location: String,
    #[serde(default)]
    pub allow_7z_download: Option<bool>,
    #[serde(default)]
    pub allow_7z_system_install: Option<bool>,
    #[serde(default = "default_true")]
    pub verify_architecture: bool,
    #[serde(default)]
    pub forbidden_file_names: Vec<String>,
    #[serde(default = "default_smoke_data_dir")]
    pub smoke_data_dir: String,
    #[serde(default)]
    pub smoke_timeout: Option<u64>,
    #[serde(default = "default_smoke_data_timeout")]
    pub smoke_data_timeout: u64,
    #[serde(default)]
    pub smoke_args: Option<Vec<String>>,
    #[serde(default = "default_start_script")]
    pub start_script: String,
    #[serde(default)]
    pub archive_name: Option<String>,
    /// Flattens the archive layout when the upstream zip is already a bare
    /// version tree (Helium): `repack_layout: "version_root"` plus the exe to
    /// look for inside it.
    #[serde(default)]
    pub repack_layout: Option<String>,
    #[serde(default)]
    pub repack_exe_name: Option<String>,
    #[serde(default)]
    pub release: Option<Value>,
    #[serde(default)]
    pub env_prefix: Option<String>,
    #[serde(default = "default_true")]
    pub remove_setdll: bool,
}

fn default_empty_string() -> String {
    String::new()
}
fn default_false() -> bool {
    false
}
fn default_true() -> bool {
    true
}
fn default_architecture() -> String {
    "x64".to_string()
}
fn default_layout() -> String {
    "move_version_root".to_string()
}
fn default_version_root() -> String {
    "Chrome-bin".to_string()
}
fn default_chrome_plus_dir() -> String {
    "chrome++".to_string()
}
fn default_ini_name() -> String {
    "chrome++.ini".to_string()
}
fn default_ini_override_name() -> String {
    "chrome++.override.ini".to_string()
}
fn default_version_dll_location() -> String {
    "app_root".to_string()
}
fn default_ini_location() -> String {
    "app_root".to_string()
}
fn default_smoke_data_dir() -> String {
    "Data".to_string()
}
fn default_smoke_data_timeout() -> u64 {
    60
}
fn default_start_script() -> String {
    "开始.bat".to_string()
}

impl Target {
    pub fn from_config(config: &Value, target_name: &str) -> Result<Target, ConfigError> {
        let value = get_target(config, target_name)?;
        serde_json::from_value(value).map_err(|source| ConfigError::Schema {
            name: target_name.to_string(),
            detail: source.to_string(),
        })
    }
}
