use std::path::PathBuf;

use editor::{Editor, HighlightKey, MultiBufferOffset};
use gpui::{
    App, Context, Entity, HighlightStyle, IntoElement, ParentElement, Render, StrikethroughStyle,
    Styled, Subscription, UnderlineStyle, WeakEntity, Window, div, px,
};
use settings::vscode_workspace::{
    VsCodeSettingStatus, convert_vscode_settings_str, diagnose_vscode_settings_str,
    is_code_workspace_path, is_vscode_settings_path, parse_code_workspace_str,
};
use ui::{
    ActiveTheme as _, Button, ButtonCommon as _, Clickable as _, FluentBuilder as _, LabelSize,
    Tooltip,
};
use workspace::{HideStatusItem, StatusItemView, Workspace};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DiagnosticCounts {
    active: usize,
    overridden: usize,
    unsupported: usize,
}

impl DiagnosticCounts {
    fn total(self) -> usize {
        self.active + self.overridden + self.unsupported
    }
}

pub struct VsCodeSettingsIndicator {
    workspace: WeakEntity<Workspace>,
    active_editor: Option<WeakEntity<Editor>>,
    source_path: Option<PathBuf>,
    is_code_workspace: bool,
    zed_settings_path: Option<PathBuf>,
    counts: Option<DiagnosticCounts>,
    highlights_enabled: bool,
    _observe_active_buffer: Option<Subscription>,
}

impl VsCodeSettingsIndicator {
    pub fn new(workspace: &Workspace) -> Self {
        Self {
            workspace: workspace.weak_handle(),
            active_editor: None,
            source_path: None,
            is_code_workspace: false,
            zed_settings_path: None,
            counts: None,
            highlights_enabled: false,
            _observe_active_buffer: None,
        }
    }

    fn resolve_target_file(editor: &Editor, cx: &App) -> Option<(PathBuf, bool, Option<PathBuf>)> {
        let buffer = editor.active_buffer(cx)?;
        let file = buffer.read(cx).file()?;
        let abs_path = file.as_local()?.abs_path(cx);
        let is_workspace = is_code_workspace_path(&abs_path);
        if !is_workspace && !is_vscode_settings_path(&abs_path) {
            return None;
        }
        let zed_settings_path = if is_workspace {
            abs_path
                .parent()
                .map(|dir| dir.join(".zed").join("settings.json"))
        } else {
            abs_path
                .parent()
                .and_then(|vscode_dir| vscode_dir.parent())
                .map(|root| root.join(".zed").join("settings.json"))
        };
        Some((abs_path, is_workspace, zed_settings_path))
    }

    fn clear_highlights(editor: &Entity<Editor>, cx: &mut App) {
        editor.update(cx, |editor, cx| {
            editor.clear_highlights(HighlightKey::VsCodeSettingActive, cx);
            editor.clear_highlights(HighlightKey::VsCodeSettingOverridden, cx);
            editor.clear_highlights(HighlightKey::VsCodeSettingUnsupported, cx);
        });
    }

    fn recompute(&mut self, cx: &mut Context<Self>) {
        let Some(editor_entity) = self.active_editor.as_ref().and_then(WeakEntity::upgrade) else {
            self.counts = None;
            return;
        };

        let multi_buffer = editor_entity.read(cx).buffer().clone();
        let snapshot = multi_buffer.read(cx).snapshot(cx);
        let text = snapshot.text();
        let zed_json = self
            .zed_settings_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok());

        let diagnostics =
            diagnose_vscode_settings_str(&text, self.is_code_workspace, zed_json.as_deref());

        let mut counts = DiagnosticCounts::default();
        let mut active_ranges = Vec::new();
        let mut overridden_ranges = Vec::new();
        let mut unsupported_ranges = Vec::new();

