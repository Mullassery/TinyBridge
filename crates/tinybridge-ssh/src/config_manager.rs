use crate::error::{Result, SshError};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// The line that pulls TinyBridge's generated entries into `~/.ssh/config`.
const INCLUDE_LINE: &str = "Include config.d/tinybridge-auto.conf";

/// SSH config entry for an environment
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshConfigEntry {
    pub env_id: Uuid,
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: u16,
    pub identity_file: PathBuf,
    pub options: HashMap<String, String>,
}

impl SshConfigEntry {
    /// Generate SSH config block for this entry
    ///
    /// The key path is quoted because it normally contains a space
    /// (`~/Library/Application Support/...`). Unquoted, `ssh` rejects the whole
    /// config, which breaks every `ssh` command on the machine, not only this host.
    pub fn to_config_block(&self) -> String {
        let mut block = format!(
            "Host {}\n  HostName {}\n  User {}\n  Port {}\n  IdentityFile \"{}\"\n",
            self.alias,
            self.hostname,
            self.user,
            self.port,
            self.identity_file.display()
        );

        // Add additional options
        for (key, value) in &self.options {
            block.push_str(&format!("  {} {}\n", key, value));
        }

        block.push('\n');
        block
    }

    /// Parse from SSH config block
    pub fn from_config_block(alias: &str, block: &str) -> Result<Self> {
        let mut hostname = String::new();
        let mut user = String::new();
        let mut port = 22u16;
        let mut identity_file = PathBuf::new();
        let mut options = HashMap::new();
        let mut env_id_str = String::new();

        for line in block.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }

            let parts: Vec<&str> = line.splitn(2, ' ').collect();
            if parts.len() != 2 {
                continue;
            }

            match parts[0].to_lowercase().as_str() {
                "hostname" => hostname = parts[1].to_string(),
                "user" => user = parts[1].to_string(),
                "port" => port = parts[1].parse().unwrap_or(22),
                "identityfile" => identity_file = PathBuf::from(unquote(parts[1])),
                "# tinybridge-env-id" => env_id_str = parts[1].to_string(),
                _ => {
                    options.insert(parts[0].to_string(), parts[1].to_string());
                }
            }
        }

        let env_id = if env_id_str.is_empty() {
            Uuid::nil() // Fallback for backward compatibility
        } else {
            Uuid::parse_str(&env_id_str)
                .map_err(|_| SshError::InvalidConfig("Invalid environment ID".to_string()))?
        };

        Ok(SshConfigEntry {
            env_id,
            alias: alias.to_string(),
            hostname,
            user,
            port,
            identity_file,
            options,
        })
    }
}

/// Strips one pair of surrounding double quotes, if present. Files written before
/// paths were quoted are still read correctly.
fn unquote(value: &str) -> &str {
    let value = value.trim();
    value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(value)
}

/// Manages ~/.ssh/config entries
pub struct SshConfigManager {
    ssh_config_path: PathBuf,
    tinybridge_config_path: PathBuf,
}

impl SshConfigManager {
    /// Create a new SSH config manager
    pub fn new(ssh_config_path: impl AsRef<Path>) -> Self {
        let ssh_config_path = ssh_config_path.as_ref().to_path_buf();
        let tinybridge_config_path = ssh_config_path
            .parent()
            .map(|p| p.join("config.d/tinybridge-auto.conf"))
            .unwrap_or_else(|| PathBuf::from("tinybridge-auto.conf"));

        Self {
            ssh_config_path,
            tinybridge_config_path,
        }
    }

    /// Create config manager with default ~/.ssh/config path
    pub fn new_default() -> Result<Self> {
        let home = dirs::home_dir()
            .ok_or_else(|| SshError::InvalidEnvironment("HOME directory not found".to_string()))?;
        let ssh_config_path = home.join(".ssh/config");
        Ok(Self::new(ssh_config_path))
    }

    /// Add or update an SSH config entry
    pub fn add_entry(&self, entry: &SshConfigEntry) -> Result<()> {
        // Ensure directory exists
        if let Some(parent) = self.tinybridge_config_path.parent() {
            fs::create_dir_all(parent).map_err(|e| SshError::ConfigWriteError(e.to_string()))?;
        }

        // Read existing entries
        let mut entries = self.load_entries()?;

        // Update or insert
        entries.insert(entry.alias.clone(), entry.clone());

        // Write back
        self.save_entries(&entries)?;

        // Ensure main ssh/config includes our file
        self.ensure_include()?;

        Ok(())
    }

    /// Remove an SSH config entry
    pub fn remove_entry(&self, alias: &str) -> Result<()> {
        let mut entries = self.load_entries()?;
        entries.remove(alias);
        self.save_entries(&entries)?;

        Ok(())
    }

    /// Get an entry by alias
    pub fn get_entry(&self, alias: &str) -> Result<Option<SshConfigEntry>> {
        let entries = self.load_entries()?;
        Ok(entries.get(alias).cloned())
    }

