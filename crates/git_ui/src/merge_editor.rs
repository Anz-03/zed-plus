use std::sync::Arc;

use editor::{Editor, MultiBuffer};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Render, Subscription,
    WeakEntity, Window,
};
use language::Buffer;
use project::Project;
use ui::{Divider, Tooltip, prelude::*};
use workspace::item::{Item, ItemEvent, TabContentParams};
use workspace::{ItemNavHistory, Workspace};

use crate::merge_parser::{
    ConflictBlock, ConflictResolution, parse_conflicts, reconstruct_ours_and_theirs,
    resolve_conflict_text,
};

pub struct MergeEditorView {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    buffer: Entity<Buffer>,
    result_editor: Entity<Editor>,
    incoming_text: SharedString,
    current_text: SharedString,
    conflicts: Vec<ConflictBlock>,
    active_conflict_index: usize,
    focus_handle: FocusHandle,
    _subscription: Subscription,
}

impl EventEmitter<ItemEvent> for MergeEditorView {}

impl Focusable for MergeEditorView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MergeEditorView {
    pub fn open_for_buffer(
        buffer: Entity<Buffer>,
        workspace: &mut Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let project = workspace.project().clone();
        let workspace_weak = workspace.weak_handle();
        let view = cx.new(|cx| Self::new(buffer, project, workspace_weak, window, cx));
        workspace.add_item_to_active_pane(Box::new(view), None, true, window, cx);
    }

    pub fn new(
        buffer: Entity<Buffer>,
        project: Entity<Project>,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let source = buffer.read(cx).text();
        let (ours, theirs) = reconstruct_ours_and_theirs(&source);
        let conflicts = parse_conflicts(&source);

        let multibuffer = cx.new(|cx| MultiBuffer::singleton(buffer.clone(), cx));
        let result_editor = cx.new(|cx| {
            Editor::for_multibuffer(multibuffer, Some(project.clone()), window, cx)
        });

        let subscription = cx.observe(&buffer, |this: &mut Self, buffer, cx| {
            let text = buffer.read(cx).text();
            this.conflicts = parse_conflicts(&text);
            if this.active_conflict_index >= this.conflicts.len() {
                this.active_conflict_index = this.conflicts.len().saturating_sub(1);
            }
            cx.notify();
        });

        Self {
            workspace,
            project,
            buffer,
            result_editor,
            incoming_text: theirs.into(),
            current_text: ours.into(),
            conflicts,
            active_conflict_index: 0,
            focus_handle,
            _subscription: subscription,
        }
    }

    fn apply_resolution_at(
        &mut self,
        index: usize,
        resolution: ConflictResolution,
        cx: &mut Context<Self>,
    ) {
        let Some(block) = self.conflicts.get(index).cloned() else {
            return;
        };
        let replacement = resolve_conflict_text(&block, resolution);
        self.buffer.update(cx, |buffer, cx| {
            buffer.edit([(block.full_range.clone(), Arc::from(replacement.as_str()))], None, cx);
        });
    }

    fn apply_all(&mut self, resolution: ConflictResolution, cx: &mut Context<Self>) {
        if self.conflicts.is_empty() {
            return;
        }
        let edits: Vec<_> = self
            .conflicts
            .iter()
            .map(|block| {
                let replacement = resolve_conflict_text(block, resolution);
                (block.full_range.clone(), Arc::from(replacement.as_str()))
            })
            .collect();
        self.buffer.update(cx, |buffer, cx| {
            buffer.edit(edits, None, cx);
        });
    }

    fn navigate_conflict(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.conflicts.is_empty() {
            return;
        }
        let len = self.conflicts.len() as isize;
        let next = (self.active_conflict_index as isize + delta).rem_euclid(len) as usize;
        self.active_conflict_index = next;
        if let Some(block) = self.conflicts.get(next) {
            let row = block.start_line as u32;
            self.result_editor.update(cx, |editor, cx| {
                let point = multi_buffer::MultiBufferPoint::new(row, 0);
                let snapshot = editor.buffer().read(cx).snapshot(cx);
                let clamped = snapshot.clip_point(point, language::Bias::Left);
                editor.change_selections(Default::default(), window, cx, |s| {
                    s.select_ranges([clamped..clamped]);
                });
                editor.request_autoscroll(editor::scroll::Autoscroll::center(), cx);
            });
        }
        cx.notify();
    }