        for diag in diagnostics {
            match diag.status {
                VsCodeSettingStatus::Active => {
                    counts.active += 1;
                    if self.highlights_enabled {
                        let start =
                            snapshot.anchor_before(MultiBufferOffset(diag.key_range.start));
                        let end = snapshot.anchor_after(MultiBufferOffset(diag.key_range.end));
                        active_ranges.push(start..end);
                    }
                }
                VsCodeSettingStatus::OverriddenByZed => {
                    counts.overridden += 1;
                    if self.highlights_enabled {
                        let start =
                            snapshot.anchor_before(MultiBufferOffset(diag.key_range.start));
                        let end = snapshot.anchor_after(MultiBufferOffset(diag.key_range.end));
                        overridden_ranges.push(start..end);
                    }
                }
                VsCodeSettingStatus::Unsupported => {
                    counts.unsupported += 1;
                    if self.highlights_enabled {
                        let start =
                            snapshot.anchor_before(MultiBufferOffset(diag.key_range.start));
                        let end = snapshot.anchor_after(MultiBufferOffset(diag.key_range.end));
                        unsupported_ranges.push(start..end);
                    }
                }
            }
        }

        self.counts = Some(counts);

        if self.highlights_enabled {
            let status_colors = cx.theme().status();
            let text_muted = cx.theme().colors().text_muted;
            let active_style = HighlightStyle {
                color: Some(status_colors.success),
                background_color: Some(status_colors.success.opacity(0.14)),
                ..Default::default()
            };
            let overridden_style = HighlightStyle {
                color: Some(text_muted),
                strikethrough: Some(StrikethroughStyle {
                    thickness: px(1.0),
                    color: Some(text_muted),
                }),
                ..Default::default()
            };
            let unsupported_style = HighlightStyle {
                color: Some(status_colors.warning),
                underline: Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(status_colors.warning),
                    wavy: true,
                }),
                ..Default::default()
            };

            editor_entity.update(cx, |editor, cx| {
                editor.highlight_text(
                    HighlightKey::VsCodeSettingActive,
                    active_ranges,
                    active_style,
                    cx,
                );
                editor.highlight_text(
                    HighlightKey::VsCodeSettingOverridden,
                    overridden_ranges,
                    overridden_style,
                    cx,
                );
                editor.highlight_text(
                    HighlightKey::VsCodeSettingUnsupported,
                    unsupported_ranges,
                    unsupported_style,
                    cx,
                );
            });
        } else {
            Self::clear_highlights(&editor_entity, cx);
        }
    }

    fn toggle_highlights(&mut self, cx: &mut Context<Self>) {
        self.highlights_enabled = !self.highlights_enabled;
        self.recompute(cx);
        cx.notify();
    }

    fn export_to_zed_settings(&mut self, cx: &mut Context<Self>) {
        let (Some(editor_entity), Some(zed_path), Some(source_path)) = (
            self.active_editor.as_ref().and_then(WeakEntity::upgrade),
            self.zed_settings_path.clone(),
            self.source_path.clone(),
        ) else {
            return;
        };

        let text = editor_entity.read(cx).buffer().read(cx).snapshot(cx).text();
        let converted = if self.is_code_workspace {
            parse_code_workspace_str(&text, &source_path)
                .ok()
                .and_then(|parsed| parsed.settings_json)
        } else {
            let workspace_root = source_path
                .parent()
                .and_then(|d| d.parent())
                .unwrap_or_else(|| std::path::Path::new("."));
            convert_vscode_settings_str(&text, workspace_root).ok()
        };

        let Some(converted_json) = converted else {
            let _ = self.workspace.update(cx, |ws, cx| {
                ws.show_toast(
                    workspace::Toast::new(
                        workspace::notifications::NotificationId::unique::<VsCodeSettingsIndicator>(),
                        "导出失败：无法解析当前 VS Code 配置文件",
                    ),
                    cx,
                );
            });
            return;
        };

        let Ok(serde_json::Value::Object(incoming)) =
            serde_json::from_str::<serde_json::Value>(&converted_json)
        else {
            return;
        };

        let mut merged = std::fs::read_to_string(&zed_path)
            .ok()
            .and_then(|existing| serde_json::from_str::<serde_json::Value>(&existing).ok())
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();

        let mut added = 0usize;
        for (k, v) in incoming {
            if !merged.contains_key(&k) {
                merged.insert(k, v);
                added += 1;
            }
        }

        if let Some(parent) = zed_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let message = match serde_json::to_string_pretty(&serde_json::Value::Object(merged))
            .ok()
            .map(|out| std::fs::write(&zed_path, format!("{out}\n")))
        {
            Some(Ok(())) => format!("已导出 {added} 项新设置到 .zed/settings.json（保留已有覆盖）"),
            _ => "写入 .zed/settings.json 失败".to_string(),
        };

        self.recompute(cx);
        let _ = self.workspace.update(cx, |ws, cx| {
            ws.show_toast(
                workspace::Toast::new(
                    workspace::notifications::NotificationId::unique::<VsCodeSettingsIndicator>(),
                    message,
                ),
                cx,
            );
        });
        cx.notify();
    }

    fn format_label(counts: DiagnosticCounts) -> String {
        if counts.total() == 0 {
            return "VS Code: 无设置项".to_string();
        }
        let mut parts = Vec::with_capacity(3);
        if counts.active > 0 {
            parts.push(format!("{} 生效", counts.active));
        }
        if counts.overridden > 0 {
            parts.push(format!("{} 覆盖", counts.overridden));
        }
        if counts.unsupported > 0 {
            parts.push(format!("{} 未支持", counts.unsupported));
        }
        format!("VS Code: {}", parts.join(" · "))
    }
}

