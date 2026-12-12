use anyhow::Result;
use git_ui_core::file_diff_view::{FileDiffView, build_buffer_diff};
use gpui::{
    Anchor, AnyElement, ClipboardItem, Context, DismissEvent, Entity, IntoElement, MouseButton,
    MouseDownEvent, Pixels, Point, Render, ScrollHandle, Subscription, Task, WeakEntity, Window,
    anchored, deferred, div, prelude::*, px,
};
use language::Buffer;
use project::{
    Project,
    local_history::{self, LocalHistoryEntry},
};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use ui::{
    ContextMenu, Disclosure, IconButton, IconName, IconSize, Label, LabelSize, PopoverMenu,
    Tooltip, h_flex, prelude::*, v_flex,
};
use util::ResultExt as _;
use workspace::Workspace;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimelineTarget {
    pub worktree_root: PathBuf,
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub file_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimelineFilter {
    All,
    LocalOnly,
    GitOnly,
}

#[derive(Clone, Debug)]
pub enum TimelineEntryKind {
    Local(LocalHistoryEntry),
    Git { sha: String, subject: String },
}

#[derive(Clone, Debug)]
pub struct TimelineEntry {
    pub id: String,
    pub timestamp_ms: u64,
    pub kind: TimelineEntryKind,
}

struct TimelineContextMenu {
    menu: Entity<ContextMenu>,
    position: Point<Pixels>,
    _subscription: Subscription,
}

pub struct TimelineView {
    project: Entity<Project>,
    workspace: WeakEntity<Workspace>,
    target: Option<TimelineTarget>,
    entries: Vec<TimelineEntry>,
    filter: TimelineFilter,
    is_expanded: bool,
    loading: bool,
    load_task: Task<()>,
    context_menu: Option<TimelineContextMenu>,
    scroll_handle: ScrollHandle,
    _subscription: Subscription,
}

impl TimelineView {
    pub fn new(
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        is_expanded: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe(&project, |this, _, event, cx| {
            if let project::Event::LocalHistoryUpdated { abs_path } = event {
                if this.is_expanded
                    && this
                        .target
                        .as_ref()
                        .is_some_and(|target| &target.abs_path == abs_path)
                {
                    this.refresh(cx);
                }
            }
        });
        Self {
            project,
            workspace,
            target: None,
            entries: Vec::new(),
            filter: TimelineFilter::All,
            is_expanded,
            loading: false,
            load_task: Task::ready(()),
            context_menu: None,
            scroll_handle: ScrollHandle::new(),
            _subscription: subscription,
        }
    }

    pub fn is_expanded(&self) -> bool {
        self.is_expanded
    }

    pub fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if self.is_expanded != expanded {
            self.is_expanded = expanded;
            if self.is_expanded {
                self.refresh(cx);
            }
            cx.notify();
        }
    }

    pub fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.set_expanded(!self.is_expanded, cx);
    }

    pub fn set_target(&mut self, target: Option<TimelineTarget>, cx: &mut Context<Self>) {
        if self.target == target {
            return;
        }
        self.target = target;
        self.entries.clear();
        if self.is_expanded {
            self.refresh(cx);
        } else {
            cx.notify();
        }
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            self.entries.clear();
            self.loading = false;
            cx.notify();
            return;
        };
        let filter = self.filter;
        self.loading = true;
        cx.notify();

        self.load_task = cx.spawn(async move |this, cx| {
            let fetched = cx
                .background_spawn(async move { load_timeline_entries(&target, filter).await })
                .await;
            this.update(cx, |this, cx| {
                this.entries = fetched;
                this.loading = false;
                cx.notify();
            })
            .ok();
        });
    }

    fn set_filter(&mut self, filter: TimelineFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            self.refresh(cx);
        }
    }

    fn open_diff(
        &self,
        entry: TimelineEntry,
        previous: Option<TimelineEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let project = self.project.clone();
        let workspace = self.workspace.clone();

        window
            .spawn(cx, async move |cx| {
                let old_text = load_entry_content(&target, &entry).await?;
                let old_buffer = cx.new(|cx| Buffer::local(old_text, cx));

                let new_buffer = if let Some(prev_entry) = previous {
                    let prev_text = load_entry_content(&target, &prev_entry).await?;
                    cx.new(|cx| Buffer::local(prev_text, cx))
                } else {
                    project
                        .update(cx, |project, cx| {
                            project.open_local_buffer(&target.abs_path, cx)
                        })
                        .await?
                };

                let buffer_diff = build_buffer_diff(&old_buffer, &new_buffer, cx).await?;

                workspace.update_in(cx, |workspace, window, cx| {
                    let workspace_entity = cx.entity();
                    let diff_view = cx.new(|cx| {
                        FileDiffView::new(
                            old_buffer,
                            new_buffer,
                            buffer_diff,
                            project.clone(),
                            workspace_entity,
                            window,
                            cx,
                        )
                    });
                    workspace.active_pane().update(cx, |pane, cx| {
                        pane.add_item(Box::new(diff_view), true, true, None, window, cx);
                    });
                })?;

                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    fn restore_version(
        &self,
        entry: TimelineEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.target.clone() else {
            return;
        };
        let project = self.project.clone();

        window
            .spawn(cx, async move |cx| {
                let content = load_entry_content(&target, &entry).await?;
                let buffer = project
                    .update(cx, |project, cx| {
                        project.open_local_buffer(&target.abs_path, cx)
                    })
                    .await?;
                buffer.update(cx, |buffer, cx| {
                    buffer.set_text(content, cx);
                });
                project
                    .update(cx, |project, cx| project.save_buffer(buffer, cx))
                    .await?;
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
    }

    fn delete_local_snapshot(&mut self, id: String, cx: &mut Context<Self>) {
        let Some(target) = self.target.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_spawn(async move {
                local_history::delete_entry(&target.worktree_root, &target.rel_path, &id)
            })
            .await
            .log_err();
            this.update(cx, |this, cx| {
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    fn deploy_context_menu(
        &mut self,
        position: Point<Pixels>,
        entry: TimelineEntry,
        previous: Option<TimelineEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let timeline = cx.weak_entity();
        let entry_for_current = entry.clone();
        let entry_for_prev = entry.clone();
        let entry_for_restore = entry.clone();
        let previous_for_prev = previous.clone();

        let menu = ContextMenu::build(window, cx, move |mut menu, _window, _cx| {
            let timeline_c = timeline.clone();
            let e_c = entry_for_current.clone();
            menu = menu.entry(
                localization::localized_str!("Compare with Current"),
                None,
                move |window, cx| {
                    timeline_c
                        .update(cx, |this, cx| {
                            this.open_diff(e_c.clone(), None, window, cx);
                        })
                        .ok();
                },
            );

            if let Some(prev) = previous_for_prev.clone() {
                let timeline_p = timeline.clone();
                let e_p = entry_for_prev.clone();
                menu = menu.entry(
                    localization::localized_str!("Compare with Previous"),
                    None,
                    move |window, cx| {
                        timeline_p
                            .update(cx, |this, cx| {
                                this.open_diff(e_p.clone(), Some(prev.clone()), window, cx);
                            })
                            .ok();
                    },
                );
            }

            let timeline_r = timeline.clone();
            let e_r = entry_for_restore.clone();
            menu = menu.entry(
                localization::localized_str!("Restore This Version"),
                None,
                move |window, cx| {
                    timeline_r
                        .update(cx, |this, cx| {
                            this.restore_version(e_r.clone(), window, cx);
                        })
                        .ok();
                },
            );

            match &entry.kind {
                TimelineEntryKind::Git { sha, .. } => {
                    let sha = sha.clone();
                    menu = menu.separator().entry(
                        localization::localized_str!("Copy Commit SHA"),
                        None,
                        move |_window, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(sha.clone()));
                        },
                    );
                }
                TimelineEntryKind::Local(local_entry) => {
                    let timeline_d = timeline.clone();
                    let id = local_entry.id.clone();
                    menu = menu.separator().entry(
                        localization::localized_str!("Delete Local Snapshot"),
                        None,
                        move |_window, cx| {
                            timeline_d
                                .update(cx, |this, cx| {
                                    this.delete_local_snapshot(id.clone(), cx);
                                })
                                .ok();
                        },
                    );
                }
            }

            menu
        });

        let subscription = cx.subscribe_in(
            &menu,
            window,
            |this, _, _: &DismissEvent, _window, cx| {
                this.context_menu = None;
                cx.notify();
            },
        );
        self.context_menu = Some(TimelineContextMenu {
            menu,
            position,
            _subscription: subscription,
        });
        cx.notify();
    }

    pub fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let timeline = cx.weak_entity();
        let current_filter = self.filter;
        let filter_menu = PopoverMenu::new("timeline-filter-menu")
            .menu(move |window, cx| {
                let timeline = timeline.clone();
                Some(ContextMenu::build(window, cx, move |menu, _window, _cx| {
                    let timeline_all = timeline.clone();
                    let timeline_local = timeline.clone();
                    let timeline_git = timeline.clone();
                    menu.toggleable_entry(
                        localization::localized_str!("All History"),
                        current_filter == TimelineFilter::All,
                        ui::IconPosition::Start,
                        None,
                        move |_, cx| {
                            timeline_all
                                .update(cx, |this, cx| this.set_filter(TimelineFilter::All, cx))
                                .ok();
                        },
                    )
                    .toggleable_entry(
                        localization::localized_str!("Local History Only"),
                        current_filter == TimelineFilter::LocalOnly,
                        ui::IconPosition::Start,
                        None,
                        move |_, cx| {
                            timeline_local
                                .update(cx, |this, cx| {
                                    this.set_filter(TimelineFilter::LocalOnly, cx)
                                })
                                .ok();
                        },
                    )
                    .toggleable_entry(
                        localization::localized_str!("Git Commits Only"),
                        current_filter == TimelineFilter::GitOnly,
                        ui::IconPosition::Start,
                        None,
                        move |_, cx| {
                            timeline_git
                                .update(cx, |this, cx| this.set_filter(TimelineFilter::GitOnly, cx))
                                .ok();
                        },
                    )
                }))
            })
            .trigger_with_tooltip(
                IconButton::new("timeline-filter-btn", IconName::Filter)
                    .icon_size(IconSize::XSmall)
                    .icon_color(if current_filter == TimelineFilter::All {
                        Color::Muted
                    } else {
                        Color::Accent
                    }),
                Tooltip::text(localization::localized_str!("Filter Timeline")),
            )
            .anchor(Anchor::TopRight);

        h_flex()
            .id("timeline-header")
            .h(px(28.))
            .w_full()
            .px_2()
            .gap_1()
            .border_t_1()
            .border_color(cx.theme().colors().border_variant)
            .bg(cx.theme().colors().panel_background)
            .cursor_pointer()
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_expanded(cx);
            }))
            .child(Disclosure::new("timeline-disclosure", self.is_expanded))
            .child(
                Label::new(localization::localized_str!("Timeline"))
                    .size(LabelSize::Small)
                    .weight(gpui::FontWeight::MEDIUM),
            )
            .when_some(self.target.as_ref(), |this, target| {
                this.child(
                    div().min_w_0().flex_1().child(
                        Label::new(target.file_name.clone())
                            .size(LabelSize::XSmall)
                            .color(Color::Muted)
                            .truncate(),
                    ),
                )
            })
            .when(self.target.is_none(), |this| this.child(div().flex_1()))
            .child(
                div()
                    .id("timeline-filter-wrap")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(filter_menu),
            )
            .child(
                div()
                    .id("timeline-refresh-wrap")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(
                        IconButton::new("timeline-refresh-btn", IconName::ArrowCircle)
                            .icon_size(IconSize::XSmall)
                            .icon_color(Color::Muted)
                            .tooltip(Tooltip::text(localization::localized_str!("Refresh")))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.refresh(cx);
                            })),
                    ),
            )
            .into_any_element()
    }

    pub fn render_body(&self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.target.is_none() {
            return div()
                .flex_1()
                .min_h_0()
                .p_3()
                .child(
                    Label::new(localization::localized_str!("Select a file to view history"))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element();
        }

        if self.entries.is_empty() && !self.loading {
            return div()
                .flex_1()
                .min_h_0()
                .p_3()
                .child(
                    Label::new(localization::localized_str!("No history entries"))
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element();
        }

        let now = now_ms();
        let entries = self.entries.clone();

        v_flex()
            .id("timeline-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .py_1()
            .children(entries.iter().enumerate().map(|(index, entry)| {
                let previous = entries.get(index + 1).cloned();
                let entry_for_click = entry.clone();
                let prev_for_menu = previous.clone();
                let entry_for_menu = entry.clone();
                let rel_time = format_relative_time(now, entry.timestamp_ms);

                let (is_local, title) = match &entry.kind {
                    TimelineEntryKind::Local(_) => (
                        true,
                        format!("{} · {}", localization::localized_str!("Local Save"), rel_time),
                    ),
                    TimelineEntryKind::Git { subject, .. } => {
                        (false, format!("{subject} · {rel_time}"))
                    }
                };

                let dot_color = if is_local {
                    cx.theme().colors().text_accent
                } else {
                    cx.theme().colors().text_muted
                };

                h_flex()
                    .id(format!("timeline-entry-{index}-{}", entry.id))
                    .w_full()
                    .min_w_0()
                    .px_2()
                    .py_0p5()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .hover(|this| this.bg(cx.theme().colors().element_hover))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_diff(entry_for_click.clone(), None, window, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.deploy_context_menu(
                                event.position,
                                entry_for_menu.clone(),
                                prev_for_menu.clone(),
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(
                        div()
                            .w(px(12.))
                            .h(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .relative()
                            .child(
                                div()
                                    .w(px(1.))
                                    .h_full()
                                    .bg(cx.theme().colors().border_variant),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .w(px(7.))
                                    .h(px(7.))
                                    .rounded_full()
                                    .border_1()
                                    .border_color(dot_color)
                                    .bg(cx.theme().colors().panel_background),
                            ),
                    )
                    .child(
                        div().min_w_0().flex_1().child(
                            Label::new(title)
                                .size(LabelSize::XSmall)
                                .color(if is_local { Color::Default } else { Color::Muted })
                                .truncate(),
                        ),
                    )
            }))
            .into_any_element()
    }
}

impl Render for TimelineView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w_full()
            .when(self.is_expanded, |this| this.flex_1().min_h_0())
            .bg(cx.theme().colors().panel_background)
            .child(self.render_header(cx))
            .when(self.is_expanded, |this| this.child(self.render_body(window, cx)))
            .children(self.context_menu.as_ref().map(|menu| {
                deferred(
                    anchored()
                        .position(menu.position)
                        .anchor(Anchor::TopLeft)
                        .child(menu.menu.clone()),
                )
                .with_priority(3)
            }))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_relative_time(now_ms: u64, then_ms: u64) -> String {
    let diff_secs = now_ms.saturating_sub(then_ms) / 1000;
    if diff_secs < 60 {
        "just now".to_string()
    } else if diff_secs < 3600 {
        format!("{}m ago", diff_secs / 60)
    } else if diff_secs < 86400 {
        format!("{}h ago", diff_secs / 3600)
    } else {
        format!("{}d ago", diff_secs / 86400)
    }
}

async fn load_timeline_entries(
    target: &TimelineTarget,
    filter: TimelineFilter,
) -> Vec<TimelineEntry> {
    let mut result = Vec::new();

    if matches!(filter, TimelineFilter::All | TimelineFilter::LocalOnly) {
        let local_entries = local_history::list_entries(&target.worktree_root, &target.rel_path);
        for entry in local_entries {
            result.push(TimelineEntry {
                id: format!("local:{}", entry.id),
                timestamp_ms: entry.timestamp_ms,
                kind: TimelineEntryKind::Local(entry),
            });
        }
    }

    if matches!(filter, TimelineFilter::All | TimelineFilter::GitOnly) {
        if let Ok(git_entries) =
            load_git_file_history(&target.abs_path, &target.worktree_root).await
        {
            result.extend(git_entries);
        }
    }

    result.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));
    result
}

fn resolve_git_repo_and_rel_path(abs_path: &Path, fallback_root: &Path) -> Option<(PathBuf, String)> {
    let probe_dir = abs_path.parent().unwrap_or(fallback_root);
    let output = util::command::new_std_command("git")
        .current_dir(probe_dir)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let raw_root = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw_root.is_empty() {
        return None;
    }
    let repo_root = PathBuf::from(raw_root);
    let rel_path = abs_path
        .strip_prefix(&repo_root)
        .map(Path::to_path_buf)
        .or_else(|_| {
            let canon_file = std::fs::canonicalize(abs_path)?;
            let canon_root = std::fs::canonicalize(&repo_root)?;
            canon_file
                .strip_prefix(&canon_root)
                .map(Path::to_path_buf)
                .map_err(std::io::Error::other)
        })
        .ok()?;

    let rel_str = rel_path.to_string_lossy().replace('\\', "/");
    Some((repo_root, rel_str))
}

async fn load_git_file_history(
    abs_path: &Path,
    fallback_root: &Path,
) -> Result<Vec<TimelineEntry>> {
    let Some((repo_root, rel_path)) = resolve_git_repo_and_rel_path(abs_path, fallback_root) else {
        return Ok(Vec::new());
    };

    let output = util::command::new_std_command("git")
        .current_dir(&repo_root)
        .args([
            "log",
            "--follow",
            "--max-count=50",
            "--format=%H\x1f%at\x1f%s",
            "--",
            &rel_path,
        ])
        .output()?;

    if !output.status.success() {
        return Ok(Vec::new());
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    for line in stdout.lines() {
        let mut parts = line.splitn(3, '\x1f');
        let Some(sha) = parts.next() else { continue };
        let Some(ts_str) = parts.next() else { continue };
        let subject = parts.next().unwrap_or("").to_string();
        let ts_secs: u64 = ts_str.trim().parse().unwrap_or(0);
        entries.push(TimelineEntry {
            id: format!("git:{sha}"),
            timestamp_ms: ts_secs.saturating_mul(1000),
            kind: TimelineEntryKind::Git {
                sha: sha.to_string(),
                subject,
            },
        });
    }
    Ok(entries)
}

async fn load_entry_content(target: &TimelineTarget, entry: &TimelineEntry) -> Result<String> {
    match &entry.kind {
        TimelineEntryKind::Local(local_entry) => {
            local_history::read_snapshot(&target.worktree_root, &target.rel_path, local_entry)
        }
        TimelineEntryKind::Git { sha, .. } => {
            let (repo_root, rel_path) =
                resolve_git_repo_and_rel_path(&target.abs_path, &target.worktree_root)
                    .unwrap_or_else(|| (target.worktree_root.clone(), target.rel_path.clone()));
            let spec = format!("{sha}:{rel_path}");
            let output = util::command::new_std_command("git")
                .current_dir(&repo_root)
                .args(["show", &spec])
                .output()?;
            if !output.status.success() {
                anyhow::bail!(
                    "git show failed: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        }
    }
}
