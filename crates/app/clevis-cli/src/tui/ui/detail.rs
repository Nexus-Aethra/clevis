use super::support::*;
use crate::tui::app::App;
use crate::tui::model::{Model, Node, NodeKind};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

pub(super) fn detail_lines(app: &App, width: u16) -> Vec<Line<'static>> {
    let width = width as usize;
    let Some(model) = app.model.as_ref() else {
        return vec![
            Line::styled("连接中…", Style::default().fg(YELLOW)),
            Line::styled(
                app.last_error.clone().unwrap_or_default(),
                Style::default().fg(MUTED),
            ),
        ];
    };
    let Some(node) = model.node(&app.selected) else {
        return vec![Line::styled("未选择节点", Style::default().fg(MUTED))];
    };
    match node.kind {
        NodeKind::Root => vec![
            kv("plugins", model.plugins.len().to_string()),
            kv("backend", model.backend.clone()),
            blank(),
            Line::styled("选择插件查看接口、方法与授权。", Style::default().fg(MUTED)),
        ],
        NodeKind::Directory => {
            let mut lines = vec![
                kv_accent("path", node.path.clone()),
                kv("children", node.children.len().to_string()),
            ];
            let trust = if clevis_rpc::is_system_path(&node.path) {
                "system"
            } else {
                "ordinary"
            };
            lines.push(kv("trust_domain", trust.into()));
            if let Some(policy) = model.scope_policy(&node.path) {
                lines.push(kv("required_trust", policy.required_trust.clone()));
                let defaults = if policy.default_grants.is_empty() {
                    "(none)".to_string()
                } else {
                    policy.default_grants.join(", ")
                };
                lines.push(kv("default_grants", defaults));
            }
            let covering = model.grants_in_subtree(&node.path);
            lines.push(blank());
            lines.push(section("子树授权", width));
            if covering.is_empty() {
                lines.push(muted("(none)"));
            } else {
                for (caller, grant) in covering {
                    lines.push(Line::from(vec![
                        Span::styled("✓ ", Style::default().fg(GREEN)),
                        Span::styled(caller, Style::default().fg(TEXT)),
                        Span::styled(" → ", Style::default().fg(FAINT)),
                        Span::styled(grant, Style::default().fg(BLUE)),
                    ]));
                }
            }
            if !node.children.is_empty() {
                lines.push(blank());
                lines.push(section("内容", width));
                for child_key in &node.children {
                    if let Some(child) = model.node(child_key) {
                        lines.push(child_line(child));
                    }
                }
            }
            lines
        }
        NodeKind::Plugin => plugin_detail(model, node, width),
        NodeKind::Interface => {
            let mut lines = vec![
                kv(
                    "plugin",
                    node.plugin_id.clone().unwrap_or_else(|| "—".into()),
                ),
                kv_accent(
                    "service",
                    node.service.clone().unwrap_or_else(|| "—".into()),
                ),
                blank(),
                section("方法", width),
            ];
            let mut count = 0;
            for child_key in &node.children {
                if let Some(child) = model.node(child_key) {
                    if let Some(method) = &child.method {
                        lines.push(method_line(method));
                        count += 1;
                    }
                }
            }
            if count == 0 {
                lines.push(muted("(none)"));
            }
            lines
        }
        NodeKind::Method => {
            let mut lines = vec![
                kv(
                    "plugin",
                    node.plugin_id.clone().unwrap_or_else(|| "—".into()),
                ),
                kv_accent(
                    "service",
                    node.service.clone().unwrap_or_else(|| "—".into()),
                ),
            ];
            if let Some(method) = &node.method {
                lines.push(kv_spans(
                    "signature",
                    vec![
                        Span::styled(method.name.clone(), Style::default().fg(GREEN)),
                        Span::styled(
                            format!("({}) → {}", method.input, method.output),
                            Style::default().fg(SUBTEXT),
                        ),
                    ],
                ));
            }
            if let Some(plugin) = node
                .plugin_id
                .as_deref()
                .and_then(|id| model.plugin_for(id))
            {
                lines.push(kv_spans(
                    "generation",
                    vec![
                        Span::styled(
                            format!("g{} · ", plugin.generation),
                            Style::default().fg(SUBTEXT),
                        ),
                        Span::styled(plugin.state.clone(), state_style(&plugin.state)),
                    ],
                ));
                lines.push(kv("active", plugin.active_calls.to_string()));
            }
            lines.push(blank());
            lines.push(section("权限", width));
            lines.push(muted("权限粒度：caller → service"));
            lines.push(muted("NativeBackend 可信，无逐操作限制"));
            lines
        }
    }
}

