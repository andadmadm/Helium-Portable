use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::config::get_target;
use crate::discovery::analyze_extracted_app;
use crate::github_env::write_env;
use crate::log_fmt::{info, warn};
use crate::multi::env_name;
use crate::pe::{assert_portable_version_import, read_pe_machine};
use crate::tools::{
    assert_no_forbidden_files, assert_no_self_updaters, extract_with_7z, find_7z_tool,
    find_version_dir, remove_path, sha256_file, SevenZipDownload,
};

pub const DEFAULT_SMOKE_ARGS: [&str; 6] = [
    "--headless=new",
    "--disable-gpu",
    "--no-first-run",
    "--no-default-browser-check",
    "--dump-dom",
    "about:blank",
];

fn archive_name_regex(target: &Value) -> Result<regex::Regex> {
    let pattern = crate::release::archive_name_regex_text(target)?;
    Ok(regex::RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()?)
}

pub fn find_target_archive(target: &Value, workdir: &Path) -> Result<PathBuf> {
    let assets_dir = workdir.join("build").join("assets");
    if !assets_dir.exists() {
        bail!("Assets directory not found: {}", assets_dir.display());
    }
    let regex = archive_name_regex(target)?;
    let mut matches: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&assets_dir)? {
        let entry = entry?;
        let path = entry.path();
        let is_7z = path
            .extension()
            .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("7z"))
            .unwrap_or(false);
        if !is_7z {
            continue;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if regex.is_match(&name) {
            matches.push(path);
        }
    }
    if matches.is_empty() {
        let mut available: Vec<String> = std::fs::read_dir(&assets_dir)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .map(|ext| ext.to_string_lossy().eq_ignore_ascii_case("7z"))
                    .unwrap_or(false)
            })
            .map(|path| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            })
            .collect();
        available.sort();
        let available = if available.is_empty() {
            "(none)".to_string()
        } else {
            available.join(", ")
        };
        bail!(
            "No archive matching {} in {}. Present: {}",
            target
                .get("archive_name")
                .and_then(Value::as_str)
                .unwrap_or(""),
            assets_dir.display(),
            available
        );
    }
    let newest = matches
        .into_iter()
        .max_by_key(|path| {
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
        })
        .expect("non-empty matches");
    Ok(newest)
}

pub fn locate_executable(target: &Value, app_root: &Path) -> Result<PathBuf> {
    if target.get("layout").and_then(Value::as_str) == Some("auto") {
        let result = analyze_extracted_app(
            app_root,
            target
                .get("architecture")
                .and_then(Value::as_str)
                .unwrap_or("x64"),
        )?;
        info(format!(
            "Auto-detected archived browser executable: {}",
            result.executable.display()
        ));
        return Ok(result.executable);
    }
    let version_dir = find_version_dir(app_root, None)
        .ok_or_else(|| anyhow!("No version directory found under {}", app_root.display()))?;
    let exe_name = target
        .get("exe_name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("Target config requires exe_name"))?;
    let executable = version_dir.join(exe_name);
    let executable = normalize_path(&executable);
    if !executable.exists() {
        bail!(
            "Browser executable not found in archive: {}",
            executable.display()
        );
    }
    Ok(executable)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

pub fn wait_for_directory(path: &Path, timeout: Duration, interval: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if path.is_dir() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(interval);
    }
}

pub fn describe_tree(root: &Path, depth: usize) -> String {
    let mut entries: Vec<String> = Vec::new();
    let mut all: Vec<PathBuf> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut items: Vec<PathBuf> = read_dir.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        items.sort();
        for item in items {
            if item.is_dir() {
                stack.push(item.clone());
            }
            all.push(item);
        }
    }
    all.sort();
    for path in all {
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        if relative.components().count() <= depth {
            let suffix = if path.is_dir() { "/" } else { "" };
            entries.push(format!(
                "{}{}",
                relative.to_string_lossy().replace('\\', "/"),
                suffix
            ));
        }
    }
    if entries.is_empty() {
        "(empty)".to_string()
    } else {
        entries.join(", ")
    }
}

pub fn run_browser(
    executable: &Path,
    args: &[String],
    timeout: Duration,
    cwd: &Path,
) -> Result<()> {
    let mut command_text = executable.to_string_lossy().into_owned();
    for arg in args {
        command_text.push(' ');
        command_text.push_str(arg);
    }
    info(format!("Running {command_text}"));
    let start = Instant::now();
    let status = Command::new(executable)
        .args(args)
        .current_dir(cwd)
        .status();
    let status = match status {
        Ok(status) => status,
        Err(exc) => {
            bail!("Browser failed to start: {exc}");
        }
    };
    if start.elapsed() > timeout {
        bail!(
            "Browser did not exit within {}s: {command_text}",
            timeout.as_secs()
        );
    }
    let code = status.code().unwrap_or(-1);
    if code != 0 {
        bail!("Browser exited with code {code}: {command_text}");
    }
    Ok(())
}

