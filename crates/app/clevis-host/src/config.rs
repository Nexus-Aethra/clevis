use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub plugin_dir: PathBuf,
    pub data_dir: PathBuf,
    pub control_socket: PathBuf,
    pub db_shards: usize,
}

impl HostConfig {
    /// Resolves host configuration from CLI flags, config file, environment and defaults.
    /// Returns leftover arguments that were not recognized as config flags.
    pub fn resolve(args: &[String]) -> Result<(Self, Vec<String>), String> {
        let mut config_flag: Option<PathBuf> = None;
        let mut plugin_dir_flag: Option<PathBuf> = None;
        let mut data_dir_flag: Option<PathBuf> = None;
        let mut control_socket_flag: Option<PathBuf> = None;
        let mut db_shards_flag: Option<usize> = None;
        let mut leftover = Vec::new();

        let mut index = 0;
        while index < args.len() {
            match args[index].as_str() {
                "--config" => {
                    index += 1;
                    config_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--config requires a path")?,
                    ));
                }
                "--plugin-dir" => {
                    index += 1;
                    plugin_dir_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--plugin-dir requires a path")?,
                    ));
                }
                "--data-dir" => {
                    index += 1;
                    data_dir_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--data-dir requires a path")?,
                    ));
                }
                "--control-socket" => {
                    index += 1;
                    control_socket_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--control-socket requires a path")?,
                    ));
                }
                "--db-shards" => {
                    index += 1;
                    let raw = args.get(index).ok_or("--db-shards requires a value")?;
                    db_shards_flag = Some(parse_shards(raw)?);
                }
                other => leftover.push(other.to_string()),
            }
            index += 1;
        }

        let env_config = env::var("CLEVIS_CONFIG")
            .ok()
            .filter(|value| !value.is_empty());
        let explicit_config = config_flag.is_some() || env_config.is_some();
        let config_path = config_flag
            .or_else(|| env_config.map(PathBuf::from))
            .or_else(|| {
                let default = PathBuf::from("clevis.conf");
                if default.exists() {
                    Some(default)
                } else {
                    None
                }
            });

        let mut file_values: HashMap<String, String> = HashMap::new();
        let mut base_dir = PathBuf::from(".");
        if let Some(path) = &config_path {
            if !path.exists() {
                if explicit_config {
                    return Err(format!("config file not found: {}", path.display()));
                }
            } else {
                let text = fs::read_to_string(path)
                    .map_err(|error| format!("read config {}: {error}", path.display()))?;
                file_values = parse_config_text(&text)?;
                if let Some(parent) = path.parent() {
                    if !parent.as_os_str().is_empty() {
                        base_dir = parent.to_path_buf();
                    }
                }
            }
        }

        let plugin_dir = if let Some(path) = plugin_dir_flag {
            path
        } else if let Some(value) = file_values.get("plugin_dir") {
            resolve_config_value(value, &base_dir, "plugin_dir")?
        } else if let Some(value) = env::var("CLEVIS_PLUGIN_DIR").ok().filter(|v| !v.is_empty()) {
            PathBuf::from(value)
        } else {
            base_dir.join("plugins")
        };

        let data_dir = if let Some(path) = data_dir_flag {
            path
        } else if let Some(value) = file_values.get("data_dir") {
            resolve_config_value(value, &base_dir, "data_dir")?
        } else if let Some(value) = env::var("CLEVIS_DATA_DIR").ok().filter(|v| !v.is_empty()) {
            PathBuf::from(value)
        } else {
            base_dir.join(".clevis-data")
        };

        let control_socket = if let Some(path) = control_socket_flag {
            path
        } else if let Some(value) = file_values.get("control_socket") {
            resolve_config_value(value, &base_dir, "control_socket")?
        } else if let Some(value) = env::var("CLEVIS_CONTROL_SOCKET")
            .ok()
            .filter(|v| !v.is_empty())
        {
            PathBuf::from(value)
        } else {
            base_dir.join(".clevis-control.sock")
        };

        let db_shards = if let Some(shards) = db_shards_flag {
            shards
        } else if let Some(value) = file_values.get("db_shards") {
            let (raw, _) = expand_value(value, "db_shards")?;
            parse_shards(&raw)?
        } else if let Some(value) = env::var("CLEVIS_DB_SHARDS").ok().filter(|v| !v.is_empty()) {
            parse_shards(&value)?
        } else {
            1
        };

        Ok((
            Self {
                plugin_dir,
                data_dir,
                control_socket,
                db_shards,
            },
            leftover,
        ))
    }
}

