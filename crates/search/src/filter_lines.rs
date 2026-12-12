use std::{
    any::TypeId,
    ops::Range,
    time::Duration,
};

use editor::{
    Editor, EditorElement, EditorEvent, EditorStyle, HighlightKey, SelectionEffects, ToPoint,
    scroll::Autoscroll,
};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Task, TextStyle,
    WeakEntity, Window, px,
};
use language::{Buffer, BufferEvent, BufferSnapshot, Point};
use menu::Confirm;
use multi_buffer::{MultiBuffer, PathKey};
use project::Project;
use regex::RegexBuilder;
use settings::Settings;
use text::BufferId;
use theme_settings::ThemeSettings;
use ui::{
    Button, ButtonStyle, IconButton, IconButtonShape, IconName, Label, LabelSize, Tooltip,
    h_flex, prelude::*, v_flex,
};
use workspace::{
    Item, Workspace,
    item::{ItemEvent, TabContentParams},
};

use crate::{FilterLinesByKeyword, SearchOptions};

const QUERY_DEBOUNCE: Duration = Duration::from_millis(150);
const BUFFER_EDIT_DEBOUNCE: Duration = Duration::from_millis(300);
const MAX_EXCERPTS: usize = 10_000;
const MAX_HIGHLIGHTS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilterMatchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
    pub invert_match: bool,
    pub context_lines: u32,
}

impl Default for FilterMatchOptions {
    fn default() -> Self {
        Self {
            case_sensitive: false,
            whole_word: false,
            use_regex: false,
            invert_match: false,
            context_lines: 0,
        }
    }
}

