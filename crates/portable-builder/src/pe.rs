use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::Result;
use pelite::image::{IMAGE_DIRECTORY_ENTRY_IMPORT, IMAGE_DIRECTORY_ENTRY_RESOURCE};

const MACHINE_X86: u16 = 0x014C;
const MACHINE_X64: u16 = 0x8664;
const MACHINE_ARM64: u16 = 0xAA64;

const FALLBACK_TRANSLATIONS: [(u16, u16); 3] =
    [(0x0409, 0x04B0), (0x0409, 0x04E4), (0x0804, 0x04B0)];

const VERSION_FIELDS: [&str; 6] = [
    "CompanyName",
    "FileDescription",
    "FileVersion",
    "OriginalFilename",
    "ProductName",
    "ProductVersion",
];

fn pe_layout(data: &[u8]) -> Result<()> {
    if data.len() < 0x40 || data.get(..2) != Some(b"MZ".as_slice()) {
        anyhow::bail!("Not a PE image (missing MZ signature).");
    }
    let pe_offset = match data.get(0x3C..0x40).map(<[u8; 4]>::try_from) {
        Some(Ok(bytes)) => u32::from_le_bytes(bytes) as usize,
        _ => anyhow::bail!("Not a PE image (missing PE signature)."),
    };
    if data.get(pe_offset..pe_offset + 4) != Some(b"PE\0\0".as_slice()) {
        anyhow::bail!("Not a PE image (missing PE signature).");
    }
    let coff = pe_offset + 4;
    let read_u16 = |offset: usize| -> Result<u16> {
        data.get(offset..offset + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or_else(|| anyhow::anyhow!("Not a PE image (missing PE signature)."))
    };
    let read_u32 = |offset: usize| -> Result<u32> {
        data.get(offset..offset + 4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
            .ok_or_else(|| anyhow::anyhow!("Not a PE image (missing PE signature)."))
    };
    let section_count = read_u16(coff + 2)?;
    let optional_size = read_u16(coff + 16)?;
    let optional = coff + 20;
    let optional_magic = read_u16(optional)?;
    if optional_magic != 0x20B && optional_magic != 0x10B {
        anyhow::bail!("Unsupported PE optional header magic 0x{optional_magic:x}.");
    }
    let data_directories = if optional_magic == 0x20B {
        optional + 112
    } else {
        optional + 96
    };
    for index in 0..16 {
        let entry = data_directories + index * 8;
        read_u32(entry)?;
        read_u32(entry + 4)?;
    }
    let section_table = optional + optional_size as usize;
    for index in 0..section_count as usize {
        let entry = section_table + index * 40;
        for probe in [0, 8, 12, 16, 20] {
            read_u32(entry + probe)?;
        }
    }
    Ok(())
}

type PeFile<'a> = pelite::PeFile<'a>;

fn parse_pe(data: &[u8]) -> Result<PeFile<'_>> {
    pe_layout(data)?;
    pelite::PeFile::from_bytes(data)
        .map_err(|err| anyhow::anyhow!("Not a PE image (missing PE signature). {err}"))
}

pub fn read_pe_machine(path: &Path) -> Result<String> {
    let data = std::fs::read(path)?;
    let file = parse_pe(&data)?;
    let machine = file.file_header().Machine;
    Ok(match machine {
        MACHINE_X86 => "x86".to_string(),
        MACHINE_X64 => "x64".to_string(),
        MACHINE_ARM64 => "arm64".to_string(),
        other => format!("0x{other:04x}"),
    })
}

/// The DLL name strings from the PE import directory, in table order.
pub fn read_pe_import_names(path: &Path) -> Result<Vec<String>> {
    Ok(read_pe_import_names_with_section(path)?.0)
}

fn read_pe_import_names_with_section(path: &Path) -> Result<(Vec<String>, Option<String>)> {
    let data = std::fs::read(path)?;
    let file = parse_pe(&data)?;
    let dir = file
        .data_directory()
        .get(IMAGE_DIRECTORY_ENTRY_IMPORT)
        .ok_or_else(|| anyhow::anyhow!("Not a PE image (missing PE signature)."))?;
    if dir.VirtualAddress == 0 {
        return Ok((Vec::new(), None));
    }
    let import_section = section_for_rva(&file, dir.VirtualAddress).ok_or_else(|| {
        anyhow::anyhow!(
            "Import directory RVA 0x{:x} falls outside every section: {}",
            dir.VirtualAddress,
            path.display()
        )
    })?;
    let imports = file
        .imports()
        .map_err(|err| anyhow::anyhow!("Not a PE image (missing PE signature). {err}"))?;
    let mut names = Vec::new();
    for desc in imports {
        if let Ok(name) = desc.dll_name() {
            let text = match name.to_str() {
                Ok(text) => text.to_string(),
                Err(_) => String::from_utf8_lossy(name.c_str()).into_owned(),
            };
            names.push(text);
        }
    }
    Ok((names, Some(import_section)))
}

fn section_for_rva(file: &PeFile<'_>, rva: u32) -> Option<String> {
    for header in file.section_headers() {
        let span = header.VirtualSize.max(header.SizeOfRawData);
        if span != 0
            && rva >= header.VirtualAddress
            && rva < header.VirtualAddress.wrapping_add(span)
        {
            let trimmed = match header.Name.iter().rposition(|&b| b != 0) {
                Some(last) => &header.Name[..=last],
                None => &[],
            };
            let name: String = trimmed
                .iter()
                .map(|&b| {
                    if b.is_ascii() {
                        b as char
                    } else {
                        char::REPLACEMENT_CHARACTER
                    }
                })
                .collect();
            return Some(name);
        }
    }
    None
}

static ABSOLUTE_VERSION_DLL: std::sync::LazyLock<regex::bytes::Regex> =
    std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r#"(?i)[A-Za-z]:\\[^\x00]*version\.dll"#)
            .expect("ABSOLUTE_VERSION_DLL regex is static and valid")
    });

