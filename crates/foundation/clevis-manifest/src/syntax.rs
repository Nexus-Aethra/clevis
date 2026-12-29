use super::*;

pub(super) fn description_rest(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("description")?;
    match rest.chars().next() {
        None => Some(""),
        Some(ch) if ch.is_whitespace() => Some(rest.trim()),
        _ => None,
    }
}

pub(super) fn parse_description_value(rest: &str, line: usize) -> Result<String, ManifestError> {
    let trimmed = rest.trim();
    if trimmed.is_empty() {
        return Err(ManifestError::Invalid {
            line,
            message: "description must not be empty".into(),
        });
    }
    let value = if trimmed.starts_with('"') || trimmed.starts_with('\'') {
        let quote = trimmed.chars().next().unwrap();
        if trimmed.len() < 2 || !trimmed.ends_with(quote) {
            return Err(ManifestError::Invalid {
                line,
                message: "unterminated quoted description".into(),
            });
        }
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    };
    if value.is_empty() {
        return Err(ManifestError::Invalid {
            line,
            message: "description must not be empty".into(),
        });
    }
    Ok(value)
}

pub(super) fn validate_method_types(
    service_path: &str,
    method: &MethodSpec,
    type_names: &HashSet<String>,
    line: usize,
) -> Result<(), ManifestError> {
    for ty in [&method.input, &method.output] {
        let parsed = TypeExpr::parse(ty).map_err(|message| ManifestError::Invalid {
            line,
            message: format!(
                "unsupported method type: {}.{} uses {} -> {}: {message}",
                service_path, method.name, method.input, method.output
            ),
        })?;
        let mut refs = Vec::new();
        parsed.named_refs(&mut refs);
        for name in refs {
            if !type_names.contains(&name) {
                return Err(ManifestError::Invalid {
                    line,
                    message: format!("unknown struct type: {name}"),
                });
            }
        }
    }
    Ok(())
}

pub(super) fn parse_version(value: &str, line: usize) -> Result<u32, ManifestError> {
    let parsed: u32 = value.parse().map_err(|_| ManifestError::Invalid {
        line,
        message: format!("invalid version: {value}"),
    })?;
    if parsed == 0 {
        return Err(ManifestError::Invalid {
            line,
            message: "interface/state version must be >= 1".into(),
        });
    }
    Ok(parsed)
}

pub(super) fn validate_plugin_id(value: &str, line: usize) -> Result<(), ManifestError> {
    if value.is_empty()
        || !value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
    {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid plugin id: {value}"),
        });
    }
    Ok(())
}

pub(super) fn validate_relative_artifact(path: &str, line: usize) -> Result<(), ManifestError> {
    let invalid = || ManifestError::Invalid {
        line,
        message: format!("invalid artifact path: {path}"),
    };
    if path.is_empty() || path.starts_with('/') || path.ends_with('/') {
        return Err(invalid());
    }
    if path
        .chars()
        .any(|ch| ch.is_control() || matches!(ch, '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(invalid());
    }
    for component in path.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(invalid());
        }
        if component.ends_with(' ') || component.ends_with('.') {
            return Err(invalid());
        }
        let stem = component
            .split('.')
            .next()
            .unwrap_or(component)
            .trim_end_matches(' ')
            .to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && stem.as_bytes()[3].is_ascii_digit());
        if reserved {
            return Err(invalid());
        }
    }
    Ok(())
}

pub(super) fn parse_methods(
    line: &str,
    line_no: usize,
    allow_bare: bool,
) -> Result<Vec<MethodSpec>, ManifestError> {
    let first = line.split_whitespace().next().unwrap_or("");
    if MethodKind::keyword(first).is_some() {
        return Ok(vec![parse_method(line, line_no)?]);
    }
    if !allow_bare {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("expected rpc/stream/subscribe declaration: {line}"),
        });
    }
    let mut methods = Vec::new();
    for name in line.split_whitespace() {
        if !is_identifier(name) {
            return Err(ManifestError::Invalid {
                line: line_no,
                message: format!("invalid method name: {name}"),
            });
        }
        methods.push(MethodSpec {
            name: name.into(),
            input: "bytes".into(),
            output: "bytes".into(),
            kind: MethodKind::Rpc,
        });
    }
    Ok(methods)
}

