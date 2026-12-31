//! Manifest types, loading and static validation.
//!
//! Author: WeSeol-Ah
//!
//! Validation is intentionally strict: a bad manifest must fail at load time,
//! never at spawn time where the user already thinks a job is running.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

const MAX_TOOLS: usize = 256;
const MAX_TEMPLATE_PARTS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Category {
    Recon,
    Scan,
    Web,
    Wireless,
    Sniffing,
    Crack,
    C2,
    Sdk,
    Runtime,
    Wordlists,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RunMode {
    /// Exits on its own; result is the point.
    Oneshot,
    /// Stays up; the job is only "done" when stopped.
    Daemon,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ParamKind {
    Text,
    Int,
    Bool,
    Choice,
    Path,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamSpec {
    pub key: String,
    pub label: String,
    pub kind: ParamKind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
    /// Allow spaces inside a text value. Off by default because most tools
    /// take them as separate argv entries only via explicit template slots.
    #[serde(default)]
    pub allow_space: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    pub name: String,
    pub display: String,
    pub binary: String,
    #[serde(default)]
    pub packages: Vec<String>,
    pub category: Category,
    pub run_mode: RunMode,
    #[serde(default = "default_api")]
    pub min_api: u32,
    #[serde(default)]
    pub needs_root: bool,
    #[serde(default)]
    pub needs_monitor_mode: bool,
    #[serde(default)]
    pub needs_raw_socket: bool,
    /// Appended when the sandbox cannot grant raw sockets.
    #[serde(default)]
    pub unprivileged_args: Vec<String>,
    /// Shell-free argv template. `{key}` is a parameter slot, a leading `?`
    /// makes the whole entry conditional on that slot being set.
    #[serde(default)]
    pub template: Vec<String>,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
    /// Run once after a successful install (`neo4j start`, license accept).
    #[serde(default)]
    pub post_install: Option<String>,
}

fn default_api() -> u32 {
    29
}

#[derive(Debug, Deserialize)]
struct Manifest {
    version: u32,
    tool: Vec<ToolSpec>,
}

#[derive(Debug)]
pub struct Registry {
    pub tools: Vec<ToolSpec>,
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("manifest unreadable: {0}")]
    Io(#[from] std::io::Error),
    #[error("manifest malformed: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("unsupported manifest version {0}")]
    Version(u32),
    #[error("too many tools ({0} > {MAX_TOOLS})")]
    TooMany(usize),
    #[error("duplicate tool name `{0}`")]
    Duplicate(String),
    #[error("tool `{0}` has duplicate param `{1}`")]
    DuplicateParam(String, String),
    #[error("tool `{0}` has an invalid name")]
    BadName(String),
    #[error("tool `{0}` has an invalid binary")]
    BadBinary(String),
    #[error("tool `{0}` template references unknown param `{1}`")]
    UnknownParam(String, String),
    #[error("tool `{0}` template exceeds {MAX_TEMPLATE_PARTS} parts")]
    TemplateTooLong(String),
    #[error("tool `{0}` choice param `{1}` has no choices")]
    EmptyChoices(String, String),
    #[error("tool `{0}` param `{1}` has invalid min/max bounds")]
    InvalidBounds(String, String),
    #[error("tool `{0}` has more params than template slots can use")]
    TooManyParams(String),
}

impl Registry {
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        let raw = std::fs::read_to_string(path)?;
        Self::parse(&raw)
    }

    pub fn parse(raw: &str) -> Result<Self, RegistryError> {
        let manifest: Manifest = toml::from_str(raw)?;
        if manifest.version != 1 {
            return Err(RegistryError::Version(manifest.version));
        }
        if manifest.tool.len() > MAX_TOOLS {
            return Err(RegistryError::TooMany(manifest.tool.len()));
        }

        let mut seen = BTreeSet::new();
        for tool in &manifest.tool {
            validate_tool(tool)?;
            if !seen.insert(tool.name.clone()) {
                return Err(RegistryError::Duplicate(tool.name.clone()));
            }
        }

        let mut tools = manifest.tool;
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self { tools })
    }

    pub fn find(&self, name: &str) -> Option<&ToolSpec> {
        self.tools.iter().find(|t| t.name == name)
    }

    pub fn by_category(&self, category: Category) -> impl Iterator<Item = &ToolSpec> {
        self.tools.iter().filter(move |t| t.category == category)
    }
}

fn validate_tool(tool: &ToolSpec) -> Result<(), RegistryError> {
    if tool.name.is_empty()
        || tool.name.len() > 48
        || !tool
            .name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(RegistryError::BadName(tool.name.clone()));
    }
    if tool.binary.is_empty()
        || tool.binary.len() > 64
        || !tool
            .binary
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(RegistryError::BadBinary(tool.name.clone()));
    }
    if tool.template.len() > MAX_TEMPLATE_PARTS {
        return Err(RegistryError::TemplateTooLong(tool.name.clone()));
    }

    let mut keys = BTreeSet::new();
    for param in &tool.params {
        if !keys.insert(param.key.as_str()) {
            return Err(RegistryError::DuplicateParam(
                tool.name.clone(),
                param.key.clone(),
            ));
        }
        if param.kind == ParamKind::Choice && param.choices.is_empty() {
            return Err(RegistryError::EmptyChoices(
                tool.name.clone(),
                param.key.clone(),
            ));
        }
        if let (Some(min), Some(max)) = (param.min, param.max) {
            if min > max {
                return Err(RegistryError::InvalidBounds(
                    tool.name.clone(),
                    param.key.clone(),
                ));
            }
        }
    }

    if keys.len() > tool.template.len() + 4 {
        return Err(RegistryError::TooManyParams(tool.name.clone()));
    }

    for part in &tool.template {
        let body = part.strip_prefix('?').unwrap_or(part);
        for slot in extract_slots(body) {
            if !keys.contains(slot) {
                return Err(RegistryError::UnknownParam(
                    tool.name.clone(),
                    slot.to_string(),
                ));
            }
        }
    }

    Ok(())
}

