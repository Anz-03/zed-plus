use std::collections::HashSet;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use editor::{Editor, EditorEvent};
use gpui::{
    Action, App, AsyncWindowContext, Context, Entity, EventEmitter, FocusHandle, Focusable,
    HighlightStyle, IntoElement, ListSizingBehavior, Pixels, StyledText, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, uniform_list,
};
use language::{Buffer, Point, ToOffset as _, ToPoint as _};
use project::search::{SearchQuery, SearchResult};
use project::{Project, ProjectPath};
use ui::{Divider, IconButtonShape, Tooltip, prelude::*};
use util::paths::{PathMatcher, PathStyle};
use workspace::dock::{DockPosition, Panel, PanelEvent};
use workspace::notifications::NotifyTaskExt as _;
use workspace::searchable::SearchableItemHandle as _;
use workspace::{DeploySearch, Workspace};

use crate::{
    FocusSearch, SearchOptions, ToggleCaseSensitive, ToggleRegex, ToggleReplace,
    ToggleSearchPanel, ToggleWholeWord,
};

const SEARCH_PANEL_KEY: &str = "SearchPanel";
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(220);

#[derive(Clone, Debug)]
struct MatchItem {
    line_number: u32,
    column: u32,
    line_text: SharedString,
    match_byte_range: Range<usize>,
    buffer_range: Range<usize>,
}

#[derive(Clone, Debug)]
struct FileMatchGroup {
    project_path: ProjectPath,
    file_name: SharedString,
    dir_path: SharedString,
    buffer: Entity<Buffer>,
    matches: Vec<MatchItem>,
}

#[derive(Clone, Debug)]
enum SearchListRow {
    FileHeader {
        group_ix: usize,
        collapsed: bool,
    },
    MatchLine {
        group_ix: usize,
        match_ix: usize,
    },
}

pub struct SearchPanel {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    focus_handle: FocusHandle,
    query_editor: Entity<Editor>,
    replace_editor: Entity<Editor>,
    include_editor: Entity<Editor>,
    exclude_editor: Entity<Editor>,
    options: SearchOptions,
    show_replace: bool,
    show_filters: bool,
    open_buffers_only: bool,
    is_searching: bool,
    groups: Vec<FileMatchGroup>,
    collapsed_paths: HashSet<ProjectPath>,
    dismissed_paths: HashSet<ProjectPath>,
    flat_rows: Vec<SearchListRow>,
    total_matches: usize,
    scroll_handle: UniformListScrollHandle,
    pending_search: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PanelEvent> for SearchPanel {}

impl Focusable for SearchPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SearchPanel {
    pub fn load(
        workspace: WeakEntity<Workspace>,
        cx: AsyncWindowContext,
    ) -> Task<Result<Entity<Self>>> {
        cx.spawn(async move |cx| {
            workspace.update_in(cx, |workspace, window, cx| {
                let panel = Self::new(workspace, window, cx);
                workspace.register_action(|workspace, _: &ToggleSearchPanel, window, cx| {
                    workspace.toggle_panel_focus::<SearchPanel>(window, cx);
                });
                panel
            })
        })
    }

