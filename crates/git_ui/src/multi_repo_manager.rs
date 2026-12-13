use std::collections::{HashMap, HashSet};

use gpui::SharedString;
use serde::{Deserialize, Serialize};

pub const HIDDEN_REPOS_KVP_PREFIX: &str = "git_panel_hidden_repos:";
pub const SORT_ORDER_KVP_KEY: &str = "git_panel_repo_sort_order";
pub const PIN_DIRTY_KVP_KEY: &str = "git_panel_pin_dirty_repos";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepositorySortOrder {
    #[default]
    RecentCommit,
    NameAsc,
    NameDesc,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitChangedFile {
    pub path: SharedString,
    pub status: char,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitFilesState {
    Loading,
    Loaded(Vec<CommitChangedFile>),
    Error(SharedString),
}

#[derive(Clone, Debug)]
pub struct RepoSortDescriptor {
    pub key: String,
    pub display_name: String,
    pub dirty_count: usize,
    pub head_commit_timestamp: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct MultiRepoState {
    pub sort_order: RepositorySortOrder,
    pub pin_dirty_repositories: bool,
    pub hidden_repo_keys: HashSet<String>,
    pub expanded_history_commits: HashMap<SharedString, CommitFilesState>,
}

impl MultiRepoState {
    pub fn new() -> Self {
        Self {
            sort_order: RepositorySortOrder::RecentCommit,
            pin_dirty_repositories: true,
            hidden_repo_keys: HashSet::new(),
            expanded_history_commits: HashMap::new(),
        }
    }

    pub fn hide_repository(&mut self, key: String) {
        self.hidden_repo_keys.insert(key);
    }

    pub fn unhide_repository(&mut self, key: &str) {
        self.hidden_repo_keys.remove(key);
    }

    pub fn unhide_all(&mut self) {
        self.hidden_repo_keys.clear();
    }

    pub fn is_hidden(&self, key: &str) -> bool {
        self.hidden_repo_keys.contains(key)
    }

    pub fn toggle_history_commit(&mut self, commit_key: SharedString) -> bool {
        if self.expanded_history_commits.remove(&commit_key).is_some() {
            false
        } else {
            self.expanded_history_commits
                .insert(commit_key, CommitFilesState::Loading);
            true
        }
    }

    pub fn sort_and_filter(&self, repos: &mut Vec<RepoSortDescriptor>) -> (usize, usize) {
        let mut hidden_total = 0;
        let mut hidden_dirty = 0;

        repos.retain(|repo| {
            if self.hidden_repo_keys.contains(&repo.key) {
                hidden_total += 1;
                if repo.dirty_count > 0 {
                    hidden_dirty += 1;
                }
                false
            } else {
                true
            }
        });

        let pin_dirty = self.pin_dirty_repositories;
        let sort_order = self.sort_order;

        repos.sort_by(|a, b| {
            if pin_dirty {
                let a_dirty = a.dirty_count > 0;
                let b_dirty = b.dirty_count > 0;
                if a_dirty != b_dirty {
                    return b_dirty.cmp(&a_dirty);
                }
            }
            match sort_order {
                RepositorySortOrder::RecentCommit => {
                    match (b.head_commit_timestamp, a.head_commit_timestamp) {
                        (Some(bt), Some(at)) => bt
                            .cmp(&at)
                            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase())),
                        (Some(_), None) => std::cmp::Ordering::Greater,
                        (None, Some(_)) => std::cmp::Ordering::Less,
                        (None, None) => a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()),
                    }
                }
                RepositorySortOrder::NameAsc => a
                    .display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase()),
                RepositorySortOrder::NameDesc => b
                    .display_name
                    .to_lowercase()
                    .cmp(&a.display_name.to_lowercase()),
            }
        });

        (hidden_total, hidden_dirty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sort_recent_commit_with_pin_dirty_and_hidden() {
        let mut state = MultiRepoState::new();
        state.hide_repository("third_party/zlib".to_string());

        let mut repos = vec![
            RepoSortDescriptor {
                key: "third_party/zlib".into(),
                display_name: "zlib".into(),
                dirty_count: 1,
                head_commit_timestamp: Some(100),
            },
            RepoSortDescriptor {
                key: "repo_old_dirty".into(),
                display_name: "old_dirty".into(),
                dirty_count: 2,
                head_commit_timestamp: Some(50),
            },
            RepoSortDescriptor {
                key: "repo_newest_clean".into(),
                display_name: "newest_clean".into(),
                dirty_count: 0,
                head_commit_timestamp: Some(500),
            },
            RepoSortDescriptor {
                key: "repo_older_clean".into(),
                display_name: "older_clean".into(),
                dirty_count: 0,
                head_commit_timestamp: Some(200),
            },
        ];

        let (hidden_total, hidden_dirty) = state.sort_and_filter(&mut repos);
        assert_eq!(hidden_total, 1);
        assert_eq!(hidden_dirty, 1);
        let names: Vec<_> = repos.iter().map(|r| r.display_name.as_str()).collect();
        assert_eq!(names, vec!["old_dirty", "newest_clean", "older_clean"]);

        // Disable pin_dirty and sort NameDesc
        state.pin_dirty_repositories = false;
        state.sort_order = RepositorySortOrder::NameDesc;
        state.sort_and_filter(&mut repos);
        let names_desc: Vec<_> = repos.iter().map(|r| r.display_name.as_str()).collect();
        assert_eq!(names_desc, vec!["older_clean", "old_dirty", "newest_clean"]);
    }
}
