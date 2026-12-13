use std::{
    collections::{BTreeSet, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use editor::Editor;
use fs::Fs;
use futures::StreamExt as _;
use gpui::{
    Action, Anchor, AnyElement, App, AsyncWindowContext, Context, DismissEvent, Entity,
    EventEmitter, FocusHandle, Focusable, FontWeight, MouseButton, MouseDownEvent, Point,
    PromptLevel, Subscription, Task, WeakEntity, Window, actions, px,
};
use language::Point as TextPoint;
use paths::{global_ssh_config_file, user_ssh_config_file};
use remote::{
    RemoteConnectionOptions, SshConnectionOptions, SshPortForwardOption,
    remote_client::has_active_connection,
};
use settings::{
    DockSide, RemoteProject, Settings, SettingsStore, update_settings_file, watch_config_file,
};
use task::SpawnInTerminal;
use ui::{
    ContextMenu, IconButtonShape, ListItem, ListItemSpacing, PopoverMenu, PopoverMenuHandle,
    Tooltip, prelude::*,
};
use util::{ResultExt, paths::PathExt};
use workspace::{
    MultiWorkspace, OpenOptions, Panel, SerializedWorkspaceLocation, Toast, Workspace, WorkspaceDb,
    dock::{DockPosition, PanelEvent},
    notifications::{DetachAndPromptErr, NotificationId},
};

use crate::{
    open_remote_project,
    remote_connections::RemoteSettings,
    remote_servers::RemoteServerProjects,
    ssh_config::{SshConfigHostEntry, parse_ssh_config_entries, parse_ssh_config_includes},
};

const SSH_PANEL_KEY: &str = "SshPanel";

actions!(ssh_panel, [ToggleFocus]);

#[derive(Clone, Debug)]
pub struct SshPanelSettings {
    pub button: bool,
    pub default_width: Pixels,
    pub dock: DockSide,
}

impl Settings for SshPanelSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let panel = content.ssh_panel.as_ref();
        Self {
            button: panel.and_then(|p| p.button).unwrap_or(true),
            default_width: panel
                .and_then(|p| p.default_width)
                .map(|w| px(w.0))
                .unwrap_or_else(|| px(240.0)),
            dock: panel.and_then(|p| p.dock).unwrap_or(DockSide::Left),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SshHostItem {
    pub host: String,
    pub hostname: Option<String>,
    pub username: Option<String>,
    pub port: Option<u16>,
    pub args: Vec<String>,
    pub nickname: Option<String>,
    pub projects: Vec<Vec<String>>,
    pub source_settings_index: Option<usize>,
    pub config_file: Option<(PathBuf, usize)>,
    pub upload_binary_over_ssh: Option<bool>,
    pub port_forwards: Option<Vec<SshPortForwardOption>>,
    pub connection_timeout: Option<u16>,
}

impl SshHostItem {
    pub fn display_name(&self) -> String {
        self.nickname
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&self.host)
            .to_string()
    }

    pub fn secondary_label(&self) -> Option<String> {
        let target_host = self.hostname.as_deref().unwrap_or(&self.host);
        let addr = match (&self.username, self.port) {
            (Some(user), Some(port)) if port != 22 => format!("{user}@{target_host}:{port}"),
            (Some(user), _) => format!("{user}@{target_host}"),
            (None, Some(port)) if port != 22 => format!("{target_host}:{port}"),
            (None, _) => target_host.to_string(),
        };
        if addr != self.display_name() {
            Some(addr)
        } else {
            None
        }
    }

    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.username.as_deref().unwrap_or(""),
            self.host,
            self.port.unwrap_or(22)
        )
    }

    pub fn to_connection_options(&self) -> SshConnectionOptions {
        SshConnectionOptions {
            host: self.host.clone().into(),
            username: self.username.clone(),
            port: self.port,
            password: None,
            args: if self.args.is_empty() {
                None
            } else {
                Some(self.args.clone())
            },
            port_forwards: self.port_forwards.clone(),
            connection_timeout: self.connection_timeout,
            nickname: self.nickname.clone(),
            upload_binary_over_ssh: self.upload_binary_over_ssh.unwrap_or(false),
        }
    }

    pub fn ssh_cli_target(&self) -> String {
        match &self.username {
            Some(user) => format!("{user}@{}", self.host),
            None => self.host.clone(),
        }
    }

    pub fn matches_filter(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        let q = query.to_lowercase();
        if self.host.to_lowercase().contains(&q)
            || self
                .nickname
                .as_deref()
                .is_some_and(|n| n.to_lowercase().contains(&q))
            || self
                .hostname
                .as_deref()
                .is_some_and(|h| h.to_lowercase().contains(&q))
            || self
                .username
                .as_deref()
                .is_some_and(|u| u.to_lowercase().contains(&q))
        {
            return true;
        }
        self.projects.iter().any(|paths| {
            paths
                .iter()
                .any(|p| p.to_lowercase().contains(&q))
        })
    }
}

#[derive(Clone, Debug)]
struct ConfigFileEntries {
    path: PathBuf,
    entries: Vec<SshConfigHostEntry>,
}

pub struct SshPanel {
    workspace: WeakEntity<Workspace>,
    fs: Arc<dyn Fs>,
    focus_handle: FocusHandle,
    filter_editor: Entity<Editor>,
    add_host_editor: Option<Entity<Editor>>,
    nickname_editor: Option<(SshHostItem, Entity<Editor>)>,
    hosts: Vec<SshHostItem>,
    expanded_hosts: HashSet<String>,
    ssh_config_files: Vec<ConfigFileEntries>,
    recent_remote_projects: Vec<(SshConnectionOptions, Vec<String>)>,
    context_menu: Option<(Entity<ContextMenu>, Point<Pixels>, Subscription)>,
    config_menu_handle: PopoverMenuHandle<ContextMenu>,
    _config_watch_task: Task<()>,
    _subscriptions: Vec<Subscription>,
    width: Option<Pixels>,
    show_filter: bool,
    ssh_section_expanded: bool,
}

impl SshPanel {
    pub fn load(
        workspace: WeakEntity<Workspace>,
        cx: AsyncWindowContext,
    ) -> Task<anyhow::Result<Entity<Self>>> {
        cx.spawn(async move |cx| {
            workspace.update_in(cx, |workspace, window, cx| {
                let fs = workspace.app_state().fs.clone();
                cx.new(|cx| Self::new(workspace, fs, window, cx))
            })
        })
    }

