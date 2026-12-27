use clevis_trust::TrustMode;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct HostConfig {
    pub plugin_dir: PathBuf,
    pub data_dir: PathBuf,
    pub autostart_dir: PathBuf,
    pub control_socket: PathBuf,
    pub bridge_socket: PathBuf,
    pub bridge_worker: Option<PathBuf>,
    pub bridge_socket_override: Option<PathBuf>,
    pub bridge_worker_override: Option<PathBuf>,
    pub db_shards: usize,
    pub trust_policy: TrustMode,
    pub trusted_keys: Option<PathBuf>,
    pub retire_delay_ms: u64,
    pub drain_timeout_ms: u64,
    pub default_concurrency: usize,
    pub source_path: Option<PathBuf>,
}

impl HostConfig {
    /// Resolves host configuration from CLI flags, config file, environment and defaults.
    /// Returns leftover arguments that were not recognized as config flags.
    pub fn resolve(args: &[String]) -> Result<(Self, Vec<String>), String> {
        let mut config_flag: Option<PathBuf> = None;
        let mut plugin_dir_flag: Option<PathBuf> = None;
        let mut data_dir_flag: Option<PathBuf> = None;
        let mut autostart_dir_flag: Option<PathBuf> = None;
        let mut control_socket_flag: Option<PathBuf> = None;
        let mut bridge_socket_flag: Option<PathBuf> = None;
        let mut bridge_worker_flag: Option<PathBuf> = None;
        let mut db_shards_flag: Option<usize> = None;
        let mut trust_policy_flag: Option<String> = None;
        let mut trusted_keys_flag: Option<PathBuf> = None;
        let mut retire_delay_flag: Option<u64> = None;
        let mut drain_timeout_flag: Option<u64> = None;
        let mut default_concurrency_flag: Option<usize> = None;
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
                "--autostart-dir" => {
                    index += 1;
                    autostart_dir_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--autostart-dir requires a path")?,
                    ));
                }
                "--control-socket" => {
                    index += 1;
                    control_socket_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--control-socket requires a path")?,
                    ));
                }
                "--bridge-socket" => {
                    index += 1;
                    bridge_socket_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--bridge-socket requires a path")?,
                    ));
                }
                "--bridge-worker" => {
                    index += 1;
                    bridge_worker_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--bridge-worker requires a path")?,
                    ));
                }
                "--db-shards" => {
                    index += 1;
                    let raw = args.get(index).ok_or("--db-shards requires a value")?;
                    db_shards_flag = Some(parse_shards(raw)?);
                }
                "--trust-policy" => {
                    index += 1;
                    let raw = args.get(index).ok_or("--trust-policy requires a value")?;
                    trust_policy_flag = Some(TrustMode::parse(raw)?.as_str().to_string());
                }
                "--trusted-keys" => {
                    index += 1;
                    trusted_keys_flag = Some(PathBuf::from(
                        args.get(index).ok_or("--trusted-keys requires a path")?,
                    ));
                }
                "--retire-delay-ms" => {
                    index += 1;
                    let raw = args
                        .get(index)
                        .ok_or("--retire-delay-ms requires a value")?;
                    retire_delay_flag = Some(parse_u64(raw, "retire_delay_ms")?);
                }
                "--drain-timeout-ms" => {
                    index += 1;
                    let raw = args
                        .get(index)
                        .ok_or("--drain-timeout-ms requires a value")?;
                    drain_timeout_flag = Some(parse_u64(raw, "drain_timeout_ms")?);
                }
                "--default-concurrency" => {
                    index += 1;
                    let raw = args
                        .get(index)
                        .ok_or("--default-concurrency requires a value")?;
                    default_concurrency_flag = Some(parse_concurrency(raw, "default_concurrency")?);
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
                if let Some(default) = clevis_platform::paths::default_config_file() {
                    if default.exists() {
                        return Some(default);
                    }
                }
                let default = PathBuf::from("clevis.conf");
                if default.exists() {
                    Some(default)
                } else {
                    None
                }
            });

        let mut file_values: HashMap<String, String> = HashMap::new();
        let mut base_dir = clevis_platform::paths::default_base_dir();
        if let Some(path) = &config_path {
            if !path.exists() {
                if explicit_config {
                    return Err(format!("config file not found: {}", path.display()));
                }
            } else {
                let (values, base) = load_file_values(path)?;
                file_values = values;
                base_dir = base;
                if cfg!(windows) && !explicit_config {
                    // The auto-discovered Windows config lives in %APPDATA%,
                    // while mutable host state defaults to %LOCALAPPDATA%.
                    base_dir = clevis_platform::paths::default_base_dir();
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
            clevis_platform::paths::default_data_dir(&base_dir)
        };

        let autostart_dir = if let Some(path) = autostart_dir_flag {
            path
        } else if let Some(value) = file_values.get("autostart_dir") {
            resolve_config_value(value, &base_dir, "autostart_dir")?
        } else if let Some(value) = env::var("CLEVIS_AUTOSTART_DIR")
            .ok()
            .filter(|v| !v.is_empty())
        {
            PathBuf::from(value)
        } else {
            clevis_platform::paths::default_autostart_dir(&data_dir)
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
            clevis_platform::paths::default_control_socket(&base_dir)
        };

        let (bridge_socket, bridge_socket_override) = if let Some(path) = bridge_socket_flag {
            (path.clone(), Some(path))
        } else if let Some(value) = file_values.get("bridge_socket") {
            (
                resolve_config_value(value, &base_dir, "bridge_socket")?,
                None,
            )
        } else if let Some(value) = env::var("CLEVIS_BRIDGE_SOCKET")
            .ok()
            .filter(|v| !v.is_empty())
        {
            let path = PathBuf::from(value);
            (path.clone(), Some(path))
        } else {
            (data_dir.join("plugin-bridge.sock"), None)
        };

        let (bridge_worker, bridge_worker_override) = if let Some(path) = bridge_worker_flag {
            (Some(path.clone()), Some(path))
        } else if let Some(value) = file_values.get("bridge_worker") {
            (
                Some(resolve_config_value(value, &base_dir, "bridge_worker")?),
                None,
            )
        } else if let Some(value) = env::var("CLEVIS_WORKER").ok().filter(|v| !v.is_empty()) {
            let path = PathBuf::from(value);
            (Some(path.clone()), Some(path))
        } else {
            (None, None)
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

        let trust_policy = if let Some(value) = trust_policy_flag {
            TrustMode::parse(&value)?
        } else if let Some(value) = file_values.get("trust_policy") {
            let (raw, _) = expand_value(value, "trust_policy")?;
            TrustMode::parse(&raw)?
        } else if let Some(value) = env::var("CLEVIS_TRUST_POLICY")
            .ok()
            .filter(|v| !v.is_empty())
        {
            TrustMode::parse(&value)?
        } else {
            TrustMode::Permissive
        };

        let trusted_keys = if let Some(path) = trusted_keys_flag {
            Some(path)
        } else if let Some(value) = file_values.get("trusted_keys") {
            Some(resolve_config_value(value, &base_dir, "trusted_keys")?)
        } else if let Some(value) = env::var("CLEVIS_TRUSTED_KEYS")
            .ok()
            .filter(|v| !v.is_empty())
        {
            Some(PathBuf::from(value))
        } else {
            None
        };

        let retire_delay_ms = if let Some(value) = retire_delay_flag {
            value
        } else if let Some(value) = file_values.get("retire_delay_ms") {
            let (raw, _) = expand_value(value, "retire_delay_ms")?;
            parse_u64(&raw, "retire_delay_ms")?
        } else if let Some(value) = env::var("CLEVIS_RETIRE_DELAY_MS")
            .ok()
            .filter(|v| !v.is_empty())
        {
            parse_u64(&value, "retire_delay_ms")?
        } else {
            10_000
        };

        let drain_timeout_ms = if let Some(value) = drain_timeout_flag {
            value
        } else if let Some(value) = file_values.get("drain_timeout_ms") {
            let (raw, _) = expand_value(value, "drain_timeout_ms")?;
            parse_u64(&raw, "drain_timeout_ms")?
        } else if let Some(value) = env::var("CLEVIS_DRAIN_TIMEOUT_MS")
            .ok()
            .filter(|v| !v.is_empty())
        {
            parse_u64(&value, "drain_timeout_ms")?
        } else {
            5_000
        };

        let default_concurrency = if let Some(value) = default_concurrency_flag {
            value
        } else if let Some(value) = file_values.get("default_concurrency") {
            let (raw, _) = expand_value(value, "default_concurrency")?;
            parse_concurrency(&raw, "default_concurrency")?
        } else if let Some(value) = env::var("CLEVIS_DEFAULT_CONCURRENCY")
            .ok()
            .filter(|v| !v.is_empty())
        {
            parse_concurrency(&value, "default_concurrency")?
        } else {
            1
        };

        Ok((
            Self {
                plugin_dir,
                data_dir,
                autostart_dir,
                control_socket,
                bridge_socket,
                bridge_worker,
                bridge_socket_override,
                bridge_worker_override,
                db_shards,
                trust_policy,
                trusted_keys,
                retire_delay_ms,
                drain_timeout_ms,
                default_concurrency,
                source_path: config_path,
            },
            leftover,
        ))
    }

    /// Re-reads the bootstrap config file and applies mutable settings. Paths,
    /// shard count and socket location are immutable for a running host.
    pub fn reload_mutable(&self) -> Result<Self, String> {
        let Some(path) = &self.source_path else {
            return Err("host has no config file to reload".into());
        };
        let (values, base_dir) = load_file_values(path)?;
        let plugin_dir = match values.get("plugin_dir") {
            Some(value) => resolve_config_value(value, &base_dir, "plugin_dir")?,
            None => base_dir.join("plugins"),
        };
        let data_dir = match values.get("data_dir") {
            Some(value) => resolve_config_value(value, &base_dir, "data_dir")?,
            None => clevis_platform::paths::default_data_dir(&base_dir),
        };
        let autostart_dir = match values.get("autostart_dir") {
            Some(value) => resolve_config_value(value, &base_dir, "autostart_dir")?,
            None => clevis_platform::paths::default_autostart_dir(&data_dir),
        };
        let control_socket = match values.get("control_socket") {
            Some(value) => resolve_config_value(value, &base_dir, "control_socket")?,
            None => clevis_platform::paths::default_control_socket(&base_dir),
        };
        let bridge_socket = match &self.bridge_socket_override {
            Some(path) => path.clone(),
            None => match values.get("bridge_socket") {
                Some(value) => resolve_config_value(value, &base_dir, "bridge_socket")?,
                None => data_dir.join("plugin-bridge.sock"),
            },
        };
        let bridge_worker = match &self.bridge_worker_override {
            Some(path) => Some(path.clone()),
            None => match values.get("bridge_worker") {
                Some(value) => Some(resolve_config_value(value, &base_dir, "bridge_worker")?),
                None => None,
            },
        };
        let db_shards = match values.get("db_shards") {
            Some(value) => {
                let (raw, _) = expand_value(value, "db_shards")?;
                parse_shards(&raw)?
            }
            None => 1,
        };
        if plugin_dir != self.plugin_dir
            || data_dir != self.data_dir
            || autostart_dir != self.autostart_dir
            || control_socket != self.control_socket
            || bridge_socket != self.bridge_socket
            || bridge_worker != self.bridge_worker
            || db_shards != self.db_shards
        {
            return Err(
                "plugin_dir, data_dir, autostart_dir, control_socket, bridge_socket, bridge_worker and db_shards are immutable at runtime"
                    .into(),
            );
        }
        let mut next = self.clone();
        // Rebuild mutable values from the current file content so deleting a
        // key takes effect instead of retaining a stale value.
        next.trust_policy = TrustMode::Permissive;
        next.trusted_keys = None;
        next.retire_delay_ms = 10_000;
        next.drain_timeout_ms = 5_000;
        next.default_concurrency = 1;
        if let Some(value) = values.get("trust_policy") {
            let (raw, _) = expand_value(value, "trust_policy")?;
            next.trust_policy = TrustMode::parse(&raw)?;
        }
        if let Some(value) = values.get("trusted_keys") {
            next.trusted_keys = Some(resolve_config_value(value, &base_dir, "trusted_keys")?);
        }
        if let Some(value) = values.get("retire_delay_ms") {
            let (raw, _) = expand_value(value, "retire_delay_ms")?;
            next.retire_delay_ms = parse_u64(&raw, "retire_delay_ms")?;
        }
        if let Some(value) = values.get("drain_timeout_ms") {
            let (raw, _) = expand_value(value, "drain_timeout_ms")?;
            next.drain_timeout_ms = parse_u64(&raw, "drain_timeout_ms")?;
        }
        if let Some(value) = values.get("default_concurrency") {
            let (raw, _) = expand_value(value, "default_concurrency")?;
            next.default_concurrency = parse_concurrency(&raw, "default_concurrency")?;
        }
        Ok(next)
    }
}

fn load_file_values(path: &Path) -> Result<(HashMap<String, String>, PathBuf), String> {
    let text = fs::read_to_string(path)
        .map_err(|error| format!("read config {}: {error}", path.display()))?;
    let values = parse_config_text(&text)?;
    let base_dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok((values, base_dir))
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
            "plugin_dir"
                | "data_dir"
                | "autostart_dir"
                | "control_socket"
                | "bridge_socket"
                | "bridge_worker"
                | "db_shards"
                | "trust_policy"
                | "trusted_keys"
                | "retire_delay_ms"
                | "drain_timeout_ms"
                | "default_concurrency"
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

fn parse_u64(raw: &str, key: &str) -> Result<u64, String> {
    raw.trim()
        .parse()
        .map_err(|_| format!("invalid {key}: {raw}"))
}

fn parse_concurrency(raw: &str, key: &str) -> Result<usize, String> {
    let value: usize = raw
        .trim()
        .parse()
        .map_err(|_| format!("invalid {key}: {raw}"))?;
    if value == 0 || value > 256 {
        return Err(format!("{key} must be between 1 and 256"));
    }
    Ok(value)
}

fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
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
            "plugin_dir ./plugins\ndata_dir ${CLEVIS_TEST_DATA_DIR}\ntrust_policy strict\nretire_delay_ms 2500\n",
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
        assert_eq!(config.trust_policy, TrustMode::Strict);
        assert_eq!(config.retire_delay_ms, 2500);
        env::remove_var(var_name);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_env_reference_errors() {
        let dir = temp_dir();
        let config_path = dir.join("clevis.conf");
        fs::write(&config_path, "data_dir ${CLEVIS_MISSING_VAR_XYZ}\n").unwrap();
        let args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ];
        let error = HostConfig::resolve(&args).unwrap_err();
        assert!(error.contains("CLEVIS_MISSING_VAR_XYZ"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_updates_mutable_and_rejects_immutable_changes() {
        let dir = temp_dir();
        let config_path = dir.join("clevis.conf");
        fs::write(
            &config_path,
            "plugin_dir ./plugins\ntrust_policy permissive\n",
        )
        .unwrap();
        let args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ];
        let (config, _) = HostConfig::resolve(&args).unwrap();
        fs::write(
            &config_path,
            "plugin_dir ./plugins\ntrust_policy strict\ndrain_timeout_ms 1234\n",
        )
        .unwrap();
        let reloaded = config.reload_mutable().unwrap();
        assert_eq!(reloaded.trust_policy, TrustMode::Strict);
        assert_eq!(reloaded.drain_timeout_ms, 1234);
        fs::write(&config_path, "plugin_dir ./other\n").unwrap();
        assert!(config.reload_mutable().unwrap_err().contains("immutable"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolves_autostart_dir_default_and_overrides() {
        let dir = temp_dir();
        let config_path = dir.join("clevis.conf");
        fs::write(&config_path, "data_dir ./data\n").unwrap();
        let config_args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ];
        let (config, _) = HostConfig::resolve(&config_args).unwrap();
        let expected_default = clevis_platform::paths::user_autostart_dir()
            .unwrap_or_else(|| dir.join("./data/autostart"));
        assert_eq!(config.autostart_dir, expected_default);

        fs::write(
            &config_path,
            "data_dir ./data\nautostart_dir ./custom-autostart\n",
        )
        .unwrap();
        let (config, _) = HostConfig::resolve(&config_args).unwrap();
        assert_eq!(config.autostart_dir, dir.join("./custom-autostart"));

        let mut cli_args = config_args.clone();
        let override_dir = dir.join("cli-autostart");
        cli_args.push("--autostart-dir".to_string());
        cli_args.push(override_dir.to_string_lossy().into_owned());
        let (config, _) = HostConfig::resolve(&cli_args).unwrap();
        assert_eq!(config.autostart_dir, override_dir);

        fs::write(&config_path, "data_dir ./data\nautostart_dir ./changed\n").unwrap();
        let (mut reloaded, _) = HostConfig::resolve(&config_args).unwrap();
        fs::write(
            &config_path,
            "data_dir ./data\nautostart_dir ./changed-again\n",
        )
        .unwrap();
        let error = reloaded.reload_mutable().unwrap_err();
        assert!(error.contains("autostart_dir"));
        reloaded.trust_policy = TrustMode::Strict;
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_keeps_bridge_cli_and_env_overrides_stable() {
        let dir = temp_dir();
        let config_path = dir.join("clevis.conf");
        fs::write(
            &config_path,
            "plugin_dir ./plugins\ntrust_policy permissive\n",
        )
        .unwrap();
        let override_socket = dir.join("cli-bridge.sock");
        let override_worker = dir.join("cli-worker");
        let args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
            "--bridge-socket".to_string(),
            override_socket.to_string_lossy().into_owned(),
            "--bridge-worker".to_string(),
            override_worker.to_string_lossy().into_owned(),
        ];
        let (config, _) = HostConfig::resolve(&args).unwrap();
        assert_eq!(config.bridge_socket, override_socket);
        assert_eq!(config.bridge_worker, Some(override_worker.clone()));
        fs::write(
            &config_path,
            "plugin_dir ./plugins\ntrust_policy strict\ndrain_timeout_ms 4321\n",
        )
        .unwrap();
        let reloaded = config.reload_mutable().unwrap();
        assert_eq!(reloaded.bridge_socket, override_socket);
        assert_eq!(reloaded.bridge_worker, Some(override_worker));
        assert_eq!(reloaded.trust_policy, TrustMode::Strict);
        assert_eq!(reloaded.drain_timeout_ms, 4321);

        fs::write(
            &config_path,
            "plugin_dir ./plugins\ntrust_policy permissive\n",
        )
        .unwrap();
        let env_socket = dir.join("env-bridge.sock");
        let env_worker = dir.join("env-worker");
        env::set_var("CLEVIS_BRIDGE_SOCKET", &env_socket);
        env::set_var("CLEVIS_WORKER", &env_worker);
        let env_args = vec![
            "--config".to_string(),
            config_path.to_string_lossy().into_owned(),
        ];
        let (config, _) = HostConfig::resolve(&env_args).unwrap();
        env::remove_var("CLEVIS_BRIDGE_SOCKET");
        env::remove_var("CLEVIS_WORKER");
        assert_eq!(config.bridge_socket, env_socket);
        assert_eq!(config.bridge_worker, Some(env_worker.clone()));
        fs::write(&config_path, "plugin_dir ./plugins\ntrust_policy strict\n").unwrap();
        let reloaded = config.reload_mutable().unwrap();
        assert_eq!(reloaded.bridge_socket, env_socket);
        assert_eq!(reloaded.bridge_worker, Some(env_worker));
        assert_eq!(reloaded.trust_policy, TrustMode::Strict);
        let _ = fs::remove_dir_all(&dir);
    }
}
