use gpui::{Action, Context, Entity, Render, Subscription, WeakEntity, Window, px};
use project::{Project, git_store::GitStoreEvent};
use ui::{
    ButtonLike, ButtonSize, ButtonStyle, Color, ContextMenu, Icon, IconName, IconPosition,
    IconSize, Label, LabelSize, PopoverMenu, Tooltip, h_flex, prelude::*,
};
use workspace::{StatusItemView, Workspace, item::ItemHandle};

pub struct GitRemoteStatusBarItem {
    project: Entity<Project>,
    _workspace: WeakEntity<Workspace>,
    _subscriptions: Vec<Subscription>,
}

impl GitRemoteStatusBarItem {
    pub fn new(workspace: &Workspace, cx: &mut Context<Self>) -> Self {
        let project = workspace.project().clone();
        let git_store = project.read(cx).git_store().clone();
        let subscriptions = vec![
            cx.observe(&project, |_, _, cx| cx.notify()),
            cx.subscribe(&git_store, |_, _, _: &GitStoreEvent, cx| cx.notify()),
        ];

        Self {
            project,
            _workspace: workspace.weak_handle(),
            _subscriptions: subscriptions,
        }
    }
}

impl StatusItemView for GitRemoteStatusBarItem {
    fn set_active_pane_item(
        &mut self,
        _active_pane_item: Option<&dyn ItemHandle>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.notify();
    }

    fn hide_setting(&self, _cx: &gpui::App) -> Option<workspace::HideStatusItem> {
        None
    }
}

impl Render for GitRemoteStatusBarItem {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let project = self.project.read(cx);
        let is_remote = project.is_via_remote_server();
        let remote_label = project
            .remote_connection_options(cx)
            .map(|opts| opts.display_name());

        let git_store = project.git_store().clone();
        let git_store_ref = git_store.read(cx);
        let repositories = git_store_ref.repositories().values().cloned().collect::<Vec<_>>();
        let active_repo = git_store_ref.active_repository();
        let has_multiple_repos = repositories.len() > 1;

        let remote_button = {
            let label_text = if let Some(ref host) = remote_label {
                Some(format!("SSH: {host}"))
            } else if is_remote {
                Some(localization::localized_str!("Remote").to_string())
            } else {
                None
            };
            let tooltip_text = if let Some(ref host) = remote_label {
                format!("SSH: {host}")
            } else {
                localization::localized_str!("Open a Remote Window").to_string()
            };

            let mut btn = h_flex()
                .id("status-bar-remote-indicator")
                .h(px(22.))
                .px_1p5()
                .gap_1()
                .items_center()
                .rounded_sm()
                .cursor_pointer()
                .when_else(
                    is_remote,
                    |el| {
                        el.bg(cx.theme().status().created_background)
                            .hover(|s| s.bg(cx.theme().colors().element_hover))
                    },
                    |el| el.hover(|s| s.bg(cx.theme().colors().element_hover)),
                )
                .child(
                    Icon::new(IconName::Server)
                        .size(IconSize::XSmall)
                        .color(if is_remote {
                            Color::Success
                        } else {
                            Color::Accent
                        }),
                )
                .when_some(label_text, |el, text| {
                    el.child(
                        Label::new(text)
                            .size(LabelSize::Small)
                            .color(if is_remote {
                                Color::Success
                            } else {
                                Color::Default
                            }),
                    )
                })
                .tooltip(Tooltip::text(tooltip_text))
                .on_click(|_, window, cx| {
                    window.dispatch_action(
                        zed_actions::OpenRemote {
                            from_existing_connection: false,
                            create_new_window: Some(false),
                        }
                        .boxed_clone(),
                        cx,
                    );
                });
            let _ = &mut btn;
            btn
        };

        let mut row = h_flex().items_center().gap_1().child(remote_button);

