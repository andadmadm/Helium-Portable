use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use base64::Engine;
use sha2::{Digest, Sha256};

use crate::log_fmt::{info, warn};

struct HashingWriter<'a, W: std::io::Write> {
    inner: W,
    digest: &'a mut Sha256,
    downloaded: &'a mut u64,
}
impl<W: std::io::Write> std::io::Write for HashingWriter<'_, W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.digest.update(&buf[..written]);
        *self.downloaded += written as u64;
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

pub const SEVEN_ZIP_URLS: [&str; 2] = [
    "https://www.7-zip.org/a/7zr.exe",
    "https://raw.githubusercontent.com/develar/7zip-bin/master/win/x64/7za.exe",
];

pub const LOCAL_7ZR: &str = "7zr.exe";

pub const SYSTEM_7Z_PATHS: [&str; 2] = [
    r"C:\Program Files\7-Zip\7z.exe",
    r"C:\Program Files (x86)\7-Zip\7z.exe",
];

pub const ABSOLUTE_VERSION_DLL_PATTERN: &str = r"[A-Za-z]:\\[^\x00]*version\.dll";

const CHUNK_SIZE: usize = 1024 * 1024;

pub fn human_size(size: Option<f64>) -> String {
    let Some(mut value) = size else {
        return String::new();
    };
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024.0 || unit == "GB" {
            return if unit == "B" {
                format!("{value:.0} {unit}")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} GB")
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut chunk = vec![0u8; CHUNK_SIZE];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        digest.update(&chunk[..read]);
    }
    Ok(hex::encode(digest.finalize()))
}

pub fn normalize_sha256(value: Option<&str>) -> Result<Option<String>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_empty() {
        return Ok(None);
    }

    let mut text = value.trim();
    if let Some(pos) = text.find(':') {
        text = text[pos + 1..].trim();
    }

    if let Some(hex_text) = try_hex_digest(text) {
        return Ok(Some(hex_text));
    }
    try_base64_digest(text)
        .map(Some)
        .map_err(|_| unrecognized_sha256_error(value))
}

fn try_hex_digest(text: &str) -> Option<String> {
    if text.len() != 64 {
        return None;
    }
    hex::decode(text).ok().map(hex::encode)
}

fn try_base64_digest(text: &str) -> Result<String> {
    let decoded = base64::engine::general_purpose::STANDARD.decode(text)?;
    if decoded.len() != 32 {
        bail!("digest is not 32 bytes");
    }
    Ok(hex::encode(decoded))
}

fn unrecognized_sha256_error(value: &str) -> anyhow::Error {
    anyhow!("Unrecognized SHA256 digest: {}", py_repr(value))
}

