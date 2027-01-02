//! Debrid stream template DSL engine (`DebridStreamTemplateEngine.kt`, `DebridStreamFormatterDefaults.kt`).
//! Supports `{field.path::transform::...}`, `{cond["true"||"false"]}`, `::and::`, `::or::`,
//! operators `exists`, `istrue`, `isfalse`, `=`, `~`, `~=`, `>=`, `<=`, `>`, `<`,
//! and transforms `title`, `lower`, `upper`, `trim`, `bytes`, `time`, `join('sep')`, `replace('a','b')`.

use std::collections::HashMap;

pub const DEFAULT_NAME_TEMPLATE: &str = r#"{stream.resolution::exists["{stream.resolution} "||""]}{service.shortName::exists["{service.shortName}"||"Cloud"]}{stream.type::=usenet::or::stream.type::=server[""||" Instant"]}"#;
pub const PREVIOUS_NAME_TEMPLATE: &str = r#"{stream.resolution::exists["{stream.resolution} "||""]}{service.shortName::exists["{service.shortName}"||"Cloud"]} Instant"#;
pub const DEFAULT_DESCRIPTION_TEMPLATE: &str = "";

pub const LEGACY_NAME_TEMPLATE: &str = r#"{stream.resolution::=2160p["4K "||""]}{stream.resolution::=1440p["QHD "||""]}{stream.resolution::=1080p["FHD "||""]}{stream.resolution::=720p["HD "||""]}{service.shortName::exists["{service.shortName} "||"Debrid "]}{service.cached::istrue["Ready"||"Not Ready"]}"#;

#[derive(Debug, Clone, PartialEq)]
pub enum TemplateValue {
    Null,
    Text(String),
    Bool(bool),
    Int(i64),
    Float(f64),
    Bytes(u64),
    List(Vec<String>),
}

