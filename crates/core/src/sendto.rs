use crate::mutation::MutationError;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Abstraction over `%APPDATA%\Microsoft\Windows\SendTo` file operations so
/// SendTo hiding, shortcut creation, deletion, and rollback are 100% unit-testable
/// without touching the host user's real SendTo folder.
pub trait SendToStore {
    fn sendto_dir(&self) -> Result<PathBuf, MutationError>;
    fn is_hidden(&self, path: &Path) -> Result<bool, MutationError>;
    fn set_hidden(&mut self, path: &Path, hidden: bool) -> Result<(), MutationError>;
    fn read_file(&self, path: &Path) -> Result<Option<Vec<u8>>, MutationError>;
    fn write_file(&mut self, path: &Path, bytes: &[u8]) -> Result<(), MutationError>;
    fn remove_file(&mut self, path: &Path) -> Result<(), MutationError>;
    fn create_shortcut(
        &mut self,
        lnk_path: &Path,
        target_path: &str,
        arguments: &str,
    ) -> Result<(), MutationError>;
}

/// In-memory SendTo store for deterministic unit tests.
#[derive(Debug, Clone)]
pub struct MemorySendToStore {
    pub dir: PathBuf,
    pub files: BTreeMap<String, Vec<u8>>,
    pub hidden: BTreeMap<String, bool>,
}

impl Default for MemorySendToStore {
    fn default() -> Self {
        Self::new(PathBuf::from(r"C:\MockSendTo"))
    }
}

impl MemorySendToStore {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            files: BTreeMap::new(),
            hidden: BTreeMap::new(),
        }
    }

    fn key(path: &Path) -> String {
        path.to_string_lossy().to_ascii_lowercase()
    }

    pub fn add_mock_file(&mut self, name: &str, bytes: Vec<u8>, is_hidden: bool) -> PathBuf {
        let p = self.dir.join(name);
        let k = Self::key(&p);
        self.files.insert(k.clone(), bytes);
        self.hidden.insert(k, is_hidden);
        p
    }
}

impl SendToStore for MemorySendToStore {
    fn sendto_dir(&self) -> Result<PathBuf, MutationError> {
        Ok(self.dir.clone())
    }

    fn is_hidden(&self, path: &Path) -> Result<bool, MutationError> {
        let k = Self::key(path);
        if !self.files.contains_key(&k) {
            return Err(MutationError::RegistryError(format!(
                "SendTo 文件不存在: {}",
                path.display()
            )));
        }
        Ok(*self.hidden.get(&k).unwrap_or(&false))
    }

    fn set_hidden(&mut self, path: &Path, hidden: bool) -> Result<(), MutationError> {
        let k = Self::key(path);
        if !self.files.contains_key(&k) {
            return Err(MutationError::RegistryError(format!(
                "SendTo 文件不存在: {}",
                path.display()
            )));
        }
        self.hidden.insert(k, hidden);
        Ok(())
    }

    fn read_file(&self, path: &Path) -> Result<Option<Vec<u8>>, MutationError> {
        Ok(self.files.get(&Self::key(path)).cloned())
    }

    fn write_file(&mut self, path: &Path, bytes: &[u8]) -> Result<(), MutationError> {
        let k = Self::key(path);
        self.files.insert(k.clone(), bytes.to_vec());
        self.hidden.entry(k).or_insert(false);
        Ok(())
    }

    fn remove_file(&mut self, path: &Path) -> Result<(), MutationError> {
        let k = Self::key(path);
        self.files.remove(&k);
        self.hidden.remove(&k);
        Ok(())
    }

    fn create_shortcut(
        &mut self,
        lnk_path: &Path,
        target_path: &str,
        arguments: &str,
    ) -> Result<(), MutationError> {
        let mock_payload = format!("MOCK_LNK|{target_path}|{arguments}").into_bytes();
        self.write_file(lnk_path, &mock_payload)
    }
}