fn py_repr(value: &str) -> String {
    let use_double = value.contains('\'') && !value.contains('"');
    let (quote, escaped_quote): (char, String) = if use_double {
        ('"', "\\\"".to_string())
    } else {
        ('\'', "\\'".to_string())
    };
    let mut out = String::with_capacity(value.len() + 2);
    out.push(quote);
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote => out.push_str(&escaped_quote),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

pub fn verify_file_digest(path: &Path, sha256: Option<&str>, size: Option<u64>) -> Result<()> {
    if let Some(size) = size {
        let actual_size = fs::metadata(path)?.len();
        if size != actual_size {
            bail!(
                "Size mismatch for {}: expected {} bytes, got {}",
                path.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                size,
                actual_size
            );
        }
    }

    if let Some(sha256) = sha256 {
        let expected = normalize_sha256(Some(sha256))?.ok_or_else(|| {
            anyhow!(
                "SHA256 mismatch for {}: expected None, got <not verified yet>",
                path.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default()
            )
        })?;
        let actual = sha256_file(path)?;
        if actual != expected {
            bail!(
                "SHA256 mismatch for {}: expected {}, got {}",
                path.file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                expected,
                actual
            );
        }
        info(format!(
            "SHA256 verified: {} {}",
            path.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default(),
            actual
        ));
    }
    Ok(())
}

pub fn download_file(
    url: &str,
    path: &Path,
    verify_ssl: bool,
    skip_existing: bool,
    sha256: Option<&str>,
    size: Option<u64>,
    warn_unverified: bool,
) -> Result<PathBuf> {
    if skip_existing && path.exists() {
        match verify_file_digest(path, sha256, size) {
            Ok(()) => {
                info(format!(
                    "File exists, skipping download: {}",
                    path.display()
                ));
                return Ok(path.to_path_buf());
            }
            Err(exc) => {
                warn(format!("Cached download rejected, fetching again: {exc}"));
                remove_path(path);
            }
        }
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    info(format!("Downloading {url}"));

    let client = reqwest::blocking::Client::builder()
        .user_agent(crate::release::DEFAULT_USER_AGENT)
        .danger_accept_invalid_certs(!verify_ssl)
        .connect_timeout(std::time::Duration::from_secs(120))
        .tcp_keepalive(std::time::Duration::from_secs(30))
        .build()?;
    let mut response = client.get(url).send()?.error_for_status()?;

    let mut digest = Sha256::new();
    let mut downloaded: u64 = 0;
    let file = fs::File::create(path)?;
    let mut hashing_writer = HashingWriter {
        inner: file,
        digest: &mut digest,
        downloaded: &mut downloaded,
    };
    std::io::copy(&mut response, &mut hashing_writer)?;
    drop(hashing_writer);
    drop(response);

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    if let Some(size) = size {
        if size != downloaded {
            remove_path(path);
            bail!("Size mismatch for {name}: expected {size} bytes, got {downloaded}");
        }
    }

    if let Some(sha256) = sha256 {
        let expected = normalize_sha256(Some(sha256))?.ok_or_else(|| {
            remove_path(path);
            anyhow!("SHA256 mismatch for {name}: expected None, got <digest of downloaded bytes>")
        })?;
        let actual = hex::encode(digest.finalize());
        if actual != expected {
            remove_path(path);
            bail!("SHA256 mismatch for {name}: expected {expected}, got {actual}");
        }
        info(format!("SHA256 verified: {name} {actual}"));
    } else if warn_unverified {
        warn(format!(
            "Upstream provided no SHA256 for {name}; downloaded bytes are unverified."
        ));
    }

    Ok(path.to_path_buf())
}

fn install_7z_with_chocolatey() -> Result<Option<String>> {
    if which("choco").is_none() {
        return Ok(None);
    }

    info("Trying to install 7-Zip with Chocolatey.");
    let output = Command::new("choco")
        .args(["install", "7zip", "-y", "--no-progress"])
        .output();
    let output = match output {
        Ok(output) => output,
        Err(_) => return Ok(None),
    };
    if !output.stdout.is_empty() {
        print!("{}", String::from_utf8_lossy(&output.stdout));
    }
    if !output.status.success() {
        if !output.stderr.is_empty() {
            print!("{}", String::from_utf8_lossy(&output.stderr));
        }
        return Ok(None);
    }

    for path in SYSTEM_7Z_PATHS {
        if Path::new(path).exists() {
            return Ok(Some(path.to_string()));
        }
    }
    if which("7z").is_some() {
        return Ok(Some("7z".to_string()));
    }
    Ok(None)
}

fn which(name: &str) -> Option<PathBuf> {
    let is_windows = cfg!(windows);
    let candidate_has_ext = name.contains('.') && !name.ends_with('.');
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let base = dir.join(name);
        if is_windows && !candidate_has_ext {
            for ext in [".com", ".exe", ".bat", ".cmd"] {
                let with_ext = PathBuf::from(format!("{}{}", base.display(), ext));
                if with_ext.is_file() {
                    return Some(with_ext);
                }
            }
        }
        if base.is_file() {
            return Some(base);
        }
    }
    None
}

pub enum SevenZipDownload {
    Never,
    Allowed,
}

pub fn find_7z_tool(
    workdir: &Path,
    allow_download: SevenZipDownload,
    allow_system_install: bool,
) -> Result<String> {
    for path in SYSTEM_7Z_PATHS {
        if Path::new(path).exists() {
            info(format!("Using system 7-Zip: {path}"));
            return Ok(path.to_string());
        }
    }

    let local_7zr = workdir.join(LOCAL_7ZR);
    if local_7zr.exists() {
        info(format!("Using local 7zr.exe: {}", local_7zr.display()));
        return Ok(local_7zr.to_string_lossy().into_owned());
    }

    if which("7z").is_some() {
        info("Using 7z from PATH");
        return Ok("7z".to_string());
    }

    if matches!(allow_download, SevenZipDownload::Never) {
        bail!(
            "7-Zip was not found. Static package inspection will not download or install it; \
             place 7zr.exe in the builder directory or install 7-Zip yourself."
        );
    }

    info("7-Zip not found. Downloading standalone extractor.");
    let mut last_error: Option<anyhow::Error> = None;
    for url in SEVEN_ZIP_URLS {
        match download_file(url, &local_7zr, true, false, None, None, false) {
            Ok(_) => return Ok(local_7zr.to_string_lossy().into_owned()),
            Err(exc) => {
                warn(format!("Failed to download 7-Zip from {url}: {exc}"));
                remove_path(&local_7zr);
                last_error = Some(exc);
            }
        }
    }

    if allow_system_install {
        let chocolatey_7z = install_7z_with_chocolatey()?;
        if let Some(chocolatey_7z) = chocolatey_7z {
            info(format!("Using Chocolatey-installed 7-Zip: {chocolatey_7z}"));
            return Ok(chocolatey_7z);
        }
    }

    bail!(
        "Unable to locate 7-Zip. Last download error: {}",
        last_error
            .map(|e| e.to_string())
            .unwrap_or_else(|| "None".to_string())
    );
}

pub fn extract_with_7z(archive: &Path, output_dir: &Path, seven_zip_path: &str) -> Result<()> {
    fs::create_dir_all(output_dir)?;
    let cmd = [
        seven_zip_path,
        "x",
        &archive.to_string_lossy(),
        "-y",
        &format!("-o{}", output_dir.display()),
    ];
    info(format!("Extracting {}", archive.display()));
    let output = Command::new(cmd[0])
        .args(&cmd[1..])
        .output()
        .map_err(|exc| anyhow!("Extraction failed: {}: {exc}", archive.display()))?;
    if !output.status.success() {
        print!("{}", String::from_utf8_lossy(&output.stdout));
        print!("{}", String::from_utf8_lossy(&output.stderr));
        bail!("Extraction failed: {}", archive.display());
    }
    Ok(())
}

pub fn find_child_dir(root: &Path, name: &str) -> Option<PathBuf> {
    let direct = root.join(name);
    if direct.exists() {
        return Some(direct);
    }

    let name_lower = name.to_lowercase();
    walk_entries(root).into_iter().find(|item| {
        item.is_dir()
            && item.file_name().map(|n| n.to_string_lossy().to_lowercase())
                == Some(name_lower.clone())
    })
}

pub fn find_child_file(root: &Path, name: &str) -> Option<PathBuf> {
    let direct = root.join(name);
    if direct.exists() {
        return Some(direct);
    }

    let name_lower = name.to_lowercase();
    walk_entries(root).into_iter().find(|item| {
        item.is_file()
            && item.file_name().map(|n| n.to_string_lossy().to_lowercase())
                == Some(name_lower.clone())
    })
}

fn walk_entries(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read_dir) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = read_dir.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        entries.sort();
        for entry in entries {
            if entry.is_dir() {
                stack.push(entry.clone());
            }
            out.push(entry);
        }
    }
    out
}