impl Render for VsCodeSettingsIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(counts) = self.counts else {
            return div().hidden();
        };

        let label = Self::format_label(counts);
        let enabled = self.highlights_enabled;
        let has_active = counts.active > 0;

        ui::h_flex()
            .gap_1()
            .items_center()
            .child(
                Button::new("vscode-settings-compat-indicator", label)
                    .label_size(LabelSize::Small)
                    .when(enabled, |btn| {
                        btn.style(ui::ButtonStyle::Tinted(ui::TintColor::Accent))
                    })
                    .tooltip(Tooltip::text(if enabled {
                        "点击隐藏 VS Code 配置兼容高亮\n绿色：已生效 · 灰色划线：已被 .zed/settings.json 覆盖 · 琥珀波浪线：暂不支持"
                    } else {
                        "点击高亮 VS Code 配置兼容状态\n绿色：已生效 · 灰色划线：已被 .zed/settings.json 覆盖 · 琥珀波浪线：暂不支持"
                    }))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_highlights(cx);
                    })),
            )
            .when(has_active, |this| {
                this.child(
                    Button::new("vscode-settings-export-to-zed", "导出到 .zed")
                        .label_size(LabelSize::Small)
                        .tooltip(Tooltip::text(
                            "将已映射的 VS Code 设置一键合并导出到 .zed/settings.json（不会覆盖已有 Zed 设置）",
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.export_to_zed_settings(cx);
                        })),
                )
            })
    }
}

impl StatusItemView for VsCodeSettingsIndicator {
    fn set_active_pane_item(
        &mut self,
        active_pane_item: Option<&dyn workspace::ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.active_editor.as_ref().and_then(WeakEntity::upgrade) {
            Self::clear_highlights(&prev, cx);
        }
        self._observe_active_buffer = None;
        self.active_editor = None;
        self.source_path = None;
        self.zed_settings_path = None;
        self.counts = None;

        let Some(editor_entity) = active_pane_item.and_then(|item| item.downcast::<Editor>())
        else {
            cx.notify();
            return;
        };

        let Some((source_path, is_workspace, zed_settings_path)) =
            Self::resolve_target_file(editor_entity.read(cx), cx)
        else {
            cx.notify();
            return;
        };

        let buffer = editor_entity.read(cx).active_buffer(cx);
        self.active_editor = Some(editor_entity.downgrade());
        self.source_path = Some(source_path);
        self.is_code_workspace = is_workspace;
        self.zed_settings_path = zed_settings_path;
        self._observe_active_buffer = buffer.map(|buf| {
            cx.subscribe(&buf, |this, _, event, cx| {
                if matches!(
                    event,
                    language::BufferEvent::Edited { .. } | language::BufferEvent::Saved
                ) {
                    this.recompute(cx);
                    cx.notify();
                }
            })
        });
        self.recompute(cx);
        cx.notify();
    }

    fn hide_setting(&self, _: &App) -> Option<HideStatusItem> {
        None
    }
}
