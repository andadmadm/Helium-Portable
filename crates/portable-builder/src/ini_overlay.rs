use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum IniOverlayError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("Unable to decode ini file: {0}")]
    Undecodable(String),
    #[error("Override line is not a key=value assignment: {0}")]
    NotAssignment(String),
    #[error("Override line has an empty key: {0:?}")]
    EmptyKey(String),
    #[error("chrome++.override.ini sets keys the baseline does not define: {unknown}. chrome++ silently ignores unknown keys, so this is treated as an error - check the spelling, or whether upstream removed the option.")]
    UnknownKeys { unknown: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IniEncoding {
    #[default]
    Utf16,
    Utf8Sig,
    Utf8,
}

impl IniEncoding {
    pub fn name(self) -> &'static str {
        match self {
            Self::Utf16 => "utf-16",
            Self::Utf8Sig => "utf-8-sig",
            Self::Utf8 => "utf-8",
        }
    }

    fn decode(self, data: &[u8]) -> Option<String> {
        match self {
            Self::Utf16 => decode_utf16(data),
            Self::Utf8Sig => decode_strict_utf8(
                data.strip_prefix([0xEF, 0xBB, 0xBF].as_slice())
                    .unwrap_or(data),
            ),
            Self::Utf8 => decode_strict_utf8(data),
        }
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        let body = text.replace('\n', "\r\n");
        match self {
            Self::Utf16 => {
                let mut out = Vec::with_capacity((body.chars().count() + 1) * 2);
                out.extend_from_slice(&0xFEFF_u16.to_le_bytes());
                out.extend(body.encode_utf16().flat_map(u16::to_le_bytes));
                out
            }
            Self::Utf8Sig => {
                let mut out = Vec::with_capacity(body.len() + 3);
                out.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                out.extend_from_slice(body.as_bytes());
                out
            }
            Self::Utf8 => body.into_bytes(),
        }
    }
}

impl std::fmt::Display for IniEncoding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

pub const ENCODING_PROBE_ORDER: [IniEncoding; 3] =
    [IniEncoding::Utf16, IniEncoding::Utf8Sig, IniEncoding::Utf8];

fn decode_strict_utf8(data: &[u8]) -> Option<String> {
    let (decoded, had_errors) = encoding_rs::UTF_8.decode_without_bom_handling(data);
    if had_errors {
        None
    } else {
        Some(decoded.into_owned())
    }
}

fn decode_utf16(data: &[u8]) -> Option<String> {
    if !data.len().is_multiple_of(2) {
        return None;
    }
    let (little_endian, payload) = match data {
        [0xFF, 0xFE, rest @ ..] => (true, rest),
        [0xFE, 0xFF, rest @ ..] => (false, rest),
        _ => (true, data),
    };
    let units: Vec<u16> = payload
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            if little_endian {
                u16::from_le_bytes([pair[0], pair[1]])
            } else {
                u16::from_be_bytes([pair[0], pair[1]])
            }
        })
        .collect();
    std::char::decode_utf16(units)
        .collect::<Result<String, _>>()
        .ok()
}

fn is_py_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{001c}'..='\u{001f}')
}

fn py_trim(s: &str) -> &str {
    s.trim_matches(is_py_space)
}

fn py_lstrip_len(s: &str) -> usize {
    s.find(|c: char| !is_py_space(c)).unwrap_or(s.len())
}

fn py_splitlines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        let boundary = match c {
            '\n' | '\u{000b}' | '\u{000c}' | '\u{001c}' | '\u{001d}' | '\u{001e}' | '\u{0085}'
            | '\u{2028}' | '\u{2029}' => c.len_utf8(),
            '\r' => {
                if matches!(chars.peek(), Some((_, '\n'))) {
                    chars.next();
                    2
                } else {
                    1
                }
            }
            _ => continue,
        };
        lines.push(&text[start..index]);
        start = index + boundary;
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