impl From<SearchOptions> for FilterMatchOptions {
    fn from(options: SearchOptions) -> Self {
        Self {
            case_sensitive: options.contains(SearchOptions::CASE_SENSITIVE),
            whole_word: options.contains(SearchOptions::WHOLE_WORD),
            use_regex: options.contains(SearchOptions::REGEX),
            invert_match: false,
            context_lines: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterComputationResult {
    pub matched_line_count: usize,
    pub total_line_count: usize,
    pub merged_line_ranges: Vec<Range<u32>>,
    pub highlight_ranges: Vec<Range<Point>>,
    pub truncated: bool,
}

pub fn compute_filtered_lines(
    snapshot: &BufferSnapshot,
    query: &str,
    options: FilterMatchOptions,
) -> Result<FilterComputationResult, String> {
    let total_lines = if snapshot.is_empty() {
        0
    } else {
        snapshot.max_point().row + 1
    };

    if query.is_empty() || total_lines == 0 {
        return Ok(FilterComputationResult {
            matched_line_count: 0,
            total_line_count: total_lines as usize,
            merged_line_ranges: Vec::new(),
            highlight_ranges: Vec::new(),
            truncated: false,
        });
    }

    let pattern = if options.use_regex {
        if options.whole_word {
            format!(r"\b(?:{})\b", query)
        } else {
            query.to_string()
        }
    } else {
        let escaped = regex::escape(query);
        if options.whole_word {
            format!(r"\b{}\b", escaped)
        } else {
            escaped
        }
    };

    let regex = RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .build()
        .map_err(|err| err.to_string())?;

    let mut matched_rows = Vec::new();
    let mut highlight_ranges = Vec::new();

    for row in 0..total_lines {
        let line_len = snapshot.line_len(row);
        let line_text: String = snapshot
            .text_for_range(Point::new(row, 0)..Point::new(row, line_len))
            .collect();

        let mut row_matched = false;
        if options.invert_match {
            row_matched = !regex.is_match(&line_text);
        } else {
            for mat in regex.find_iter(&line_text) {
                row_matched = true;
                if highlight_ranges.len() < MAX_HIGHLIGHTS {
                    highlight_ranges.push(
                        Point::new(row, mat.start() as u32)..Point::new(row, mat.end() as u32),
                    );
                }
            }
        }

        if row_matched {
            matched_rows.push(row);
        }
    }

    let matched_line_count = matched_rows.len();
    let mut merged_line_ranges: Vec<Range<u32>> = Vec::new();
    let max_row_inclusive = total_lines.saturating_sub(1);

    for row in matched_rows {
        let start = row.saturating_sub(options.context_lines);
        let end_inclusive = (row.saturating_add(options.context_lines)).min(max_row_inclusive);
        let end_exclusive = end_inclusive + 1;

        if let Some(last) = merged_line_ranges.last_mut() {
            if start <= last.end {
                last.end = last.end.max(end_exclusive);
                continue;
            }
        }
        merged_line_ranges.push(start..end_exclusive);
    }

    let truncated = merged_line_ranges.len() > MAX_EXCERPTS;
    if truncated {
        merged_line_ranges.truncate(MAX_EXCERPTS);
    }

    Ok(FilterComputationResult {
        matched_line_count,
        total_line_count: total_lines as usize,
        merged_line_ranges,
        highlight_ranges,
        truncated,
    })
}

#[derive(Default)]
struct PendingFilterQuery(Option<(String, SearchOptions)>);

impl gpui::Global for PendingFilterQuery {}

pub(crate) fn set_pending_filter_query(
    query: String,
    options: SearchOptions,
    cx: &mut App,
) {
    cx.set_global(PendingFilterQuery(Some((query, options))));
}

pub fn init(cx: &mut App) {
    cx.set_global(PendingFilterQuery::default());
    cx.observe_new(|workspace: &mut Workspace, _, _| {
        workspace.register_action(|workspace, _: &FilterLinesByKeyword, window, cx| {
            let pending = cx
                .try_global::<PendingFilterQuery>()
                .and_then(|g| g.0.clone());
            cx.set_global(PendingFilterQuery::default());

            let Some(editor) = workspace.active_item_as::<Editor>(cx) else {
                return;
            };
            let Some(buffer) = editor.read(cx).active_buffer(cx) else {
                return;
            };
            let (initial_query, initial_options) = match pending {
                Some((query, options)) => (Some(query), options),
                None => (None, SearchOptions::NONE),
            };
            FilterLinesView::open(
                workspace,
                Some(editor),
                buffer,
                initial_query,
                initial_options,
                window,
                cx,
            );
        });
    })
    .detach();
}

pub struct FilterLinesView {
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    source_buffer: Entity<Buffer>,
    source_editor: Option<WeakEntity<Editor>>,
    multi_buffer: Entity<MultiBuffer>,
    results_editor: Entity<Editor>,
    query_editor: Entity<Editor>,
    options: FilterMatchOptions,
    matched_line_count: usize,
    total_line_count: usize,
    truncated_excerpts: bool,
    query_error: Option<String>,
    filter_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    focus_handle: FocusHandle,
}

impl EventEmitter<ItemEvent> for FilterLinesView {}

impl Focusable for FilterLinesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl FilterLinesView {
    pub fn open(
        workspace: &mut Workspace,
        source_editor: Option<Entity<Editor>>,
        source_buffer: Entity<Buffer>,
        initial_query: Option<String>,
        initial_options: SearchOptions,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        let project = workspace.project().clone();
        let workspace_weak = workspace.weak_handle();
        let view = cx.new(|cx| {
            Self::new(
                workspace_weak,
                project,
                source_buffer,
                source_editor.as_ref().map(|e| e.downgrade()),
                initial_query,
                FilterMatchOptions::from(initial_options),
                window,
                cx,
            )
        });
        workspace.add_item_to_active_pane(Box::new(view.clone()), None, true, window, cx);
        view.update(cx, |this, cx| {
            window.focus(&this.query_editor.focus_handle(cx), cx);
        });
    }

    pub fn new(
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        source_buffer: Entity<Buffer>,
        source_editor: Option<WeakEntity<Editor>>,
        initial_query: Option<String>,
        options: FilterMatchOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let multi_buffer = cx.new(|cx| {
            MultiBuffer::new(source_buffer.read(cx).capability())
        });
        let results_editor = cx.new(|cx| {
            Editor::for_multibuffer(multi_buffer.clone(), Some(project.clone()), window, cx)
        });
        let query_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(
                localization::localized_str!("Filter Lines by Keyword"),
                window,
                cx,
            );
            if let Some(query) = initial_query.as_deref() {
                if !query.is_empty() {
                    editor.set_text(query, window, cx);
                }
            }
            editor
        });

        let focus_handle = cx.focus_handle();

        let query_sub = cx.subscribe_in(
            &query_editor,
            window,
            |this, _, event: &EditorEvent, window, cx| {
                if matches!(event, EditorEvent::BufferEdited) {
                    this.schedule_filter(QUERY_DEBOUNCE, window, cx);
                }
            },
        );

        let buffer_sub = cx.subscribe_in(
            &source_buffer,
            window,
            |this, _, event: &BufferEvent, window, cx| {
                if matches!(event, BufferEvent::Edited { .. }) {
                    this.schedule_filter(BUFFER_EDIT_DEBOUNCE, window, cx);
                }
            },
        );

        let results_sub = cx.subscribe_in(
            &results_editor,
            window,
            |_this, _, event: &EditorEvent, _window, cx| {
                if matches!(event, EditorEvent::Edited { .. }) {
                    cx.notify();
                }
            },
        );

        let total_line_count = {
            let snapshot = source_buffer.read(cx).snapshot();
            if snapshot.is_empty() {
                0
            } else {
                (snapshot.max_point().row + 1) as usize
            }
        };

        let mut this = Self {
            workspace,
            project,
            source_buffer,
            source_editor,
            multi_buffer,
            results_editor,
            query_editor,
            options,
            matched_line_count: 0,
            total_line_count,
            truncated_excerpts: false,
            query_error: None,
            filter_task: None,
            _subscriptions: vec![query_sub, buffer_sub, results_sub],
            focus_handle,
        };

        if initial_query.is_some_and(|q| !q.is_empty()) {
            this.run_filter(window, cx);
        }

        this
    }

    fn schedule_filter(&mut self, delay: Duration, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update_in(cx, |this, window, cx| {
                this.run_filter(window, cx);
            })
            .ok();
        }));
    }

    fn run_filter(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query_editor.read(cx).text(cx);
        let options = self.options;
        let snapshot = self.source_buffer.read(cx).snapshot();

        self.filter_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { compute_filtered_lines(&snapshot, &query, options) })
                .await;

            this.update(cx, |this, cx| {
                this.apply_filter_result(result, cx);
            })
            .ok();
        }));
    }

    fn apply_filter_result(
        &mut self,
        result: Result<FilterComputationResult, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Err(err) => {
                self.query_error = Some(err);
                self.matched_line_count = 0;
                self.truncated_excerpts = false;
                self.multi_buffer.update(cx, |mb, cx| mb.clear(cx));
                self.results_editor.update(cx, |editor, cx| {
                    editor.clear_highlights(HighlightKey::BufferSearchHighlights, cx);
                });
            }
            Ok(res) => {
                self.query_error = None;
                self.matched_line_count = res.matched_line_count;
                self.total_line_count = res.total_line_count;
                self.truncated_excerpts = res.truncated;

                let source_buffer = self.source_buffer.clone();
                let snapshot = source_buffer.read(cx).snapshot();
                let point_ranges: Vec<Range<Point>> = res
                    .merged_line_ranges
                    .iter()
                    .map(|line_range| {
                        let start_row = line_range.start;
                        let end_row = line_range.end.saturating_sub(1);
                        let end_col = snapshot.line_len(end_row);
                        Point::new(start_row, 0)..Point::new(end_row, end_col)
                    })
                    .collect();

                let path_key = PathKey::for_buffer(&source_buffer, cx);
                self.multi_buffer.update(cx, |mb, cx| {
                    mb.clear(cx);
                    if !point_ranges.is_empty() {
                        mb.set_excerpts_for_path(path_key, source_buffer, point_ranges, 0, cx);
                    }
                });

                let mb_snapshot = self.multi_buffer.read(cx).snapshot(cx);
                let anchors: Vec<Range<multi_buffer::Anchor>> = res
                    .highlight_ranges
                    .into_iter()
                    .filter_map(|range| {
                        let start =
                            mb_snapshot.anchor_in_buffer(snapshot.anchor_before(range.start))?;
                        let end =
                            mb_snapshot.anchor_in_buffer(snapshot.anchor_after(range.end))?;
                        Some(start..end)
                    })
                    .collect();

                let highlight_style = HighlightStyle {
                    background_color: Some(cx.theme().colors().search_match_background),
                    ..Default::default()
                };
                self.results_editor.update(cx, |editor, cx| {
                    editor.clear_highlights(HighlightKey::BufferSearchHighlights, cx);
                    if !anchors.is_empty() {
                        editor.highlight_text(
                            HighlightKey::BufferSearchHighlights,
                            anchors,
                            highlight_style,
                            cx,
                        );
                    }
                });
            }
        }
        cx.notify();
    }

    fn export_to_new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.multi_buffer.read(cx).snapshot(cx).text();
        let language = self.source_buffer.read(cx).language().cloned();
        let project = self.project.clone();
        let new_buffer = project.update(cx, |project, cx| {
            project.create_local_buffer(&text, language, true, cx)
        });
        let editor = cx.new(|cx| Editor::for_buffer(new_buffer, Some(project), window, cx));
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
            .ok();
    }

    fn reveal_in_original_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cursor_point = self
            .results_editor
            .read(cx)
            .selections
            .newest_anchor()
            .head()
            .to_point(&self.multi_buffer.read(cx).snapshot(cx));
        let mb_snapshot = self.multi_buffer.read(cx).snapshot(cx);
        let Some((buffer, buffer_point)) = mb_snapshot.point_to_buffer_point(cursor_point) else {
            return;
        };
        let target_buffer_id: BufferId = buffer.remote_id();
        if target_buffer_id != self.source_buffer.read(cx).remote_id() {
            return;
        }
        let target_point = buffer_point;

        if let Some(source_editor) = self
            .source_editor
            .as_ref()
            .and_then(|weak| weak.upgrade())
        {
            self.workspace
                .update(cx, |workspace, cx| {
                    workspace.activate_item(&source_editor, true, true, window, cx);
                })
                .ok();
            source_editor.update(cx, |editor, cx| {
                editor.change_selections(
                    SelectionEffects::scroll(Autoscroll::center()),
                    window,
                    cx,
                    |s| s.select_ranges([target_point..target_point]),
                );
            });
            return;
        }

        let project = self.project.clone();
        let source_buffer = self.source_buffer.clone();
        let editor = cx.new(|cx| Editor::for_buffer(source_buffer, Some(project), window, cx));
        editor.update(cx, |editor, cx| {
            editor.change_selections(
                SelectionEffects::scroll(Autoscroll::center()),
                window,
                cx,
                |s| s.select_ranges([target_point..target_point]),
            );
        });
        self.workspace
            .update(cx, |workspace, cx| {
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
            .ok();
    }

    fn toggle_option_button(
        id: &'static str,
        label: &'static str,
        active: bool,
        tooltip: &'static str,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        Button::new(id, label)
            .label_size(LabelSize::XSmall)
            .style(if active {
                ButtonStyle::Filled
            } else {
                ButtonStyle::Subtle
            })
            .selected_style(ButtonStyle::Tinted(ui::TintColor::Accent))
            .toggle_state(active)
            .tooltip(Tooltip::text(tooltip))
            .on_click(cx.listener(move |this, _, window, cx| {
                on_click(this, window, cx);
            }))
    }
}

