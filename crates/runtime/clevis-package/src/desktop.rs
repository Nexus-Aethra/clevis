use crate::PreparedEntry;
use clevis_registry::RegistryEntry;

pub(crate) fn launcher_script(entry_id: &str, socket: &str) -> String {
    format!(
        "#!/bin/sh\nset -eu\nHERE=$(CDPATH= cd -- \"$(dirname -- \"$0\")\" && pwd)\nexec \"$HERE/clevis\" launch {} --socket {} \"$@\"\n",
        shell_quote(entry_id),
        shell_quote(socket)
    )
}

pub(crate) fn desktop_entry(prefix: &str, prepared: &PreparedEntry) -> String {
    desktop_entry_with_exec(
        prefix,
        prepared,
        &format!("{}/clevis-launch", prefix.trim_end_matches('/')),
        &format!("{}/icon.png", prefix.trim_end_matches('/')),
    )
}

pub(crate) fn desktop_entry_with_exec(
    _prefix: &str,
    prepared: &PreparedEntry,
    exec: &str,
    icon: &str,
) -> String {
    let mut out = String::new();
    out.push_str("[Desktop Entry]\nVersion=1.0\nType=Application\n");
    out.push_str(&format!("Name={}\n", desktop_escape(&prepared.entry.title)));
    out.push_str(&format!(
        "Comment={}\n",
        desktop_escape(&prepared.entry.description)
    ));
    for text in &prepared.entry.localized {
        let locale = desktop_locale(&text.locale);
        if locale.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "Name[{}]={}\n",
            locale,
            desktop_escape(&text.title)
        ));
        out.push_str(&format!(
            "Comment[{}]={}\n",
            locale,
            desktop_escape(&text.description)
        ));
    }
    let exec_value = if exec.chars().any(char::is_whitespace) {
        format!("\"{}\"", desktop_escape(exec))
    } else {
        desktop_escape(exec)
    };
    out.push_str(&format!("Exec={exec_value}\n"));
    out.push_str(&format!("Icon={}\n", desktop_escape(icon)));
    out.push_str("Terminal=false\nStartupNotify=true\n");
    out.push_str(&format!(
        "Categories={}\n",
        desktop_escape(&prepared.categories)
    ));
    out
}

pub fn entry_json(entry: &RegistryEntry) -> Result<Vec<u8>, String> {
    serde_json::to_vec_pretty(entry).map_err(|error| format!("encode entry json: {error}"))
}

fn desktop_locale(raw: &str) -> String {
    let mut value = raw.trim().replace('_', "-");
    if let Some((language, _)) = value.split_once('.') {
        value = language.to_string();
    }
    if let Some((language, _)) = value.split_once('@') {
        value = language.to_string();
    }
    value.replace('-', "_")
}

fn desktop_escape(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '\n' => out.push_str(" "),
            '\r' => {}
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '`' => out.push_str("\\`"),
            '$' => out.push_str("\\$"),
            ch if ch.is_control() => {}
            ch => out.push(ch),
        }
    }
    out
}

pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    if value
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '/' | '_' | '-' | '.' | ':'))
    {
        return value.to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_handles_spaces_and_quotes() {
        assert_eq!(shell_quote("system.status"), "system.status");
        assert_eq!(shell_quote("/tmp/a b"), "'/tmp/a b'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }
}