    /// List all TinyBridge entries
    pub fn list_entries(&self) -> Result<Vec<SshConfigEntry>> {
        let entries = self.load_entries()?;
        Ok(entries.values().cloned().collect())
    }

    /// Update hostname for an entry (e.g., IP change)
    pub fn update_hostname(&self, alias: &str, new_hostname: &str) -> Result<()> {
        let mut entries = self.load_entries()?;

        if let Some(entry) = entries.get_mut(alias) {
            entry.hostname = new_hostname.to_string();
            self.save_entries(&entries)?;
        } else {
            return Err(SshError::InvalidConfig(format!(
                "Entry not found: {}",
                alias
            )));
        }

        Ok(())
    }

    /// Rewrites files left by versions that produced an invalid config (unquoted key
    /// path) or put the `Include` where it only applied to the last `Host` block.
    /// Does nothing if TinyBridge has never written an SSH config here.
    pub fn repair_existing(&self) -> Result<()> {
        if !self.tinybridge_config_path.exists() {
            return Ok(());
        }
        let entries = self.load_entries()?;
        self.save_entries(&entries)?;
        if self.ssh_config_path.exists() {
            self.ensure_include()?;
        }
        Ok(())
    }

    // Private methods

    fn load_entries(&self) -> Result<HashMap<String, SshConfigEntry>> {
        let mut entries = HashMap::new();

        if !self.tinybridge_config_path.exists() {
            return Ok(entries);
        }

        let content = fs::read_to_string(&self.tinybridge_config_path)
            .map_err(|e| SshError::ConfigReadError(e.to_string()))?;

        let mut current_alias = String::new();
        let mut current_block = String::new();
        let host_regex = Regex::new(r"^Host\s+(\S+)").unwrap();

        for line in content.lines() {
            if let Some(caps) = host_regex.captures(line) {
                if !current_alias.is_empty() {
                    if let Ok(entry) =
                        SshConfigEntry::from_config_block(&current_alias, &current_block)
                    {
                        entries.insert(current_alias.clone(), entry);
                    }
                }

                current_alias = caps
                    .get(1)
                    .map(|m| m.as_str().to_string())
                    .unwrap_or_default();
                current_block = String::new();
            }

            current_block.push_str(line);
            current_block.push('\n');
        }

        // Don't forget the last entry
        if !current_alias.is_empty() {
            if let Ok(entry) = SshConfigEntry::from_config_block(&current_alias, &current_block) {
                entries.insert(current_alias, entry);
            }
        }

        Ok(entries)
    }

    fn save_entries(&self, entries: &HashMap<String, SshConfigEntry>) -> Result<()> {
        let mut content = String::from("# TinyBridge SSH Configuration - DO NOT EDIT\n");
        content.push_str("# Auto-generated by TinyBridge. Manual edits will be lost.\n");
        content.push_str("# To add custom entries, create ~/.ssh/config.d/custom.conf\n\n");

        let mut aliases: Vec<_> = entries.keys().cloned().collect();
        aliases.sort();

        for alias in aliases {
            if let Some(entry) = entries.get(&alias) {
                content.push_str(&format!("# TinyBridge Environment ID: {}\n", entry.env_id));
                content.push_str(&entry.to_config_block());
            }
        }

        fs::write(&self.tinybridge_config_path, content)
            .map_err(|e| SshError::ConfigWriteError(e.to_string()))?;

        Ok(())
    }

    fn ensure_include(&self) -> Result<()> {
        let ssh_dir = self
            .ssh_config_path
            .parent()
            .ok_or_else(|| SshError::ConfigWriteError("Invalid SSH config path".to_string()))?;

        // Ensure .ssh directory exists
        fs::create_dir_all(ssh_dir).map_err(|e| SshError::ConfigWriteError(e.to_string()))?;

        // Read main ssh/config
        let config_content = if self.ssh_config_path.exists() {
            fs::read_to_string(&self.ssh_config_path)
                .map_err(|e| SshError::ConfigReadError(e.to_string()))?
        } else {
            String::new()
        };

        // The Include has to come before any Host/Match line: ssh treats everything
        // after one as part of that block, so an Include at the end of the file would
        // only apply to whatever host happens to be last.
        let is_include = |line: &str| line.trim() == INCLUDE_LINE;
        let first_directive = config_content
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with('#'));
        if first_directive.is_some_and(is_include) {
            return Ok(());
        }

        let mut new_content = format!("{INCLUDE_LINE}\n");
        for line in config_content.lines().filter(|line| !is_include(line)) {
            new_content.push_str(line);
            new_content.push('\n');
        }

        fs::write(&self.ssh_config_path, new_content)
            .map_err(|e| SshError::ConfigWriteError(e.to_string()))?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_config_entry_generation() {
        let entry = SshConfigEntry {
            env_id: Uuid::new_v4(),
            alias: "myvm".to_string(),
            hostname: "192.168.64.2".to_string(),
            user: "user".to_string(),
            port: 22,
            identity_file: PathBuf::from("~/.tinybridge/keys/id_ed25519"),
            options: Default::default(),
        };

        let block = entry.to_config_block();
        assert!(block.contains("Host myvm"));
        assert!(block.contains("HostName 192.168.64.2"));
        assert!(block.contains("User user"));
    }

