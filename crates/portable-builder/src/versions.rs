use anyhow::{bail, Result};

pub fn compare_versions(v1: &str, v2: &str) -> i32 {
    if v1.is_empty() || v2.is_empty() {
        return 0;
    }
    let (Some(parts1), Some(parts2)) = (parse_parts(v1), parse_parts(v2)) else {
        return 0;
    };
    for index in 0..parts1.len().max(parts2.len()) {
        let p1 = parts1.get(index).copied().unwrap_or(0);
        let p2 = parts2.get(index).copied().unwrap_or(0);
        if p1 > p2 {
            return 1;
        }
        if p1 < p2 {
            return -1;
        }
    }
    0
}

fn parse_parts(version: &str) -> Option<Vec<i64>> {
    version
        .split('.')
        .map(|part| part.trim().parse::<i64>().ok())
        .collect()
}

pub fn major_version(version: &str) -> Option<&str> {
    if version.is_empty() {
        return None;
    }
    version.split('.').next()
}

pub fn is_upgrade(new_version: &str, old_version: &str) -> bool {
    compare_versions(new_version, old_version) > 0
}

pub fn is_major_update(new_version: &str, old_version: &str) -> bool {
    let (Some(new_major), Some(old_major)) =
        (major_version(new_version), major_version(old_version))
    else {
        return false;
    };
    !new_major.is_empty() && !old_major.is_empty() && new_major != old_major
}

pub fn is_minor_update(new_version: &str, old_version: &str) -> bool {
    let (Some(new_major), Some(old_major)) =
        (major_version(new_version), major_version(old_version))
    else {
        return false;
    };
    !new_major.is_empty()
        && !old_major.is_empty()
        && new_major == old_major
        && new_version != old_version
}

fn segment_changed(new_version: &str, old_version: &str, depth: usize) -> Result<bool> {
    let parts_new: Vec<&str> = new_version.split('.').collect();
    let parts_old: Vec<&str> = old_version.split('.').collect();
    for index in 0..depth {
        let p_new = parse_segment(&parts_new, index)?;
        let p_old = parse_segment(&parts_old, index)?;
        if p_new != p_old {
            return Ok(true);
        }
    }
    Ok(false)
}

fn parse_segment(parts: &[&str], index: usize) -> Result<i64> {
    match parts.get(index) {
        Some(part) => part
            .trim()
            .parse::<i64>()
            .map_err(|_| anyhow::anyhow!("invalid literal for int() with base 10: {part:?}")),
        None => Ok(0),
    }
}

/// Whether a version change should mint a new GitHub Release (the
/// `create_new_release_on` config key).
///
/// Policies:
/// - major (default): only when the first version segment changes. Fits
///   Chrome/Edge, where 147 -> 148 is a real major and same-major patches
///   should replace the latest assets in place.
/// - upgrade (alias `any`): any strictly newer version. Fits Helium, whose
///   first segment is permanently 0 and every 0.minor.patch is a distinct
///   upstream release.
/// - minor: strictly newer AND the first or second segment changed.
///
/// 未知策略直接报错；空版本号不参与策略校验，直接判定为不建新 Release。
pub fn should_create_new_release(
    policy: Option<&str>,
    new_version: &str,
    old_version: &str,
) -> Result<bool> {
    if new_version.is_empty() || old_version.is_empty() {
        return Ok(false);
    }
    let policy = policy.unwrap_or("major");
    let normalized = policy.trim().to_lowercase();
    if normalized.is_empty() || normalized == "major" {
        return Ok(is_major_update(new_version, old_version));
    }
    if normalized == "upgrade" || normalized == "any" {
        return Ok(is_upgrade(new_version, old_version));
    }
    if normalized == "minor" {
        return Ok(
            is_upgrade(new_version, old_version) && segment_changed(new_version, old_version, 2)?
        );
    }
    bail!("Unknown create_new_release policy '{policy}'; expected major, upgrade, or minor");
}