/// The browser executable must load our injected, relatively-referenced
/// version.dll FIRST (setdll/Detours prepends it so the loader resolves it
/// before Chromium's system VERSION.dll), the first import must carry no
/// drive or leading slash, and the raw file must contain no absolute
/// `[A-Za-z]:\\...version.dll` string (absolute path = injection failed).
pub fn assert_portable_version_import(path: &Path) -> Result<Vec<String>> {
    assert_portable_version_import_named(path, "version.dll")
}

pub fn assert_portable_version_import_named(path: &Path, dll_name: &str) -> Result<Vec<String>> {
    let path_str = path.display();
    let (imports, import_section) = read_pe_import_names_with_section(path)?;
    let listed = if imports.is_empty() {
        "(none)".to_string()
    } else {
        imports.join(", ")
    };
    if imports.is_empty() {
        anyhow::bail!("{path_str} has no import directory; it cannot load {dll_name}.");
    }

    let first = &imports[0];
    let first_name = first
        .trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    if !first_name.eq_ignore_ascii_case(dll_name) {
        anyhow::bail!(
            "{path_str} does not load {dll_name} first, so DLL injection did not take effect. \
             Imports: {listed}"
        );
    }

    let bytes = first.as_bytes();
    let has_drive = (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic())
        || first.starts_with("\\\\");
    if has_drive || first.starts_with(['\\', '/']) {
        anyhow::bail!("{path_str} imports {dll_name} through a non-portable path: {first}");
    }

    let mut raw_matches: Vec<String> = ABSOLUTE_VERSION_DLL
        .find_iter(std::fs::read(path)?.as_slice())
        .map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned())
        .collect();
    raw_matches.sort();
    raw_matches.dedup();
    if let Some(first_match) = raw_matches.first() {
        anyhow::bail!("{path_str} contains non-portable version.dll import: {first_match}");
    }

    crate::log_fmt::info(format!(
        "Import table verified (directory in '{}'): {listed}",
        import_section.as_deref().unwrap_or("")
    ));
    Ok(imports)
}

