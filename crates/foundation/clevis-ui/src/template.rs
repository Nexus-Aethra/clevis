//! L1 parameterized template components ("custom building blocks") for
//! declarative UI surfaces.
//!
//! Plugins define reusable components in `UiContribution::components` and
//! instantiate them with `UiNode::Component`, `UiNode::Each` and `UiNode::If`
//! template nodes. `expand_contribution` expands a template surface into an
//! ordinary built-in `UiNode` tree (clearing `components`) and runs the standard
//! [`crate::validate_contribution`] budget and schema checks on the result, so
//! renderers, themes and the `elements`/`click` automation table never need to
//! understand custom component code.

use crate::protocol::{
    UiComponentDef, UiContribution, UiNode, MAX_CONTRIBUTION_BYTES, MAX_NODE_TEXT_BYTES,
};
use crate::validate::{validate_contribution, validate_identifier};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Permission (grantable via `clevis vkernel grant`) a plugin needs before
/// `ui-bridge` accepts template components in its published or callback surfaces.
pub const UI_COMPONENT_TEMPLATE_PERMISSION: &str = "/ui/custom-components";

pub const MAX_COMPONENT_DEFS: usize = 32;
pub const MAX_COMPONENT_PROPS_BYTES: usize = 16 * 1024;
pub const MAX_COMPONENT_TEMPLATE_NODES: usize = 512;
pub const MAX_TEMPLATE_AST_DEPTH: usize = 32;
pub const MAX_COMPONENT_RECURSION: usize = 16;
pub const MAX_EACH_ITEMS: usize = 200;
pub const MAX_EXPANDED_INTERMEDIATE_NODES: usize = 2048;
const MAX_PATH_BYTES: usize = 256;
const MAX_PATH_SEGMENTS: usize = 16;

type ScopeFrame = BTreeMap<String, Value>;

/// True if the contribution defines components or references template-only
/// nodes (`component` / `each` / `if`) anywhere in its root tree.
pub fn has_component_templates(contribution: &UiContribution) -> bool {
    !contribution.components.is_empty() || node_has_templates(&contribution.root)
}

fn node_has_templates(node: &UiNode) -> bool {
    match node {
        UiNode::Component { .. } | UiNode::Each { .. } | UiNode::If { .. } => true,
        _ => node.children().iter().any(node_has_templates),
    }
}

/// Expands a template contribution into a pure built-in `UiNode` contribution
/// that passes [`validate_contribution`]. Contributions without templates are
/// returned unchanged.
pub fn expand_contribution(contribution: &UiContribution) -> Result<UiContribution, String> {
    if !has_component_templates(contribution) {
        return Ok(contribution.clone());
    }

    let raw_bytes = serde_json::to_vec(contribution)
        .map_err(|err| format!("template contribution is not serializable: {err}"))?;
    if raw_bytes.len() > MAX_CONTRIBUTION_BYTES {
        return Err(format!(
            "template contribution exceeds {MAX_CONTRIBUTION_BYTES} bytes before expansion"
        ));
    }
    if contribution.components.len() > MAX_COMPONENT_DEFS {
        return Err(format!(
            "contribution defines {} components; max is {MAX_COMPONENT_DEFS}",
            contribution.components.len()
        ));
    }

    let mut defs: BTreeMap<&str, &UiComponentDef> = BTreeMap::new();
    for def in &contribution.components {
        validate_identifier(&def.name, "component name", 64)?;
        if defs.insert(def.name.as_str(), def).is_some() {
            return Err(format!("duplicate component name '{}'", def.name));
        }
        if let Some(description) = &def.description {
            if description.len() > 160 || description.chars().any(|c| c == '\0') {
                return Err(format!(
                    "component '{}' description must be <= 160 bytes without NUL",
                    def.name
                ));
            }
        }
        validate_props_map_size(
            &def.props,
            &format!("component '{}' default props", def.name),
        )?;
        for key in def.props.keys() {
            validate_identifier(key, "component prop name", 64)?;
        }
    }

    let mut ast_budget = 0usize;
    for def in &contribution.components {
        validate_template_ast(&def.root, 1, &defs, &mut ast_budget)?;
    }
    validate_template_ast(&contribution.root, 1, &defs, &mut ast_budget)?;
    if ast_budget > MAX_COMPONENT_TEMPLATE_NODES {
        return Err(format!(
            "template AST exceeds {MAX_COMPONENT_TEMPLATE_NODES} nodes total ({ast_budget})"
        ));
    }

    let initial_scope: Vec<ScopeFrame> = vec![BTreeMap::from([(
        "props".to_string(),
        Value::Object(Map::new()),
    )])];
    let mut produced = 0usize;
    let mut root_nodes = expand_nodes(
        std::slice::from_ref(&contribution.root),
        &initial_scope,
        "",
        0,
        1,
        &mut produced,
        &defs,
    )?;

    let root_id = scoped_id("", &format!("{}.root", contribution.surface_id));
    let root = match root_nodes.len() {
        1 => root_nodes.pop().expect("single expanded root element"),
        0 => UiNode::Pane {
            id: root_id,
            padding: None,
            padding_bottom: None,
            gap: None,
            grow: true,
            children: Vec::new(),
        },
        _ => UiNode::Column {
            id: root_id,
            gap: Some(2),
            children: root_nodes,
        },
    };

    let mut expanded = contribution.clone();
    expanded.components = Vec::new();
    expanded.root = root;
    validate_contribution(&expanded)?;
    Ok(expanded)
}

