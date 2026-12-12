use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalHistoryConfig {
    pub enabled: bool,
    pub max_entries_per_file: usize,
    pub max_age_days: u32,
    pub max_file_size_bytes: u64,
}

impl Default for LocalHistoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries_per_file: 50,
            max_age_days: 30,
            max_file_size_bytes: 5 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalHistoryEntry {
    pub id: String,
    pub timestamp_ms: u64,
    pub label: String,
    pub content_sha256: String,
    pub byte_size: u64,
    pub file_name: String,
}

pub fn default_base_dir() -> PathBuf {
    paths::data_dir().join("local_history")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub fn storage_dir_for(base_dir: &Path, worktree_root: &Path, rel_path: &str) -> PathBuf {
    let worktree_hash = sha256_hex(worktree_root.to_string_lossy().as_bytes());
    let worktree_prefix = &worktree_hash[..16];
    let rel_hash = sha256_hex(rel_path.as_bytes());
    base_dir.join(worktree_prefix).join(rel_hash)
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn is_probably_binary(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(8192);
    bytes[..check_len].contains(&0)
}

fn load_entries_sync(dir: &Path) -> Vec<LocalHistoryEntry> {
    let index_path = dir.join("entries.json");
    let Ok(raw) = std::fs::read_to_string(&index_path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_entries_sync(dir: &Path, entries: &[LocalHistoryEntry]) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let index_path = dir.join("entries.json");
    let tmp_path = dir.join("entries.json.tmp");
    let json = serde_json::to_string_pretty(entries)?;
    std::fs::write(&tmp_path, json)?;
    std::fs::rename(&tmp_path, &index_path)?;
    Ok(())
}

fn prune_entries_sync(
    dir: &Path,
    entries: &mut Vec<LocalHistoryEntry>,
    config: LocalHistoryConfig,
    now: u64,
) {
    let max_age_ms = u64::from(config.max_age_days).saturating_mul(24 * 60 * 60 * 1000);
    let mut removed = Vec::new();

    if max_age_ms > 0 {
        let mut kept = Vec::with_capacity(entries.len());
        for entry in entries.drain(..) {
            if now.saturating_sub(entry.timestamp_ms) > max_age_ms {
                removed.push(entry);
            } else {
                kept.push(entry);
            }
        }
        *entries = kept;
    }

    entries.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));
    if config.max_entries_per_file > 0 && entries.len() > config.max_entries_per_file {
        removed.extend(entries.drain(config.max_entries_per_file..));
    }

    for entry in removed {
        let snap_path = dir.join(&entry.file_name);
        let _ = std::fs::remove_file(snap_path);
    }
}

pub fn record_snapshot_in(
    base_dir: &Path,
    worktree_root: &Path,
    rel_path: &str,
    content: &[u8],
    config: LocalHistoryConfig,
    timestamp_ms: Option<u64>,
) -> Result<Option<LocalHistoryEntry>> {
    if !config.enabled {
        return Ok(None);
    }
    let byte_size = content.len() as u64;
    if byte_size > config.max_file_size_bytes || is_probably_binary(content) {
        return Ok(None);
    }

    let dir = storage_dir_for(base_dir, worktree_root, rel_path);
    let mut entries = load_entries_sync(&dir);
    entries.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));

    let content_sha256 = sha256_hex(content);
    if entries
        .first()
        .is_some_and(|latest| latest.content_sha256 == content_sha256)
    {
        return Ok(None);
    }

    let ts = timestamp_ms.unwrap_or_else(now_ms);
    let short_hash = &content_sha256[..8];
    let file_name = format!("{ts}_{short_hash}.snap");
    let id = format!("{ts}_{short_hash}");
    let label = Path::new(rel_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel_path.to_owned());

    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(&file_name), content)?;

    let entry = LocalHistoryEntry {
        id,
        timestamp_ms: ts,
        label,
        content_sha256,
        byte_size,
        file_name,
    };
    entries.insert(0, entry.clone());
    prune_entries_sync(&dir, &mut entries, config, ts);
    save_entries_sync(&dir, &entries)?;

    Ok(Some(entry))
}

pub fn list_entries_in(
    base_dir: &Path,
    worktree_root: &Path,
    rel_path: &str,
) -> Vec<LocalHistoryEntry> {
    let dir = storage_dir_for(base_dir, worktree_root, rel_path);
    let mut entries = load_entries_sync(&dir);
    entries.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));
    entries
}