fn parse_config_text(text: &str) -> Result<HashMap<String, String>, String> {
    let mut values = HashMap::new();
    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let key = parts.next().unwrap_or("").trim();
        let value = parts.next().unwrap_or("").trim();
        if value.is_empty() {
            return Err(format!("config line {line_no}: missing value for {key}"));
        }
        if !matches!(
            key,
            "plugin_dir" | "data_dir" | "control_socket" | "db_shards"
        ) {
            return Err(format!("config line {line_no}: unknown key {key}"));
        }
        if values.insert(key.to_string(), value.to_string()).is_some() {
            return Err(format!("config line {line_no}: duplicate key {key}"));
        }
    }
    Ok(values)
}

fn resolve_config_value(raw: &str, base: &Path, key: &str) -> Result<PathBuf, String> {
    let (value, from_env) = expand_value(raw, key)?;
    let path = PathBuf::from(value);
    if from_env || path.is_absolute() {
        Ok(path)
    } else {
        Ok(base.join(path))
    }
}

fn expand_value(raw: &str, key: &str) -> Result<(String, bool), String> {
    let trimmed = raw.trim();
    let unquoted = strip_quotes(trimmed);
    if let Some(rest) = unquoted.strip_prefix("${") {
        let name = rest
            .strip_suffix('}')
            .ok_or_else(|| format!("{key}: invalid environment reference: {raw}"))?;
        if name.is_empty() {
            return Err(format!("{key}: empty environment reference"));
        }
        let value =
            env::var(name).map_err(|_| format!("{key}: environment variable {name} is not set"))?;
        if value.trim().is_empty() {
            return Err(format!("{key}: environment variable {name} is empty"));
        }
        return Ok((value, true));
    }
    if let Some(name) = unquoted.strip_prefix('$') {
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(format!("{key}: invalid environment reference: {raw}"));
        }
        let value =
            env::var(name).map_err(|_| format!("{key}: environment variable {name} is not set"))?;
        if value.trim().is_empty() {
            return Err(format!("{key}: environment variable {name} is empty"));
        }
        return Ok((value, true));
    }
    Ok((unquoted.to_string(), false))
}

fn parse_shards(raw: &str) -> Result<usize, String> {
    let shards: usize = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid db_shards: {raw}"))?;
    if shards == 0 {
        return Err("db_shards must be >= 1".into());
    }
    let max = std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1);
    if shards > max {
        return Err(format!(
            "db_shards={shards} exceeds available parallelism {max}; NexusDB recommends shards <= CPU cores"
        ));
    }
    Ok(shards)
}

fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with("'") && value.ends_with("'")))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_dir() -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "clevis-host-config-test-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn resolves_literal_and_env_values() {
        let dir = temp_dir();
        let config_path = dir.join("clevis.conf");
        fs::write(
            &config_path,
            "plugin_dir ./plugins
data_dir ${CLEVIS_TEST_DATA_DIR}
",
        )
        .unwrap();
        let var_name = "CLEVIS_TEST_DATA_DIR";
        env::set_var(var_name, "/tmp/clevis-test-data");
        let args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ];
        let (config, leftover) = HostConfig::resolve(&args).unwrap();
        assert!(leftover.is_empty());
        assert_eq!(config.plugin_dir, dir.join("./plugins"));
        assert_eq!(config.data_dir, PathBuf::from("/tmp/clevis-test-data"));
        env::remove_var(var_name);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_env_reference_errors() {
        let dir = temp_dir();
        let config_path = dir.join("clevis.conf");
        fs::write(
            &config_path,
            "data_dir ${CLEVIS_MISSING_VAR_XYZ}
",
        )
        .unwrap();
        let args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ];
        let error = HostConfig::resolve(&args).unwrap_err();
        assert!(error.contains("CLEVIS_MISSING_VAR_XYZ"));
        let _ = fs::remove_dir_all(&dir);
    }
}
