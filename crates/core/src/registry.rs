use crate::model::{RegistryHive, SendToEntryInfo};
use std::collections::{BTreeMap, BTreeSet};

/// Strictly read-only registry view used by the Phase 1 scanner.
/// Mutating methods will be introduced in Phase 2 behind the snapshot guard.
pub trait RegistryView {
    fn key_exists(&self, hive: RegistryHive, path: &str) -> bool;
    fn subkeys(&self, hive: RegistryHive, path: &str) -> Vec<String>;
    fn value_string(&self, hive: RegistryHive, path: &str, name: &str) -> Option<String>;
    fn value_exists(&self, hive: RegistryHive, path: &str, name: &str) -> bool;
    fn value_names(&self, hive: RegistryHive, path: &str) -> Vec<String>;
}

/// Strictly read-only system environment view for string localization,
/// environment variable expansion, manifest reading, and target verification.
pub trait SystemEnvView {
    fn resolve_indirect_string(&self, input: &str) -> Option<String>;
    fn expand_env_vars(&self, input: &str) -> String;
    fn path_exists(&self, path: &str) -> bool;
    fn read_text_file(&self, path: &str) -> Option<String>;
    fn list_sendto_entries(&self) -> Vec<SendToEntryInfo>;
}

#[derive(Debug, Default, Clone)]
pub struct MemoryRegistry {
    keys: BTreeSet<(RegistryHive, String)>,
    values: BTreeMap<(RegistryHive, String, String), String>,
}

impl MemoryRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn normalize_path(path: &str) -> String {
        path.trim_matches('\\').to_ascii_lowercase()
    }

    fn normalize_name(name: &str) -> String {
        name.to_ascii_lowercase()
    }

    pub fn add_key(&mut self, hive: RegistryHive, path: &str) {
        let trimmed = path.trim_matches('\\');
        if trimmed.is_empty() {
            return;
        }
        let mut acc = String::new();
        for part in trimmed.split('\\') {
            if !acc.is_empty() {
                acc.push('\\');
            }
            acc.push_str(part);
            self.keys.insert((hive, acc.clone()));
        }
    }

    pub fn set_string(&mut self, hive: RegistryHive, path: &str, name: &str, value: &str) {
        self.add_key(hive, path);
        self.values.insert(
            (hive, Self::normalize_path(path), Self::normalize_name(name)),
            value.to_string(),
        );
    }

    /// Stores value preserving original name casing for `value_names()` inspection
    /// (for example CLSID value names inside `Shell Extensions\Blocked`).
    pub fn set_named_string(
        &mut self,
        hive: RegistryHive,
        path: &str,
        original_name: &str,
        value: &str,
    ) {
        self.add_key(hive, path);
        self.values.insert(
            (hive, Self::normalize_path(path), original_name.to_string()),
            value.to_string(),
        );
    }
}

impl RegistryView for MemoryRegistry {
    fn key_exists(&self, hive: RegistryHive, path: &str) -> bool {
        let target = Self::normalize_path(path);
        self.keys
            .iter()
            .any(|(h, k)| *h == hive && k.to_ascii_lowercase() == target)
    }

    fn subkeys(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        let prefix = Self::normalize_path(path);
        let mut out = BTreeSet::new();
        for (h, k) in &self.keys {
            if *h != hive {
                continue;
            }
            let lower = k.to_ascii_lowercase();
            if prefix.is_empty() {
                if let Some(first) = k.split('\\').next() {
                    out.insert(first.to_string());
                }
            } else if let Some(rest) = lower.strip_prefix(&format!("{prefix}\\")) {
                if !rest.contains('\\') {
                    let orig_rest = &k[prefix.len() + 1..];
                    out.insert(orig_rest.to_string());
                }
            }
        }
        out.into_iter().collect()
    }

    fn value_string(&self, hive: RegistryHive, path: &str, name: &str) -> Option<String> {
        let p = Self::normalize_path(path);
        let n = Self::normalize_name(name);
        self.values
            .iter()
            .find(|((h, kp, kn), _)| *h == hive && *kp == p && kn.to_ascii_lowercase() == n)
            .map(|(_, v)| v.clone())
    }

    fn value_exists(&self, hive: RegistryHive, path: &str, name: &str) -> bool {
        self.value_string(hive, path, name).is_some()
    }

    fn value_names(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        let p = Self::normalize_path(path);
        self.values
            .keys()
            .filter(|(h, kp, _)| *h == hive && *kp == p)
            .map(|(_, _, kn)| kn.clone())
            .collect()
    }
}

#[derive(Debug, Default, Clone)]
pub struct MemoryEnv {
    pub indirect_strings: BTreeMap<String, String>,
    pub env_vars: BTreeMap<String, String>,
    pub existing_paths: BTreeSet<String>,
    pub text_files: BTreeMap<String, String>,
    pub sendto_entries: Vec<SendToEntryInfo>,
}

impl MemoryEnv {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_existing_path(&mut self, path: &str) {
        self.existing_paths.insert(path.to_ascii_lowercase());
    }

    pub fn add_text_file(&mut self, path: &str, content: &str) {
        self.existing_paths.insert(path.to_ascii_lowercase());
        self.text_files
            .insert(path.to_ascii_lowercase(), content.to_string());
    }
}

impl SystemEnvView for MemoryEnv {
    fn resolve_indirect_string(&self, input: &str) -> Option<String> {
        self.indirect_strings.get(input).cloned()
    }

    fn expand_env_vars(&self, input: &str) -> String {
        let mut out = input.to_string();
        for (k, v) in &self.env_vars {
            let token = format!("%{k}%");
            if out.to_ascii_lowercase().contains(&token.to_ascii_lowercase()) {
                // Case-insensitive replace for test determinism
                let mut result = String::new();
                let mut rest = out.as_str();
                let token_lower = token.to_ascii_lowercase();
                while let Some(pos) = rest.to_ascii_lowercase().find(&token_lower) {
                    result.push_str(&rest[..pos]);
                    result.push_str(v);
                    rest = &rest[pos + token.len()..];
                }
                result.push_str(rest);
                out = result;
            }
        }
        out
    }

    fn path_exists(&self, path: &str) -> bool {
        self.existing_paths.contains(&path.to_ascii_lowercase())
    }

    fn read_text_file(&self, path: &str) -> Option<String> {
        self.text_files.get(&path.to_ascii_lowercase()).cloned()
    }

    fn list_sendto_entries(&self) -> Vec<SendToEntryInfo> {
        self.sendto_entries.clone()
    }
}
