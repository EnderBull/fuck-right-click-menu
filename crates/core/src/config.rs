use serde::{Deserialize, Serialize};
use std::path::Path;

pub const DEFAULT_MCP_PORT: u16 = 27182;

fn default_mcp_port() -> u16 {
    DEFAULT_MCP_PORT
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub fn as_index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DensityMode {
    /// Multi-column compact cards with corner toggle switches (2-3 columns adaptive).
    #[default]
    Grid,
    /// Spacious single-column Fluent cards with maximum breathing room.
    Cards,
    /// High-density single-line rows for rapid bulk triage.
    Compact,
}

impl DensityMode {
    pub fn as_index(self) -> i32 {
        match self {
            Self::Grid => 0,
            Self::Cards => 1,
            Self::Compact => 2,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::Cards,
            2 => Self::Compact,
            _ => Self::Grid,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePreference {
    #[default]
    Auto,
    ZhCn,
    EnUs,
}

impl LanguagePreference {
    pub fn as_index(self) -> i32 {
        match self {
            Self::Auto => 0,
            Self::ZhCn => 1,
            Self::EnUs => 2,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::ZhCn,
            2 => Self::EnUs,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SortMode {
    /// Grouped by menu scope -> protection level -> display name.
    #[default]
    Default,
    /// Alphabetical by display name (case-insensitive).
    NameAsc,
    /// Enabled items first, then disabled items, then by name.
    EnabledFirst,
    /// Disabled items first, then enabled items, then by name.
    DisabledFirst,
}

impl SortMode {
    pub fn as_index(self) -> i32 {
        match self {
            Self::Default => 0,
            Self::NameAsc => 1,
            Self::EnabledFirst => 2,
            Self::DisabledFirst => 3,
        }
    }

    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => Self::NameAsc,
            2 => Self::EnabledFirst,
            3 => Self::DisabledFirst,
            _ => Self::Default,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default)]
    pub density: DensityMode,
    #[serde(default)]
    pub language: LanguagePreference,
    #[serde(default)]
    pub sort: SortMode,
    #[serde(default)]
    pub guard_tray: bool,
    #[serde(default)]
    pub gpu_rendering: bool,
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default = "default_mcp_port")]
    pub mcp_port: u16,
    #[serde(default)]
    pub mcp_auth_token: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            theme: ThemePreference::default(),
            density: DensityMode::default(),
            language: LanguagePreference::default(),
            sort: SortMode::default(),
            guard_tray: false,
            gpu_rendering: false,
            mcp_enabled: false,
            mcp_port: DEFAULT_MCP_PORT,
            mcp_auth_token: String::new(),
        }
    }
}

impl AppConfig {
    /// Ensures `mcp_auth_token` is populated with a non-empty secret, invoking `gen` if missing.
    pub fn ensure_mcp_token<F: FnOnce() -> String>(&mut self, gen: F) -> bool {
        if self.mcp_auth_token.len() != 64
            || !self.mcp_auth_token.bytes().all(|b| b.is_ascii_hexdigit())
        {
            self.mcp_auth_token = gen();
            true
        } else {
            false
        }
    }
    pub fn load_or_default(data_dir: &Path) -> Self {
        let path = data_dir.join("config.json");
        if crate::snapshot::reject_links(&path).is_err() {
            return Self::default();
        }
        std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        crate::snapshot::reject_links(data_dir)?;
        std::fs::create_dir_all(data_dir)?;
        let path = data_dir.join("config.json");
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        crate::snapshot::reject_links(&path)?;
        crate::snapshot::atomic_write(&path, text.as_bytes(), true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_portable_config_json() {
        let dir = std::env::temp_dir().join(format!("frcm_cfg_test_{}", std::process::id()));
        let cfg = AppConfig {
            theme: ThemePreference::Dark,
            density: DensityMode::Compact,
            language: LanguagePreference::EnUs,
            sort: SortMode::EnabledFirst,
            guard_tray: true,
            gpu_rendering: true,
            mcp_enabled: true,
            mcp_port: 27183,
            mcp_auth_token: "test_token_0123456789abcdef0123456789abcdef".to_string(),
        };
        cfg.save(&dir).expect("save config");
        let loaded = AppConfig::load_or_default(&dir);
        assert_eq!(cfg, loaded);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
