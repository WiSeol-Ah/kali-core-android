//! Manifest types, loading and static validation.
//!
//! Author: WeSeol-Ah
//!
//! Argv is described as typed parts, not a string template: a literal that
//! contains braces can never be mistaken for a slot, and every part that reads
//! a parameter is checked against the parameter list at load time.

use std::collections::BTreeSet;
use std::path::Path;

use serde::{Deserialize, Deserializer, Serialize};

const MAX_TOOLS: usize = 256;
const MAX_PARTS: usize = 64;
const MAX_FLAG_LEN: usize = 64;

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
    Oneshot,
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

/// Separator used by [`ArgPart::FlagJoined`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JoinSep {
    #[default]
    None,
    Equals,
    Colon,
}

/// How [`ArgPart::Repeated`] splits its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Split {
    #[default]
    Whitespace,
    Comma,
}

/// One argv position. Parts that read a parameter are skipped when that
/// parameter is unset, which is what makes optional flags work without a
/// separate conditional syntax.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ArgPart {
    /// Emitted verbatim, braces and all.
    Literal { value: String },
    /// The parameter value on its own, for positionals.
    Value { param: String },
    /// `flag` then the value, as two argv entries.
    FlagValue { flag: String, param: String },
    /// One argv entry, `flag` + separator + value (`--key=value`).
    FlagJoined {
        flag: String,
        param: String,
        #[serde(default)]
        sep: JoinSep,
    },
    /// Value then flag, for tools that want the operand first.
    ValueFlag { param: String, flag: String },
    /// `flag` alone, emitted only when the boolean parameter is true.
    Switch { flag: String, param: String },
    /// `flag` repeated once per split token of the value.
    Repeated {
        flag: String,
        param: String,
        #[serde(default)]
        split: Split,
    },
    /// One argv entry built from the value, bracketed by literal affixes
    /// (`ssh://` + host + `:22`, `/usr/share/seclists/` + name + `.txt`).
    /// Either affix may be empty; both empty is rejected at load time.
    Wrap {
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        suffix: String,
        param: String,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArgPartRepr {
    Bare(String),
    Tagged(TaggedPart),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum TaggedPart {
    Literal {
        value: String,
    },
    Value {
        param: String,
    },
    FlagValue {
        flag: String,
        param: String,
    },
    FlagJoined {
        flag: String,
        param: String,
        #[serde(default)]
        sep: JoinSep,
    },
    ValueFlag {
        param: String,
        flag: String,
    },
    Switch {
        flag: String,
        param: String,
    },
    Repeated {
        flag: String,
        param: String,
        #[serde(default)]
        split: Split,
    },
    Wrap {
        #[serde(default)]
        prefix: String,
        #[serde(default)]
        suffix: String,
        param: String,
    },
}

impl<'de> Deserialize<'de> for ArgPart {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(match ArgPartRepr::deserialize(deserializer)? {
            ArgPartRepr::Bare(value) => Self::Literal { value },
            ArgPartRepr::Tagged(TaggedPart::Literal { value }) => Self::Literal { value },
            ArgPartRepr::Tagged(TaggedPart::Value { param }) => Self::Value { param },
            ArgPartRepr::Tagged(TaggedPart::FlagValue { flag, param }) => {
                Self::FlagValue { flag, param }
            }
            ArgPartRepr::Tagged(TaggedPart::FlagJoined { flag, param, sep }) => {
                Self::FlagJoined { flag, param, sep }
            }
            ArgPartRepr::Tagged(TaggedPart::ValueFlag { param, flag }) => {
                Self::ValueFlag { param, flag }
            }
            ArgPartRepr::Tagged(TaggedPart::Switch { flag, param }) => Self::Switch { flag, param },
            ArgPartRepr::Tagged(TaggedPart::Repeated { flag, param, split }) => {
                Self::Repeated { flag, param, split }
            }
            ArgPartRepr::Tagged(TaggedPart::Wrap {
                prefix,
                suffix,
                param,
            }) => Self::Wrap {
                prefix,
                suffix,
                param,
            },
        })
    }
}

impl ArgPart {
    /// Parameter this part reads, if any.
    pub fn param(&self) -> Option<&str> {
        match self {
            Self::Literal { .. } => None,
            Self::Value { param }
            | Self::FlagValue { param, .. }
            | Self::FlagJoined { param, .. }
            | Self::ValueFlag { param, .. }
            | Self::Switch { param, .. }
            | Self::Repeated { param, .. }
            | Self::Wrap { param, .. } => Some(param),
        }
    }

    fn flag(&self) -> Option<&str> {
        match self {
            Self::FlagValue { flag, .. }
            | Self::FlagJoined { flag, .. }
            | Self::ValueFlag { flag, .. }
            | Self::Switch { flag, .. }
            | Self::Repeated { flag, .. } => Some(flag),
            Self::Literal { .. } | Self::Value { .. } | Self::Wrap { .. } => None,
        }
    }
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
    /// Prepended when the sandbox cannot grant raw sockets.
    #[serde(default)]
    pub unprivileged_args: Vec<ArgPart>,
    #[serde(default)]
    pub template: Vec<ArgPart>,
    #[serde(default)]
    pub params: Vec<ParamSpec>,
    /// Extra argv run once after a successful install.
    #[serde(default)]
    pub post_install: Option<Vec<ArgPart>>,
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
    #[error("tool `{0}` has too many argv parts")]
    TooManyParts(String),
    #[error("tool `{0}` part references unknown param `{1}`")]
    UnknownParam(String, String),
    #[error("tool `{0}` part `{1}` needs a bool param but `{2}` is not bool")]
    NotBool(String, String, String),
    #[error("tool `{0}` part `{1}` has an invalid flag")]
    BadFlag(String, String),
    #[error("tool `{0}` wrap part must have a non-empty prefix or suffix")]
    EmptyWrap(String),
    #[error("tool `{0}` choice param `{1}` has no choices")]
    EmptyChoices(String, String),
    #[error("tool `{0}` has a param no part uses: `{1}`")]
    UnusedParam(String, String),
    #[error("tool `{0}` int param `{1}` has min > max")]
    BadRange(String, String),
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

    let total_parts = tool.template.len()
        + tool.unprivileged_args.len()
        + tool.post_install.as_ref().map_or(0, Vec::len);
    if total_parts > MAX_PARTS {
        return Err(RegistryError::TooManyParts(tool.name.clone()));
    }

    let mut seen_params = BTreeSet::new();
    for param in &tool.params {
        if !seen_params.insert(param.key.as_str()) {
            return Err(RegistryError::DuplicateParam(
                tool.name.clone(),
                param.key.clone(),
            ));
        }
    }

    let all_parts = tool
        .template
        .iter()
        .chain(tool.unprivileged_args.iter())
        .chain(tool.post_install.iter().flatten());

    let mut used: BTreeSet<&str> = BTreeSet::new();
    for part in all_parts {
        if let Some(flag) = part.flag() {
            if flag.is_empty() || flag.len() > MAX_FLAG_LEN || flag.chars().any(char::is_whitespace)
            {
                return Err(RegistryError::BadFlag(tool.name.clone(), flag.to_string()));
            }
        }
        if let ArgPart::Wrap { prefix, suffix, .. } = part {
            if prefix.is_empty() && suffix.is_empty() {
                return Err(RegistryError::EmptyWrap(tool.name.clone()));
            }
            if prefix.len() > MAX_FLAG_LEN
                || suffix.len() > MAX_FLAG_LEN
                || prefix.chars().any(char::is_whitespace)
                || suffix.chars().any(char::is_whitespace)
            {
                return Err(RegistryError::BadFlag(
                    tool.name.clone(),
                    format!("{prefix}...{suffix}"),
                ));
            }
        }

        let Some(key) = part.param() else { continue };
        used.insert(key);

        let Some(param) = tool.params.iter().find(|p| p.key == key) else {
            return Err(RegistryError::UnknownParam(
                tool.name.clone(),
                key.to_string(),
            ));
        };
        if matches!(part, ArgPart::Switch { .. }) && param.kind != ParamKind::Bool {
            return Err(RegistryError::NotBool(
                tool.name.clone(),
                key.to_string(),
                param.kind_name(),
            ));
        }
    }

    for param in &tool.params {
        if param.kind == ParamKind::Choice && param.choices.is_empty() {
            return Err(RegistryError::EmptyChoices(
                tool.name.clone(),
                param.key.clone(),
            ));
        }
        if let (Some(min), Some(max)) = (param.min, param.max) {
            if min > max {
                return Err(RegistryError::BadRange(
                    tool.name.clone(),
                    param.key.clone(),
                ));
            }
        }
        if !used.contains(param.key.as_str()) {
            return Err(RegistryError::UnusedParam(
                tool.name.clone(),
                param.key.clone(),
            ));
        }
    }

    Ok(())
}

impl ParamSpec {
    pub fn kind_name(&self) -> String {
        format!("{:?}", self.kind).to_lowercase()
    }
}
