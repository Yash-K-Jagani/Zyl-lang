//! `zyl.toml` manifest parsing.
//!
//! A deliberately small TOML subset: `[package]` and `[dependencies]`
//! sections, string/int/bool values, string arrays, and inline tables
//! for path dependencies. There are no build scripts and no install
//! hooks: a `build` key anywhere in `[package]` is a parse error.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

/// The parsed project manifest.
#[derive(Clone, Debug, PartialEq)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub edition: String,
    pub capabilities: Vec<String>,
    /// Dependency name → requirement, sorted by name.
    pub dependencies: BTreeMap<String, Dependency>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Dependency {
    /// Registry version requirement, e.g. `text = "1.2"`.
    Registry(String),
    /// Local path dependency.
    Path(PathBuf),
}

#[derive(Clone, Debug)]
pub struct ManifestError(pub String);

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ManifestError {}

fn err(message: impl Into<String>) -> ManifestError {
    ManifestError(message.into())
}

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Str(String),
    Int(i64),
    Bool(bool),
    Array(Vec<String>),
    InlineTable(Vec<(String, Value)>),
}

impl Manifest {
    /// Parse `zyl.toml` text.
    pub fn parse(text: &str) -> Result<Manifest, ManifestError> {
        let mut package: BTreeMap<String, Value> = BTreeMap::new();
        let mut dependencies: BTreeMap<String, Value> = BTreeMap::new();
        let mut section = "";
        for (index, raw_line) in text.lines().enumerate() {
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }
            if let Some(name) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = name.trim();
                match section {
                    "package" | "dependencies" => {}
                    other => {
                        return Err(err(format!(
                            "unsupported section `[{other}]` at line {}",
                            index + 1
                        )));
                    }
                }
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                return Err(err(format!("expected `key = value` at line {}", index + 1)));
            };
            let key = key.trim().trim_matches('"').to_string();
            let value = parse_value(value.trim())
                .map_err(|message| err(format!("{message} at line {}", index + 1)))?;
            let target = match section {
                "package" => &mut package,
                "dependencies" => &mut dependencies,
                _ => {
                    return Err(err(format!(
                        "key `{key}` outside a section at line {}",
                        index + 1
                    )));
                }
            };
            target.insert(key, value);
        }
        if package.contains_key("build") {
            return Err(err(
                "the `build` key is not allowed: Zyl has no build scripts",
            ));
        }
        let string_field =
            |fields: &BTreeMap<String, Value>, name: &str| -> Result<String, ManifestError> {
                match fields.get(name) {
                    Some(Value::Str(text)) => Ok(text.clone()),
                    Some(_) => Err(err(format!("`{name}` must be a string"))),
                    None => Err(err(format!("missing required `{name}` in [package]"))),
                }
            };
        let capabilities = match package.get("capabilities") {
            Some(Value::Array(items)) => items.clone(),
            Some(_) => return Err(err("`capabilities` must be an array of strings")),
            None => Vec::new(),
        };
        let mut deps = BTreeMap::new();
        for (name, value) in dependencies {
            deps.insert(name.clone(), dependency_of(&name, value)?);
        }
        Ok(Manifest {
            name: string_field(&package, "name")?,
            version: string_field(&package, "version")?,
            edition: string_field(&package, "edition").unwrap_or_else(|_| "2027".to_string()),
            capabilities,
            dependencies: deps,
        })
    }

    /// Render the canonical manifest (what `zyl new`/`zyl add` write).
    pub fn render(&self) -> String {
        let mut out = String::from("[package]\n");
        out.push_str(&format!("name = \"{}\"\n", self.name));
        out.push_str(&format!("version = \"{}\"\n", self.version));
        out.push_str(&format!("edition = \"{}\"\n", self.edition));
        if !self.capabilities.is_empty() {
            let items: Vec<String> = self
                .capabilities
                .iter()
                .map(|cap| format!("\"{cap}\""))
                .collect();
            out.push_str(&format!("capabilities = [{}]\n", items.join(", ")));
        }
        if !self.dependencies.is_empty() {
            out.push_str("\n[dependencies]\n");
            for (name, dependency) in &self.dependencies {
                match dependency {
                    Dependency::Registry(version) => {
                        out.push_str(&format!("{name} = \"{version}\"\n"));
                    }
                    Dependency::Path(path) => {
                        out.push_str(&format!("{name} = {{ path = \"{}\" }}\n", path.display()));
                    }
                }
            }
        }
        out
    }
}