    #[test]
    fn test_config_manager_add_entry() {
        let temp_dir = TempDir::new().unwrap();
        let config_path = temp_dir.path().join(".ssh/config");
        let manager = SshConfigManager::new(&config_path);

        let entry = SshConfigEntry {
            env_id: Uuid::new_v4(),
            alias: "myvm".to_string(),
            hostname: "192.168.64.2".to_string(),
            user: "user".to_string(),
            port: 22,
            identity_file: PathBuf::from("~/.tinybridge/keys/id_ed25519"),
            options: Default::default(),
        };

        assert!(manager.add_entry(&entry).is_ok());
        assert!(manager.get_entry("myvm").is_ok());
    }

    fn entry_with_key(alias: &str, key: &Path) -> SshConfigEntry {
        SshConfigEntry {
            env_id: Uuid::new_v4(),
            alias: alias.to_string(),
            hostname: "192.168.64.2".to_string(),
            user: "user".to_string(),
            port: 22,
            identity_file: key.to_path_buf(),
            options: Default::default(),
        }
    }

    /// `ssh -G` parses the config and prints the result without connecting.
    fn ssh_resolves(config: &Path, host: &str) -> std::process::Output {
        std::process::Command::new("ssh")
            .args(["-G", "-F"])
            .arg(config)
            .arg(host)
            .output()
            .expect("ssh must be installed")
    }

    #[test]
    fn real_ssh_accepts_a_key_path_containing_a_space() {
        let dir = TempDir::new().unwrap();
        let manager = SshConfigManager::new(dir.path().join(".ssh/config"));
        let key = dir.path().join("Application Support/TinyBridge/id_ed25519");
        manager.add_entry(&entry_with_key("myvm", &key)).unwrap();

        // `-F` resolves a relative Include against ~/.ssh, so parse the generated file.
        let out = ssh_resolves(&manager.tinybridge_config_path, "myvm");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            stdout.contains(&format!("identityfile {}", key.display())),
            "{stdout}"
        );
        // Unrelated hosts must keep working too.
        assert!(ssh_resolves(&manager.tinybridge_config_path, "github.com")
            .status
            .success());
    }

    #[test]
    fn key_path_survives_repeated_save_and_load() {
        let dir = TempDir::new().unwrap();
        let manager = SshConfigManager::new(dir.path().join(".ssh/config"));
        let key = dir.path().join("Application Support/id_ed25519");
        manager.add_entry(&entry_with_key("a", &key)).unwrap();
        manager.add_entry(&entry_with_key("b", &key)).unwrap();
        manager.add_entry(&entry_with_key("c", &key)).unwrap();
        assert_eq!(manager.get_entry("a").unwrap().unwrap().identity_file, key);
    }

    #[test]
    fn include_goes_before_existing_hosts_and_is_added_once() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join(".ssh/config");
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(&config, "# mine\nHost work\n  User me\n").unwrap();
        let manager = SshConfigManager::new(&config);
        let key = dir.path().join("id");
        manager.add_entry(&entry_with_key("a", &key)).unwrap();
        manager.add_entry(&entry_with_key("b", &key)).unwrap();

        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            format!("{INCLUDE_LINE}\n# mine\nHost work\n  User me\n")
        );
    }

    #[test]
    fn repair_fixes_files_written_by_older_versions() {
        let dir = TempDir::new().unwrap();
        let config = dir.path().join(".ssh/config");
        let manager = SshConfigManager::new(&config);
        fs::create_dir_all(manager.tinybridge_config_path.parent().unwrap()).unwrap();
        fs::write(&config, format!("Host work\n  User me\n{INCLUDE_LINE}\n")).unwrap();
        fs::write(
            &manager.tinybridge_config_path,
            "Host old\n  HostName 1.2.3.4\n  User user\n  Port 22\n  IdentityFile /a b/id\n\n",
        )
        .unwrap();
        assert!(
            !ssh_resolves(&manager.tinybridge_config_path, "github.com")
                .status
                .success(),
            "the old format should be rejected, or this test proves nothing"
        );

        manager.repair_existing().unwrap();

        assert!(ssh_resolves(&manager.tinybridge_config_path, "github.com")
            .status
            .success());
        assert_eq!(
            fs::read_to_string(&config).unwrap(),
            format!("{INCLUDE_LINE}\nHost work\n  User me\n")
        );
    }

    #[test]
    fn repair_creates_nothing_when_there_is_no_tinybridge_config() {
        let dir = TempDir::new().unwrap();
        let manager = SshConfigManager::new(dir.path().join(".ssh/config"));
        manager.repair_existing().unwrap();
        assert!(!dir.path().join(".ssh").exists());
    }
}
