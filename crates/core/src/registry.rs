use crate::model::{RegistryHive, SendToEntryInfo};
use crate::mutation::MutationError;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Lossless typed registry value representation supporting safe backup & rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegistryValue {
    Sz(String),
    ExpandSz(String),
    Dword(u32),
    Qword(u64),
    MultiSz(Vec<String>),
    Binary { reg_type: u32, bytes: Vec<u8> },
}

impl RegistryValue {
    pub fn as_string_lossy(&self) -> Option<String> {
        match self {
            Self::Sz(s) | Self::ExpandSz(s) => Some(s.clone()),
            Self::MultiSz(v) => Some(v.join("\n")),
            Self::Dword(n) => Some(n.to_string()),
            Self::Qword(n) => Some(n.to_string()),
            Self::Binary { .. } => None,
        }
    }
}

/// Complete recursive snapshot of a registry key and all its descendants.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyTreeSnapshot {
    pub hive: RegistryHive,
    pub path: String,
    pub values: BTreeMap<String, RegistryValue>,
    pub subkeys: BTreeMap<String, KeyTreeSnapshot>,
}

/// Strictly read-only registry view used by scanners.
pub trait RegistryView {
    fn key_exists(&self, hive: RegistryHive, path: &str) -> bool;
    fn subkeys(&self, hive: RegistryHive, path: &str) -> Vec<String>;
    fn value_string(&self, hive: RegistryHive, path: &str, name: &str) -> Option<String>;
    fn value_exists(&self, hive: RegistryHive, path: &str, name: &str) -> bool;
    fn value_names(&self, hive: RegistryHive, path: &str) -> Vec<String>;
}

/// Mutable registry store used strictly behind `MutationEngine` and snapshot guards.
pub trait RegistryStore: RegistryView {
    fn live_report(&self) -> crate::ScanReport;
    fn checked_value(
        &self,
        h: RegistryHive,
        p: &str,
        n: &str,
    ) -> Result<Option<RegistryValue>, MutationError> {
        Ok(self.get_value(h, p, n))
    }
    fn checked_exists(&self, h: RegistryHive, p: &str) -> Result<bool, MutationError> {
        Ok(self.key_exists(h, p))
    }
    fn merged_fallback(&self) -> bool {
        false
    }

    fn get_value(&self, hive: RegistryHive, path: &str, name: &str) -> Option<RegistryValue>;
    fn create_key(&mut self, hive: RegistryHive, path: &str) -> Result<(), MutationError>;
    fn set_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        name: &str,
        value: &RegistryValue,
    ) -> Result<(), MutationError>;
    fn delete_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        name: &str,
    ) -> Result<(), MutationError>;
    fn delete_key_tree(&mut self, hive: RegistryHive, path: &str) -> Result<(), MutationError>;
    fn snapshot_key_tree(
        &self,
        hive: RegistryHive,
        path: &str,
    ) -> Result<Option<KeyTreeSnapshot>, MutationError>;
    fn restore_key_tree(&mut self, snapshot: &KeyTreeSnapshot) -> Result<(), MutationError>;
}

/// Strictly read-only system environment view for string localization,
/// environment variable expansion, manifest reading, and target verification.
pub trait SystemEnvView {
    /// Only enumerated samples, never an arbitrary filesystem path.
    fn menu_labels(&self, _sample: &str) -> Result<Vec<String>, String> {
        Err("Sample unavailable".into())
    }
    fn forget_arke_label(&self, _label: &str) -> Result<String, String> {
        Err("Cache unavailable".into())
    }
    fn resolve_indirect_string(&self, input: &str) -> Option<String>;
    fn expand_env_vars(&self, input: &str) -> String;
    fn path_exists(&self, path: &str) -> bool;
    fn is_file(&self, path: &str) -> bool;
    fn read_text_file(&self, path: &str) -> Option<String>;
    fn list_sendto_entries(&self) -> Vec<SendToEntryInfo>;
}

#[derive(Debug, Default, Clone)]
pub struct MemoryRegistry {
    keys: BTreeSet<(RegistryHive, String)>,
    values: BTreeMap<(RegistryHive, String, String), (String, RegistryValue)>,
    pub fail_snapshot_paths: BTreeSet<String>,
    pub fail_write_paths: BTreeSet<String>,
    pub live_env: MemoryEnv,
    /// Simulate a concurrent writer at the point of a denied operation.
    pub change_on_failure: Option<(RegistryHive, String, String, RegistryValue)>,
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
            // Avoid duplicate case variants
            let lower = acc.to_ascii_lowercase();
            let exists = self
                .keys
                .iter()
                .any(|(h, k)| *h == hive && k.to_ascii_lowercase() == lower);
            if !exists {
                self.keys.insert((hive, acc.clone()));
            }
        }
    }

    pub fn set_string(&mut self, hive: RegistryHive, path: &str, name: &str, value: &str) {
        self.set_named_value(hive, path, name, RegistryValue::Sz(value.to_string()));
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
        self.set_named_value(
            hive,
            path,
            original_name,
            RegistryValue::Sz(value.to_string()),
        );
    }

    pub fn set_named_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        original_name: &str,
        value: RegistryValue,
    ) {
        self.add_key(hive, path);
        self.values.insert(
            (
                hive,
                Self::normalize_path(path),
                Self::normalize_name(original_name),
            ),
            (original_name.to_string(), value),
        );
    }
}