    fn new(
        workspace: &Workspace,
        fs: Arc<dyn Fs>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let workspace_weak = workspace.weak_handle();

        let filter_editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(
                localization::localized_str!("Filter SSH hosts..."),
                window,
                cx,
            );
            editor
        });

        let filter_sub = cx.subscribe(&filter_editor, |this, _, event, cx| {
            if matches!(event, editor::EditorEvent::BufferEdited) {
                this.rebuild_hosts(cx);
                cx.notify();
            }
        });

        let settings_sub = cx.observe_global::<SettingsStore>(|this, cx| {
            this.rebuild_hosts(cx);
            cx.notify();
        });

        let workspace_sub = if let Some(ws) = workspace_weak.upgrade() {
            Some(cx.observe(&ws, |_, _, cx| {
                cx.notify();
            }))
        } else {
            None
        };

        let mut subscriptions = vec![filter_sub, settings_sub];
        if let Some(sub) = workspace_sub {
            subscriptions.push(sub);
        }

        let mut this = Self {
            workspace: workspace_weak,
            fs,
            focus_handle,
            filter_editor,
            add_host_editor: None,
            nickname_editor: None,
            hosts: Vec::new(),
            expanded_hosts: HashSet::new(),
            ssh_config_files: Vec::new(),
            recent_remote_projects: Vec::new(),
            context_menu: None,
            config_menu_handle: PopoverMenuHandle::default(),
            _config_watch_task: Task::ready(()),
            _subscriptions: subscriptions,
            width: None,
            show_filter: false,
            ssh_section_expanded: true,
        };

        this.start_watching_ssh_configs(window, cx);
        this.load_recent_remote_workspaces(window, cx);
        this.rebuild_hosts(cx);
        this
    }

    fn start_watching_ssh_configs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fs = self.fs.clone();
        let user_path = user_ssh_config_file();
        let global_path = global_ssh_config_file().map(|p| p.to_path_buf());

        let mut streams = Vec::new();
        let mut tasks = Vec::new();

        let (user_stream, user_task) =
            watch_config_file(cx.background_executor(), fs.clone(), user_path.clone());
        streams.push(user_stream.map(move |content| (user_path.clone(), content)).boxed());
        tasks.push(user_task);

        if let Some(gp) = global_path {
            let gp_clone = gp.clone();
            let (global_stream, global_task) =
                watch_config_file(cx.background_executor(), fs.clone(), gp);
            streams.push(global_stream.map(move |content| (gp_clone.clone(), content)).boxed());
            tasks.push(global_task);
        }

        let mut merged = futures::stream::select_all(streams);

        self._config_watch_task = cx.spawn_in(window, async move |this, cx| {
            let _tasks = tasks;
            while let Some((path, content)) = merged.next().await {
                let entries = parse_ssh_config_entries(&content);
                let mut extra_files = Vec::new();

                if path == user_ssh_config_file() {
                    let includes = parse_ssh_config_includes(&content);
                    for inc in includes {
                        let resolved = resolve_include_paths(&inc);
                        for inc_path in resolved {
                            if let Ok(inc_content) = std::fs::read_to_string(&inc_path) {
                                let inc_entries = parse_ssh_config_entries(&inc_content);
                                extra_files.push(ConfigFileEntries {
                                    path: inc_path,
                                    entries: inc_entries,
                                });
                            }
                        }
                    }
                }

                let ok = this
                    .update(cx, |this, cx| {
                        let is_user_config = path == user_ssh_config_file();
                        this.ssh_config_files.retain(|f| {
                            if is_user_config {
                                global_ssh_config_file().is_some_and(|gp| f.path == gp)
                            } else {
                                f.path != path
                            }
                        });
                        this.ssh_config_files.push(ConfigFileEntries { path, entries });
                        this.ssh_config_files.extend(extra_files);
                        this.rebuild_hosts(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !ok {
                    break;
                }
            }
        });
    }

    fn load_recent_remote_workspaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let db = WorkspaceDb::global(cx);
        let fs = self.fs.clone();
        cx.spawn_in(window, async move |this, cx| {
            let workspaces = db
                .recent_project_workspaces(fs.as_ref())
                .await
                .log_err()
                .unwrap_or_default();

            let mut remote_projects = Vec::new();
            for ws in workspaces {
                if let SerializedWorkspaceLocation::Remote(RemoteConnectionOptions::Ssh(ssh)) =
                    ws.location
                {
                    let paths: Vec<String> = ws
                        .paths
                        .paths()
                        .iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    if !paths.is_empty() {
                        remote_projects.push((ssh, paths));
                    }
                }
            }

            this.update(cx, |this, cx| {
                this.recent_remote_projects = remote_projects;
                this.rebuild_hosts(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start_watching_ssh_configs(window, cx);
        self.load_recent_remote_workspaces(window, cx);
        self.rebuild_hosts(cx);
        cx.notify();
    }

    fn rebuild_hosts(&mut self, cx: &App) {
        let remote_settings = RemoteSettings::get_global(cx);
        let read_ssh_config = remote_settings.read_ssh_config;
        let settings_connections: Vec<_> = remote_settings.ssh_connections().collect();

        let config_entries: Vec<(PathBuf, SshConfigHostEntry)> = if read_ssh_config {
            self.ssh_config_files
                .iter()
                .flat_map(|file| {
                    file.entries
                        .iter()
                        .cloned()
                        .map(|entry| (file.path.clone(), entry))
                })
                .collect()
        } else {
            Vec::new()
        };

        self.hosts = merge_ssh_hosts(
            &settings_connections,
            &config_entries,
            &self.recent_remote_projects,
        );
    }

    fn is_host_connected_in_current_window(&self, host: &SshHostItem, cx: &App) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };
        let project = workspace.read(cx).project().read(cx);
        let Some(remote_client) = project.remote_client() else {
            return false;
        };
        let RemoteConnectionOptions::Ssh(active_ssh) = remote_client.read(cx).connection_options()
        else {
            return false;
        };
        ssh_options_match_host(active_ssh, host)
    }

    fn is_host_active_anywhere(&self, host: &SshHostItem, cx: &App) -> bool {
        let opts = RemoteConnectionOptions::Ssh(host.to_connection_options());
        has_active_connection(&opts, cx) || self.is_host_connected_in_current_window(host, cx)
    }

    fn toggle_expanded(&mut self, host_key: &str, cx: &mut Context<Self>) {
        if !self.expanded_hosts.remove(host_key) {
            self.expanded_hosts.insert(host_key.to_string());
        }
        cx.notify();
    }

    fn toggle_add_host_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_host_editor.is_some() {
            self.add_host_editor = None;
            cx.notify();
            return;
        }
        self.nickname_editor = None;
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("ssh user@host -p 22", window, cx);
            editor
        });
        editor.focus_handle(cx).focus(window, cx);
        self.add_host_editor = Some(editor);
        cx.notify();
    }

    fn submit_add_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.add_host_editor.as_ref() else {
            return;
        };
        let input = editor.read(cx).text(cx).trim().to_string();
        if input.is_empty() {
            self.add_host_editor = None;
            cx.notify();
            return;
        }

        match SshConnectionOptions::parse_command_line(&input) {
            Ok(opts) => {
                let fs = self.fs.clone();
                update_settings_file(fs, cx, move |settings, _| {
                    let list = settings
                        .remote
                        .ssh_connections
                        .get_or_insert(Default::default());
                    let already_exists = list.iter().any(|c| {
                        c.host == opts.host.to_string()
                            && c.username == opts.username
                            && c.port == opts.port
                    });
                    if !already_exists {
                        list.push(settings::SshConnection {
                            host: opts.host.to_string(),
                            username: opts.username,
                            port: opts.port,
                            args: opts.args.unwrap_or_default(),
                            projects: BTreeSet::new(),
                            nickname: None,
                            upload_binary_over_ssh: None,
                            port_forwards: opts.port_forwards,
                            connection_timeout: opts.connection_timeout,
                        });
                    }
                });
                self.add_host_editor = None;
                cx.notify();
            }
            Err(err) => {
                if let Some(workspace) = self.workspace.upgrade() {
                    workspace.update(cx, |ws, cx| {
                        ws.show_toast(
                            Toast::new(
                                NotificationId::Named("ssh-panel-add-error".into()),
                                format!("{err}"),
                            ),
                            cx,
                        );
                    });
                }
                editor.focus_handle(cx).focus(window, cx);
            }
        }
    }

    fn start_set_nickname(
        &mut self,
        host: SshHostItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_host_editor = None;
        let current = host.nickname.clone().unwrap_or_default();
        let editor = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text(localization::localized_str!("Set Nickname"), window, cx);
            if !current.is_empty() {
                editor.set_text(current, window, cx);
                editor.select_all(&editor::actions::SelectAll, window, cx);
            }
            editor
        });
        editor.focus_handle(cx).focus(window, cx);
        self.nickname_editor = Some((host, editor));
        cx.notify();
    }

    fn submit_nickname(&mut self, cx: &mut Context<Self>) {
        let Some((host, editor)) = self.nickname_editor.take() else {
            return;
        };
        let new_nickname = editor.read(cx).text(cx).trim().to_string();
        let nickname = if new_nickname.is_empty() {
            None
        } else {
            Some(new_nickname)
        };

        let fs = self.fs.clone();
        let target_host = host.host.clone();
        let target_user = host.username.clone();
        let target_port = host.port;
        let source_index = host.source_settings_index;

        update_settings_file(fs, cx, move |settings, _| {
            let list = settings
                .remote
                .ssh_connections
                .get_or_insert(Default::default());
            if let Some(ix) = source_index
                && let Some(entry) = list.get_mut(ix)
            {
                entry.nickname = nickname;
                return;
            }
            if let Some(entry) = list.iter_mut().find(|c| {
                c.host == target_host && c.username == target_user && c.port == target_port
            }) {
                entry.nickname = nickname;
            } else {
                list.push(settings::SshConnection {
                    host: target_host,
                    username: target_user,
                    port: target_port,
                    args: Vec::new(),
                    projects: BTreeSet::new(),
                    nickname,
                    upload_binary_over_ssh: None,
                    port_forwards: None,
                    connection_timeout: None,
                });
            }
        });
        cx.notify();
    }

    fn connect_host(
        &self,
        host: &SshHostItem,
        new_window: bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        RemoteServerProjects::open_remote_folder_picker_for_ssh(
            workspace,
            host.to_connection_options(),
            new_window,
            window,
            cx,
        );
    }

    fn open_remote_project_path(
        &self,
        host: &SshHostItem,
        paths: Vec<String>,
        new_window: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let app_state = workspace.read(cx).app_state().clone();
        let replace_window = if new_window {
            None
        } else {
            window.window_handle().downcast::<MultiWorkspace>()
        };
        let connection = RemoteConnectionOptions::Ssh(host.to_connection_options());
        let path_bufs: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();

        cx.spawn_in(window, async move |_, cx| {
            let result = open_remote_project(
                connection,
                path_bufs,
                app_state,
                OpenOptions {
                    requesting_window: replace_window,
                    ..OpenOptions::default()
                },
                cx,
            )
            .await;
            if let Err(e) = result {
                log::error!("Failed to connect: {e:#}");
                cx.prompt(
                    PromptLevel::Critical,
                    localization::localized_str!("Failed to connect"),
                    Some(&e.to_string()),
                    &[localization::localized_str!("OK")],
                )
                .await
                .ok();
            }
        })
        .detach();
    }

    fn open_remote_terminal(&self, host: &SshHostItem, window: &mut Window, cx: &mut App) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };

        let mut args = Vec::new();
        if let Some(port) = host.port {
            args.push("-p".to_string());
            args.push(port.to_string());
        }
        args.extend(host.args.clone());
        args.push(host.ssh_cli_target());

        let task = SpawnInTerminal {
            command: Some("ssh".to_string()),
            args,
            label: format!("SSH: {}", host.display_name()),
            command_label: format!("ssh {}", host.ssh_cli_target()),
            ..SpawnInTerminal::default()
        };

        workspace.update(cx, |workspace, cx| {
            workspace.spawn_in_terminal(task, window, cx).detach();
        });
    }

    fn open_ssh_config_file(
        &self,
        path: PathBuf,
        line_number: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let task = workspace.update(cx, |workspace, cx| {
            workspace.open_abs_path(path, OpenOptions::default(), window, cx)
        });
        if let Some(line) = line_number {
            cx.spawn_in(window, async move |_, cx| {
                if let Ok(item) = task.await
                    && let Some(editor) = item.downcast::<Editor>()
                {
                    cx.update(|window, cx| {
                        editor.update(cx, |editor, cx| {
                            let row = line.saturating_sub(1) as u32;
                            editor.go_to_singleton_buffer_point(
                                TextPoint::new(row, 0),
                                window,
                                cx,
                            );
                        });
                    })
                    .ok();
                }
            })
            .detach();
        } else {
            task.detach_and_prompt_err(
                localization::localized_str!("Open SSH Config"),
                window,
                cx,
                |_, _, _| None,
            );
        }
    }

    fn test_connection(&self, host: &SshHostItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let target = host.ssh_cli_target();
        let display_name = host.display_name();
        let port = host.port;
        let extra_args = host.args.clone();
        let notification_id =
            NotificationId::Named(format!("ssh-test-{}", host.key()).into());

        workspace.update(cx, |ws, cx| {
            ws.show_toast(
                Toast::new(notification_id.clone(), format!("Testing {display_name}...")),
                cx,
            );
        });

        cx.spawn_in(window, async move |_, cx| {
            let start = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut cmd = util::command::new_std_command("ssh");
                    cmd.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5"]);
                    if let Some(p) = port {
                        cmd.args(["-p", &p.to_string()]);
                    }
                    cmd.args(&extra_args);
                    cmd.arg(&target);
                    cmd.arg("true");
                    cmd.output()
                })
                .await;

            let elapsed_ms = start.elapsed().as_millis();
            let message = match result {
                Ok(out) if out.status.success() => {
                    format!("{display_name}: Connected ({elapsed_ms} ms)")
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if stderr.is_empty() {
                        format!("{display_name}: Connection failed (exit {})", out.status)
                    } else {
                        format!("{display_name}: {stderr}")
                    }
                }
                Err(err) => format!("{display_name}: {err}"),
            };

            workspace.update(cx, |ws, cx| {
                ws.show_toast(Toast::new(notification_id, message), cx);
            });
        })
        .detach();
    }

    fn disconnect_control_master(
        &self,
        host: &SshHostItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let target = host.ssh_cli_target();
        let display_name = host.display_name();
        let port = host.port;
        let extra_args = host.args.clone();
        let notification_id =
            NotificationId::Named(format!("ssh-reset-{}", host.key()).into());

        cx.spawn_in(window, async move |_, cx| {
            let output = cx
                .background_executor()
                .spawn(async move {
                    let mut cmd = util::command::new_std_command("ssh");
                    cmd.args(["-O", "exit"]);
                    if let Some(p) = port {
                        cmd.args(["-p", &p.to_string()]);
                    }
                    cmd.args(&extra_args);
                    cmd.arg(&target);
                    cmd.output()
                })
                .await;

            let message = match output {
                Ok(out) if out.status.success() => {
                    format!("{display_name}: ControlMaster connection closed")
                }
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if stderr.is_empty() {
                        format!("{display_name}: No active ControlMaster socket found")
                    } else {
                        format!("{display_name}: {stderr}")
                    }
                }
                Err(err) => format!("{display_name}: {err}"),
            };

            workspace.update(cx, |ws, cx| {
                ws.show_toast(Toast::new(notification_id, message), cx);
            });
        })
        .detach();
    }

    fn delete_host(&self, host: &SshHostItem, window: &mut Window, cx: &mut Context<Self>) {
        if host.source_settings_index.is_none() {
            if let Some(workspace) = self.workspace.upgrade() {
                let config_path = host
                    .config_file
                    .as_ref()
                    .map(|(p, _)| p.display().to_string())
                    .unwrap_or_else(|| user_ssh_config_file().display().to_string());
                workspace.update(cx, |ws, cx| {
                    ws.show_toast(
                        Toast::new(
                            NotificationId::Named("ssh-delete-config-hint".into()),
                            format!(
                                "{} is defined in {config_path}. Please edit the SSH config file to remove it.",
                                host.host
                            ),
                        ),
                        cx,
                    );
                });
            }
            if let Some((path, line)) = &host.config_file {
                self.open_ssh_config_file(path.clone(), Some(*line), window, cx);
            }
            return;
        }

        let target_host = host.host.clone();
        let target_user = host.username.clone();
        let target_port = host.port;
        update_settings_file(self.fs.clone(), cx, move |settings, _| {
            if let Some(list) = settings.remote.ssh_connections.as_mut() {
                list.retain(|c| {
                    !(c.host == target_host && c.username == target_user && c.port == target_port)
                });
            }
        });
    }

    fn remove_recent_path(
        &self,
        host: &SshHostItem,
        project_paths: &[String],
        cx: &mut Context<Self>,
    ) {
        let target_host = host.host.clone();
        let target_user = host.username.clone();
        let target_port = host.port;
        let project_to_remove = RemoteProject {
            paths: project_paths.to_vec(),
        };
        update_settings_file(self.fs.clone(), cx, move |settings, _| {
            if let Some(list) = settings.remote.ssh_connections.as_mut() {
                for conn in list.iter_mut() {
                    if conn.host == target_host
                        && conn.username == target_user
                        && conn.port == target_port
                    {
                        conn.projects.remove(&project_to_remove);
                    }
                }
            }
        });
    }

    fn deploy_host_context_menu(
        &mut self,
        host: SshHostItem,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.entity().downgrade();
        let context_menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            let h1 = host.clone();
            let p1 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Connect in Current Window"),
                None,
                move |window, cx| {
                    p1.update(cx, |this, cx| this.connect_host(&h1, false, window, cx))
                        .ok();
                },
            );

            let h2 = host.clone();
            let p2 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Connect in New Window"),
                None,
                move |window, cx| {
                    p2.update(cx, |this, cx| this.connect_host(&h2, true, window, cx))
                        .ok();
                },
            );

            let h3 = host.clone();
            let p3 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Open Remote Terminal"),
                None,
                move |window, cx| {
                    p3.update(cx, |this, cx| this.open_remote_terminal(&h3, window, cx))
                        .ok();
                },
            );

            menu = menu.separator();

            if let Some((config_path, line)) = host.config_file.clone() {
                let p4 = panel.clone();
                menu = menu.entry(
                    localization::localized_str!("Edit Host Config"),
                    None,
                    move |window, cx| {
                        p4.update(cx, |this, cx| {
                            this.open_ssh_config_file(config_path.clone(), Some(line), window, cx)
                        })
                        .ok();
                    },
                );
            }

            let h5 = host.clone();
            let p5 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Set Nickname"),
                None,
                move |window, cx| {
                    p5.update(cx, |this, cx| this.start_set_nickname(h5.clone(), window, cx))
                        .ok();
                },
            );

            let h6 = host.clone();
            let p6 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Test Connection"),
                None,
                move |window, cx| {
                    p6.update(cx, |this, cx| this.test_connection(&h6, window, cx))
                        .ok();
                },
            );

            let h7 = host.clone();
            let p7 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Disconnect & Reset Connection"),
                None,
                move |window, cx| {
                    p7.update(cx, |this, cx| {
                        this.disconnect_control_master(&h7, window, cx)
                    })
                    .ok();
                },
            );

            menu = menu.separator();

            let h8 = host.clone();
            let p8 = panel.clone();
            menu = menu.entry(
                localization::localized_str!("Delete Host"),
                None,
                move |window, cx| {
                    p8.update(cx, |this, cx| this.delete_host(&h8, window, cx))
                        .ok();
                },
            );

            menu
        });

        window.focus(&context_menu.focus_handle(cx), cx);
        let subscription = cx.subscribe(&context_menu, |this, _, _: &DismissEvent, cx| {
            this.context_menu.take();
            cx.notify();
        });
        self.context_menu = Some((context_menu, position, subscription));
        cx.notify();
    }

    fn render_header(&self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_includes = self.ssh_config_files.len() > 1;
        let config_paths: Vec<PathBuf> = if self.ssh_config_files.is_empty() {
            vec![user_ssh_config_file()]
        } else {
            self.ssh_config_files.iter().map(|f| f.path.clone()).collect()
        };
        let panel = cx.entity().downgrade();

        h_flex()
            .h(px(32.))
            .w_full()
            .px_3()
            .justify_between()
            .items_center()
            .child(
                Label::new(localization::localized_str!("Remote Explorer"))
                    .size(LabelSize::Small)
                    .weight(FontWeight::MEDIUM),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .child(
                        IconButton::new("ssh-panel-toggle-filter", IconName::MagnifyingGlass)
                            .icon_size(IconSize::Small)
                            .shape(IconButtonShape::Square)
                            .toggle_state(self.show_filter)
                            .tooltip(Tooltip::text(localization::localized_str!(
                                "Filter SSH hosts..."
                            )))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.show_filter = !this.show_filter;
                                if this.show_filter {
                                    this.filter_editor.focus_handle(cx).focus(window, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        IconButton::new("ssh-panel-add-host", IconName::Plus)
                            .icon_size(IconSize::Small)
                            .shape(IconButtonShape::Square)
                            .tooltip(Tooltip::text(localization::localized_str!("Add New SSH Host")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_add_host_input(window, cx);
                            })),
                    )
                    .child(
                        IconButton::new("ssh-panel-refresh", IconName::RotateCw)
                            .icon_size(IconSize::Small)
                            .shape(IconButtonShape::Square)
                            .tooltip(Tooltip::text(localization::localized_str!("Refresh")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.refresh(window, cx);
                            })),
                    )
                    .child(if has_includes {
                        PopoverMenu::new("ssh-panel-config-menu")
                            .menu(move |window, cx| {
                                let paths = config_paths.clone();
                                let panel = panel.clone();
                                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                                    for path in paths.iter() {
                                        let p = path.clone();
                                        let label = p.compact().display().to_string();
                                        let panel_ref = panel.clone();
                                        menu = menu.entry(label, None, move |window, cx| {
                                            panel_ref
                                                .update(cx, |this, cx| {
                                                    this.open_ssh_config_file(
                                                        p.clone(),
                                                        None,
                                                        window,
                                                        cx,
                                                    );
                                                })
                                                .ok();
                                        });
                                    }
                                    menu
                                }))
                            })
                            .trigger_with_tooltip(
                                IconButton::new("ssh-panel-open-config-menu", IconName::Settings)
                                    .icon_size(IconSize::Small)
                                    .shape(IconButtonShape::Square),
                                Tooltip::text(localization::localized_str!("Open SSH Config")),
                            )
                            .with_handle(self.config_menu_handle.clone())
                            .into_any_element()
                    } else {
                        IconButton::new("ssh-panel-open-config", IconName::Settings)
                            .icon_size(IconSize::Small)
                            .shape(IconButtonShape::Square)
                            .tooltip(Tooltip::text(localization::localized_str!("Open SSH Config")))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_ssh_config_file(user_ssh_config_file(), None, window, cx);
                            }))
                            .into_any_element()
                    }),
            )
    }

    fn render_inline_inputs(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut items = Vec::new();
        if let Some(editor) = &self.add_host_editor {
            items.push(
                div()
                    .px_2()
                    .py_1()
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(cx.theme().colors().editor_background)
                            .border_1()
                            .border_color(cx.theme().colors().border_focused)
                            .on_action(cx.listener(|this, _: &menu::Confirm, window, cx| {
                                this.submit_add_host(window, cx);
                            }))
                            .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| {
                                this.add_host_editor = None;
                                cx.notify();
                            }))
                            .child(editor.clone()),
                    )
                    .into_any_element(),
            );
        }
        if let Some((_, editor)) = &self.nickname_editor {
            items.push(
                div()
                    .px_2()
                    .py_1()
                    .child(
                        div()
                            .px_1p5()
                            .py_0p5()
                            .rounded_sm()
                            .bg(cx.theme().colors().editor_background)
                            .border_1()
                            .border_color(cx.theme().colors().border_focused)
                            .on_action(cx.listener(|this, _: &menu::Confirm, _, cx| {
                                this.submit_nickname(cx);
                            }))
                            .on_action(cx.listener(|this, _: &menu::Cancel, _, cx| {
                                this.nickname_editor = None;
                                cx.notify();
                            }))
                            .child(editor.clone()),
                    )
                    .into_any_element(),
            );
        }
        items
    }

    fn render_host_item(
        &self,
        host: &SshHostItem,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut elements = Vec::new();
        let host_key = host.key();
        let is_expanded = self.expanded_hosts.contains(&host_key);
        let is_connected_current = self.is_host_connected_in_current_window(host, cx);
        let is_active = self.is_host_active_anywhere(host, cx);
        let display_name = host.display_name();
        let secondary_label = host.secondary_label();

        let host_for_toggle = host_key.clone();
        let host_for_menu = host.clone();
        let host_for_curr = host.clone();
        let host_for_new = host.clone();
        let host_for_term = host.clone();

        let row_id = SharedString::from(format!("ssh-host-row-{host_key}"));

        let host_row = div()
            .id(row_id.clone())
            .group("ssh-host-row")
            .relative()
            .w_full()
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.deploy_host_context_menu(
                        host_for_menu.clone(),
                        event.position,
                        window,
                        cx,
                    );
                }),
            )
            .child(
                ListItem::new(SharedString::from(format!("ssh-host-{host_key}")))
                    .spacing(ListItemSpacing::Sparse)
                    .start_slot(
                        h_flex()
                            .gap_1()
                            .items_center()
                            .child(
                                div()
                                    .w(px(2.))
                                    .h(px(16.))
                                    .rounded_full()
                                    .when(is_connected_current, |this| {
                                        this.bg(cx.theme().colors().border_focused)
                                    }),
                            )
                            .child(
                                Icon::new(if is_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(IconSize::Small)
                                .color(Color::Muted),
                            )
                            .child(
                                div()
                                    .relative()
                                    .child(
                                        Icon::new(IconName::Server)
                                            .size(IconSize::Small)
                                            .color(if is_active {
                                                Color::Accent
                                            } else {
                                                Color::Muted
                                            }),
                                    )
                                    .when(is_active, |this| {
                                        this.child(
                                            div()
                                                .absolute()
                                                .bottom(px(-1.))
                                                .right(px(-1.))
                                                .w(px(6.))
                                                .h(px(6.))
                                                .rounded_full()
                                                .bg(cx.theme().status().success),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_baseline()
                            .overflow_hidden()
                            .child(
                                Label::new(display_name)
                                    .size(LabelSize::Default)
                                    .weight(if is_connected_current {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    }),
                            )
                            .when_some(secondary_label, |this, addr| {
                                this.child(
                                    Label::new(addr)
                                        .size(LabelSize::Small)
                                        .color(Color::Muted),
                                )
                            }),
                    )
                    .end_slot(
                        h_flex()
                            .gap_0p5()
                            .visible_on_hover("ssh-host-row")
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("ssh-conn-curr-{host_key}")),
                                    IconName::Link,
                                )
                                .icon_size(IconSize::XSmall)
                                .shape(IconButtonShape::Square)
                                .tooltip(Tooltip::text(localization::localized_str!(
                                    "Connect in Current Window"
                                )))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.connect_host(&host_for_curr, false, window, cx);
                                })),
                            )
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("ssh-conn-new-{host_key}")),
                                    IconName::ArrowUpRight,
                                )
                                .icon_size(IconSize::XSmall)
                                .shape(IconButtonShape::Square)
                                .tooltip(Tooltip::text(localization::localized_str!(
                                    "Connect in New Window"
                                )))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.connect_host(&host_for_new, true, window, cx);
                                })),
                            )
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("ssh-term-{host_key}")),
                                    IconName::Terminal,
                                )
                                .icon_size(IconSize::XSmall)
                                .shape(IconButtonShape::Square)
                                .tooltip(Tooltip::text(localization::localized_str!(
                                    "Open Remote Terminal"
                                )))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_remote_terminal(&host_for_term, window, cx);
                                })),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_expanded(&host_for_toggle, cx);
                    })),
            )
            .into_any_element();

        elements.push(host_row);

        if is_expanded {
            for (proj_idx, project_paths) in host.projects.iter().enumerate() {
                let first_path = project_paths.first().map(String::as_str).unwrap_or("");
                let path_obj = std::path::Path::new(first_path);
                let leaf_name = path_obj
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| first_path.to_string());
                let parent_path = path_obj
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .filter(|s| !s.is_empty());

                let h_open = host.clone();
                let p_open = project_paths.clone();
                let h_new = host.clone();
                let p_new = project_paths.clone();
                let h_rem = host.clone();
                let p_rem = project_paths.clone();

                let path_row = div()
                    .id(SharedString::from(format!(
                        "ssh-path-row-{host_key}-{proj_idx}"
                    )))
                    .group("ssh-path-row")
                    .w_full()
                    .pl(px(20.))
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .child(
                                div()
                                    .w(px(1.))
                                    .h(px(26.))
                                    .mr_2()
                                    .bg(cx.theme().colors().border_variant),
                            )
                            .child(
                                div().flex_1().overflow_hidden().child(
                                    ListItem::new(SharedString::from(format!(
                                        "ssh-path-{host_key}-{proj_idx}"
                                    )))
                                    .spacing(ListItemSpacing::Sparse)
                                    .start_slot(
                                        Icon::new(IconName::Folder)
                                            .size(IconSize::Small)
                                            .color(Color::Muted),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1p5()
                                            .items_baseline()
                                            .overflow_hidden()
                                            .child(
                                                Label::new(leaf_name).size(LabelSize::Default),
                                            )
                                            .when_some(parent_path, |this, parent| {
                                                this.child(
                                                    Label::new(parent)
                                                        .size(LabelSize::Small)
                                                        .color(Color::Muted),
                                                )
                                            }),
                                    )
                                    .end_slot(
                                        h_flex()
                                            .gap_0p5()
                                            .visible_on_hover("ssh-path-row")
                                            .child(
                                                IconButton::new(
                                                    SharedString::from(format!(
                                                        "ssh-path-new-{host_key}-{proj_idx}"
                                                    )),
                                                    IconName::ArrowUpRight,
                                                )
                                                .icon_size(IconSize::XSmall)
                                                .shape(IconButtonShape::Square)
                                                .tooltip(Tooltip::text(
                                                    localization::localized_str!(
                                                        "Connect in New Window"
                                                    ),
                                                ))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.open_remote_project_path(
                                                            &h_new,
                                                            p_new.clone(),
                                                            true,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                )),
                                            )
                                            .child(
                                                IconButton::new(
                                                    SharedString::from(format!(
                                                        "ssh-path-rm-{host_key}-{proj_idx}"
                                                    )),
                                                    IconName::Close,
                                                )
                                                .icon_size(IconSize::XSmall)
                                                .shape(IconButtonShape::Square)
                                                .tooltip(Tooltip::text(
                                                    localization::localized_str!(
                                                        "Remove from Recent Paths"
                                                    ),
                                                ))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.remove_recent_path(&h_rem, &p_rem, cx);
                                                })),
                                            ),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_remote_project_path(
                                            &h_open,
                                            p_open.clone(),
                                            false,
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                            ),
                    )
                    .into_any_element();

                elements.push(path_row);
            }

            let h_other = host.clone();
            let open_other_row = div()
                .id(SharedString::from(format!("ssh-open-other-{host_key}")))
                .w_full()
                .pl(px(20.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .child(
                            div()
                                .w(px(1.))
                                .h(px(26.))
                                .mr_2()
                                .bg(cx.theme().colors().border_variant),
                        )
                        .child(
                            div().flex_1().child(
                                ListItem::new(SharedString::from(format!(
                                    "ssh-open-other-item-{host_key}"
                                )))
                                .spacing(ListItemSpacing::Sparse)
                                .start_slot(
                                    Icon::new(IconName::Plus)
                                        .size(IconSize::Small)
                                        .color(Color::Muted),
                                )
                                .child(
                                    Label::new(localization::localized_str!(
                                        "Open Folder on Host..."
                                    ))
                                    .size(LabelSize::Small)
                                    .color(Color::Muted),
                                )
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.connect_host(&h_other, false, window, cx);
                                })),
                            ),
                        ),
                )
                .into_any_element();

            elements.push(open_other_row);
        }

        elements
    }
}

