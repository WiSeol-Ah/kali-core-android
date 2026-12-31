//! Argv construction from typed parts. No shell, no re-splitting.
//!
//! Author: WeSeol-Ah

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use crate::registry::{ArgPart, JoinSep, ParamKind, ParamSpec, Split, ToolSpec};

const MAX_VALUE_LEN: usize = 4096;
const MAX_ARGV: usize = 512;
const SAFE_EXTRA: [char; 16] = [
    '.', '_', '-', '/', ':', '@', '=', ',', '+', '%', '?', '&', '#', '[', ']', '~',
];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ArgError {
    #[error("missing required param `{0}`")]
    Missing(String),
    #[error("unknown param `{0}`")]
    Unknown(String),
    #[error("param `{0}` has invalid characters")]
    BadChar(String),
    #[error("param `{0}` is not an integer")]
    NotInt(String),
    #[error("param `{0}` is out of range")]
    OutOfRange(String),
    #[error("param `{0}` is not one of the allowed values")]
    NotInChoices(String),
    #[error("param `{0}` must be an existing absolute path")]
    BadPath(String),
    #[error("param `{0}` is too long")]
    TooLong(String),
    #[error("argv exceeded {MAX_ARGV} entries")]
    TooManyArgs,
}

/// Renders `spec` to argv. Parts whose parameter is unset are dropped; required
/// parameters that are still missing abort the build.
pub fn build(
    spec: &ToolSpec,
    supplied: &BTreeMap<String, String>,
    prepend: &[ArgPart],
) -> Result<Vec<OsString>, ArgError> {
    for key in supplied.keys() {
        if !spec.params.iter().any(|p| &p.key == key) {
            return Err(ArgError::Unknown(key.clone()));
        }
    }

    let mut values: BTreeMap<&str, String> = BTreeMap::new();
    for param in &spec.params {
        let raw = supplied
            .get(&param.key)
            .cloned()
            .or_else(|| param.default.clone());
        match raw {
            Some(value) if !value.trim().is_empty() => {
                values.insert(param.key.as_str(), validate(param, value.trim().to_string())?);
            }
            _ if param.required => return Err(ArgError::Missing(param.key.clone())),
            _ => {}
        }
    }

    let mut argv: Vec<OsString> = Vec::new();
    for part in prepend.iter().chain(spec.template.iter()) {
        match part {
            ArgPart::Literal { value } => argv.push(value.into()),
            ArgPart::Value { param } => {
                if let Some(v) = values.get(param.as_str()) {
                    argv.push(v.into());
                }
            }
            ArgPart::FlagValue { flag, param } => {
                if let Some(v) = values.get(param.as_str()) {
                    argv.push(flag.into());
                    argv.push(v.into());
                }
            }
            ArgPart::FlagJoined { flag, param, sep } => {
                if let Some(v) = values.get(param.as_str()) {
                    let joiner = match sep {
                        JoinSep::None => "",
                        JoinSep::Equals => "=",
                        JoinSep::Colon => ":",
                    };
                    argv.push(format!("{flag}{joiner}{v}").into());
                }
            }
            ArgPart::ValueFlag { param, flag } => {
                if let Some(v) = values.get(param.as_str()) {
                    argv.push(v.into());
                    argv.push(flag.into());
                }
            }
            ArgPart::Switch { flag, param } => {
                if values.get(param.as_str()).is_some_and(|v| v == "true") {
                    argv.push(flag.into());
                }
            }
            ArgPart::Repeated { flag, param, split } => {
                if let Some(v) = values.get(param.as_str()) {
                    let tokens: Vec<&str> = match split {
                        Split::Whitespace => v.split_whitespace().collect(),
                        Split::Comma => v
                            .split(',')
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .collect(),
                    };
                    for token in tokens {
                        argv.push(flag.into());
                        argv.push(token.into());
                        if argv.len() > MAX_ARGV {
                            return Err(ArgError::TooManyArgs);
                        }
                    }
                }
            }
            ArgPart::Wrap {
                prefix,
                suffix,
                param,
            } => {
                if let Some(v) = values.get(param.as_str()) {
                    argv.push(format!("{prefix}{v}{suffix}").into());
                }
            }
        }
        if argv.len() > MAX_ARGV {
            return Err(ArgError::TooManyArgs);
        }
    }

    Ok(argv)
}