pub fn find_version_dir(root: &Path, preferred_version: Option<&str>) -> Option<PathBuf> {
    if let Some(preferred) = preferred_version {
        let candidate = root.join(preferred);
        if candidate.is_dir() {
            return Some(candidate);
        }
    }

    let read_dir = fs::read_dir(root).ok()?;
    for item in read_dir.filter_map(|e| e.ok()).map(|e| e.path()) {
        if !item.is_dir() {
            continue;
        }
        let Some(name) = item.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            continue;
        };
        if name.is_empty() || !name.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            continue;
        }
        if name.chars().all(|c| c.is_ascii_digit() || c == '.') {
            return Some(item);
        }
    }
    None
}

/// Windows 上刚解出的 exe 常被杀软/索引器抓着句柄，remove_dir_all / remove_file 会瞬时
/// os error 145/32；重试几轮再放弃。静默吞掉的错误调用方随后 rename/重建会
/// 把不可删除的残留暴露出来。文件也走同一套重试：被锁住的恰恰常是刚解出来的 exe。
pub fn remove_path(path: &Path) {
    let directory = path.is_dir();
    if !directory && !path.exists() {
        return;
    }
    for attempt in 0..4 {
        let result = if directory {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
        match result {
            Ok(()) => return,
            Err(_) if attempt < 3 => std::thread::sleep(Duration::from_millis(300)),
            Err(_) => return,
        }
    }
}

pub fn assert_no_forbidden_files(root: &Path, forbidden: &[String]) -> Result<()> {
    let forbidden: std::collections::HashSet<String> =
        forbidden.iter().map(|name| name.to_lowercase()).collect();
    if forbidden.is_empty() {
        return Ok(());
    }

    let mut matches: Vec<String> = walk_entries(root)
        .into_iter()
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_lowercase())
                    .is_some_and(|name| forbidden.contains(&name))
        })
        .filter_map(|path| {
            path.strip_prefix(root)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        })
        .collect();
    matches.sort();
    if !matches.is_empty() {
        bail!("Build contains forbidden file(s): {}", matches.join(", "));
    }
    Ok(())
}