impl TemplateValue {
    pub fn exists(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Text(s) => !s.trim().is_empty(),
            Self::List(items) => !items.is_empty(),
            Self::Bool(_) | Self::Int(_) | Self::Float(_) | Self::Bytes(_) => true,
        }
    }

    pub fn is_truthy(&self) -> bool {
        match self {
            Self::Bool(b) => *b,
            Self::Bytes(b) => *b != 0,
            Self::Int(i) => *i != 0,
            Self::Float(f) => *f != 0.0,
            other => other.exists(),
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Text(s) => match s.as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Self::Int(i) => Some(*i as f64),
            Self::Float(f) => Some(*f),
            Self::Bytes(b) => Some(*b as f64),
            Self::Text(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn to_text(&self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Text(s) => s.clone(),
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => {
                if f.fract() == 0.0 {
                    format!("{}", *f as i64)
                } else {
                    f.to_string()
                }
            }
            Self::Bytes(b) => format_bytes(*b as f64),
            Self::List(items) => items
                .iter()
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

impl From<&str> for TemplateValue {
    fn from(s: &str) -> Self {
        Self::Text(s.to_owned())
    }
}

impl From<String> for TemplateValue {
    fn from(s: String) -> Self {
        Self::Text(s)
    }
}

impl From<bool> for TemplateValue {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<i64> for TemplateValue {
    fn from(i: i64) -> Self {
        Self::Int(i)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DebridStreamTemplateEngine;

impl DebridStreamTemplateEngine {
    pub fn new() -> Self {
        Self
    }

    pub fn render(&self, template: &str, values: &HashMap<String, TemplateValue>) -> String {
        if template.is_empty() {
            return String::new();
        }
        let mut out = String::with_capacity(template.len());
        let mut index = 0;
        while index < template.len() {
            let Some(rel_start) = template[index..].find('{') else {
                out.push_str(&template[index..]);
                break;
            };
            let start = index + rel_start;
            out.push_str(&template[index..start]);
            let Some(end) = find_placeholder_end(template, start + 1) else {
                out.push_str(&template[start..]);
                break;
            };
            let expr = &template[start + 1..end];
            out.push_str(&self.render_expression(expr, values));
            index = end + 1;
        }
        out
    }

    fn render_expression(&self, expr: &str, values: &HashMap<String, TemplateValue>) -> String {
        if let Some(bracket) = find_top_level_char(expr, b'[')
            && expr.ends_with(']')
        {
            let condition = &expr[..bracket];
            let branch_body = &expr[bracket + 1..expr.len() - 1];
            let (true_branch, false_branch) = parse_branches(branch_body);
            let selected = if evaluate_condition(condition, values) {
                true_branch
            } else {
                false_branch
            };
            return self.render(&selected, values);
        }

        let tokens = split_ops(expr);
        let Some(field) = tokens.first() else {
            return String::new();
        };
        let mut value = values.get(field.as_str()).cloned().unwrap_or(TemplateValue::Null);
        for op in &tokens[1..] {
            value = apply_transform(value, op);
        }
        value.to_text()
    }
}

fn evaluate_condition(expr: &str, values: &HashMap<String, TemplateValue>) -> bool {
    let tokens = split_ops(expr);
    if tokens.is_empty() {
        return false;
    }
    let mut groups: Vec<Vec<bool>> = Vec::new();
    let mut current: Vec<bool> = Vec::new();
    let mut idx = 0;

    while idx < tokens.len() {
        match tokens[idx].as_str() {
            "or" => {
                groups.push(current);
                current = Vec::new();
                idx += 1;
            }
            "and" => {
                idx += 1;
            }
            field => {
                idx += 1;
                let mut ops = Vec::new();
                while idx < tokens.len()
                    && tokens[idx] != "and"
                    && tokens[idx] != "or"
                    && !is_field_path(&tokens[idx])
                {
                    ops.push(tokens[idx].as_str());
                    idx += 1;
                }
                let val = values.get(field).unwrap_or(&TemplateValue::Null);
                current.push(evaluate_single_condition(val, &ops));
            }
        }
    }
    groups.push(current);
    groups.iter().any(|g| !g.is_empty() && g.iter().all(|&b| b))
}

fn evaluate_single_condition(value: &TemplateValue, ops: &[&str]) -> bool {
    if ops.is_empty() {
        return value.is_truthy();
    }
    let mut result = false;
    let mut has_result = false;
    for &op in ops {
        if op == "exists" {
            result = value.exists();
            has_result = true;
        } else if op == "istrue" {
            result = if has_result {
                result
            } else {
                value.as_bool() == Some(true)
            };
            has_result = true;
        } else if op == "isfalse" {
            result = if has_result {
                !result
            } else {
                value.as_bool() == Some(false)
            };
            has_result = true;
        } else if let Some(rest) = op.strip_prefix("~=") {
            result = contains_text(value, rest.trim());
            has_result = true;
        } else if let Some(rest) = op.strip_prefix('~') {
            result = contains_text(value, rest.trim());
            has_result = true;
        } else if let Some(rest) = op.strip_prefix('=') {
            result = equals_text(value, rest.trim());
            has_result = true;
        } else if let Some(rest) = op.strip_prefix(">=") {
            result = compare_number(value, rest, |l, r| l >= r);
            has_result = true;
        } else if let Some(rest) = op.strip_prefix("<=") {
            result = compare_number(value, rest, |l, r| l <= r);
            has_result = true;
        } else if let Some(rest) = op.strip_prefix('>') {
            result = compare_number(value, rest, |l, r| l > r);
            has_result = true;
        } else if let Some(rest) = op.strip_prefix('<') {
            result = compare_number(value, rest, |l, r| l < r);
            has_result = true;
        }
    }
    result
}

fn apply_transform(value: TemplateValue, op: &str) -> TemplateValue {
    match op {
        "title" => TemplateValue::Text(title_case(&value.to_text())),
        "lower" => TemplateValue::Text(value.to_text().to_lowercase()),
        "upper" => TemplateValue::Text(value.to_text().to_uppercase()),
        "trim" => TemplateValue::Text(value.to_text().trim().to_owned()),
        "bytes" => TemplateValue::Text(value.as_number().map(format_bytes).unwrap_or_default()),
        "time" => TemplateValue::Text(value.as_number().map(format_time).unwrap_or_default()),
        _ if op.starts_with("join(") => {
            let args = parse_args(op);
            let sep = args.first().map(String::as_str).unwrap_or(", ");
            match value {
                TemplateValue::List(items) => TemplateValue::Text(
                    items
                        .into_iter()
                        .filter(|s| !s.trim().is_empty())
                        .collect::<Vec<_>>()
                        .join(sep),
                ),
                other => TemplateValue::Text(other.to_text()),
            }
        }
        _ if op.starts_with("replace(") => {
            let args = parse_args(op);
            let text = value.to_text();
            if args.len() < 2 {
                TemplateValue::Text(text)
            } else {
                TemplateValue::Text(text.replace(&args[0], &args[1]))
            }
        }
        _ => value,
    }
}

fn is_unescaped_quote(bytes: &[u8], idx: usize) -> bool {
    let mut backslashes = 0usize;
    let mut pos = idx;
    while pos > 0 && bytes[pos - 1] == b'\\' {
        backslashes += 1;
        pos -= 1;
    }
    backslashes % 2 == 0
}

fn find_placeholder_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut idx = start;
    while idx < bytes.len() {
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && is_unescaped_quote(bytes, idx) {
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'}' => return Some(idx),
                _ => {}
            }
        }
        idx += 1;
    }
    None
}

fn find_top_level_char(text: &str, target: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && is_unescaped_quote(bytes, idx) {
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'(' => paren_depth += 1,
                b')' => paren_depth = paren_depth.saturating_sub(1),
                c if c == target && paren_depth == 0 => return Some(idx),
                _ => {}
            }
        }
        idx += 1;
    }
    None
}

fn split_ops(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut quote: Option<u8> = None;
    let mut paren_depth = 0usize;
    let mut start = 0;
    let mut idx = 0;

    while idx < bytes.len() {
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && is_unescaped_quote(bytes, idx) {
                quote = None;
            }
            idx += 1;
            continue;
        }
        match b {
            b'\'' | b'"' => quote = Some(b),
            b'(' => paren_depth += 1,
            b')' => paren_depth = paren_depth.saturating_sub(1),
            b':' if paren_depth == 0 && bytes.get(idx + 1) == Some(&b':') => {
                let tok = text[start..idx].trim();
                if !tok.is_empty() {
                    tokens.push(tok.to_owned());
                }
                idx += 2;
                start = idx;
                continue;
            }
            _ => {}
        }
        idx += 1;
    }
    let tail = text[start..].trim();
    if !tail.is_empty() {
        tokens.push(tail.to_owned());
    }
    tokens
}

fn parse_branches(text: &str) -> (String, String) {
    let bytes = text.as_bytes();
    let mut quote: Option<u8> = None;
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && is_unescaped_quote(bytes, idx) {
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' => quote = Some(b),
                b'|' if bytes.get(idx + 1) == Some(&b'|') => {
                    return (
                        parse_quoted(&text[..idx]),
                        parse_quoted(&text[idx + 2..]),
                    );
                }
                _ => {}
            }
        }
        idx += 1;
    }
    (parse_quoted(text), String::new())
}

