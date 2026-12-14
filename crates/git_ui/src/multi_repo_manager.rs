use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupedRepository<T> {
    pub primary: T,
    pub linked_worktrees: Vec<T>,
}

#[derive(Clone, Debug)]
pub struct RepoGroupMember {
    pub index: usize,
    pub common_dir: PathBuf,
    pub is_linked_worktree: bool,
    pub is_dirty: bool,
    pub head_commit_timestamp: Option<i64>,
    pub sort_name: String,
    pub work_dir: PathBuf,
}

fn compare_members(
    left: &RepoGroupMember,
    right: &RepoGroupMember,
    pin_dirty: bool,
    sort_order: RepositorySortOrder,
) -> std::cmp::Ordering {
    if pin_dirty && left.is_dirty != right.is_dirty {
        return right.is_dirty.cmp(&left.is_dirty);
    }
    let primary = match sort_order {
        RepositorySortOrder::RecentCommit => {
            right.head_commit_timestamp.cmp(&left.head_commit_timestamp)
        }
        RepositorySortOrder::NameAsc => left
            .sort_name
            .to_lowercase()
            .cmp(&right.sort_name.to_lowercase()),
        RepositorySortOrder::NameDesc => right
            .sort_name
            .to_lowercase()
            .cmp(&left.sort_name.to_lowercase()),
    };
    primary
        .then_with(|| {
            left.sort_name
                .to_lowercase()
                .cmp(&right.sort_name.to_lowercase())
        })
        .then_with(|| left.work_dir.cmp(&right.work_dir))
}

/// Group repositories sharing the same Git common dir (main repo + linked worktrees)
/// and sort both within each group and across top-level groups.
pub fn group_and_sort_repositories(
    members: Vec<RepoGroupMember>,
    pin_dirty: bool,
    sort_order: RepositorySortOrder,
) -> Vec<GroupedRepository<usize>> {
    let mut by_common_dir: HashMap<PathBuf, Vec<RepoGroupMember>> = HashMap::new();
    for member in members {
        by_common_dir
            .entry(member.common_dir.clone())
            .or_default()
            .push(member);
    }

    struct GroupWithSortKey {
        primary_member: RepoGroupMember,
        group_dirty: bool,
        linked_worktrees: Vec<usize>,
    }

    let mut groups: Vec<GroupWithSortKey> = Vec::with_capacity(by_common_dir.len());
    for (_, mut group_members) in by_common_dir {
        let group_dirty = group_members.iter().any(|m| m.is_dirty);
        group_members.sort_by(|a, b| compare_members(a, b, pin_dirty, sort_order));

        // Prefer a non-linked worktree (main repo) as the group primary.
        let primary_pos = group_members
            .iter()
            .position(|m| !m.is_linked_worktree)
            .unwrap_or(0);
        let primary_member = group_members.remove(primary_pos);
        let linked_worktrees = group_members.into_iter().map(|m| m.index).collect();

        groups.push(GroupWithSortKey {
            primary_member,
            group_dirty,
            linked_worktrees,
        });
    }

    groups.sort_by(|left, right| {
        if pin_dirty && left.group_dirty != right.group_dirty {
            return right.group_dirty.cmp(&left.group_dirty);
        }
        compare_members(&left.primary_member, &right.primary_member, false, sort_order)
    });

    groups
        .into_iter()
        .map(|g| GroupedRepository {
            primary: g.primary_member.index,
            linked_worktrees: g.linked_worktrees,
        })
        .collect()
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

    #[test]
    fn test_worktree_grouping_nests_linked_worktrees_under_main_repo() {
        let members = vec![
            RepoGroupMember {
                index: 0,
                common_dir: PathBuf::from("/ws/sdk/.git"),
                is_linked_worktree: true,
                is_dirty: true,
                head_commit_timestamp: Some(300),
                sort_name: "sdk_wt_api".into(),
                work_dir: PathBuf::from("/ws/sdk_wt_api"),
            },
            RepoGroupMember {
                index: 1,
                common_dir: PathBuf::from("/ws/sdk/.git"),
                is_linked_worktree: false,
                is_dirty: false,
                head_commit_timestamp: Some(200),
                sort_name: "sdk".into(),
                work_dir: PathBuf::from("/ws/sdk"),
            },
            RepoGroupMember {
                index: 2,
                common_dir: PathBuf::from("/ws/sdk/.git"),
                is_linked_worktree: true,
                is_dirty: false,
                head_commit_timestamp: Some(150),
                sort_name: "sdk_wt_bridge".into(),
                work_dir: PathBuf::from("/ws/sdk_wt_bridge"),
            },
            RepoGroupMember {
                index: 3,
                common_dir: PathBuf::from("/ws/orphan_parent/.git"),
                is_linked_worktree: true,
                is_dirty: false,
                head_commit_timestamp: Some(400),
                sort_name: "orphan_wt".into(),
                work_dir: PathBuf::from("/ws/orphan_wt"),
            },
            RepoGroupMember {
                index: 4,
                common_dir: PathBuf::from("/ws/sub_a/sdk/.git"),
                is_linked_worktree: false,
                is_dirty: false,
                head_commit_timestamp: Some(100),
                sort_name: "sdk".into(),
                work_dir: PathBuf::from("/ws/sub_a/sdk"),
            },
        ];

        let grouped = group_and_sort_repositories(members, true, RepositorySortOrder::RecentCommit);
        assert_eq!(grouped.len(), 3);
        // Dirty worktree pins the sdk group first, with main repo (index 1) as primary
        assert_eq!(grouped[0].primary, 1);
        assert_eq!(grouped[0].linked_worktrees, vec![0, 2]);
        // Orphan worktree (index 3) is next by timestamp 400
        assert_eq!(grouped[1].primary, 3);
        assert!(grouped[1].linked_worktrees.is_empty());
        // Independent same-name repo (index 4) is separate
        assert_eq!(grouped[2].primary, 4);
        assert!(grouped[2].linked_worktrees.is_empty());
    }
}
