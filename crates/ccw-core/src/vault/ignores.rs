//! Sidecar persistence for per-document Harper diagnostic ignores.
//!
//! Stored in `<vault>/.ccwriter/ignores/<doc-key>.toml` so ignored grammar/style
//! false positives persist across app restarts and survive in-app note renames/moves
//! while keeping the user's `.md` files 100% clean.

use crate::proof::IgnoreKey;
use crate::vault::{Vault, VaultError};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

pub const IGNORES_SIDECAR_VERSION: u32 = 1;

/// On-disk TOML schema for `<vault>/.ccwriter/ignores/<doc-key>.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProofIgnoresSidecar {
    pub version: u32,
    pub ignored: Vec<IgnoreKey>,
}

impl Default for ProofIgnoresSidecar {
    fn default() -> Self {
        Self {
            version: IGNORES_SIDECAR_VERSION,
            ignored: Vec::new(),
        }
    }
}

/// Path to `<vault>/.ccwriter/ignores/<doc-key>.toml`.
pub fn proof_ignores_path(vault: &Vault, doc_key: &str) -> PathBuf {
    vault.ignores_dir().join(format!("{doc_key}.toml"))
}

/// Load `<vault>/.ccwriter/ignores/<doc-key>.toml`, returning an empty set if absent.
pub fn load_proof_ignores(vault: &Vault, doc_key: &str) -> Result<HashSet<IgnoreKey>, VaultError> {
    let path = proof_ignores_path(vault, doc_key);
    if !path.exists() {
        return Ok(HashSet::new());
    }
    let raw = fs::read_to_string(path)?;
    let sidecar: ProofIgnoresSidecar = toml::from_str(&raw)?;
    Ok(sidecar.ignored.into_iter().collect())
}

/// Persist `<vault>/.ccwriter/ignores/<doc-key>.toml` atomically.
///
/// If `ignored` is empty, removes any existing sidecar file so `.ccwriter/ignores/`
/// stays tidy and is created strictly on demand.
pub fn save_proof_ignores(
    vault: &Vault,
    doc_key: &str,
    ignored: &HashSet<IgnoreKey>,
) -> Result<(), VaultError> {
    let path = proof_ignores_path(vault, doc_key);
    if ignored.is_empty() {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        return Ok(());
    }

    let dir = vault.ignores_dir();
    fs::create_dir_all(&dir)?;

    let mut sorted: Vec<IgnoreKey> = ignored.iter().cloned().collect();
    sorted.sort();
    let sidecar = ProofIgnoresSidecar {
        version: IGNORES_SIDECAR_VERSION,
        ignored: sorted,
    };

    let content = toml::to_string_pretty(&sidecar)?;
    let tmp_path = dir.join(format!(".{doc_key}.{}.tmp", uuid::Uuid::new_v4()));
    match fs::write(&tmp_path, &content).and_then(|()| fs::rename(&tmp_path, &path)) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(&tmp_path);
            fs::write(&path, content)?;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_ignores_roundtrip_and_cleanup_on_empty() {
        let dir = std::env::temp_dir().join(format!("ccw-ign-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let vault = Vault::new(&dir);
        fs::write(dir.join("essay.md"), "Some prose.").unwrap();

        let doc_key = vault.get_or_create_doc_key("essay.md").unwrap();
        assert!(load_proof_ignores(&vault, &doc_key).unwrap().is_empty());
        assert!(!proof_ignores_path(&vault, &doc_key).exists());

        let mut set = HashSet::new();
        set.insert(IgnoreKey {
            rule: "RepeatedWords".to_string(),
            offending_text: "very very".to_string(),
            context: "It was very very quiet.".to_string(),
        });
        set.insert(IgnoreKey {
            rule: "SpellCheck".to_string(),
            offending_text: "blorptastic".to_string(),
            context: "A blorptastic afternoon.".to_string(),
        });

        save_proof_ignores(&vault, &doc_key, &set).unwrap();
        assert!(proof_ignores_path(&vault, &doc_key).exists());

        let reloaded = load_proof_ignores(&vault, &doc_key).unwrap();
        assert_eq!(reloaded, set);

        // Saving an empty set removes the sidecar file cleanly.
        save_proof_ignores(&vault, &doc_key, &HashSet::new()).unwrap();
        assert!(!proof_ignores_path(&vault, &doc_key).exists());
        assert!(load_proof_ignores(&vault, &doc_key).unwrap().is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn proof_ignores_survive_note_rename_via_doc_key_migration() {
        let dir = std::env::temp_dir().join(format!("ccw-ign-mig-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let vault = Vault::new(&dir);
        fs::write(dir.join("draft.md"), "Hello world.").unwrap();

        let doc_key = vault.get_or_create_doc_key("draft.md").unwrap();
        let mut set = HashSet::new();
        set.insert(IgnoreKey {
            rule: "StyleRule".to_string(),
            offending_text: "Hello".to_string(),
            context: "Hello world.".to_string(),
        });
        save_proof_ignores(&vault, &doc_key, &set).unwrap();

        vault.rename_entry("draft.md", "chapter-1.md").unwrap();
        let migrated_key = vault.doc_key_for_path("chapter-1.md").unwrap().unwrap();
        assert_eq!(migrated_key, doc_key);
        assert_eq!(load_proof_ignores(&vault, &migrated_key).unwrap(), set);

        let _ = fs::remove_dir_all(&dir);
    }
}