    fn complete_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.conflicts.is_empty() {
            self.navigate_conflict(0, window, cx);
            return;
        }
        let buffer = self.buffer.clone();
        let project = self.project.clone();
        let save_task = project.update(cx, |project, cx| project.save_buffer(buffer.clone(), cx));
        let workspace = self.workspace.clone();
        cx.spawn_in(window, async move |_, cx| {
            let _ = save_task.await;
            let _ = cx.update(|_window, cx| {
                if let Some(file) = buffer.read(cx).file() {
                    let project_path = project::ProjectPath {
                        worktree_id: file.worktree_id(cx),
                        path: file.path().clone(),
                    };
                    let git_store = project.read(cx).git_store().clone();
                    if let Some((repo, repo_path)) = git_store
                        .read(cx)
                        .repository_and_path_for_project_path(&project_path, cx)
                    {
                        repo.update(cx, |repo, cx| {
                            repo.stage_entries(vec![repo_path], cx).detach();
                        });
                    }
                }
            });
            let _ = workspace;
        })
        .detach();
    }
}

impl Item for MergeEditorView {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        let name = self
            .buffer
            .read(cx)
            .file()
            .map(|f| f.file_name(cx).to_string())
            .unwrap_or_else(|| "Merge".to_string());
        format!("{name} (Merge)").into()
    }

    fn tab_content(&self, params: TabContentParams, _window: &Window, cx: &App) -> AnyElement {
        Label::new(self.tab_content_text(params.detail.unwrap_or(0), cx))
            .color(params.text_color())
            .into_any_element()
    }

    fn to_item_events(event: &Self::Event, f: &mut dyn FnMut(ItemEvent)) {
        f(*event);
    }

    fn can_split(&self) -> bool {
        true
    }

    fn clone_on_split(
        &self,
        _workspace_id: Option<workspace::WorkspaceId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Task<Option<Entity<Self>>> {
        let buffer = self.buffer.clone();
        let project = self.project.clone();
        let workspace = self.workspace.clone();
        let view = cx.new(|cx| Self::new(buffer, project, workspace, window, cx));
        gpui::Task::ready(Some(view))
    }

    fn set_nav_history(
        &mut self,
        _nav_history: ItemNavHistory,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
    }
}