/// Returns every `{name}` inner string in a template part.
pub fn extract_slots(part: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = part.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            if let Some(end) = part[i + 1..].find('}') {
                let inner = &part[i + 1..i + 1 + end];
                if !inner.is_empty() && !inner.contains('{') {
                    out.push(inner);
                    i += end + 2;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: &str = r#"
version = 1

[[tool]]
name = "nmap"
display = "Nmap"
binary = "nmap"
category = "scan"
run_mode = "oneshot"
template = ["-sT", "{target}"]

[[tool.params]]
key = "target"
label = "Target"
kind = "text"
required = true
"#;

    #[test]
    fn loads_minimal_manifest() {
        let reg = Registry::parse(MIN).expect("valid");
        assert_eq!(reg.tools.len(), 1);
        assert!(reg.find("nmap").is_some());
    }

    #[test]
    fn rejects_duplicates() {
        let raw = format!("{MIN}\n{}", MIN.split("version = 1").nth(1).unwrap());
        assert!(matches!(
            Registry::parse(&raw),
            Err(RegistryError::Duplicate(_))
        ));
    }

    #[test]
    fn rejects_unknown_slot() {
        let raw = MIN.replace("{target}", "{nope}");
        assert!(matches!(
            Registry::parse(&raw),
            Err(RegistryError::UnknownParam(..))
        ));
    }

    #[test]
    fn rejects_bad_version() {
        assert!(matches!(
            Registry::parse(&MIN.replace("version = 1", "version = 9")),
            Err(RegistryError::Version(9))
        ));
    }

    #[test]
    fn rejects_path_traversal_binary() {
        let raw = MIN.replace("binary = \"nmap\"", "binary = \"../nmap\"");
        assert!(matches!(
            Registry::parse(&raw),
            Err(RegistryError::BadBinary(_))
        ));
    }

    #[test]
    fn extracts_slots() {
        assert_eq!(extract_slots("--host={target}"), vec!["target"]);
        assert_eq!(extract_slots("{a}-{b}"), vec!["a", "b"]);
        assert!(extract_slots("{}").is_empty());
    }
}