impl Render for SshPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.filter_editor.read(cx).text(cx);
        let filtered_hosts: Vec<SshHostItem> = self
            .hosts
            .iter()
            .filter(|h| h.matches_filter(&query))
            .cloned()
            .collect();

        let mut list_items = Vec::new();
        for host in &filtered_hosts {
            list_items.extend(self.render_host_item(host, cx));
        }

        let show_filter = self.show_filter || !query.is_empty();
        let ssh_expanded = self.ssh_section_expanded;

        v_flex()
            .key_context("SshPanel")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().panel_background)
            .child(self.render_header(window, cx))
            .when(show_filter, |this| {
                this.child(
                    div()
                        .px_2()
                        .py_1()
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(cx.theme().colors().editor_background)
                                .border_1()
                                .border_color(cx.theme().colors().border_variant)
                                .child(self.filter_editor.clone()),
                        ),
                )
            })
            .children(self.render_inline_inputs(cx))
            .child(
                h_flex()
                    .id("ssh-panel-section-header")
                    .h(px(26.))
                    .w_full()
                    .px_2()
                    .gap_1()
                    .items_center()
                    .cursor_pointer()
                    .hover(|style| style.bg(cx.theme().colors().ghost_element_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ssh_section_expanded = !this.ssh_section_expanded;
                        cx.notify();
                    }))
                    .child(
                        Icon::new(if ssh_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(IconSize::Small)
                        .color(Color::Muted),
                    )
                    .child(
                        Label::new("SSH")
                            .size(LabelSize::Default)
                            .weight(FontWeight::SEMIBOLD),
                    ),
            )
            .child(
                div()
                    .id("ssh-panel-host-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .py_0p5()
                    .when(ssh_expanded, |this| this.children(list_items)),
            )
            .children(self.context_menu.as_ref().map(|(menu, position, _)| {
                gpui::deferred(
                    gpui::anchored()
                        .position(*position)
                        .anchor(Anchor::TopLeft)
                        .child(menu.clone()),
                )
                .with_priority(1)
            }))
    }
}