impl Render for MergeEditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let remaining = self.conflicts.len();
        let status_label: SharedString = if remaining == 0 {
            localization::localized_str!("All conflicts resolved").into()
        } else {
            localization::format_message(
                "{} conflicts remaining",
                &[("0", remaining.to_string())],
            )
            .into()
        };

        let active_idx = self.active_conflict_index;
        let current_conflict = self.conflicts.get(active_idx).cloned();

        v_flex()
            .size_full()
            .key_context("MergeEditorView")
            .track_focus(&self.focus_handle)
            .bg(cx.theme().colors().editor_background)
            // Top Toolbar (32px)
            .child(
                h_flex()
                    .w_full()
                    .h(px(32.))
                    .px_3()
                    .gap_2()
                    .justify_between()
                    .items_center()
                    .bg(cx.theme().colors().toolbar_background)
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                Label::new(status_label)
                                    .size(LabelSize::Small)
                                    .color(if remaining == 0 {
                                        Color::Success
                                    } else {
                                        Color::Warning
                                    }),
                            )
                            .when(remaining > 0, |this| {
                                this.child(
                                    IconButton::new("merge-prev", IconName::ArrowUp)
                                        .icon_size(IconSize::Small)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.navigate_conflict(-1, window, cx);
                                        }))
                                        .tooltip(Tooltip::text("Previous Conflict")),
                                )
                                .child(
                                    IconButton::new("merge-next", IconName::ArrowDown)
                                        .icon_size(IconSize::Small)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.navigate_conflict(1, window, cx);
                                        }))
                                        .tooltip(Tooltip::text("Next Conflict")),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .when(remaining > 0, |this| {
                                this.child(
                                    Button::new(
                                        "merge-accept-all-incoming",
                                        localization::localized_str!("Accept All Incoming"),
                                    )
                                    .style(ButtonStyle::Subtle)
                                    .label_size(LabelSize::Small)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_all(ConflictResolution::Incoming, cx);
                                    })),
                                )
                                .child(
                                    Button::new(
                                        "merge-accept-all-current",
                                        localization::localized_str!("Accept All Current"),
                                    )
                                    .style(ButtonStyle::Subtle)
                                    .label_size(LabelSize::Small)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_all(ConflictResolution::Current, cx);
                                    })),
                                )
                            })
                            .child(
                                Button::new(
                                    "merge-complete",
                                    localization::localized_str!("Complete Merge"),
                                )
                                .style(if remaining == 0 {
                                    ButtonStyle::Filled
                                } else {
                                    ButtonStyle::Outlined
                                })
                                .label_size(LabelSize::Small)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.complete_merge(window, cx);
                                })),
                            ),
                    ),
            )
            // Upper Half: Incoming (Left) | Current (Right)
            .child(
                h_flex()
                    .w_full()
                    .h_1_2()
                    .min_h_0()
                    .border_b_1()
                    .border_color(cx.theme().colors().border)
                    // Left: Incoming
                    .child(
                        v_flex()
                            .w_1_2()
                            .h_full()
                            .min_w_0()
                            .border_r_1()
                            .border_color(cx.theme().colors().border)
                            .child(
                                h_flex()
                                    .w_full()
                                    .h(px(26.))
                                    .px_2()
                                    .justify_between()
                                    .items_center()
                                    .bg(cx.theme().colors().surface_background)
                                    .border_b_1()
                                    .border_color(cx.theme().colors().border_variant)
                                    .child(
                                        Label::new(localization::localized_str!("Incoming"))
                                            .size(LabelSize::Small)
                                            .color(Color::Accent),
                                    )
                                    .when(current_conflict.is_some(), |this| {
                                        this.child(
                                            Button::new(
                                                "merge-accept-incoming",
                                                localization::localized_str!("Accept Incoming"),
                                            )
                                            .style(ButtonStyle::Subtle)
                                            .label_size(LabelSize::XSmall)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.apply_resolution_at(
                                                    active_idx,
                                                    ConflictResolution::Incoming,
                                                    cx,
                                                );
                                            })),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("merge-incoming-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_2()
                                    .child(
                                        Label::new(self.incoming_text.clone())
                                            .size(LabelSize::Small),
                                    ),
                            ),
                    )
                    // Right: Current
                    .child(
                        v_flex()
                            .w_1_2()
                            .h_full()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .w_full()
                                    .h(px(26.))
                                    .px_2()
                                    .justify_between()
                                    .items_center()
                                    .bg(cx.theme().colors().surface_background)
                                    .border_b_1()
                                    .border_color(cx.theme().colors().border_variant)
                                    .child(
                                        Label::new(localization::localized_str!("Current"))
                                            .size(LabelSize::Small)
                                            .color(Color::Success),
                                    )
                                    .when(current_conflict.is_some(), |this| {
                                        this.child(
                                            Button::new(
                                                "merge-accept-current",
                                                localization::localized_str!("Accept Current"),
                                            )
                                            .style(ButtonStyle::Subtle)
                                            .label_size(LabelSize::XSmall)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.apply_resolution_at(
                                                    active_idx,
                                                    ConflictResolution::Current,
                                                    cx,
                                                );
                                            })),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("merge-current-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .p_2()
                                    .child(
                                        Label::new(self.current_text.clone())
                                            .size(LabelSize::Small),
                                    ),
                            ),
                    ),
            )
            // Lower Half: Result (Editable native Zed Editor)
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(26.))
                            .px_2()
                            .justify_between()
                            .items_center()
                            .bg(cx.theme().colors().surface_background)
                            .border_b_1()
                            .border_color(cx.theme().colors().border_variant)
                            .child(
                                Label::new(localization::localized_str!("Result"))
                                    .size(LabelSize::Small),
                            )
                            .when(current_conflict.is_some(), |this| {
                                this.child(
                                    h_flex()
                                        .gap_1()
                                        .child(
                                            Button::new(
                                                "merge-accept-both-cur",
                                                localization::localized_str!("Accept Both"),
                                            )
                                            .style(ButtonStyle::Subtle)
                                            .label_size(LabelSize::XSmall)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.apply_resolution_at(
                                                    active_idx,
                                                    ConflictResolution::BothCurrentFirst,
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(Divider::vertical()),
                                )
                            }),
                    )
                    .child(div().flex_1().min_h_0().w_full().child(self.result_editor.clone())),
            )
    }
}