fn dependency_of(name: &str, value: Value) -> Result<Dependency, ManifestError> {
    match value {
        Value::Str(version) => Ok(Dependency::Registry(version)),
        Value::InlineTable(fields) => {
            for (key, field_value) in fields {
                if key == "path" {
                    if let Value::Str(path) = field_value {
                        return Ok(Dependency::Path(PathBuf::from(path)));
                    }
                    return Err(err(format!("dependency `{name}` path must be a string")));
                }
            }
            Err(err(format!(
                "dependency `{name}` inline table needs a `path`"
            )))
        }
        _ => Err(err(format!(
            "dependency `{name}` must be a version string or a path table"
        ))),
    }
}

fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_string => escaped = true,
            '"' => in_string = !in_string,
            '#' if !in_string => return line[..index].trim_end(),
            _ => {}
        }
    }
    line
}

fn parse_value(text: &str) -> Result<Value, String> {
    if let Some(rest) = text.strip_prefix('"') {
        let (value, _) = parse_basic_string(rest)?;
        return Ok(Value::Str(value));
    }
    if let Some(rest) = text.strip_prefix('[') {
        return parse_array(rest);
    }
    if let Some(rest) = text.strip_prefix('{') {
        return parse_inline_table(rest);
    }
    if text == "true" {
        return Ok(Value::Bool(true));
    }
    if text == "false" {
        return Ok(Value::Bool(false));
    }
    text.parse::<i64>()
        .map(Value::Int)
        .map_err(|_| format!("unsupported value `{text}`"))
}

fn parse_basic_string(rest: &str) -> Result<(String, usize), String> {
    let mut out = String::new();
    let mut chars = rest.char_indices();
    while let Some((index, ch)) = chars.next() {
        match ch {
            '"' => return Ok((out, index + 1)),
            '\\' => match chars.next() {
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, 'r')) => out.push('\r'),
                _ => return Err("bad string escape".to_string()),
            },
            other => out.push(other),
        }
    }
    Err("unterminated string".to_string())
}

fn parse_array(rest: &str) -> Result<Value, String> {
    let mut items = Vec::new();
    let mut remaining = rest.trim();
    loop {
        if let Some(stripped) = remaining.strip_prefix(']') {
            if !stripped.trim().is_empty() {
                return Err("trailing characters after array".to_string());
            }
            return Ok(Value::Array(items));
        }
        let (value, consumed) = parse_basic_string(
            remaining
                .strip_prefix('"')
                .ok_or("array items must be strings")?,
        )?;
        items.push(value);
        remaining = remaining[consumed + 1..].trim();
        if let Some(stripped) = remaining.strip_prefix(',') {
            remaining = stripped.trim();
        } else if !remaining.starts_with(']') {
            return Err("expected `,` or `]` in array".to_string());
        }
    }
}

fn parse_inline_table(rest: &str) -> Result<Value, String> {
    let mut fields = Vec::new();
    let mut remaining = rest.trim();
    loop {
        if let Some(stripped) = remaining.strip_prefix('}') {
            if !stripped.trim().is_empty() {
                return Err("trailing characters after inline table".to_string());
            }
            return Ok(Value::InlineTable(fields));
        }
        let Some((key, after_key)) = remaining.split_once('=') else {
            return Err("expected `key = value` in inline table".to_string());
        };
        let key = key.trim().to_string();
        let after_key = after_key.trim();
        let (value, consumed) = match after_key.strip_prefix('"') {
            Some(inner) => {
                let (value, consumed) = parse_basic_string(inner)?;
                (Value::Str(value), consumed + 1)
            }
            None => return Err("inline table values must be strings".to_string()),
        };
        fields.push((key, value));
        remaining = after_key[consumed..].trim();
        if let Some(stripped) = remaining.strip_prefix(',') {
            remaining = stripped.trim();
        } else if !remaining.starts_with('}') {
            return Err("expected `,` or `}` in inline table".to_string());
        }
    }
}