impl Focusable for SshPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EventEmitter<PanelEvent> for SshPanel {}

impl Panel for SshPanel {
    fn persistent_name() -> &'static str {
        "SshPanel"
    }

    fn panel_key() -> &'static str {
        SSH_PANEL_KEY
    }

    fn position(&self, _: &Window, cx: &App) -> DockPosition {
        match SshPanelSettings::get_global(cx).dock {
            DockSide::Left => DockPosition::Left,
            DockSide::Right => DockPosition::Right,
        }
    }

    fn position_is_valid(&self, position: DockPosition) -> bool {
        matches!(position, DockPosition::Left | DockPosition::Right)
    }

    fn set_position(&mut self, position: DockPosition, _: &mut Window, cx: &mut Context<Self>) {
        update_settings_file(self.fs.clone(), cx, move |settings, _| {
            let dock = match position {
                DockPosition::Left | DockPosition::Bottom => DockSide::Left,
                DockPosition::Right => DockSide::Right,
            };
            settings.ssh_panel.get_or_insert_default().dock = Some(dock);
        });
    }

    fn default_size(&self, _: &Window, cx: &App) -> Pixels {
        self.width
            .unwrap_or_else(|| SshPanelSettings::get_global(cx).default_width)
    }

    fn icon(&self, _: &Window, cx: &App) -> Option<IconName> {
        SshPanelSettings::get_global(cx)
            .button
            .then_some(IconName::Server)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some(localization::localized_str!("Remote Explorer"))
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        Box::new(ToggleFocus)
    }

    fn activation_priority(&self) -> u32 {
        7
    }

    fn hide_button_setting(&self, _: &App) -> Option<workspace::HideStatusItem> {
        Some(workspace::HideStatusItem::new(|settings| {
            settings.ssh_panel.get_or_insert_default().button = Some(false);
        }))
    }
}