pub fn is_assignment(line: &str) -> bool {
    let stripped = py_trim(line);
    if stripped.is_empty() || stripped.starts_with([';', '#']) || stripped.starts_with('[') {
        return false;
    }
    stripped.contains('=')
}

pub fn parse_settings(text: &str) -> BTreeMap<String, String> {
    let mut settings = BTreeMap::new();
    for line in py_splitlines(text) {
        if !is_assignment(line) {
            continue;
        }
        let (key, value) = py_trim(line)
            .split_once('=')
            .expect("is_assignment guarantees a '='");
        settings.insert(py_trim(key).to_lowercase(), py_trim(value).to_string());
    }
    settings
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Override {
    pub declared_key: String,
    pub value: String,
}

pub fn parse_overrides(text: &str) -> Result<Vec<(String, Override)>, IniOverlayError> {
    let mut overrides: Vec<(String, Override)> = Vec::new();
    for raw in py_splitlines(text) {
        let line = py_trim(raw);
        if line.is_empty() || line.starts_with([';', '#']) || line.starts_with('[') {
            continue;
        }
        let Some((key_part, value)) = line.split_once('=') else {
            return Err(IniOverlayError::NotAssignment(raw.to_string()));
        };
        let key = py_trim(key_part);
        if key.is_empty() {
            return Err(IniOverlayError::EmptyKey(raw.to_string()));
        }
        let lower = key.to_lowercase();
        let parsed = Override {
            declared_key: key.to_string(),
            value: py_trim(value).to_string(),
        };
        match overrides
            .iter_mut()
            .find(|(existing, _)| *existing == lower)
        {
            Some((_, slot)) => *slot = parsed,
            None => overrides.push((lower, parsed)),
        }
    }
    Ok(overrides)
}

pub fn merge_ini(
    base_text: &str,
    overrides: &[(String, Override)],
) -> Result<(String, Vec<String>), IniOverlayError> {
    let mut remaining = overrides.to_vec();
    let mut applied = Vec::new();
    let mut lines: Vec<String> = Vec::new();

    for raw in py_splitlines(base_text) {
        if is_assignment(raw) {
            let stripped = py_trim(raw);
            if let Some((key_part, _)) = stripped.split_once('=') {
                let key = py_trim(key_part).to_lowercase();
                if let Some(pos) = remaining.iter().position(|(lower, _)| *lower == key) {
                    let (_, applied_override) = remaining.remove(pos);
                    let indent = &raw[..py_lstrip_len(raw)];
                    lines.push(format!(
                        "{indent}{}={}",
                        applied_override.declared_key, applied_override.value
                    ));
                    applied.push(format!(
                        "{}={}",
                        applied_override.declared_key, applied_override.value
                    ));
                    continue;
                }
            }
        }
        lines.push(raw.to_string());
    }

    if !remaining.is_empty() {
        let unknown = remaining
            .iter()
            .map(|(_, o)| o.declared_key.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        return Err(IniOverlayError::UnknownKeys { unknown });
    }

    Ok((format!("{}\n", lines.join("\n")), applied))
}

pub fn decode_ini_bytes(data: &[u8]) -> Option<(String, IniEncoding)> {
    for encoding in ENCODING_PROBE_ORDER {
        if let Some(text) = encoding.decode(data) {
            return Some((text, encoding));
        }
    }
    None
}

pub fn read_ini_text(path: impl AsRef<Path>) -> Result<(String, IniEncoding), IniOverlayError> {
    let path = path.as_ref();
    let data = std::fs::read(path)?;
    decode_ini_bytes(&data).ok_or_else(|| IniOverlayError::Undecodable(path.display().to_string()))
}

pub fn write_ini_text(
    path: impl AsRef<Path>,
    text: &str,
    encoding: IniEncoding,
) -> std::io::Result<()> {
    std::fs::write(path.as_ref(), encoding.encode(text))
}
