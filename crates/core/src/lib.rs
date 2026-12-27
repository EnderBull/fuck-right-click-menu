pub mod config;
pub mod governance;
pub mod guard;
pub mod localized_names;
pub mod management;
pub mod manifest;
pub mod mcp;
pub mod model;
pub mod mutation;
pub mod preset;
pub mod protection;
pub mod reg_export;
pub mod registry;
pub mod scanner;
pub mod sendto;
pub mod snapshot;
pub mod templates;
pub mod upgrade;

pub use config::{
    AppConfig, DensityMode, LanguagePreference, SortMode, ThemePreference, DEFAULT_MCP_PORT,
};
pub use mcp::{
    handle_mcp_request, handle_mcp_request_with_scripts_dir, mcp_tool_definitions,
    McpDispatchOutput, MCP_SERVER_NAME,
};
pub use model::{
    CustomMenuPosition, CustomMenuSpec, ItemStatus, MenuEntry, MenuKind, MenuScope,
    ProtectionLevel, RegistryHive, ScanReport, ScanSummary, SendToEntryInfo,
};
pub use mutation::{MutationEngine, MutationError, MutationOutcome};
pub use preset::{
    export_preset, preview_preset_import, PresetBundle, PresetDisableRule, PresetImportPlan,
    PresetPlanItem, PRESET_SCHEMA_VERSION,
};
pub use registry::{
    KeyTreeSnapshot, MemoryEnv, MemoryRegistry, RegistryStore, RegistryValue, RegistryView,
    SystemEnvView,
};
pub use scanner::ContextMenuScanner;
pub use sendto::{MemorySendToStore, SendToStore};
pub use snapshot::{
    resolve_portable_data_dir, validate_snapshot_id, DataDirResolution, FileSnapshotStore,
    MemorySnapshotStore, RevertOp, SnapshotRecord, SnapshotStore,
};
pub use templates::{
    builtin_templates, find_template, installed_template_ids, is_safe_template_script_name,
    template_id_from_key_name, template_install_state, MenuTemplate, TemplateCategory,
    TemplateEntrySpec, TemplateInstallState, TEMPLATE_KEY_PREFIX,
};