fn parse_args(op: &str) -> Vec<String> {
    let Some(start) = op.find('(') else {
        return Vec::new();
    };
    let Some(end) = op.rfind(')') else {
        return Vec::new();
    };
    if end <= start {
        return Vec::new();
    }
    let body = &op[start + 1..end];
    let bytes = body.as_bytes();
    let mut args = Vec::new();
    let mut quote: Option<u8> = None;
    let mut arg_start = 0;
    let mut idx = 0;
    while idx < bytes.len() {
        let b = bytes[idx];
        if let Some(q) = quote {
            if b == q && is_unescaped_quote(bytes, idx) {
                quote = None;
            }
        } else {
            match b {
                b'\'' | b'"' => quote = Some(b),
                b',' => {
                    args.push(parse_quoted(&body[arg_start..idx]));
                    arg_start = idx + 1;
                }
                _ => {}
            }
        }
        idx += 1;
    }
    args.push(parse_quoted(&body[arg_start..]));
    args
}

fn parse_quoted(raw: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let mut out = String::with_capacity(unquoted.len());
    let mut chars = unquoted.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('"') => out.push('"'),
                Some('\'') => out.push('\''),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_field_path(token: &str) -> bool {
    token.starts_with("stream.") || token.starts_with("service.") || token.starts_with("addon.")
}

fn equals_text(value: &TemplateValue, target: &str) -> bool {
    match value {
        TemplateValue::List(items) => items.iter().any(|s| s.trim().eq_ignore_ascii_case(target)),
        other => other.to_text().trim().eq_ignore_ascii_case(target),
    }
}

fn contains_text(value: &TemplateValue, target: &str) -> bool {
    let needle = target.to_lowercase();
    match value {
        TemplateValue::List(items) => items.iter().any(|s| s.to_lowercase().contains(&needle)),
        other => other.to_text().to_lowercase().contains(&needle),
    }
}

fn compare_number(value: &TemplateValue, raw_target: &str, cmp: impl Fn(f64, f64) -> bool) -> bool {
    let (Some(left), Ok(right)) = (value.as_number(), raw_target.trim().parse::<f64>()) else {
        return false;
    };
    cmp(left, right)
}

fn title_case(input: &str) -> String {
    input
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(&chars.as_str().to_lowercase());
                    s
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Binary 1024-step formatting matching `DebridStreamTemplateEngine.kt:formatBytes`.
pub fn format_bytes(value: f64) -> String {
    if !value.is_finite() {
        return "0 B".to_owned();
    }
    let bytes = value.abs();
    if bytes < 1024.0 {
        return format!("{} B", value as i64);
    }
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut current = bytes;
    let mut unit_idx = 0usize;
    current /= 1024.0;
    while current >= 1024.0 && unit_idx < UNITS.len() - 1 {
        current /= 1024.0;
        unit_idx += 1;
    }
    let signed = if value < 0.0 { -current } else { current };
    if current >= 10.0 || current.fract() == 0.0 {
        format!("{} {}", signed as i64, UNITS[unit_idx])
    } else {
        let tenths = (signed * 10.0).round() as i64;
        format!("{}.{} {}", tenths / 10, (tenths % 10).abs(), UNITS[unit_idx])
    }
}

pub fn format_time(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        return "0s".to_owned();
    }
    let seconds = value.clamp(0.0, i64::MAX as f64) as i64;
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let rem = seconds % 60;
    if hours > 0 {
        format!("{hours}h {minutes}m")
    } else if minutes > 0 {
        format!("{minutes}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_quoted_unescapes_single_pass() {
        assert_eq!(parse_quoted(r#""\\n""#), r"\n");
        assert_eq!(parse_quoted(r#""a\nb""#), "a\nb");
        assert_eq!(parse_quoted(r#""say \"hi\"""#), "say \"hi\"");
        assert_eq!(parse_quoted(r"'it\'s'"), "it's");
        assert_eq!(parse_quoted(r#""\\\\""#), r"\\");
    }

    #[test]
    fn format_time_guards_non_finite_and_negative_values() {
        assert_eq!(format_time(f64::NAN), "0s");
        assert_eq!(format_time(f64::INFINITY), "0s");
        assert_eq!(format_time(f64::NEG_INFINITY), "0s");
        assert_eq!(format_time(-42.0), "0s");
        assert_eq!(format_time(0.0), "0s");
        assert_eq!(format_time(65.0), "1m 5s");
        assert_eq!(format_time(3660.0), "1h 1m");
        assert!(!format_time(1e30).is_empty());
    }
}