fn plugin_detail(model: &Model, node: &Node, width: usize) -> Vec<Line<'static>> {
    let Some(plugin) = node
        .plugin_id
        .as_deref()
        .and_then(|id| model.plugin_for(id))
    else {
        return vec![
            kv("plugin", node.label.clone()),
            muted("snapshot metadata unavailable"),
        ];
    };
    let mut lines = vec![
        kv_accent("path", plugin.path.clone()),
        kv("version", plugin.version.clone()),
        kv("trust_class", plugin.trust_class.clone()),
        kv_spans(
            "generation",
            vec![
                Span::styled(
                    format!("g{} · ", plugin.generation),
                    Style::default().fg(SUBTEXT),
                ),
                Span::styled(plugin.state.clone(), state_style(&plugin.state)),
                Span::styled(
                    format!(" · a{}", plugin.active_calls),
                    Style::default().fg(SUBTEXT),
                ),
            ],
        ),
        kv("backend", model.backend.clone()),
        section("授权", width),
    ];
    if plugin.effective_grants.is_empty() {
        lines.push(muted("(none)"));
    } else {
        for grant in &plugin.effective_grants {
            let source = if plugin.grants.contains(grant) {
                "direct"
            } else if plugin.inherited_grants.contains(grant) {
                "inherited"
            } else {
                "effective"
            };
            lines.push(Line::from(vec![
                Span::styled("✓ ", Style::default().fg(GREEN)),
                Span::styled(grant.clone(), Style::default().fg(TEXT)),
                Span::styled(format!(" · {source}"), Style::default().fg(MUTED)),
            ]));
        }
    }
    lines.push(muted("权限粒度：caller → path subtree (segment boundary)"));
    lines.push(muted("NativeBackend 可信，无逐操作限制"));
    lines.push(blank());
    lines.push(section("接口", width));
    if let Some(manifest) = &plugin.manifest {
        if !manifest.description.is_empty() {
            lines.push(kv("description", manifest.description.clone()));
        }
        if manifest.provides.is_empty() {
            lines.push(muted("(none)"));
        }
        for provide in &manifest.provides {
            lines.push(Line::from(vec![
                Span::styled(
                    provide.path.clone(),
                    Style::default().fg(BLUE).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("  v{}", provide.version),
                    Style::default().fg(MUTED),
                ),
            ]));
            if !provide.description.is_empty() {
                lines.push(Line::styled(
                    format!("    {}", provide.description),
                    Style::default().fg(SUBTEXT),
                ));
            }
            for method in &provide.methods {
                lines.push(method_line(method));
            }
        }
    } else {
        for service in &plugin.services {
            lines.push(Line::styled(
                format!("  {service}"),
                Style::default().fg(BLUE),
            ));
        }
    }
    lines.push(blank());
    lines.push(section("依赖", width));
    if let Some(manifest) = &plugin.manifest {
        if manifest.imports.is_empty() {
            lines.push(muted("(none)"));
        }
        for import in &manifest.imports {
            let methods = if import.methods.is_empty() {
                String::new()
            } else {
                format!("  [{}]", import.methods.join(", "))
            };
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(import.path.clone(), Style::default().fg(BLUE)),
                Span::styled(
                    format!("  v{}{}", import.version, methods),
                    Style::default().fg(MUTED),
                ),
            ]));
            if !import.description.is_empty() {
                lines.push(Line::styled(
                    format!("    {}", import.description),
                    Style::default().fg(SUBTEXT),
                ));
            }
        }
    }
    if !plugin.retired.is_empty() {
        lines.push(blank());
        lines.push(section("历史", width));
        for generation in &plugin.retired {
            lines.push(Line::from(vec![
                Span::styled(format!("g{}", generation.id), Style::default().fg(SUBTEXT)),
                Span::styled(" · ", Style::default().fg(FAINT)),
                Span::styled(generation.state.clone(), state_style(&generation.state)),
                Span::styled(
                    format!(" · active {}", generation.active_calls),
                    Style::default().fg(SUBTEXT),
                ),
            ]));
        }
    }
    lines
}

fn method_line(method: &clevis_rpc::ManifestMethodInfo) -> Line<'static> {
    Line::from(vec![
        Span::raw("  "),
        Span::styled(method.name.clone(), Style::default().fg(GREEN)),
        Span::styled(
            format!("({}) → {}", method.input, method.output),
            Style::default().fg(MUTED),
        ),
    ])
}

fn child_line(node: &Node) -> Line<'static> {
    let icon = match node.kind {
        NodeKind::Root => "/",
        NodeKind::Directory => "›",
        NodeKind::Plugin => "▪",
        NodeKind::Interface => "○",
        NodeKind::Method => "·",
    };
    Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("{icon} "), Style::default().fg(node_color(node))),
        Span::styled(node.label.clone(), Style::default().fg(TEXT)),
        Span::styled(
            format!("  {}", node.kind.label()),
            Style::default().fg(FAINT),
        ),
    ])
}