/// 独立更新器的文件名（大小写不敏感）。
///
/// 便携层只靠 setdll 把 `version.dll` 写成注入目标的第一条导入项，所以谁改得动那个
/// 模块或整个程序目录，谁就能把用户数据悄悄顶回系统目录。独立运行的更新器进程
/// （Omaha / EdgeUpdate / Opera autoupdate / Squirrel）正是这样的改写者，而且它不读
/// `chrome++.ini`，参数屏蔽对它无效——只能在构建期物理移除。
///
/// 清单里刻意没有 DLL：主程序可能静态导入它（Helium 的 `WinSparkle.dll` 就是），删了
/// 会启动崩溃。这类内置更新库的处置方式仍是参数屏蔽（子仓库的
/// `chrome++/chrome++.override.ini` 把更新地址指向 `https://updates.invalid/`），
/// 与这里的删除是两回事。
/// 清单里宁可多写几个：某个渠道没带这个更新器就是空操作，漏掉一个才是洞。
pub const SELF_UPDATER_FILE_NAMES: [&str; 13] = [
    "GoogleUpdate.exe",
    "GoogleUpdater.exe",
    "MicrosoftEdgeUpdate.exe",
    "msedgeupdate.exe",
    "BraveUpdate.exe",
    "BraveUpdateOnDemand.exe",
    "VivaldiUpdate.exe",
    "opera_autoupdate.exe",
    "updater.exe",
    "Update.exe",
    "Squirrel.exe",
    "chrome_installer.exe",
    "slupdate.exe",
];

/// 独立更新器的目录名（大小写不敏感），命中即整棵删除。
///
/// 这里只写**产品专属**名字。`updates` / `updater` 这类泛名看起来更保险，实际风险更大：
/// 目录是整棵删的，连里面的 DLL 一起没了，而误删不会让构建红——只有用户发现某个功能
/// 不对。泛名的命中情况没法在本地确认（八条产品线要真跑一遍才知道产物树长什么样），
/// 所以宁可漏（漏了断言会红、更新器名字按渠道补进清单），不要静默删。
pub const SELF_UPDATER_DIR_NAMES: [&str; 4] =
    ["GoogleUpdate", "EdgeUpdate", "BraveUpdate", "VivaldiUpdate"];

fn self_updater_names() -> (Vec<String>, Vec<String>) {
    (
        SELF_UPDATER_FILE_NAMES
            .iter()
            .map(|name| name.to_lowercase())
            .collect(),
        SELF_UPDATER_DIR_NAMES
            .iter()
            .map(|name| name.to_lowercase())
            .collect(),
    )
}

fn self_updater_hit(path: &Path, files: &[String], dirs: &[String]) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
        return false;
    };
    (path.is_dir() && dirs.contains(&name)) || (path.is_file() && files.contains(&name))
}

/// 物理删除产物里的独立更新器，返回被删掉的相对路径。
///
/// 只加参数不行：更新器是独立 exe，参数管不到它启动后做的事——它会替换注入目标或
/// 重建整个程序目录，`version.dll` 的导入当场消失。从深到浅遍历，命中目录整个删掉，
/// 子项随父目录一起消失（后续条目已不存在，`is_dir`/`is_file` 会自然跳过）。
pub fn strip_self_updaters(root: &Path) -> Result<Vec<String>> {
    let (files, dirs) = self_updater_names();
    let mut entries = walk_entries(root);
    entries.sort_by_key(|path| std::cmp::Reverse(path.components().count()));

    let mut removed = Vec::new();
    for entry in entries {
        if !self_updater_hit(&entry, &files, &dirs) {
            continue;
        }
        let rel = entry
            .strip_prefix(root)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| entry.to_string_lossy().into_owned());
        remove_path(&entry);
        // remove_path 会静默放弃（文件被占着），所以只按「现在真的不在了」记账，
        // 否则日志会骗人，排查随机红的时候会被带偏。
        if entry.exists() {
            warn(format!("Could not remove bundled self-updater: {rel}"));
            continue;
        }
        info(format!("Removed bundled self-updater: {rel}"));
        removed.push(rel);
    }
    Ok(removed)
}

/// 断言产物里不再有清单内的独立更新器。
///
/// 删除走 `remove_path`，文件被杀软或索引器占着句柄时它会静默放弃，所以构建期（写
/// 成品目录之前）和验包期（解压之后）各断言一次：漏删必须让构建失败，而不是带着
/// 更新器发出去。
pub fn assert_no_self_updaters(root: &Path) -> Result<()> {
    let (files, dirs) = self_updater_names();
    let mut matches: Vec<String> = walk_entries(root)
        .into_iter()
        .filter(|path| self_updater_hit(path, &files, &dirs))
        .filter_map(|path| {
            path.strip_prefix(root)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
        })
        .collect();
    matches.sort();
    if !matches.is_empty() {
        bail!(
            "Build still contains bundled self-updater(s): {}",
            matches.join(", ")
        );
    }
    Ok(())
}