    pub fn new(
        workspace: &Workspace,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Entity<Self> {
        let project = workspace.project().clone();
        let workspace_weak = workspace.weak_handle();

        cx.new(|cx| {
            let focus_handle = cx.focus_handle();
            let query_editor = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(localization::localized_str!("Search"), window, cx);
                editor
            });
            let replace_editor = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(localization::localized_str!("Replace"), window, cx);
                editor
            });
            let include_editor = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(
                    localization::localized_str!("Files to include"),
                    window,
                    cx,
                );
                editor
            });
            let exclude_editor = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(
                    localization::localized_str!("Files to exclude"),
                    window,
                    cx,
                );
                editor
            });

            let mut subscriptions = Vec::new();
            subscriptions.push(cx.subscribe_in(
                &query_editor,
                window,
                |this: &mut Self, _, event: &EditorEvent, window, cx| {
                    if matches!(event, EditorEvent::BufferEdited) {
                        this.schedule_search(true, window, cx);
                    }
                },
            ));
            subscriptions.push(cx.subscribe_in(
                &include_editor,
                window,
                |this: &mut Self, _, event: &EditorEvent, window, cx| {
                    if matches!(event, EditorEvent::BufferEdited) {
                        this.schedule_search(true, window, cx);
                    }
                },
            ));
            subscriptions.push(cx.subscribe_in(
                &exclude_editor,
                window,
                |this: &mut Self, _, event: &EditorEvent, window, cx| {
                    if matches!(event, EditorEvent::BufferEdited) {
                        this.schedule_search(true, window, cx);
                    }
                },
            ));

            Self {
                workspace: workspace_weak,
                project,
                focus_handle,
                query_editor,
                replace_editor,
                include_editor,
                exclude_editor,
                options: SearchOptions::NONE,
                show_replace: false,
                show_filters: false,
                open_buffers_only: false,
                is_searching: false,
                groups: Vec::new(),
                collapsed_paths: HashSet::new(),
                dismissed_paths: HashSet::new(),
                flat_rows: Vec::new(),
                total_matches: 0,
                scroll_handle: UniformListScrollHandle::new(),
                pending_search: None,
                _subscriptions: subscriptions,
            }
        })
    }

    fn rebuild_flat_rows(&mut self) {
        self.flat_rows.clear();
        self.total_matches = 0;
        for (group_ix, group) in self.groups.iter().enumerate() {
            if self.dismissed_paths.contains(&group.project_path) {
                continue;
            }
            self.total_matches += group.matches.len();
            let collapsed = self.collapsed_paths.contains(&group.project_path);
            self.flat_rows.push(SearchListRow::FileHeader {
                group_ix,
                collapsed,
            });
            if !collapsed {
                for match_ix in 0..group.matches.len() {
                    self.flat_rows
                        .push(SearchListRow::MatchLine { group_ix, match_ix });
                }
            }
        }
    }

    fn build_query(&self, cx: &App) -> Option<SearchQuery> {
        let query_text = self.query_editor.read(cx).text(cx);
        if query_text.is_empty() {
            return None;
        }
        let include_text = self.include_editor.read(cx).text(cx);
        let exclude_text = self.exclude_editor.read(cx).text(cx);
        let path_style = self.project.read(cx).path_style(cx);

        let files_to_include = parse_path_matcher(&include_text, path_style);
        let files_to_exclude = parse_path_matcher(&exclude_text, path_style);
        let case_sensitive = self.options.contains(SearchOptions::CASE_SENSITIVE);
        let whole_word = self.options.contains(SearchOptions::WHOLE_WORD);
        let include_ignored = self.options.contains(SearchOptions::INCLUDE_IGNORED);
        let one_match_per_line = false;

        let buffers = if self.open_buffers_only {
            self.workspace.upgrade().map(|ws| {
                ws.read(cx)
                    .items_of_type::<Editor>(cx)
                    .flat_map(|editor| editor.read(cx).buffer().read(cx).all_buffers())
                    .collect::<Vec<_>>()
            })
        } else {
            None
        };

        let result = if self.options.contains(SearchOptions::REGEX) {
            SearchQuery::regex(
                query_text,
                whole_word,
                case_sensitive,
                include_ignored,
                one_match_per_line,
                files_to_include,
                files_to_exclude,
                false,
                buffers,
            )
        } else {
            SearchQuery::text(
                query_text,
                whole_word,
                case_sensitive,
                include_ignored,
                files_to_include,
                files_to_exclude,
                false,
                buffers,
            )
        };
        result.ok()
    }

    fn schedule_search(&mut self, debounce: bool, window: &mut Window, cx: &mut Context<Self>) {
        let query_text = self.query_editor.read(cx).text(cx);
        if query_text.is_empty() {
            self.pending_search = None;
            self.is_searching = false;
            self.groups.clear();
            self.dismissed_paths.clear();
            self.rebuild_flat_rows();
            cx.notify();
            return;
        }

        self.is_searching = true;
        cx.notify();

        let project = self.project.clone();
        self.pending_search = Some(cx.spawn_in(window, async move |this, cx| {
            if debounce {
                cx.background_executor().timer(SEARCH_DEBOUNCE).await;
            }
            let Some(query) = this.read_with(cx, |this, cx| this.build_query(cx)).ok().flatten()
            else {
                let _ = this.update(cx, |this, cx| {
                    this.is_searching = false;
                    cx.notify();
                });
                return;
            };

            let results = project.update(cx, |project, cx| project.search(query, cx));
            let _search_task = results.task_handle;
            let results_rx = results.rx;
            let mut new_groups: Vec<FileMatchGroup> = Vec::new();
            while let Ok(result) = results_rx.recv().await {
                if let SearchResult::Buffer { buffer, ranges } = result {
                    if ranges.is_empty() {
                        continue;
                    }
                    let group_opt = cx
                        .update(|_window, cx| {
                            let buf = buffer.read(cx);
                            let file = buf.file()?;
                            let project_path = ProjectPath {
                                worktree_id: file.worktree_id(cx),
                                path: file.path().clone(),
                            };
                            let rel_str = file.path().as_unix_str();
                            let (dir_part, file_part) = match rel_str.rsplit_once('/') {
                                Some((d, f)) => (d.to_string(), f.to_string()),
                                None => (String::new(), rel_str.to_string()),
                            };
                            let snapshot = buf.snapshot();
                            let mut matches = Vec::with_capacity(ranges.len());
                            for range in ranges {
                                let start_offset = range.start.to_offset(&snapshot);
                                let end_offset = range.end.to_offset(&snapshot);
                                let start_point = range.start.to_point(&snapshot);
                                let line_start = snapshot.point_to_offset(Point::new(start_point.row, 0));
                                let line_len = snapshot.line_len(start_point.row);
                                let line_end = snapshot.point_to_offset(Point::new(start_point.row, line_len));
                                let raw_line: String =
                                    snapshot.text_for_range(line_start..line_end).collect();
                                let trimmed = raw_line.trim_start();
                                let trim_delta = raw_line.len() - trimmed.len();
                                let rel_start = start_offset.saturating_sub(line_start + trim_delta);
                                let rel_end = end_offset
                                    .saturating_sub(line_start + trim_delta)
                                    .min(trimmed.len());
                                matches.push(MatchItem {
                                    line_number: start_point.row + 1,
                                    column: start_point.column,
                                    line_text: trimmed.to_string().into(),
                                    match_byte_range: rel_start..rel_end,
                                    buffer_range: start_offset..end_offset,
                                });
                            }
                            Some(FileMatchGroup {
                                project_path,
                                file_name: file_part.into(),
                                dir_path: dir_part.into(),
                                buffer: buffer.clone(),
                                matches,
                            })
                        })
                        .ok()
                        .flatten();

                    if let Some(group) = group_opt {
                        new_groups.push(group);
                    }
                }
            }

            let _ = this.update(cx, |this, cx| {
                this.groups = new_groups;
                this.dismissed_paths.clear();
                this.is_searching = false;
                this.rebuild_flat_rows();
                cx.notify();
            });
        }));
    }

    fn toggle_option(&mut self, flag: SearchOptions, window: &mut Window, cx: &mut Context<Self>) {
        self.options.toggle(flag);
        self.schedule_search(false, window, cx);
    }

    fn replace_all_matches(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let replacement = self.replace_editor.read(cx).text(cx);
        let groups: Vec<FileMatchGroup> = self
            .groups
            .iter()
            .filter(|g| !self.dismissed_paths.contains(&g.project_path))
            .cloned()
            .collect();

        for group in groups {
            let edits: Vec<(Range<usize>, Arc<str>)> = group
                .matches
                .iter()
                .map(|m| (m.buffer_range.clone(), Arc::from(replacement.as_str())))
                .collect();
            group.buffer.update(cx, |buffer, cx| {
                buffer.edit(edits, None, cx);
            });
        }
        self.schedule_search(false, window, cx);
    }

    fn open_match(
        &mut self,
        group_ix: usize,
        match_ix: usize,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = self.groups.get(group_ix) else {
            return;
        };
        let Some(item) = group.matches.get(match_ix) else {
            return;
        };
        let project_path = group.project_path.clone();
        let target_point = Point::new(item.line_number.saturating_sub(1), item.column);
        let workspace = self.workspace.clone();

        cx.spawn_in(window, async move |_, cx| {
            let open_task = workspace.update_in(cx, |workspace, window, cx| {
                workspace.open_path_preview(project_path, None, true, true, preview, window, cx)
            })?;
            if let Ok(item_handle) = open_task.await {
                if let Some(editor) = item_handle.downcast::<Editor>() {
                    let _ = editor.update_in(cx, |editor, window, cx| {
                        let snapshot = editor.buffer().read(cx).snapshot(cx);
                        let mb_point = multi_buffer::MultiBufferPoint::new(
                            target_point.row,
                            target_point.column,
                        );
                        let clamped = snapshot.clip_point(mb_point, language::Bias::Left);
                        editor.change_selections(Default::default(), window, cx, |s| {
                            s.select_ranges([clamped..clamped]);
                        });
                        editor.request_autoscroll(editor::scroll::Autoscroll::center(), cx);
                    });
                }
            }
            anyhow::Ok(())
        })
        .detach_and_notify_err(self.workspace.clone(), window, cx);
    }

    pub fn deploy_search(
        workspace: &mut Workspace,
        action: &DeploySearch,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> bool {
        let Some(panel) = workspace.panel::<SearchPanel>(cx) else {
            return false;
        };

        let query_seed = workspace.active_item(cx).and_then(|item| {
            if let Some(buffer_search_query) =
                crate::project_search::buffer_search_query(workspace, item.as_ref(), cx)
            {
                return Some(buffer_search_query.as_str().to_string());
            }
            let editor = item.act_as::<Editor>(cx)?;
            let query = editor.query_suggestion(None, window, cx);
            if query.is_empty() { None } else { Some(query) }
        });

        workspace.focus_panel::<SearchPanel>(window, cx);

        panel.update(cx, |this, cx| {
            if action.replace_enabled {
                this.show_replace = true;
            }
            if let Some(regex) = action.regex {
                this.options.set(SearchOptions::REGEX, regex);
            }
            if let Some(case_sensitive) = action.case_sensitive {
                this.options
                    .set(SearchOptions::CASE_SENSITIVE, case_sensitive);
            }
            if let Some(whole_word) = action.whole_word {
                this.options.set(SearchOptions::WHOLE_WORD, whole_word);
            }
            if let Some(include_ignored) = action.include_ignored {
                this.options
                    .set(SearchOptions::INCLUDE_IGNORED, include_ignored);
            }
            if let Some(included_files) = action.included_files.as_deref() {
                this.show_filters = true;
                this.include_editor.update(cx, |editor, cx| {
                    editor.set_text(included_files, window, cx);
                });
            }
            if let Some(excluded_files) = action.excluded_files.as_deref() {
                this.show_filters = true;
                this.exclude_editor.update(cx, |editor, cx| {
                    editor.set_text(excluded_files, window, cx);
                });
            }

            let effective_query = action
                .query
                .as_deref()
                .filter(|q| !q.is_empty())
                .map(|q| q.to_string())
                .or(query_seed);

            if let Some(query) = effective_query {
                this.query_editor.update(cx, |editor, cx| {
                    editor.set_text(query, window, cx);
                });
            }

            this.query_editor.update(cx, |editor, cx| {
                editor.select_all(&editor::actions::SelectAll, window, cx);
            });

            let has_query = !this.query_editor.read(cx).text(cx).is_empty();
            if action.replace_enabled && has_query {
                this.replace_editor.update(cx, |editor, cx| {
                    editor.select_all(&editor::actions::SelectAll, window, cx);
                });
                let focus = this.replace_editor.focus_handle(cx);
                window.focus(&focus, cx);
            } else {
                let focus = this.query_editor.focus_handle(cx);
                window.focus(&focus, cx);
            }

            if has_query {
                this.schedule_search(false, window, cx);
            } else {
                cx.notify();
            }
        });

        true
    }

    pub fn deploy_search_in_directory(
        workspace: &mut Workspace,
        directory: String,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> bool {
        let Some(panel) = workspace.panel::<SearchPanel>(cx) else {
            return false;
        };

        workspace.focus_panel::<SearchPanel>(window, cx);

        panel.update(cx, |this, cx| {
            this.show_filters = true;
            this.include_editor.update(cx, |editor, cx| {
                editor.set_text(directory, window, cx);
            });
            this.query_editor.update(cx, |editor, cx| {
                editor.select_all(&editor::actions::SelectAll, window, cx);
            });
            let focus = this.query_editor.focus_handle(cx);
            window.focus(&focus, cx);
            if !this.query_editor.read(cx).text(cx).is_empty() {
                this.schedule_search(false, window, cx);
            } else {
                cx.notify();
            }
        });

        true
    }

    fn toggle_collapse_all(&mut self, cx: &mut Context<Self>) {
        if self.collapsed_paths.len() < self.groups.len() {
            for g in &self.groups {
                self.collapsed_paths.insert(g.project_path.clone());
            }
        } else {
            self.collapsed_paths.clear();
        }
        self.rebuild_flat_rows();
        cx.notify();
    }
}

fn parse_path_matcher(input: &str, path_style: PathStyle) -> PathMatcher {
    let sources: Vec<String> = input
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if sources.is_empty() {
        PathMatcher::default()
    } else {
        PathMatcher::new(sources, path_style).unwrap_or_default()
    }
}

impl Panel for SearchPanel {
    fn persistent_name() -> &'static str {
        "Search Panel"
    }

    fn panel_key() -> &'static str {
        SEARCH_PANEL_KEY
    }

    fn activation_focus_handle(&self, cx: &App) -> FocusHandle {
        self.query_editor.focus_handle(cx)
    }

    fn position(&self, _window: &Window, _cx: &App) -> DockPosition {
        DockPosition::Left
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        matches!(position, DockPosition::Left | DockPosition::Right)
    }

    fn set_position(
        &mut self,
        _position: DockPosition,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
    }

    fn default_size(&self, _window: &Window, _cx: &App) -> Pixels {
        px(300.)
    }

    fn icon(&self, _window: &Window, _cx: &App) -> Option<IconName> {
        Some(IconName::MagnifyingGlass)
    }

    fn icon_tooltip(&self, _window: &Window, _cx: &App) -> Option<&'static str> {
        Some(localization::localized_str!("Search"))
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleSearchPanel)
    }

    fn activation_priority(&self) -> u32 {
        2
    }
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let visible_files = self
            .groups
            .iter()
            .filter(|g| !self.dismissed_paths.contains(&g.project_path))
            .count();
        let all_collapsed = !self.groups.is_empty() && self.collapsed_paths.len() >= visible_files;

        let case_active = self.options.contains(SearchOptions::CASE_SENSITIVE);
        let word_active = self.options.contains(SearchOptions::WHOLE_WORD);
        let regex_active = self.options.contains(SearchOptions::REGEX);

        let query_focused = self.query_editor.focus_handle(cx).is_focused(window);
        let replace_focused = self.replace_editor.focus_handle(cx).is_focused(window);
        let include_focused = self.include_editor.focus_handle(cx).is_focused(window);
        let exclude_focused = self.exclude_editor.focus_handle(cx).is_focused(window);

        let summary_text: SharedString = if self.is_searching {
            localization::localized_str!("Searching...").into()
        } else if self.query_editor.read(cx).text(cx).is_empty() {
            "".into()
        } else {
            let base = localization::format_message(
                "{} results in {} files",
                &[
                    ("0", self.total_matches.to_string()),
                    ("1", visible_files.to_string()),
                ],
            );
            if self.total_matches >= 1000 {
                format!("{base} · 结果较多，建议缩小搜索范围").into()
            } else {
                base.into()
            }
        };

        v_flex()
            .size_full()
            .key_context("SearchPanel")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &ToggleCaseSensitive, window, cx| {
                this.toggle_option(SearchOptions::CASE_SENSITIVE, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleWholeWord, window, cx| {
                this.toggle_option(SearchOptions::WHOLE_WORD, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleRegex, window, cx| {
                this.toggle_option(SearchOptions::REGEX, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleReplace, _window, cx| {
                this.show_replace = !this.show_replace;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                this.query_editor.update(cx, |editor, cx| {
                    editor.select_all(&editor::actions::SelectAll, window, cx);
                });
                let focus = this.query_editor.focus_handle(cx);
                window.focus(&focus, cx);
            }))
            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                this.schedule_search(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &menu::Cancel, window, cx| {
                if let Some(workspace) = this.workspace.upgrade() {
                    workspace.update(cx, |workspace, cx| {
                        let pane_focus = workspace.active_pane().read(cx).focus_handle(cx);
                        window.focus(&pane_focus, cx);
                    });
                }
            }))
            .bg(cx.theme().colors().panel_background)
            // Panel header
            .child(
                h_flex()
                    .w_full()
                    .h(px(32.))
                    .px_3()
                    .justify_between()
                    .items_center()
                    .child(
                        Label::new(localization::localized_str!("Search"))
                            .size(LabelSize::Small)
                            .weight(gpui::FontWeight::MEDIUM),
                    )
                    .child(
                        h_flex()
                            .gap_0p5()
                            .child(
                                IconButton::new("search-panel-refresh", IconName::RotateCcw)
                                    .icon_size(IconSize::XSmall)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.schedule_search(false, window, cx);
                                    }))
                                    .tooltip(Tooltip::text(localization::localized_str!("Refresh"))),
                            )
                            .child(
                                IconButton::new(
                                    "search-panel-collapse-all",
                                    if all_collapsed {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronUp
                                    },
                                )
                                .icon_size(IconSize::XSmall)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_collapse_all(cx);
                                }))
                                .tooltip(Tooltip::text(localization::localized_str!(
                                    "Collapse All"
                                ))),
                            ),
                    ),
            )
            // Search & Replace input section
            .child(
                v_flex()
                    .w_full()
                    .px_2()
                    .pb_2()
                    .gap_1p5()
                    // Query row
                    .child(
                        h_flex()
                            .w_full()
                            .gap_1()
                            .items_center()
                            .child(
                                IconButton::new(
                                    "search-panel-toggle-replace",
                                    if self.show_replace {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    },
                                )
                                .icon_size(IconSize::XSmall)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_replace = !this.show_replace;
                                    cx.notify();
                                })),
                            )
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .bg(cx.theme().colors().editor_background)
                                    .border_1()
                                    .border_color(if query_focused {
                                        cx.theme().colors().border_focused
                                    } else {
                                        cx.theme().colors().border_variant
                                    })
                                    .items_center()
                                    .child(div().flex_1().min_w_0().child(self.query_editor.clone()))
                                    .child(
                                        IconButton::new("sp-case", IconName::CaseSensitive)
                                            .icon_size(IconSize::XSmall)
                                            .shape(IconButtonShape::Square)
                                            .toggle_state(case_active)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_option(
                                                    SearchOptions::CASE_SENSITIVE,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .tooltip(Tooltip::text(localization::localized_str!(
                                                "Match Case"
                                            ))),
                                    )
                                    .child(
                                        IconButton::new("sp-word", IconName::WholeWord)
                                            .icon_size(IconSize::XSmall)
                                            .shape(IconButtonShape::Square)
                                            .toggle_state(word_active)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_option(
                                                    SearchOptions::WHOLE_WORD,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .tooltip(Tooltip::text(localization::localized_str!(
                                                "Match Whole Word"
                                            ))),
                                    )
                                    .child(
                                        IconButton::new("sp-regex", IconName::Regex)
                                            .icon_size(IconSize::XSmall)
                                            .shape(IconButtonShape::Square)
                                            .toggle_state(regex_active)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.toggle_option(
                                                    SearchOptions::REGEX,
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .tooltip(Tooltip::text(localization::localized_str!(
                                                "Use Regular Expression"
                                            ))),
                                    ),
                            )
                            .child(
                                IconButton::new("search-panel-toggle-filters", IconName::Ellipsis)
                                    .icon_size(IconSize::XSmall)
                                    .toggle_state(self.show_filters)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_filters = !this.show_filters;
                                        cx.notify();
                                    }))
                                    .tooltip(Tooltip::text(localization::localized_str!(
                                        "Files to include"
                                    ))),
                            ),
                    )
                    // Replace row
                    .when(self.show_replace, |this| {
                        this.child(
                            h_flex()
                                .w_full()
                                .pl_5()
                                .gap_1()
                                .items_center()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(cx.theme().colors().editor_background)
                                        .border_1()
                                        .border_color(if replace_focused {
                                            cx.theme().colors().border_focused
                                        } else {
                                            cx.theme().colors().border_variant
                                        })
                                        .child(self.replace_editor.clone()),
                                )
                                .child(
                                    IconButton::new("sp-replace-all", IconName::ReplaceAll)
                                        .icon_size(IconSize::Small)
                                        .disabled(self.total_matches == 0)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.replace_all_matches(window, cx);
                                        }))
                                        .tooltip(Tooltip::text(localization::localized_str!(
                                            "Replace All"
                                        ))),
                                ),
                        )
                    })
                    // Include / Exclude filters
                    .when(self.show_filters, |this| {
                        this.child(
                            v_flex()
                                .w_full()
                                .pl_5()
                                .gap_1()
                                .child(
                                    div()
                                        .w_full()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(cx.theme().colors().editor_background)
                                        .border_1()
                                        .border_color(if include_focused {
                                            cx.theme().colors().border_focused
                                        } else {
                                            cx.theme().colors().border_variant
                                        })
                                        .child(self.include_editor.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .bg(cx.theme().colors().editor_background)
                                        .border_1()
                                        .border_color(if exclude_focused {
                                            cx.theme().colors().border_focused
                                        } else {
                                            cx.theme().colors().border_variant
                                        })
                                        .child(self.exclude_editor.clone()),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .items_center()
                                        .child(
                                            IconButton::new(
                                                "sp-open-only",
                                                IconName::File,
                                            )
                                            .icon_size(IconSize::XSmall)
                                            .toggle_state(self.open_buffers_only)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_buffers_only = !this.open_buffers_only;
                                                this.schedule_search(false, window, cx);
                                            })),
                                        )
                                        .child(
                                            Label::new(localization::localized_str!(
                                                "Search only in open editors"
                                            ))
                                            .size(LabelSize::XSmall)
                                            .color(Color::Muted),
                                        ),
                                ),
                        )
                    }),
            )
            // Summary row
            .when(!summary_text.is_empty(), |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .h(px(24.))
                        .px_2()
                        .items_center()
                        .child(
                            Label::new(summary_text)
                                .size(LabelSize::XSmall)
                                .color(Color::Muted),
                        ),
                )
            })
            // Virtualized Results list
            .child(
                div().flex_1().min_h_0().w_full().child(
                    uniform_list(
                        "search-panel-results",
                        self.flat_rows.len(),
                        cx.processor(|this, range: Range<usize>, _window, cx| {
                            range
                                .map(|row_ix| {
                                    let row = &this.flat_rows[row_ix];
                                    match row {
                                        SearchListRow::FileHeader {
                                            group_ix,
                                            collapsed,
                                        } => {
                                            let group = &this.groups[*group_ix];
                                            let project_path = group.project_path.clone();
                                            let dismiss_path = group.project_path.clone();
                                            let count = group.matches.len().to_string();
                                            h_flex()
                                                .id(("sp-file", row_ix))
                                                .group("sp-file-row")
                                                .w_full()
                                                .h(px(22.))
                                                .px_2()
                                                .gap_1()
                                                .items_center()
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    s.bg(cx.theme().colors().ghost_element_hover)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if !this.collapsed_paths.remove(&project_path) {
                                                        this.collapsed_paths
                                                            .insert(project_path.clone());
                                                    }
                                                    this.rebuild_flat_rows();
                                                    cx.notify();
                                                }))
                                                .child(
                                                    Icon::new(if *collapsed {
                                                        IconName::ChevronRight
                                                    } else {
                                                        IconName::ChevronDown
                                                    })
                                                    .size(IconSize::XSmall)
                                                    .color(Color::Muted),
                                                )
                                                .child(
                                                    Label::new(group.file_name.clone())
                                                        .size(LabelSize::Small)
                                                        .single_line(),
                                                )
                                                .when(!group.dir_path.is_empty(), |el| {
                                                    el.child(
                                                        div().flex_1().min_w_0().overflow_hidden().child(
                                                            Label::new(group.dir_path.clone())
                                                                .size(LabelSize::XSmall)
                                                                .color(Color::Muted)
                                                                .single_line()
                                                                .truncate(),
                                                        ),
                                                    )
                                                })
                                                .when(group.dir_path.is_empty(), |el| {
                                                    el.child(div().flex_1())
                                                })
                                                .child(
                                                    Label::new(count)
                                                        .size(LabelSize::XSmall)
                                                        .color(Color::Muted),
                                                )
                                                .child(
                                                    div().visible_on_hover("sp-file-row").child(
                                                        IconButton::new(
                                                            ("sp-dismiss-file", row_ix),
                                                            IconName::Close,
                                                        )
                                                        .icon_size(IconSize::XSmall)
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                this.dismissed_paths
                                                                    .insert(dismiss_path.clone());
                                                                this.rebuild_flat_rows();
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .tooltip(Tooltip::text(
                                                            localization::localized_str!(
                                                                "Dismiss Result"
                                                            ),
                                                        )),
                                                    ),
                                                )
                                                .into_any_element()
                                        }
                                        SearchListRow::MatchLine { group_ix, match_ix } => {
                                            let group_ix = *group_ix;
                                            let match_ix = *match_ix;
                                            let item = &this.groups[group_ix].matches[match_ix];
                                            h_flex()
                                                .id(("sp-match", row_ix))
                                                .w_full()
                                                .h(px(22.))
                                                .pl_5()
                                                .pr_2()
                                                .gap_1p5()
                                                .items_center()
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    s.bg(cx.theme().colors().ghost_element_hover)
                                                })
                                                .on_click(cx.listener(
                                                    move |this, event: &gpui::ClickEvent, window, cx| {
                                                        let preview = event.click_count() < 2;
                                                        this.open_match(
                                                            group_ix, match_ix, preview, window, cx,
                                                        );
                                                    },
                                                ))
                                                .child(Divider::vertical())
                                                .child(
                                                    Label::new(item.line_number.to_string())
                                                        .size(LabelSize::XSmall)
                                                        .color(Color::Muted),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .text_ui_xs(cx)
                                                        .whitespace_nowrap()
                                                        .truncate()
                                                        .child({
                                                            let text = item.line_text.clone();
                                                            let range =
                                                                item.match_byte_range.clone();
                                                            if range.start < range.end
                                                                && range.end <= text.len()
                                                                && text.is_char_boundary(range.start)
                                                                && text.is_char_boundary(range.end)
                                                            {
                                                                StyledText::new(text)
                                                                    .with_highlights([(
                                                                        range,
                                                                        HighlightStyle {
                                                                            background_color: Some(
                                                                                cx.theme()
                                                                                    .colors()
                                                                                    .search_match_background,
                                                                            ),
                                                                            ..Default::default()
                                                                        },
                                                                    )])
                                                                    .into_any_element()
                                                            } else {
                                                                Label::new(text)
                                                                    .size(LabelSize::XSmall)
                                                                    .single_line()
                                                                    .truncate()
                                                                    .into_any_element()
                                                            }
                                                        }),
                                                )
                                                .into_any_element()
                                        }
                                    }
                                })
                                .collect()
                        }),
                    )
                    .with_sizing_behavior(ListSizingBehavior::Infer)
                    .track_scroll(&self.scroll_handle)
                    .size_full(),
                ),
            )
    }
}