pub(super) fn parse_method(line: &str, line_no: usize) -> Result<MethodSpec, ManifestError> {
    let (keyword, rest) =
        line.split_once(char::is_whitespace)
            .ok_or_else(|| ManifestError::Invalid {
                line: line_no,
                message: format!("expected method declaration: {line}"),
            })?;
    let kind = MethodKind::keyword(keyword).ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("unsupported method kind: {keyword}"),
    })?;
    let rest = rest.trim();
    if kind == MethodKind::Subscribe {
        let open = rest.find('(').ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected (event type): {line}"),
        })?;
        let close = rest.rfind(')').ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected ): {line}"),
        })?;
        if close <= open || !rest[close + 1..].trim().is_empty() {
            return Err(ManifestError::Invalid {
                line: line_no,
                message: format!("invalid subscribe declaration: {line}"),
            });
        }
        let name = rest[..open].trim();
        let event = rest[open + 1..close].trim();
        if name.is_empty() || event.is_empty() {
            return Err(ManifestError::Invalid {
                line: line_no,
                message: format!("invalid subscribe declaration: {line}"),
            });
        }
        return Ok(MethodSpec {
            name: name.into(),
            input: "bytes".into(),
            output: event.into(),
            kind,
        });
    }
    let (left, right) = rest
        .split_once("->")
        .ok_or_else(|| ManifestError::Invalid {
            line: line_no,
            message: format!("expected -> in method declaration: {line}"),
        })?;
    let left = left.trim();
    let right = right.trim();
    let open = left.find('(').ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("expected (input): {line}"),
    })?;
    let close = left.rfind(')').ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("expected ): {line}"),
    })?;
    if close <= open {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid method declaration: {line}"),
        });
    }
    let name = left[..open].trim().to_string();
    let input = left[open + 1..close].trim().to_string();
    let mut output = right.to_string();
    if kind == MethodKind::Stream {
        if let Some(stripped) = output.strip_prefix("stream ") {
            output = stripped.trim().to_string();
        } else if output == "stream" {
            output.clear();
        }
    }
    if name.is_empty() || input.is_empty() || output.is_empty() {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid method declaration: {line}"),
        });
    }
    Ok(MethodSpec {
        name,
        input,
        output,
        kind,
    })
}

pub(super) fn parse_field(line: &str, line_no: usize) -> Result<FieldSpec, ManifestError> {
    let line = line.trim_end_matches(',').trim();
    let (name, ty) = line.split_once(':').ok_or_else(|| ManifestError::Invalid {
        line: line_no,
        message: format!("expected field declaration (name: type): {line}"),
    })?;
    let name = name.trim();
    let ty = ty.trim();
    if !is_identifier(name) {
        return Err(ManifestError::Invalid {
            line: line_no,
            message: format!("invalid field name: {name}"),
        });
    }
    TypeExpr::parse(ty).map_err(|message| ManifestError::Invalid {
        line: line_no,
        message,
    })?;
    Ok(FieldSpec {
        name: name.into(),
        ty: ty.into(),
    })
}

pub(super) fn validate_path(path: &str, line: usize) -> Result<(), ManifestError> {
    if normalize_path(path).is_none() {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid interface path: {path}"),
        });
    }
    Ok(())
}

pub(super) fn validate_type_name(name: &str, line: usize) -> Result<(), ManifestError> {
    if !is_identifier(name) || is_reserved_type(name) {
        return Err(ManifestError::Invalid {
            line,
            message: format!("invalid struct name: {name}"),
        });
    }
    Ok(())
}

pub(super) fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    match chars.next() {
        Some(ch) if ch.is_ascii_alphabetic() || ch == '_' => {}
        _ => return false,
    }
    chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

pub(super) fn is_reserved_type(value: &str) -> bool {
    matches!(
        value,
        "bytes"
            | "string"
            | "bool"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "f32"
            | "f64"
            | "list"
            | "option"
    )
}

pub(super) fn strip_generic<'a>(input: &'a str, name: &str) -> Option<&'a str> {
    let rest = input.strip_prefix(name)?;
    let rest = rest.trim_start();
    let rest = rest.strip_prefix('<')?;
    let rest = rest.strip_suffix('>')?;
    Some(rest.trim())
}

pub(super) fn detect_type_cycles(
    references: &HashMap<String, Vec<String>>,
) -> Result<(), ManifestError> {
    fn visit(
        name: &str,
        references: &HashMap<String, Vec<String>>,
        visiting: &mut HashSet<String>,
        visited: &mut HashSet<String>,
    ) -> Result<(), ManifestError> {
        if visited.contains(name) {
            return Ok(());
        }
        if !visiting.insert(name.to_string()) {
            return Err(ManifestError::Invalid {
                line: 1,
                message: format!("recursive struct type: {name}"),
            });
        }
        if let Some(next) = references.get(name) {
            for target in next {
                visit(target, references, visiting, visited)?;
            }
        }
        visiting.remove(name);
        visited.insert(name.to_string());
        Ok(())
    }

    let mut visiting = HashSet::new();
    let mut visited = HashSet::new();
    for name in references.keys() {
        visit(name, references, &mut visiting, &mut visited)?;
    }
    Ok(())
}
