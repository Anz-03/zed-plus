use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};
use settings_content::SettingsContent;
use settings_json::parse_json_with_comments;

use crate::vscode_import::VsCodeSettings;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct VsCodeWorkspaceFolder {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct VsCodeWorkspaceFile {
    #[serde(default)]
    pub folders: Vec<VsCodeWorkspaceFolder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch: Option<serde_json::Value>,
}

#[derive(Clone, Debug)]
pub struct ResolvedWorkspaceFolder {
    pub path: PathBuf,
    pub name: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ParsedCodeWorkspace {
    pub workspace_file: PathBuf,
    pub folders: Vec<ResolvedWorkspaceFolder>,
    pub settings_json: Option<String>,
    pub settings_content: Option<SettingsContent>,
    pub tasks_json: Option<String>,
    pub launch_json: Option<String>,
}

pub fn is_code_workspace_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("code-workspace"))
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn expand_workspace_vars_in_str(
    input: &str,
    default_folder: &str,
    named_folders: &HashMap<String, String>,
) -> String {
    let mut out = input.replace("${workspaceFolder}", default_folder);
    for (name, path) in named_folders {
        let token = format!("${{workspaceFolder:{name}}}");
        if out.contains(&token) {
            out = out.replace(&token, path);
        }
    }
    out
}

fn expand_workspace_vars_in_value(
    value: &mut serde_json::Value,
    default_folder: &str,
    named_folders: &HashMap<String, String>,
) {
    match value {
        serde_json::Value::String(s) => {
            *s = expand_workspace_vars_in_str(s, default_folder, named_folders);
        }
        serde_json::Value::Array(arr) => {
            for item in arr {
                expand_workspace_vars_in_value(item, default_folder, named_folders);
            }
        }
        serde_json::Value::Object(map) => {
            for (_, v) in map.iter_mut() {
                expand_workspace_vars_in_value(v, default_folder, named_folders);
            }
        }
        _ => {}
    }
}

pub fn parse_code_workspace_str(
    content: &str,
    workspace_file: &Path,
) -> Result<ParsedCodeWorkspace> {
    let mut parsed: VsCodeWorkspaceFile = parse_json_with_comments(content)
        .with_context(|| format!("parsing VS Code workspace file {}", workspace_file.display()))?;

    let base_dir = workspace_file
        .parent()
        .unwrap_or_else(|| Path::new("."));

    let mut folders = Vec::with_capacity(parsed.folders.len());
    let mut named_folders = HashMap::new();

    for folder in parsed.folders {
        let raw_path = Path::new(&folder.path);
        let resolved = if raw_path.is_absolute() {
            normalize_path(raw_path)
        } else {
            normalize_path(&base_dir.join(raw_path))
        };
        if let Some(name) = &folder.name {
            named_folders.insert(name.clone(), resolved.to_string_lossy().into_owned());
        } else if let Some(file_name) = resolved.file_name().and_then(|n| n.to_str()) {
            named_folders
                .entry(file_name.to_string())
                .or_insert_with(|| resolved.to_string_lossy().into_owned());
        }
        folders.push(ResolvedWorkspaceFolder {
            path: resolved,
            name: folder.name,
        });
    }

    let default_folder = folders
        .first()
        .map(|f| f.path.to_string_lossy().into_owned())
        .unwrap_or_else(|| base_dir.to_string_lossy().into_owned());

    let settings_content = if let Some(settings_val) = parsed.settings.as_mut() {
        expand_workspace_vars_in_value(settings_val, &default_folder, &named_folders);
        serde_json::to_string(settings_val)
            .ok()
            .and_then(|raw| VsCodeSettings::from_str(&raw, crate::vscode_import::VsCodeSettingsSource::VsCode).ok())
            .map(|vs| vs.settings_content())
    } else {
        None
    };

    let settings_json = settings_content
        .as_ref()
        .and_then(|content| serde_json::to_string_pretty(content).ok());

    let tasks_json = parsed.tasks.as_mut().and_then(|tasks_val| {
        expand_workspace_vars_in_value(tasks_val, &default_folder, &named_folders);
        serde_json::to_string_pretty(tasks_val).ok()
    });

    let launch_json = parsed.launch.as_mut().and_then(|launch_val| {
        expand_workspace_vars_in_value(launch_val, &default_folder, &named_folders);
        serde_json::to_string_pretty(launch_val).ok()
    });

    Ok(ParsedCodeWorkspace {
        workspace_file: workspace_file.to_path_buf(),
        folders,
        settings_json,
        settings_content,
        tasks_json,
        launch_json,
    })
}

pub fn convert_vscode_settings_str(content: &str, workspace_folder: &Path) -> Result<String> {
    let mut val: serde_json::Value = parse_json_with_comments(content)
        .context("parsing .vscode/settings.json")?;
    let default_folder = workspace_folder.to_string_lossy().into_owned();
    let named_folders = HashMap::new();
    expand_workspace_vars_in_value(&mut val, &default_folder, &named_folders);
    let raw = serde_json::to_string(&val)?;
    let vs = VsCodeSettings::from_str(&raw, crate::vscode_import::VsCodeSettingsSource::VsCode)?;
    let content = vs.settings_content();
    Ok(serde_json::to_string_pretty(&content)?)
}

pub fn parse_code_workspace_file(workspace_file: &Path) -> Result<ParsedCodeWorkspace> {
    let content = std::fs::read_to_string(workspace_file)
        .with_context(|| format!("reading VS Code workspace file {}", workspace_file.display()))?;
    parse_code_workspace_str(&content, workspace_file)
}

pub fn serialize_code_workspace(folder_paths: &[PathBuf], output_file: &Path) -> Result<String> {
    let base_dir = output_file.parent().unwrap_or_else(|| Path::new("."));
    let folders = folder_paths
        .iter()
        .map(|p| {
            let rel = p.strip_prefix(base_dir).map(Path::to_path_buf).unwrap_or_else(|_| p.clone());
            VsCodeWorkspaceFolder {
                path: rel.to_string_lossy().into_owned(),
                name: None,
            }
        })
        .collect();
    let ws = VsCodeWorkspaceFile {
        folders,
        settings: Some(serde_json::json!({})),
        tasks: None,
        launch: None,
    };
    Ok(serde_json::to_string_pretty(&ws)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_code_workspace_folders_and_clangd_settings() {
        let jsonc = r#"{
            // Multi-repo workspace
            "folders": [
                { "name": "core", "path": "./repo_core" },
                { "name": "app", "path": "../repo_app" },
            ],
            "settings": {
                "clangd.path": "/opt/homebrew/opt/llvm/bin/clangd",
                "clangd.arguments": [
                    "--compile-commands-dir=${workspaceFolder:core}/build",
                    "--header-insertion=never"
                ],
                "clangd.fallbackFlags": ["-std=c++20", "-I${workspaceFolder}/include"],
            },
            "tasks": {
                "version": "2.0.0",
                "tasks": [
                    { "label": "build", "type": "shell", "command": "cmake --build ${workspaceFolder:core}/build" }
                ]
            }
        }"#;

        let ws_path = Path::new("/tmp/ws/project.code-workspace");
        let parsed = parse_code_workspace_str(jsonc, ws_path).unwrap();
        assert_eq!(parsed.folders.len(), 2);
        assert_eq!(parsed.folders[0].path, PathBuf::from("/tmp/ws/repo_core"));
        assert_eq!(parsed.folders[0].name.as_deref(), Some("core"));
        assert_eq!(parsed.folders[1].path, PathBuf::from("/tmp/repo_app"));

        let settings = parsed.settings_content.expect("settings_content should be parsed");
        let clangd = settings.project.lsp.0.get("clangd").expect("clangd lsp settings");
        let binary = clangd.binary.as_ref().expect("clangd binary");
        assert_eq!(binary.path.as_deref(), Some("/opt/homebrew/opt/llvm/bin/clangd"));
        assert_eq!(
            binary.arguments.as_deref(),
            Some(&[
                "--compile-commands-dir=/tmp/ws/repo_core/build".to_string(),
                "--header-insertion=never".to_string(),
            ][..])
        );
        let init_opts = clangd
            .initialization_options
            .as_ref()
            .expect("initialization_options");
        assert_eq!(
            init_opts["fallbackFlags"],
            serde_json::json!(["-std=c++20", "-I/tmp/ws/repo_core/include"])
        );
        assert!(parsed.tasks_json.unwrap().contains("/tmp/ws/repo_core/build"));
    }
}
