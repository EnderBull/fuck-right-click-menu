pub mod config;
pub mod localized_names;
pub mod manifest;
pub mod model;
pub mod mutation;
pub mod protection;
pub mod reg_export;
pub mod registry;
pub mod scanner;
pub mod sendto;
pub mod snapshot;

pub use config::{AppConfig, DensityMode, LanguagePreference, SortMode, ThemePreference};
pub use model::{
    CustomMenuPosition, CustomMenuSpec, ItemStatus, MenuEntry, MenuKind, MenuScope,
    ProtectionLevel, RegistryHive, ScanReport, ScanSummary, SendToEntryInfo,
};
pub use mutation::{MutationEngine, MutationError, MutationOutcome};
pub use registry::{
    KeyTreeSnapshot, MemoryEnv, MemoryRegistry, RegistryStore, RegistryValue, RegistryView,
    SystemEnvView,
};
pub use scanner::ContextMenuScanner;
pub use sendto::{MemorySendToStore, SendToStore};
pub use snapshot::{
    resolve_portable_data_dir, DataDirResolution, FileSnapshotStore, MemorySnapshotStore, RevertOp,
    SnapshotRecord, SnapshotStore,
};