impl Item for FilterLinesView {
    type Event = ItemEvent;

    fn tab_content_text(&self, _detail: usize, cx: &App) -> SharedString {
        let query = self.query_editor.read(cx).text(cx);
        if query.is_empty() {
            SharedString::from(localization::localized_str!("Filter Lines"))
        } else {
            SharedString::from(format!(
                "{}: {}",
                localization::localized_str!("Filter Lines"),
                query
            ))
        }
    }

    fn tab_content(&self, params: TabContentParams, _window: &Window, cx: &App) -> AnyElement {
        let _ = params;
        Label::new(self.tab_content_text(0, cx))
            .size(LabelSize::Small)
            .into_any_element()
    }

    fn tab_tooltip_text(&self, _cx: &App) -> Option<SharedString> {
        Some(SharedString::from(localization::localized_str!(
            "Filter Lines by Keyword"
        )))
    }

    fn tab_icon(&self, _window: &Window, _cx: &App) -> Option<ui::Icon> {
        Some(ui::Icon::new(IconName::Filter))
    }

    fn act_as_type<'a>(
        &'a self,
        type_id: TypeId,
        self_handle: &'a Entity<Self>,
        _: &'a App,
    ) -> Option<gpui::AnyEntity> {
        if type_id == TypeId::of::<Self>() {
            Some(self_handle.clone().into())
        } else if type_id == TypeId::of::<Editor>() {
            Some(self.results_editor.clone().into())
        } else {
            None
        }
    }
}