        if let Some(repo) = active_repo {
            let repo_ref = repo.read(cx);
            let repo_name = repo_ref.display_name();
            let repo_id = repo_ref.id;
            let is_dirty = repo_ref.status_summary().count > 0;
            let branch_name = repo_ref
                .branch
                .as_ref()
                .map(|b| b.name().to_string())
                .unwrap_or_else(|| "HEAD".to_string());
            let tracking = repo_ref
                .branch
                .as_ref()
                .and_then(|b| b.upstream.as_ref())
                .and_then(|u| u.tracking.status());
            let (behind, ahead) = tracking
                .map(|s| (s.behind as usize, s.ahead as usize))
                .unwrap_or((0, 0));

            if has_multiple_repos || !repo_name.is_empty() {
                let repos_for_menu = repositories.clone();
                let repo_switcher = PopoverMenu::new("status-bar-repo-selector")
                    .anchor(gpui::Anchor::BottomLeft)
                    .trigger_with_tooltip(
                        ButtonLike::new("status-bar-repo-btn")
                            .style(ButtonStyle::Subtle)
                            .size(ButtonSize::Compact)
                            .child(
                                h_flex()
                                    .gap_1()
                                    .items_center()
                                    .child(
                                        Icon::new(IconName::Folder)
                                            .size(IconSize::XSmall)
                                            .color(Color::Muted),
                                    )
                                    .child(Label::new(repo_name.clone()).size(LabelSize::Small)),
                            ),
                        Tooltip::text(localization::localized_str!("Switch Repository")),
                    )
                    .menu(move |window, cx| {
                        let repos = repos_for_menu.clone();
                        Some(ContextMenu::build(window, cx, move |mut menu, _, cx| {
                            for candidate in repos.iter() {
                                let candidate_ref = candidate.read(cx);
                                let name = candidate_ref.display_name();
                                let is_selected = candidate_ref.id == repo_id;
                                let candidate_entity = candidate.clone();
                                menu = menu.toggleable_entry(
                                    name,
                                    is_selected,
                                    IconPosition::Start,
                                    None,
                                    move |_, cx| {
                                        candidate_entity.update(cx, |repo, cx| {
                                            repo.set_as_active_repository(cx);
                                        });
                                    },
                                );
                            }
                            menu
                        }))
                    });
                row = row.child(repo_switcher);
            }

            let branch_display = if is_dirty {
                format!("{branch_name}*")
            } else {
                branch_name.clone()
            };

            let branch_button = ButtonLike::new("status-bar-git-branch")
                .style(ButtonStyle::Subtle)
                .size(ButtonSize::Compact)
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Icon::new(IconName::GitBranch)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(Label::new(branch_display).size(LabelSize::Small)),
                )
                .tooltip(Tooltip::text(localization::localized_str!("Switch Branch")))
                .on_click(|_, window, cx| {
                    window.dispatch_action(zed_actions::git::Branch.boxed_clone(), cx);
                });

            let sync_tooltip = if behind > 0 && ahead > 0 {
                format!("Pull {behind}, Push {ahead}")
            } else if behind > 0 {
                format!("Pull {behind} commit(s)")
            } else if ahead > 0 {
                format!("Push {ahead} commit(s)")
            } else {
                localization::localized_str!("Synchronize Changes (Fetch)").to_string()
            };

            let sync_button = ButtonLike::new("status-bar-git-sync")
                .style(ButtonStyle::Subtle)
                .size(ButtonSize::Compact)
                .child(
                    h_flex()
                        .gap_1()
                        .items_center()
                        .child(
                            Icon::new(IconName::RotateCw)
                                .size(IconSize::XSmall)
                                .color(Color::Muted),
                        )
                        .child(
                            Label::new(format!("{behind}↓ {ahead}↑"))
                                .size(LabelSize::Small)
                                .color(if behind > 0 || ahead > 0 {
                                    Color::Default
                                } else {
                                    Color::Muted
                                }),
                        ),
                )
                .tooltip(Tooltip::text(sync_tooltip))
                .on_click(move |_, window, cx| {
                    if behind > 0 {
                        window.dispatch_action(git::Pull.boxed_clone(), cx);
                    } else if ahead > 0 {
                        window.dispatch_action(git::Push.boxed_clone(), cx);
                    } else {
                        window.dispatch_action(git::Fetch.boxed_clone(), cx);
                    }
                });

            row = row.child(branch_button).child(sync_button);
        }

        row
    }
}