fn validate(param: &ParamSpec, raw: String) -> Result<String, ArgError> {
    if raw.len() > MAX_VALUE_LEN {
        return Err(ArgError::TooLong(param.key.clone()));
    }
    match param.kind {
        ParamKind::Int => {
            let n: i64 = raw
                .parse()
                .map_err(|_| ArgError::NotInt(param.key.clone()))?;
            if param.min.is_some_and(|lo| n < lo) || param.max.is_some_and(|hi| n > hi) {
                return Err(ArgError::OutOfRange(param.key.clone()));
            }
            Ok(n.to_string())
        }
        ParamKind::Choice => {
            if param.choices.iter().any(|c| c == &raw) {
                Ok(raw)
            } else {
                Err(ArgError::NotInChoices(param.key.clone()))
            }
        }
        ParamKind::Bool => Ok(
            if matches!(raw.to_ascii_lowercase().as_str(), "true" | "1" | "yes") {
                "true"
            } else {
                "false"
            }
            .to_string(),
        ),
        ParamKind::Path => {
            let path = Path::new(&raw);
            if !path.is_absolute() || !path.exists() || raw.contains("..") {
                return Err(ArgError::BadPath(param.key.clone()));
            }
            Ok(raw)
        }
        ParamKind::Text => {
            let ok = |c: char| {
                c.is_ascii_alphanumeric()
                    || SAFE_EXTRA.contains(&c)
                    || (param.allow_space && c == ' ')
            };
            if raw.chars().all(ok) {
                Ok(raw)
            } else {
                Err(ArgError::BadChar(param.key.clone()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Category, RunMode};

    fn text(key: &str, required: bool) -> ParamSpec {
        ParamSpec {
            key: key.into(),
            label: key.into(),
            kind: ParamKind::Text,
            required,
            default: None,
            choices: vec![],
            min: None,
            max: None,
            allow_space: false,
        }
    }

    fn spec(template: Vec<ArgPart>, params: Vec<ParamSpec>) -> ToolSpec {
        ToolSpec {
            name: "t".into(),
            display: "t".into(),
            binary: "t".into(),
            packages: vec![],
            category: Category::Scan,
            run_mode: RunMode::Oneshot,
            min_api: 29,
            needs_root: false,
            needs_monitor_mode: false,
            needs_raw_socket: false,
            unprivileged_args: vec![],
            template,
            params,
            post_install: None,
        }
    }

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn lit(v: &str) -> ArgPart {
        ArgPart::Literal { value: v.into() }
    }

    #[test]
    fn positional_value() {
        let s = spec(
            vec![
                lit("-sT"),
                ArgPart::Value {
                    param: "target".into(),
                },
            ],
            vec![text("target", true)],
        );
        let argv = build(&s, &map(&[("target", "10.0.0.1")]), &[]).expect("ok");
        assert_eq!(
            argv,
            vec![OsString::from("-sT"), OsString::from("10.0.0.1")]
        );
    }

    #[test]
    fn braces_in_literal_survive() {
        let s = spec(vec![lit("if(re.match(r'\\d{2,4}',x)){}")], vec![]);
        let argv = build(&s, &map(&[]), &[]).expect("ok");
        assert_eq!(argv, vec![OsString::from("if(re.match(r'\\d{2,4}',x)){}")]);
    }

    #[test]
    fn flag_value_pair() {
        let s = spec(
            vec![ArgPart::FlagValue {
                flag: "--url".into(),
                param: "u".into(),
            }],
            vec![text("u", true)],
        );
        let argv = build(&s, &map(&[("u", "http://h")]), &[]).expect("ok");
        assert_eq!(
            argv,
            vec![OsString::from("--url"), OsString::from("http://h")]
        );
    }

    #[test]
    fn joined_with_equals() {
        let s = spec(
            vec![ArgPart::FlagJoined {
                flag: "--threads".into(),
                param: "n".into(),
                sep: JoinSep::Equals,
            }],
            vec![text("n", true)],
        );
        assert_eq!(
            build(&s, &map(&[("n", "10")]), &[]).unwrap(),
            vec![OsString::from("--threads=10")]
        );
    }

    #[test]
    fn value_before_flag() {
        let s = spec(
            vec![ArgPart::ValueFlag {
                param: "w".into(),
                flag: "-o".into(),
            }],
            vec![text("w", true)],
        );
        assert_eq!(
            build(&s, &map(&[("w", "x")]), &[]).unwrap(),
            vec![OsString::from("x"), OsString::from("-o")]
        );
    }

    #[test]
    fn switch_only_when_true() {
        let mut p = text("v", false);
        p.kind = ParamKind::Bool;
        let s = spec(
            vec![ArgPart::Switch {
                flag: "-v".into(),
                param: "v".into(),
            }],
            vec![p],
        );
        assert!(build(&s, &map(&[("v", "true")]), &[])
            .unwrap()
            .contains(&OsString::from("-v")));
        assert!(build(&s, &map(&[("v", "false")]), &[]).unwrap().is_empty());
        assert!(build(&s, &map(&[]), &[]).unwrap().is_empty());
    }

    #[test]
    fn repeated_splits_on_comma() {
        let s = spec(
            vec![ArgPart::Repeated {
                flag: "-H".into(),
                param: "h".into(),
                split: Split::Comma,
            }],
            vec![text("h", true)],
        );
        let argv = build(&s, &map(&[("h", "a,b")]), &[]).unwrap();
        assert_eq!(
            argv,
            vec![
                OsString::from("-H"),
                OsString::from("a"),
                OsString::from("-H"),
                OsString::from("b")
            ]
        );
    }

    #[test]
    fn wrap_applies_prefix_and_suffix() {
        let s = spec(
            vec![ArgPart::Wrap {
                prefix: "ssh://".into(),
                suffix: ":22".into(),
                param: "host".into(),
            }],
            vec![text("host", true)],
        );
        assert_eq!(
            build(&s, &map(&[("host", "10.0.0.5")]), &[]).unwrap(),
            vec![OsString::from("ssh://10.0.0.5:22")]
        );
    }

    #[test]
    fn unset_optional_part_dropped() {
        let s = spec(
            vec![
                ArgPart::FlagValue {
                    flag: "-p".into(),
                    param: "p".into(),
                },
                ArgPart::Value {
                    param: "t".into(),
                },
            ],
            vec![text("p", false), text("t", true)],
        );
        assert_eq!(
            build(&s, &map(&[("t", "h")]), &[]).unwrap(),
            vec![OsString::from("h")]
        );
    }

    #[test]
    fn prepend_applied_first() {
        let s = spec(
            vec![ArgPart::Value {
                param: "t".into(),
            }],
            vec![text("t", true)],
        );
        let pre = vec![lit("-sT")];
        assert_eq!(
            build(&s, &map(&[("t", "h")]), &pre).unwrap(),
            vec![OsString::from("-sT"), OsString::from("h")]
        );
    }

    #[test]
    fn injection_chars_rejected() {
        let s = spec(
            vec![ArgPart::Value {
                param: "t".into(),
            }],
            vec![text("t", true)],
        );
        assert_eq!(
            build(&s, &map(&[("t", "a;id")]), &[]),
            Err(ArgError::BadChar("t".into()))
        );
    }

    #[test]
    fn missing_required_rejected() {
        let s = spec(
            vec![ArgPart::Value {
                param: "t".into(),
            }],
            vec![text("t", true)],
        );
        assert_eq!(
            build(&s, &map(&[]), &[]),
            Err(ArgError::Missing("t".into()))
        );
    }

    #[test]
    fn unknown_param_rejected() {
        let s = spec(
            vec![ArgPart::Value {
                param: "t".into(),
            }],
            vec![text("t", true)],
        );
        assert_eq!(
            build(&s, &map(&[("t", "x"), ("z", "y")]), &[]),
            Err(ArgError::Unknown("z".into()))
        );
    }
}