impl RegistryView for MemoryRegistry {
    fn key_exists(&self, hive: RegistryHive, path: &str) -> bool {
        let target = Self::normalize_path(path);
        if target.is_empty() {
            return true;
        }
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
        self.get_value(hive, path, name)
            .and_then(|v| v.as_string_lossy())
    }

    fn value_exists(&self, hive: RegistryHive, path: &str, name: &str) -> bool {
        self.get_value(hive, path, name).is_some()
    }

    fn value_names(&self, hive: RegistryHive, path: &str) -> Vec<String> {
        let p = Self::normalize_path(path);
        self.values
            .iter()
            .filter(|((h, kp, _), _)| *h == hive && *kp == p)
            .map(|(_, (orig, _))| orig.clone())
            .collect()
    }
}

impl RegistryStore for MemoryRegistry {
    fn live_report(&self) -> crate::ScanReport {
        crate::ContextMenuScanner::new(self, &self.live_env).scan_all()
    }
    fn merged_fallback(&self) -> bool {
        true
    }
    fn get_value(&self, hive: RegistryHive, path: &str, name: &str) -> Option<RegistryValue> {
        let p = Self::normalize_path(path);
        let n = Self::normalize_name(name);
        self.values.get(&(hive, p, n)).map(|(_, v)| v.clone())
    }

    fn create_key(&mut self, hive: RegistryHive, path: &str) -> Result<(), MutationError> {
        self.add_key(hive, path);
        Ok(())
    }

    fn set_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        name: &str,
        value: &RegistryValue,
    ) -> Result<(), MutationError> {
        let norm = Self::normalize_path(path);
        if self.fail_write_paths.contains(&norm) {
            if let Some((h, p, n, v)) = self.change_on_failure.take() {
                self.set_named_value(h, &p, &n, v);
            }
            return Err(MutationError::RegistryError(format!(
                "simulated write failure on {path}"
            )));
        }
        self.set_named_value(hive, path, name, value.clone());
        Ok(())
    }

    fn delete_value(
        &mut self,
        hive: RegistryHive,
        path: &str,
        name: &str,
    ) -> Result<(), MutationError> {
        let p = Self::normalize_path(path);
        let n = Self::normalize_name(name);
        if self.fail_write_paths.contains(&p) {
            return Err(MutationError::RegistryError(format!(
                "simulated access denied on {path}"
            )));
        }
        self.values.remove(&(hive, p, n));
        Ok(())
    }

    fn delete_key_tree(&mut self, hive: RegistryHive, path: &str) -> Result<(), MutationError> {
        let target = Self::normalize_path(path);
        if target.is_empty() {
            return Err(MutationError::ProtectedRootKey {
                path: path.to_string(),
            });
        }
        let prefix = format!("{target}\\");
        self.keys.retain(|(h, k)| {
            if *h != hive {
                return true;
            }
            let lower = k.to_ascii_lowercase();
            lower != target && !lower.starts_with(&prefix)
        });
        self.values.retain(|(h, kp, _), _| {
            if *h != hive {
                return true;
            }
            kp != &target && !kp.starts_with(&prefix)
        });
        Ok(())
    }

    fn snapshot_key_tree(
        &self,
        hive: RegistryHive,
        path: &str,
    ) -> Result<Option<KeyTreeSnapshot>, MutationError> {
        let trimmed = path.trim_matches('\\');
        let norm = Self::normalize_path(trimmed);
        if self.fail_snapshot_paths.contains(&norm) {
            return Err(MutationError::RegistryError(format!(
                "simulated read error while snapshotting {trimmed}"
            )));
        }
        if !self.key_exists(hive, trimmed) {
            return Ok(None);
        }
        let mut values = BTreeMap::new();
        for ((h, kp, _), (orig_name, val)) in &self.values {
            if *h == hive && *kp == norm {
                values.insert(orig_name.clone(), val.clone());
            }
        }
        let mut subkeys = BTreeMap::new();
        for child in self.subkeys(hive, trimmed) {
            let child_path = if trimmed.is_empty() {
                child.clone()
            } else {
                format!(r"{trimmed}\{child}")
            };
            if let Some(child_tree) = self.snapshot_key_tree(hive, &child_path)? {
                subkeys.insert(child, child_tree);
            }
        }
        Ok(Some(KeyTreeSnapshot {
            hive,
            path: trimmed.to_string(),
            values,
            subkeys,
        }))
    }

    fn restore_key_tree(&mut self, snapshot: &KeyTreeSnapshot) -> Result<(), MutationError> {
        self.create_key(snapshot.hive, &snapshot.path)?;
        for (name, val) in &snapshot.values {
            self.set_value(snapshot.hive, &snapshot.path, name, val)?;
        }
        for child in snapshot.subkeys.values() {
            self.restore_key_tree(child)?;
        }
        Ok(())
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
            if out
                .to_ascii_lowercase()
                .contains(&token.to_ascii_lowercase())
            {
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

    fn is_file(&self, path: &str) -> bool {
        self.path_exists(path)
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