pub fn assert_no_setdll_backup(extracted_root: &Path, executable: &Path) -> Result<()> {
    let exe_name = executable
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let backup = executable
        .parent()
        .unwrap_or(Path::new("."))
        .join(format!("{exe_name}~"));
    if backup.exists() {
        let relative = backup
            .strip_prefix(extracted_root)
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| backup.to_string_lossy().into_owned());
        bail!("Archive still contains the setdll backup {relative}; it is an un-injected copy of the browser and must not ship.");
    }
    Ok(())
}

pub fn smoke_test(
    target: &Value,
    extracted_root: &Path,
    app_root: &Path,
    executable: &Path,
) -> Result<()> {
    let data_dir_name = target
        .get("smoke_data_dir")
        .and_then(Value::as_str)
        .unwrap_or("Data");
    let data_dir = extracted_root.join(data_dir_name);
    if data_dir.exists() {
        bail!(
            "Archive already ships a '{data_dir_name}' directory: {}",
            data_dir.display()
        );
    }

    let version_file = app_root.join("version.txt");
    if version_file.exists() {
        // Not asserted against the browser's own reported version: Helium's
        // package version and its bundled Chromium version differ by design.
        let text = std::fs::read_to_string(&version_file)?;
        info(format!("version.txt records: {}", text.trim()));
    }

    let smoke_timeout = target
        .get("smoke_timeout")
        .and_then(Value::as_u64)
        .unwrap_or(120);

    run_browser(
        executable,
        &["--version".to_string()],
        Duration::from_secs(smoke_timeout),
        app_root,
    )?;

    let smoke_args: Vec<String> = target
        .get("smoke_args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| DEFAULT_SMOKE_ARGS.iter().map(|s| s.to_string()).collect());
    run_browser(
        executable,
        &smoke_args,
        Duration::from_secs(smoke_timeout + 60),
        app_root,
    )?;

    let data_timeout = target
        .get("smoke_data_timeout")
        .and_then(Value::as_u64)
        .unwrap_or(60);
    if !wait_for_directory(
        &data_dir,
        Duration::from_secs(data_timeout),
        Duration::from_millis(500),
    ) {
        bail!("Chrome++ did not create the portable data directory '{data_dir_name}', so the profile went to the user profile instead. Extracted tree: {}", describe_tree(extracted_root, 2));
    }
    info(format!(
        "Portable data directory created inside the archive: {}",
        data_dir.display()
    ));
    Ok(())
}

pub fn cleanup(extracted_root: &Path, attempts: u32, delay: Duration) -> bool {
    for attempt in 0..attempts {
        let result = if extracted_root.is_dir() {
            std::fs::remove_dir_all(extracted_root)
        } else if extracted_root.exists() {
            std::fs::remove_file(extracted_root)
        } else {
            return true;
        };
        match result {
            Ok(()) => return true,
            Err(exc) => {
                if attempt == attempts - 1 {
                    warn(format!(
                        "Could not clean up {}: {exc}",
                        extracted_root.display()
                    ));
                    return false;
                }
                std::thread::sleep(delay);
            }
        }
    }
    false
}

pub fn verify_target(
    target: &Value,
    workdir: &Path,
    archive: Option<&Path>,
    smoke: bool,
) -> Result<Value> {
    let target_id = target.get("target").and_then(Value::as_str).unwrap_or("");
    let archive = match archive {
        Some(path) => path.to_path_buf(),
        None => find_target_archive(target, workdir)?,
    };
    info(format!(
        "Verifying archive: {} ({} bytes)",
        archive
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        std::fs::metadata(&archive)?.len()
    ));
    info(format!("Archive SHA256: {}", sha256_file(&archive)?));

    let extracted_root = workdir.join("build").join("verify").join(target_id);
    remove_path(&extracted_root);
    std::fs::create_dir_all(&extracted_root)?;
    let auto_layout = target.get("layout").and_then(Value::as_str) == Some("auto");
    let allow_download = target
        .get("allow_7z_download")
        .and_then(Value::as_bool)
        .unwrap_or(!auto_layout);
    let seven_zip = find_7z_tool(
        workdir,
        if allow_download {
            SevenZipDownload::Allowed
        } else {
            SevenZipDownload::Never
        },
        target
            .get("allow_7z_system_install")
            .and_then(Value::as_bool)
            .unwrap_or(!auto_layout),
    )?;
    extract_with_7z(&archive, &extracted_root, &seven_zip)?;

    let output_dir_name = target
        .get("output_dir")
        .or_else(|| target.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("Browser");
    let app_root = crate::builder::output_dir_path(&extracted_root, target);
    if !app_root.is_dir() {
        let mut present: Vec<String> = std::fs::read_dir(&extracted_root)?
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        present.sort();
        let present = if present.is_empty() {
            "(empty)".to_string()
        } else {
            present.join(", ")
        };
        bail!("Archive does not contain '{output_dir_name}'. Root contains: {present}");
    }

    let executable = locate_executable(target, &app_root)?;
    let injected = crate::builder::inject_module_path(target, &app_root, &executable)?;
    assert_portable_version_import(&injected)?;
    assert_no_setdll_backup(&extracted_root, &injected)?;
    let forbidden = target
        .get("forbidden_file_names")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert_no_forbidden_files(&extracted_root, &forbidden)?;
    // 验包是最后一道门：解压树里还有更新器，说明构建期漏删或产物被换过。
    assert_no_self_updaters(&extracted_root)?;
    assert_target_architecture(target, &app_root, &executable, &injected)?;

    if smoke {
        smoke_test(target, &extracted_root, &app_root, &executable)?;
    } else {
        info("Smoke launch disabled; import table check only.");
    }

    cleanup(&extracted_root, 4, Duration::from_secs(3));

    info(format!(
        "Verification passed: {}",
        archive
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    ));
    Ok(json!({
        "archive": archive.to_string_lossy(),
        "executable": executable.to_string_lossy(),
    }))
}

fn assert_target_architecture(
    target: &Value,
    app_root: &Path,
    executable: &Path,
    injected: &Path,
) -> Result<()> {
    let expected = target
        .get("architecture")
        .and_then(Value::as_str)
        .unwrap_or("x64")
        .to_ascii_lowercase();
    let mut binaries = vec![executable.to_path_buf()];
    if injected != executable {
        binaries.push(injected.to_path_buf());
    }
    let base_len = binaries.len();
    let mut dirs = vec![app_root.to_path_buf()];
    if let Some(parent) = executable.parent() {
        dirs.push(parent.to_path_buf());
    }
    if let Some(version_dir) = find_version_dir(app_root, None) {
        dirs.push(version_dir);
    }
    let mut seen: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        let dll = dir.join("version.dll");
        if !dll.is_file() {
            continue;
        }
        let key = std::fs::canonicalize(&dll).unwrap_or_else(|_| dll.clone());
        if seen.contains(&key) {
            continue;
        }
        seen.push(key);
        binaries.push(dll);
    }
    if binaries.len() == base_len {
        bail!(
            "version.dll not found next to {} or in {}",
            executable.display(),
            app_root.display()
        );
    }
    for binary in binaries {
        let actual = read_pe_machine(&binary)?;
        if actual != expected {
            bail!(
                "Architecture mismatch: expected {expected}, found {actual}: {}",
                binary.display()
            );
        }
        info(format!(
            "{expected} PE verified: {}",
            binary
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        ));
    }
    Ok(())
}

pub fn host_can_run(arch: &str) -> bool {
    !arch.eq_ignore_ascii_case("arm64") || cfg!(target_arch = "aarch64")
}

pub fn verify_targets(
    config: &Value,
    target_names: &[String],
    workdir: &Path,
    smoke: bool,
) -> Result<Vec<String>> {
    let mut verified: Vec<String> = Vec::new();
    for target_name in target_names {
        let target = get_target(config, target_name)?;
        let prefix = target
            .get("env_prefix")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| env_name(target_name));
        let update_flag = format!("{prefix}_UPDATE");
        let updated = std::env::var(&update_flag)
            .map(|value| value.to_lowercase() == "true")
            .unwrap_or(false);
        let forced = std::env::var("GITHUB_EVENT_NAME").unwrap_or_default() == "workflow_dispatch";
        if std::env::var(&update_flag).is_ok() && !(updated || forced) {
            info(format!(
                "Skipping {target_name}; it was not rebuilt in this run."
            ));
            continue;
        }
        let arch = target
            .get("architecture")
            .and_then(Value::as_str)
            .unwrap_or("x64");
        let smoke_here = smoke && host_can_run(arch);
        if smoke && !smoke_here {
            info(format!(
                "{target_name}: {arch} payload on this host - smoke launch skipped, PE checks still run."
            ));
        }
        verify_target(&target, workdir, None, smoke_here)?;
        verified.push(target_name.clone());
    }

    if !verified.is_empty() {
        let mut sorted = verified.clone();
        sorted.sort();
        write_env(&[("VERIFIED_TARGETS".to_string(), sorted.join(","))])?;
    }
    Ok(verified)
}