impl Render for FilterLinesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors().clone();
        let settings = ThemeSettings::get_global(cx);
        let text_style = TextStyle {
            color: colors.text,
            font_family: settings.buffer_font.family.clone(),
            font_features: settings.buffer_font.features.clone(),
            font_size: px(13.0).into(),
            ..Default::default()
        };
        let editor_style = EditorStyle {
            background: colors.editor_background,
            local_player: cx.theme().players().local(),
            text: text_style,
            ..Default::default()
        };

        let stats_label = SharedString::from(localization::format_message(
            "Matched {} of {} lines",
            &[
                ("0", self.matched_line_count.to_string()),
                ("1", self.total_line_count.to_string()),
            ],
        ));
        let query_empty = self.query_editor.read(cx).text(cx).is_empty();

        let header = h_flex()
            .w_full()
            .px_2()
            .py_1p5()
            .gap_2()
            .items_center()
            .bg(colors.panel_background)
            .border_b_1()
            .border_color(colors.border_variant)
            .child(
                h_flex()
                    .flex_1()
                    .min_w(px(180.))
                    .px_2()
                    .py_1()
                    .gap_1()
                    .rounded_sm()
                    .bg(colors.editor_background)
                    .border_1()
                    .border_color(if self.query_error.is_some() {
                        cx.theme().status().error_border
                    } else {
                        colors.border_variant
                    })
                    .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                        this.run_filter(window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(EditorElement::new(&self.query_editor, editor_style)),
                    )
                    .child(Self::toggle_option_button(
                        "filter-case-sensitive",
                        "Aa",
                        self.options.case_sensitive,
                        localization::localized_str!("Case Sensitive"),
                        |this, window, cx| {
                            this.options.case_sensitive = !this.options.case_sensitive;
                            this.run_filter(window, cx);
                        },
                        cx,
                    ))
                    .child(Self::toggle_option_button(
                        "filter-whole-word",
                        "\\b",
                        self.options.whole_word,
                        localization::localized_str!("Whole Word"),
                        |this, window, cx| {
                            this.options.whole_word = !this.options.whole_word;
                            this.run_filter(window, cx);
                        },
                        cx,
                    ))
                    .child(Self::toggle_option_button(
                        "filter-regex",
                        ".*",
                        self.options.use_regex,
                        localization::localized_str!("Regular Expression"),
                        |this, window, cx| {
                            this.options.use_regex = !this.options.use_regex;
                            this.run_filter(window, cx);
                        },
                        cx,
                    ))
                    .child(
                        IconButton::new("filter-invert-match", IconName::ListX)
                            .icon_size(IconSize::Small)
                            .shape(IconButtonShape::Square)
                            .style(if self.options.invert_match {
                                ButtonStyle::Filled
                            } else {
                                ButtonStyle::Subtle
                            })
                            .toggle_state(self.options.invert_match)
                            .tooltip(Tooltip::text(localization::localized_str!("Invert Match")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.options.invert_match = !this.options.invert_match;
                                this.run_filter(window, cx);
                            })),
                    ),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .items_center()
                    .children([0u32, 2, 5].into_iter().map(|ctx_lines| {
                        let active = self.options.context_lines == ctx_lines;
                        Button::new(
                            SharedString::from(format!("filter-context-{ctx_lines}")),
                            format!("±{ctx_lines}"),
                        )
                        .label_size(LabelSize::XSmall)
                        .style(if active {
                            ButtonStyle::Filled
                        } else {
                            ButtonStyle::Subtle
                        })
                        .toggle_state(active)
                        .tooltip(Tooltip::text(localization::localized_str!("Context Lines")))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.options.context_lines = ctx_lines;
                            this.run_filter(window, cx);
                        }))
                    })),
            )
            .child(
                Label::new(stats_label)
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .flex_none(),
            )
            .child(
                Button::new(
                    "filter-reveal-original",
                    localization::localized_str!("Reveal in Original File"),
                )
                .label_size(LabelSize::Small)
                .style(ButtonStyle::Subtle)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.reveal_in_original_file(window, cx);
                })),
            )
            .child(
                Button::new(
                    "filter-export-new-file",
                    localization::localized_str!("Export to New File"),
                )
                .label_size(LabelSize::Small)
                .style(ButtonStyle::Subtle)
                .disabled(self.matched_line_count == 0)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.export_to_new_file(window, cx);
                })),
            );

        v_flex()
            .key_context("FilterLinesView")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(colors.editor_background)
            .child(header)
            .when(self.truncated_excerpts, |this| {
                this.child(
                    h_flex()
                        .w_full()
                        .px_2()
                        .py_1()
                        .bg(cx.theme().status().warning_background)
                        .border_b_1()
                        .border_color(cx.theme().status().warning_border)
                        .child(
                            Label::new(
                                "匹配过多，仅展示前 10,000 段，请缩小关键字范围",
                            )
                            .size(LabelSize::Small),
                        ),
                )
            })
            .when_some(self.query_error.as_ref(), |this, err| {
                this.child(
                    h_flex()
                        .w_full()
                        .px_2()
                        .py_1()
                        .bg(cx.theme().status().error_background)
                        .border_b_1()
                        .border_color(cx.theme().status().error_border)
                        .child(Label::new(err.clone()).size(LabelSize::Small)),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when(
                        !query_empty && self.matched_line_count == 0 && self.query_error.is_none(),
                        |this| {
                            this.child(
                                v_flex()
                                    .size_full()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Label::new(localization::localized_str!(
                                            "No matching lines"
                                        ))
                                        .color(Color::Muted),
                                    ),
                            )
                        },
                    )
                    .when(
                        query_empty || self.matched_line_count > 0 || self.query_error.is_some(),
                        |this| this.child(self.results_editor.clone()),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    async fn test_filter_lines_matching_and_options(cx: &mut TestAppContext) {
        let buffer = cx.new(|cx| {
            Buffer::local(
                "INFO start\nERROR failed to connect\nerror retry\nINFO ok\nERROR fatal\nWARN done",
                cx,
            )
        });
        let snapshot = buffer.read_with(cx, |b, _| b.snapshot());

        // Case-insensitive substring
        let res = compute_filtered_lines(&snapshot, "error", FilterMatchOptions::default()).unwrap();
        assert_eq!(res.matched_line_count, 3);
        assert_eq!(res.total_line_count, 6);
        assert_eq!(res.merged_line_ranges, vec![1..3, 4..5]);

        // Case-sensitive
        let res = compute_filtered_lines(
            &snapshot,
            "ERROR",
            FilterMatchOptions {
                case_sensitive: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.matched_line_count, 2);
        assert_eq!(res.merged_line_ranges, vec![1..2, 4..5]);

        // Invert match
        let res = compute_filtered_lines(
            &snapshot,
            "error",
            FilterMatchOptions {
                invert_match: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.matched_line_count, 3);
        assert_eq!(res.merged_line_ranges, vec![0..1, 3..4, 5..6]);

        // Context lines = 2 merges everything into 0..6
        let res = compute_filtered_lines(
            &snapshot,
            "ERROR",
            FilterMatchOptions {
                case_sensitive: true,
                context_lines: 2,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.matched_line_count, 2);
        assert_eq!(res.merged_line_ranges, vec![0..6]);

        // Whole word
        let res = compute_filtered_lines(
            &snapshot,
            "ok",
            FilterMatchOptions {
                whole_word: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.matched_line_count, 1);
        assert_eq!(res.merged_line_ranges, vec![3..4]);

        // Regex
        let res = compute_filtered_lines(
            &snapshot,
            r"^(INFO|WARN)",
            FilterMatchOptions {
                use_regex: true,
                case_sensitive: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.matched_line_count, 3);
        assert_eq!(res.merged_line_ranges, vec![0..1, 3..4, 5..6]);
    }
}