fn ssh_options_match_host(opts: &SshConnectionOptions, host: &SshHostItem) -> bool {
    let opts_host = opts.host.to_string();
    let host_matches = opts_host == host.host
        || host
            .hostname
            .as_deref()
            .is_some_and(|hn| hn == opts_host);
    if !host_matches {
        return false;
    }
    let user_matches = opts.username == host.username
        || opts.username.is_none()
        || host.username.is_none();
    let port_matches = opts.port.unwrap_or(22) == host.port.unwrap_or(22);
    user_matches && port_matches
}

pub(crate) fn merge_ssh_hosts(
    settings_connections: &[settings::SshConnection],
    config_entries: &[(PathBuf, SshConfigHostEntry)],
    recent_remote_projects: &[(SshConnectionOptions, Vec<String>)],
) -> Vec<SshHostItem> {
    let mut items: Vec<SshHostItem> = Vec::new();

    for (idx, conn) in settings_connections.iter().enumerate() {
        let mut projects: Vec<Vec<String>> =
            conn.projects.iter().map(|p| p.paths.clone()).collect();
        for (recent_ssh, recent_paths) in recent_remote_projects {
            if recent_ssh.host.to_string() == conn.host
                && recent_ssh.username == conn.username
                && recent_ssh.port.unwrap_or(22) == conn.port.unwrap_or(22)
                && !projects.contains(recent_paths)
            {
                projects.push(recent_paths.clone());
            }
        }

        items.push(SshHostItem {
            host: conn.host.clone(),
            hostname: None,
            username: conn.username.clone(),
            port: conn.port,
            args: conn.args.clone(),
            nickname: conn.nickname.clone(),
            projects,
            source_settings_index: Some(idx),
            config_file: None,
            upload_binary_over_ssh: conn.upload_binary_over_ssh,
            port_forwards: conn.port_forwards.clone(),
            connection_timeout: conn.connection_timeout,
        });
    }

    for (path, entry) in config_entries {
        if let Some(existing) = items.iter_mut().find(|item| {
            let same_alias = item.host == entry.alias
                && (item.username == entry.user
                    || item.username.is_none()
                    || entry.user.is_none())
                && item.port.unwrap_or(22) == entry.port.unwrap_or(22);
            let same_addr = entry.hostname.as_deref().is_some_and(|hn| {
                item.host == hn
                    && item.username == entry.user
                    && item.port.unwrap_or(22) == entry.port.unwrap_or(22)
            });
            same_alias || same_addr
        }) {
            if existing.hostname.is_none() {
                existing.hostname = entry.hostname.clone();
            }
            if existing.username.is_none() {
                existing.username = entry.user.clone();
            }
            if existing.port.is_none() {
                existing.port = entry.port;
            }
            if existing.config_file.is_none() {
                existing.config_file = Some((path.clone(), entry.line_number));
            }
        } else {
            let mut projects = Vec::new();
            for (recent_ssh, recent_paths) in recent_remote_projects {
                if recent_ssh.host.to_string() == entry.alias
                    && !projects.contains(recent_paths)
                {
                    projects.push(recent_paths.clone());
                }
            }
            items.push(SshHostItem {
                host: entry.alias.clone(),
                hostname: entry.hostname.clone(),
                username: entry.user.clone(),
                port: entry.port,
                args: Vec::new(),
                nickname: None,
                projects,
                source_settings_index: None,
                config_file: Some((path.clone(), entry.line_number)),
                upload_binary_over_ssh: None,
                port_forwards: None,
                connection_timeout: None,
            });
        }
    }

    items
}