fn validate_props_map_size(props: &BTreeMap<String, Value>, label: &str) -> Result<(), String> {
    let bytes = serde_json::to_vec(props)
        .map_err(|err| format!("{label} is not serializable: {err}"))?
        .len();
    if bytes > MAX_COMPONENT_PROPS_BYTES {
        return Err(format!(
            "{label} exceeds {MAX_COMPONENT_PROPS_BYTES} bytes ({bytes})"
        ));
    }
    Ok(())
}

fn validate_path(path: &str, label: &str) -> Result<(), String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PATH_BYTES {
        return Err(format!("{label} must be 1..={MAX_PATH_BYTES} bytes"));
    }
    let segments: Vec<&str> = trimmed.split('.').collect();
    if segments.len() > MAX_PATH_SEGMENTS || segments.iter().any(|s| s.trim().is_empty()) {
        return Err(format!(
            "{label} must have 1..={MAX_PATH_SEGMENTS} non-empty segments"
        ));
    }
    Ok(())
}

fn validate_template_ast(
    node: &UiNode,
    depth: usize,
    defs: &BTreeMap<&str, &UiComponentDef>,
    ast_nodes: &mut usize,
) -> Result<(), String> {
    if depth > MAX_TEMPLATE_AST_DEPTH {
        return Err(format!(
            "template nesting exceeds max AST depth {MAX_TEMPLATE_AST_DEPTH}"
        ));
    }
    *ast_nodes += 1;
    validate_identifier(node.id(), "template node id", 64)?;
    match node {
        UiNode::Component {
            component, props, ..
        } => {
            if !defs.contains_key(component.as_str()) {
                return Err(format!(
                    "template references unknown component '{component}'"
                ));
            }
            if let Some(Value::Object(map)) = props {
                let mut typed = BTreeMap::new();
                for (k, v) in map {
                    typed.insert(k.clone(), v.clone());
                }
                validate_props_map_size(&typed, "component instance props")?;
            } else if props.is_some() {
                return Err("component instance props must be a JSON object".into());
            }
        }
        UiNode::Each { items, var, .. } => {
            validate_path(items, "each items path")?;
            if let Some(var) = var {
                validate_identifier(var, "each loop variable", 32)?;
            }
        }
        UiNode::If { cond, .. } => {
            validate_path(cond, "if cond path")?;
        }
        _ => {}
    }
    for child in node.children() {
        validate_template_ast(child, depth + 1, defs, ast_nodes)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn expand_nodes(
    nodes: &[UiNode],
    scope: &[ScopeFrame],
    prefix: &str,
    comp_depth: usize,
    ast_depth: usize,
    produced: &mut usize,
    defs: &BTreeMap<&str, &UiComponentDef>,
) -> Result<Vec<UiNode>, String> {
    if comp_depth > MAX_COMPONENT_RECURSION {
        return Err(format!(
            "component recursion exceeds max depth {MAX_COMPONENT_RECURSION}"
        ));
    }
    if ast_depth > MAX_TEMPLATE_AST_DEPTH {
        return Err(format!(
            "expanded template depth exceeds {MAX_TEMPLATE_AST_DEPTH}"
        ));
    }

    let mut out = Vec::new();
    for node in nodes {
        match node {
            UiNode::Component {
                id,
                component,
                props,
            } => {
                let def = defs.get(component.as_str()).copied().ok_or_else(|| {
                    format!("template references unknown component '{component}'")
                })?;
                let mut merged: Map<String, Value> = def
                    .props
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                if let Some(instance_props) = props {
                    let mut resolved = instance_props.clone();
                    substitute_json_strings(&mut resolved, scope, true)?;
                    let Value::Object(map) = resolved else {
                        return Err(format!(
                            "component '{component}' instance props must resolve to an object"
                        ));
                    };
                    for (key, val) in map {
                        if !def.props.contains_key(&key) {
                            return Err(format!(
                                "unknown prop '{key}' passed to component '{component}'"
                            ));
                        }
                        merged.insert(key, val);
                    }
                }
                let sorted_props: BTreeMap<String, Value> = merged.into_iter().collect();
                validate_props_map_size(&sorted_props, "resolved component props")?;

                let mut child_scope = scope.to_vec();
                child_scope.push(BTreeMap::from([(
                    "props".to_string(),
                    Value::Object(sorted_props.into_iter().collect()),
                )]));
                let child_prefix = scoped_id(prefix, id);
                out.extend(expand_nodes(
                    std::slice::from_ref(def.root.as_ref()),
                    &child_scope,
                    &child_prefix,
                    comp_depth + 1,
                    ast_depth + 1,
                    produced,
                    defs,
                )?);
            }
            UiNode::Each {
                id,
                items,
                var,
                children,
            } => {
                let value = lookup_path(scope, items).ok_or_else(|| {
                    format!("each node '{id}' items path '{items}' was not found in scope")
                })?;
                let Value::Array(arr) = value else {
                    return Err(format!(
                        "each node '{id}' items path '{items}' did not resolve to an array"
                    ));
                };
                if arr.len() > MAX_EACH_ITEMS {
                    return Err(format!(
                        "each node '{id}' has {} items; max is {MAX_EACH_ITEMS}",
                        arr.len()
                    ));
                }
                let var_name = var.as_deref().unwrap_or("item");
                for (index, element) in arr.iter().enumerate() {
                    let mut child_scope = scope.to_vec();
                    child_scope.push(BTreeMap::from([
                        (var_name.to_string(), element.clone()),
                        ("$index".to_string(), Value::from(index)),
                    ]));
                    let child_prefix = scoped_id(prefix, &format!("{id}.{index}"));
                    out.extend(expand_nodes(
                        children,
                        &child_scope,
                        &child_prefix,
                        comp_depth,
                        ast_depth + 1,
                        produced,
                        defs,
                    )?);
                }
            }
            UiNode::If {
                id,
                cond,
                equals,
                children,
            } => {
                let value = lookup_path(scope, cond);
                let pass = match equals {
                    Some(expected) => value.cloned().unwrap_or(Value::Null) == *expected,
                    None => value.map(is_truthy).unwrap_or(false),
                };
                if pass {
                    let child_prefix = scoped_id(prefix, id);
                    out.extend(expand_nodes(
                        children,
                        scope,
                        &child_prefix,
                        comp_depth,
                        ast_depth + 1,
                        produced,
                        defs,
                    )?);
                }
            }
            builtin => {
                let mut template_only = builtin.clone();
                let raw_children = match template_only.children_mut() {
                    Some(slot) => std::mem::take(slot),
                    None => Vec::new(),
                };
                let mut json = serde_json::to_value(&template_only)
                    .map_err(|err| format!("serialize template node '{}': {err}", builtin.id()))?;
                substitute_json_strings(&mut json, scope, false)?;
                let new_id = scoped_id(prefix, builtin.id());
                json["id"] = Value::String(new_id.clone());
                let mut built: UiNode = serde_json::from_value(json).map_err(|err| {
                    format!(
                        "node '{}' after prop interpolation is invalid: {err}",
                        builtin.id()
                    )
                })?;
                *produced += 1;
                if *produced > MAX_EXPANDED_INTERMEDIATE_NODES {
                    return Err(format!(
                        "template expansion exceeds {MAX_EXPANDED_INTERMEDIATE_NODES} intermediate nodes"
                    ));
                }
                let expanded_children = expand_nodes(
                    &raw_children,
                    scope,
                    &new_id,
                    comp_depth,
                    ast_depth + 1,
                    produced,
                    defs,
                )?;
                if let Some(slot) = built.children_mut() {
                    *slot = expanded_children;
                }
                out.push(built);
            }
        }
    }
    Ok(out)
}

fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|v| v != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

fn lookup_path<'a>(scope: &'a [ScopeFrame], path: &str) -> Option<&'a Value> {
    let mut segments = path.trim().split('.');
    let root = segments.next()?;
    let mut current: Option<&'a Value> = None;
    for frame in scope.iter().rev() {
        if let Some(value) = frame.get(root) {
            current = Some(value);
            break;
        }
    }
    let mut value = current?;
    for seg in segments {
        value = match value {
            Value::Object(map) => map.get(seg)?,
            Value::Array(arr) => arr.get(seg.trim().parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(value)
}

fn value_to_display(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn substitute_text(s: &str, scope: &[ScopeFrame]) -> Result<String, String> {
    if !s.contains("${") {
        return Ok(s.to_string());
    }
    let mut result = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("${") {
        result.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let end = after
            .find('}')
            .ok_or_else(|| format!("unclosed `${{` interpolation in string '{s}'"))?;
        let expr = &after[..end];
        if expr.is_empty() || expr.len() > MAX_PATH_BYTES {
            return Err(format!("invalid interpolation expression `${{{expr}}}`"));
        }
        validate_path(expr, "interpolation path")?;
        if let Some(value) = lookup_path(scope, expr) {
            result.push_str(&value_to_display(value));
        }
        if result.len() > MAX_NODE_TEXT_BYTES {
            return Err("interpolated string exceeds max node text bytes".into());
        }
        rest = &after[end + 1..];
    }
    result.push_str(rest);
    if result.len() > MAX_NODE_TEXT_BYTES {
        return Err("interpolated string exceeds max node text bytes".into());
    }
    Ok(result)
}

/// Whole-token `${path}` strings in `payload` (and component props) bind the raw
/// JSON value so arrays/objects/numbers keep their type; everywhere else
/// interpolations produce strings.
fn is_whole_token(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    if trimmed.starts_with("${") && trimmed.ends_with('}') && trimmed.len() >= 4 {
        let inner = &trimmed[2..trimmed.len() - 1];
        if !inner.contains('{') && !inner.contains('}') {
            return Some(inner.trim());
        }
    }
    None
}

fn substitute_json_strings(
    value: &mut Value,
    scope: &[ScopeFrame],
    typed: bool,
) -> Result<(), String> {
    match value {
        Value::String(s) => {
            if typed {
                if let Some(expr) = is_whole_token(s) {
                    validate_path(expr, "interpolation path")?;
                    let replacement = lookup_path(scope, expr).cloned().unwrap_or(Value::Null);
                    *value = replacement;
                    return Ok(());
                }
            }
            *s = substitute_text(s, scope)?;
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                substitute_json_strings(item, scope, typed)?;
            }
        }
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                let child_typed = typed || key == "payload";
                substitute_json_strings(item, scope, child_typed)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn clean_id_part(raw: &str) -> String {
    let mut cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        cleaned.push('n');
    }
    if !cleaned.as_bytes()[0].is_ascii_alphanumeric() {
        cleaned.insert(0, 'n');
    }
    cleaned
}

fn scoped_id(prefix: &str, raw: &str) -> String {
    let cleaned = clean_id_part(raw);
    let full = if prefix.is_empty() {
        cleaned
    } else {
        format!("{prefix}.{cleaned}")
    };
    if full.len() <= 120 {
        full
    } else {
        let hash = fnv1a64(&full);
        // Keep <= 117 bytes and only identifier-safe chars ('.', '_', '-', alnum).
        format!("{}.{hash:x}", &full[..100])
    }
}

fn fnv1a64(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}