pub fn read_snapshot_in(
    base_dir: &Path,
    worktree_root: &Path,
    rel_path: &str,
    entry: &LocalHistoryEntry,
) -> Result<String> {
    let dir = storage_dir_for(base_dir, worktree_root, rel_path);
    let snap_path = dir.join(&entry.file_name);
    std::fs::read_to_string(&snap_path)
        .with_context(|| format!("failed to read local history snapshot {}", snap_path.display()))
}

pub fn delete_entry_in(
    base_dir: &Path,
    worktree_root: &Path,
    rel_path: &str,
    id: &str,
) -> Result<()> {
    let dir = storage_dir_for(base_dir, worktree_root, rel_path);
    let mut entries = load_entries_sync(&dir);
    if let Some(pos) = entries.iter().position(|e| e.id == id) {
        let removed = entries.remove(pos);
        let _ = std::fs::remove_file(dir.join(&removed.file_name));
        save_entries_sync(&dir, &entries)?;
    }
    Ok(())
}

pub fn list_entries(worktree_root: &Path, rel_path: &str) -> Vec<LocalHistoryEntry> {
    list_entries_in(&default_base_dir(), worktree_root, rel_path)
}

pub fn read_snapshot(
    worktree_root: &Path,
    rel_path: &str,
    entry: &LocalHistoryEntry,
) -> Result<String> {
    read_snapshot_in(&default_base_dir(), worktree_root, rel_path, entry)
}

pub fn delete_entry(worktree_root: &Path, rel_path: &str, id: &str) -> Result<()> {
    delete_entry_in(&default_base_dir(), worktree_root, rel_path, id)
}

pub fn record_snapshot(
    worktree_root: &Path,
    rel_path: &str,
    content: &[u8],
    config: LocalHistoryConfig,
) -> Result<Option<LocalHistoryEntry>> {
    record_snapshot_in(
        &default_base_dir(),
        worktree_root,
        rel_path,
        content,
        config,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_local_history_dedup_and_prune() {
        let temp = tempfile::tempdir().unwrap();
        let base_dir = temp.path();
        let worktree = Path::new("/tmp/test-repo");
        let rel_path = "src/main.rs";
        let config = LocalHistoryConfig {
            enabled: true,
            max_entries_per_file: 2,
            max_age_days: 30,
            max_file_size_bytes: 1024,
        };

        let first = record_snapshot_in(base_dir, worktree, rel_path, b"v1", config, Some(1_000))
            .unwrap()
            .unwrap();
        // Duplicate content should be skipped.
        assert!(
            record_snapshot_in(base_dir, worktree, rel_path, b"v1", config, Some(2_000))
                .unwrap()
                .is_none()
        );
        let second = record_snapshot_in(base_dir, worktree, rel_path, b"v2", config, Some(3_000))
            .unwrap()
            .unwrap();
        let third = record_snapshot_in(base_dir, worktree, rel_path, b"v3", config, Some(4_000))
            .unwrap()
            .unwrap();

        let entries = list_entries_in(base_dir, worktree, rel_path);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].id, third.id);
        assert_eq!(entries[1].id, second.id);
        assert_eq!(
            read_snapshot_in(base_dir, worktree, rel_path, &entries[0]).unwrap(),
            "v3"
        );
        // Oldest entry snapshot file should have been pruned.
        let dir = storage_dir_for(base_dir, worktree, rel_path);
        assert!(!dir.join(&first.file_name).exists());

        delete_entry_in(base_dir, worktree, rel_path, &second.id).unwrap();
        let entries = list_entries_in(base_dir, worktree, rel_path);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn test_local_history_skips_binary_and_oversized() {
        let temp = tempfile::tempdir().unwrap();
        let base_dir = temp.path();
        let worktree = Path::new("/tmp/test-repo");
        let config = LocalHistoryConfig {
            enabled: true,
            max_entries_per_file: 10,
            max_age_days: 30,
            max_file_size_bytes: 4,
        };

        assert!(
            record_snapshot_in(base_dir, worktree, "bin.dat", b"\x00\x01", config, Some(100))
                .unwrap()
                .is_none()
        );
        assert!(
            record_snapshot_in(base_dir, worktree, "big.txt", b"12345", config, Some(100))
                .unwrap()
                .is_none()
        );
    }
}