pub fn read_version_info(path: &Path) -> Result<BTreeMap<String, String>> {
    let data = std::fs::read(path)?;
    let file = parse_pe(&data)?;
    let mut result = BTreeMap::new();

    let Ok(resources) = file.resources() else {
        return Ok(result);
    };
    let Ok(version_info) = resources.version_info() else {
        return Ok(result);
    };

    let mut translations: Vec<(u16, u16)> = version_info
        .translation()
        .iter()
        .map(|lang| (lang.lang_id, lang.charset_id))
        .collect();
    translations.extend(FALLBACK_TRANSLATIONS);

    let mut seen = HashSet::new();
    for (language, codepage) in translations {
        if !seen.insert((language, codepage)) {
            continue;
        }
        let lang = pelite::resources::version_info::Language {
            lang_id: language,
            charset_id: codepage,
        };
        // Case-insensitive key resolution: Windows' VerQueryValueW matches the
        // table keys without case sensitivity (Opera 的安装包把键写成小写
        // "productname"），但完全匹配的键优先于大小写变体；每个字段只取第一
        // 个命中的值。
        let string_keys = version_info_keys(&version_info, lang);
        for field in VERSION_FIELDS {
            if result.contains_key(field) {
                continue;
            }
            let resolved = if string_keys.iter().any(|key| key == field) {
                field
            } else {
                string_keys
                    .iter()
                    .find(|key| key.eq_ignore_ascii_case(field))
                    .map(String::as_str)
                    .unwrap_or(field)
            };
            if let Some(value) = version_info.value(lang, resolved) {
                let value = value.trim();
                if !value.is_empty() {
                    result.insert(field.to_string(), value.to_string());
                }
            }
        }
    }
    Ok(result)
}

fn version_info_keys<'a>(
    version_info: &pelite::resources::version_info::VersionInfo<'a>,
    lang: pelite::resources::version_info::Language,
) -> Vec<String> {
    let mut keys = Vec::new();
    version_info.strings(lang, |key, _value| keys.push(key.to_string()));
    keys
}

pub struct PeResource {
    pub kind: String,
    pub name: String,
    pub language: String,
    pub data: Vec<u8>,
}

pub fn iter_pe_resources(path: &Path) -> Result<Vec<PeResource>> {
    let data = std::fs::read(path)?;
    let file = parse_pe(&data)?;
    let Some(dir) = file.data_directory().get(IMAGE_DIRECTORY_ENTRY_RESOURCE) else {
        return Ok(Vec::new());
    };
    if dir.VirtualAddress == 0 || dir.Size == 0 {
        return Ok(Vec::new());
    }
    let Ok(resources) = file.resources() else {
        return Ok(Vec::new());
    };
    let Ok(root) = resources.root() else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut parts = Vec::new();
    walk_resource_dir(&root, &mut parts, &mut out);
    Ok(out)
}

fn walk_resource_dir(
    dir: &pelite::resources::Directory<'_>,
    parts: &mut Vec<String>,
    out: &mut Vec<PeResource>,
) {
    for entry in dir.entries() {
        let raw_name = entry.image().Name;
        let name = if raw_name & 0x8000_0000 == 0 {
            raw_name.to_string()
        } else {
            match entry.name() {
                Ok(name) => name.to_string(),
                Err(_) => continue,
            }
        };
        if entry.is_dir() {
            if let Ok(pelite::resources::Entry::Directory(child)) = entry.entry() {
                parts.push(name);
                walk_resource_dir(&child, parts, out);
                parts.pop();
            }
            continue;
        }
        if let Ok(pelite::resources::Entry::DataEntry(data_entry)) = entry.entry() {
            let size = data_entry.size();
            let bytes = data_entry.bytes().ok();
            if bytes.is_none_or(|b| b.len() != size) {
                continue;
            }
            let mut ids: [String; 3] = ["0".into(), "0".into(), "0".into()];
            for (i, part) in parts.iter().enumerate().take(3) {
                ids[i] = part.clone();
            }
            if parts.len() < 3 {
                ids[parts.len()] = name;
            }
            out.push(PeResource {
                kind: ids[0].clone(),
                name: ids[1].clone(),
                language: ids[2].clone(),
                data: bytes.unwrap_or_default().to_vec(),
            });
        }
    }
}