fn resolve_include_paths(pattern: &str) -> Vec<PathBuf> {
    let expanded = if let Some(rest) = pattern.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            PathBuf::from(home).join(rest)
        } else {
            PathBuf::from(pattern)
        }
    } else {
        let p = PathBuf::from(pattern);
        if p.is_absolute() {
            p
        } else if let Some(parent) = user_ssh_config_file().parent() {
            parent.join(p)
        } else {
            p
        }
    };

    let expanded_str = expanded.to_string_lossy();
    if !expanded_str.contains('*') {
        return if expanded.is_file() {
            vec![expanded]
        } else {
            Vec::new()
        };
    }

    let Some(parent) = expanded.parent() else {
        return Vec::new();
    };
    let Some(file_pattern) = expanded.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let (prefix, suffix) = file_pattern.split_once('*').unwrap_or((file_pattern, ""));
    let Ok(read_dir) = std::fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut matched = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_file()
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && name.starts_with(prefix)
            && name.ends_with(suffix)
        {
            matched.push(path);
        }
    }
    matched.sort();
    matched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_and_deduplicates_settings_and_ssh_config() {
        let settings = vec![settings::SshConnection {
            host: "prod-web".to_string(),
            username: Some("ubuntu".to_string()),
            port: Some(22),
            args: vec![],
            projects: BTreeSet::from([RemoteProject {
                paths: vec!["/var/www/app".to_string()],
            }]),
            nickname: Some("Production".to_string()),
            upload_binary_over_ssh: None,
            port_forwards: None,
            connection_timeout: None,
        }];

        let config_entries = vec![
            (
                PathBuf::from("/Users/test/.ssh/config"),
                SshConfigHostEntry {
                    alias: "prod-web".to_string(),
                    hostname: Some("10.0.1.50".to_string()),
                    user: Some("ubuntu".to_string()),
                    port: Some(22),
                    line_number: 5,
                },
            ),
            (
                PathBuf::from("/Users/test/.ssh/config"),
                SshConfigHostEntry {
                    alias: "staging".to_string(),
                    hostname: Some("10.0.1.51".to_string()),
                    user: Some("deploy".to_string()),
                    port: Some(2222),
                    line_number: 11,
                },
            ),
        ];

        let merged = merge_ssh_hosts(&settings, &config_entries, &[]);
        assert_eq!(merged.len(), 2);

        assert_eq!(merged[0].host, "prod-web");
        assert_eq!(merged[0].nickname.as_deref(), Some("Production"));
        assert_eq!(merged[0].hostname.as_deref(), Some("10.0.1.50"));
        assert_eq!(
            merged[0].config_file,
            Some((PathBuf::from("/Users/test/.ssh/config"), 5))
        );
        assert_eq!(merged[0].projects, vec![vec!["/var/www/app".to_string()]]);

        assert_eq!(merged[1].host, "staging");
        assert_eq!(merged[1].port, Some(2222));
        assert!(merged[1].matches_filter("10.0.1.51"));
        assert!(merged[1].matches_filter("deploy"));
        assert!(!merged[1].matches_filter("nonexistent"));
    }
}
