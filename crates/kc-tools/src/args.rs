//! Argv construction from a validated template. No shell, no re-splitting.
//!
//! Author: WeSeol-Ah

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

use crate::registry::{ParamKind, ParamSpec, ToolSpec};

const MAX_VALUE_LEN: usize = 4096;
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
}

/// Builds the final argv for `spec`, validating every supplied value.
pub fn build(
    spec: &ToolSpec,
    supplied: &BTreeMap<String, String>,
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
            Some(v) if !v.trim().is_empty() => {
                let cleaned = validate(param, v.trim().to_string())?;
                // Drop false booleans so conditional flags (`?--flag={verbose}`) omit when off
                if param.kind == ParamKind::Bool && cleaned == "false" {
                    continue;
                }
                values.insert(param.key.as_str(), cleaned);
            }
            _ if param.required => return Err(ArgError::Missing(param.key.clone())),
            _ => {}
        }
    }

    let mut argv = Vec::with_capacity(spec.template.len());
    for part in &spec.template {
        let conditional = part.starts_with('?');
        let body = part.strip_prefix('?').unwrap_or(part);

        let mut rendered = String::with_capacity(body.len());
        let mut skip = false;
        let mut cursor = 0;

        while let Some(open) = body[cursor..].find('{') {
            let start = cursor + open;
            let Some(close) = body[start + 1..].find('}') else {
                break;
            };
            let end = start + 1 + close;
            let key = &body[start + 1..end];

            rendered.push_str(&body[cursor..start]);
            match values.get(key) {
                Some(value) => rendered.push_str(value),
                None => {
                    skip = true;
                    break;
                }
            }
            cursor = end + 1;
        }
        rendered.push_str(&body[cursor..]);

        if skip {
            continue;
        }
        if conditional && rendered.trim().is_empty() {
            continue;
        }
        argv.push(OsString::from(rendered));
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
            let allowed = |c: char| {
                c.is_ascii_alphanumeric()
                    || SAFE_EXTRA.contains(&c)
                    || (param.allow_space && c == ' ')
            };
            if raw.chars().all(allowed) {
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

    fn spec(template: &[&str], params: Vec<ParamSpec>) -> ToolSpec {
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
            template: template.iter().map(|s| s.to_string()).collect(),
            params,
            post_install: None,
        }
    }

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

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn substitutes_value() {
        let s = spec(&["-sT", "{target}"], vec![text("target", true)]);
        let argv = build(&s, &map(&[("target", "10.0.0.1")])).expect("ok");
        assert_eq!(
            argv,
            vec![OsString::from("-sT"), OsString::from("10.0.0.1")]
        );
    }

    #[test]
    fn missing_required_fails() {
        let s = spec(&["{target}"], vec![text("target", true)]);
        assert_eq!(build(&s, &map(&[])), Err(ArgError::Missing("target".into())));
    }

    #[test]
    fn conditional_dropped_when_unset() {
        let s = spec(
            &["?-p{ports}", "{target}"],
            vec![text("ports", false), text("target", true)],
        );
        let argv = build(&s, &map(&[("target", "h")])).expect("ok");
        assert_eq!(argv, vec![OsString::from("h")]);
    }

    #[test]
    fn conditional_kept_when_set() {
        let s = spec(&["?-p{ports}"], vec![text("ports", false)]);
        let argv = build(&s, &map(&[("ports", "80,443")])).expect("ok");
        assert_eq!(argv, vec![OsString::from("-p80,443")]);
    }

    #[test]
    fn injection_chars_rejected() {
        let s = spec(&["{target}"], vec![text("target", true)]);
        assert_eq!(
            build(&s, &map(&[("target", "a;b")])),
            Err(ArgError::BadChar("target".into()))
        );
    }

    #[test]
    fn unknown_param_rejected() {
        let s = spec(&["{a}"], vec![text("a", true)]);
        assert_eq!(
            build(&s, &map(&[("a", "x"), ("b", "y")])),
            Err(ArgError::Unknown("b".into()))
        );
    }

    #[test]
    fn int_range_enforced() {
        let mut p = text("n", true);
        p.kind = ParamKind::Int;
        p.min = Some(1);
        p.max = Some(10);
        let s = spec(&["{n}"], vec![p]);
        assert_eq!(
            build(&s, &map(&[("n", "11")])),
            Err(ArgError::OutOfRange("n".into()))
        );
        assert!(build(&s, &map(&[("n", "5")])).is_ok());
    }

    #[test]
    fn choice_enforced() {
        let mut p = text("m", true);
        p.kind = ParamKind::Choice;
        p.choices = vec!["fast".into(), "full".into()];
        let s = spec(&["{m}"], vec![p]);
        assert!(build(&s, &map(&[("m", "fast")])).is_ok());
        assert_eq!(
            build(&s, &map(&[("m", "slow")])),
            Err(ArgError::NotInChoices("m".into()))
        );
    }

    #[test]
    fn path_must_exist() {
        let mut p = text("p", true);
        p.kind = ParamKind::Path;
        let s = spec(&["{p}"], vec![p]);
        assert!(build(&s, &map(&[("p", "/etc/passwd")])).is_ok());
        assert_eq!(
            build(&s, &map(&[("p", "/nope/nope")])),
            Err(ArgError::BadPath("p".into()))
        );
    }
}
