use std::collections::HashMap;
use std::ops::Range;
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

pub fn is_vscode_settings_path(path: &Path) -> bool {
    let mut components = path.components().rev();
    matches!(
        (components.next(), components.next()),
        (
            Some(Component::Normal(file)),
            Some(Component::Normal(dir)),
        ) if file.eq_ignore_ascii_case("settings.json") && dir.eq_ignore_ascii_case(".vscode")
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VsCodeSettingStatus {
    Active,
    OverriddenByZed,
    Unsupported,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VsCodeKeyDiagnostic {
    pub key: String,
    pub status: VsCodeSettingStatus,
    pub key_range: Range<usize>,
}

/// Checks whether every leaf value populated by `mapped` is also explicitly
/// present in `zed_settings` (meaning `.zed/settings.json` overrides it).
fn json_value_is_overridden(mapped: &serde_json::Value, zed_settings: &serde_json::Value) -> bool {
    match (mapped, zed_settings) {
        (serde_json::Value::Object(m_map), serde_json::Value::Object(z_map)) => {
            if m_map.is_empty() {
                return false;
            }
            m_map.iter().all(|(k, v)| {
                z_map
                    .get(k)
                    .is_some_and(|zv| json_value_is_overridden(v, zv))
            })
        }
        (serde_json::Value::Object(_), _) => false,
        _ => true,
    }
}

fn is_empty_json_object(value: &serde_json::Value) -> bool {
    matches!(value, serde_json::Value::Object(map) if map.is_empty())
}

/// Scans JSONC text and returns `(key, byte_range_of_quoted_key)` for all keys
/// inside either the root object (`nested_object_key == None`) or a named
/// top-level object such as `"settings"` (`nested_object_key == Some("settings")`).
fn scan_jsonc_object_keys(
    source: &str,
    nested_object_key: Option<&str>,
) -> Vec<(String, Range<usize>)> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut depth: usize = 0;
    let mut expect_key = false;
    let mut in_target_object = nested_object_key.is_none();
    let mut target_depth: usize = 1;
    let mut pending_root_key: Option<String> = None;
    let mut results = Vec::new();

    while i < len {
        let b = bytes[i];
        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            continue;
        }
        // String literal
        if b == b'"' {
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' {
                    i = (i + 2).min(len);
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let end = i;
            if expect_key {
                let raw_slice = &source[start..end];
                let decoded = serde_json::from_str::<String>(raw_slice)
                    .unwrap_or_else(|_| source[start + 1..end.saturating_sub(1)].to_string());
                if nested_object_key.is_some() && depth == 1 {
                    pending_root_key = Some(decoded);
                } else if in_target_object && depth == target_depth {
                    results.push((decoded, start..end));
                }
                expect_key = false;
            }
            continue;
        }
        match b {
            b'{' => {
                if nested_object_key.is_some() && depth == 1 {
                    if pending_root_key.as_deref() == nested_object_key {
                        in_target_object = true;
                        target_depth = 2;
                    }
                    pending_root_key = None;
                }
                depth += 1;
                if in_target_object && depth == target_depth {
                    expect_key = true;
                } else if nested_object_key.is_some() && depth == 1 {
                    expect_key = true;
                } else {
                    expect_key = false;
                }
            }
            b'}' => {
                if in_target_object && depth == target_depth && nested_object_key.is_some() {
                    in_target_object = false;
                }
                depth = depth.saturating_sub(1);
                expect_key = false;
            }
            b',' => {
                if (in_target_object && depth == target_depth)
                    || (nested_object_key.is_some() && depth == 1)
                {
                    expect_key = true;
                }
            }
            b':' => {
                expect_key = false;
            }
            b'[' | b']' => {
                if nested_object_key.is_some() && depth == 1 {
                    pending_root_key = None;
                }
            }
            _ => {}
        }
        i += 1;
    }
    results
}

/// Returns the subset of `mapped` that differs from `baseline`.
fn json_diff(
    mapped: &serde_json::Value,
    baseline: &serde_json::Value,
) -> Option<serde_json::Value> {
    if mapped == baseline {
        return None;
    }
    match (mapped, baseline) {
        (serde_json::Value::Object(m_map), serde_json::Value::Object(b_map)) => {
            let mut out = serde_json::Map::new();
            for (k, mv) in m_map {
                let diff = match b_map.get(k) {
                    Some(bv) => json_diff(mv, bv),
                    None => Some(mv.clone()),
                };
                if let Some(d) = diff {
                    out.insert(k.clone(), d);
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(serde_json::Value::Object(out))
            }
        }
        _ => Some(mapped.clone()),
    }
}

/// Diagnoses each VS Code setting key in `.vscode/settings.json` or the
/// `"settings"` section of a `.code-workspace` file using the exact same
/// `VsCodeSettings` converter that Zed+ uses at runtime.
pub fn diagnose_vscode_settings_str(
    content: &str,
    is_code_workspace: bool,
    zed_settings_json: Option<&str>,
) -> Vec<VsCodeKeyDiagnostic> {
    let Ok(root_val) = parse_json_with_comments::<serde_json::Value>(content) else {
        return Vec::new();
    };
    let settings_obj = if is_code_workspace {
        root_val.get("settings").and_then(|v| v.as_object())
    } else {
        root_val.as_object()
    };
    let Some(settings_obj) = settings_obj else {
        return Vec::new();
    };

    let baseline = VsCodeSettings::from_str("{}", crate::vscode_import::VsCodeSettingsSource::VsCode)
        .ok()
        .and_then(|vs| serde_json::to_value(vs.settings_content()).ok())
        .unwrap_or_else(|| serde_json::Value::Object(serde_json::Map::new()));

    let zed_val: Option<serde_json::Value> =
        zed_settings_json.and_then(|raw| parse_json_with_comments(raw).ok());

    let nested_key = is_code_workspace.then_some("settings");
    let key_ranges = scan_jsonc_object_keys(content, nested_key);

    key_ranges
        .into_iter()
        .filter_map(|(key, key_range)| {
            let value = settings_obj.get(&key)?;
            let mut single = serde_json::Map::new();
            single.insert(key.clone(), value.clone());
            let status = match serde_json::to_string(&single)
                .ok()
                .and_then(|raw| {
                    VsCodeSettings::from_str(&raw, crate::vscode_import::VsCodeSettingsSource::VsCode)
                        .ok()
                })
                .and_then(|vs| serde_json::to_value(vs.settings_content()).ok())
                .and_then(|mapped| json_diff(&mapped, &baseline))
            {
                None => VsCodeSettingStatus::Unsupported,
                Some(diff) if is_empty_json_object(&diff) => VsCodeSettingStatus::Unsupported,
                Some(diff) => {
                    if zed_val
                        .as_ref()
                        .is_some_and(|zv| json_value_is_overridden(&diff, zv))
                    {
                        VsCodeSettingStatus::OverriddenByZed
                    } else {
                        VsCodeSettingStatus::Active
                    }
                }
            };
            Some(VsCodeKeyDiagnostic {
                key,
                status,
                key_range,
            })
        })
        .collect()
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

    #[test]
    fn test_diagnose_vscode_settings_statuses() {
        let vscode_json = r#"{
            // comment
            "editor.tabSize": 2,
            "clangd.path": "/opt/homebrew/opt/llvm/bin/clangd",
            "some.totally.unknown.setting": true
        }"#;
        let zed_json = r#"{
            "tab_size": 4
        }"#;
        let diagnostics = diagnose_vscode_settings_str(vscode_json, false, Some(zed_json));
        assert_eq!(diagnostics.len(), 3);
        assert_eq!(diagnostics[0].key, "editor.tabSize");
        assert_eq!(diagnostics[0].status, VsCodeSettingStatus::OverriddenByZed);
        assert_eq!(
            &vscode_json[diagnostics[0].key_range.clone()],
            "\"editor.tabSize\""
        );
        assert_eq!(diagnostics[1].key, "clangd.path");
        assert_eq!(diagnostics[1].status, VsCodeSettingStatus::Active);
        assert_eq!(diagnostics[2].key, "some.totally.unknown.setting");
        assert_eq!(diagnostics[2].status, VsCodeSettingStatus::Unsupported);
    }

    #[test]
    fn test_diagnose_code_workspace_settings_section() {
        let workspace_json = r#"{
            "folders": [{ "path": "." }],
            "settings": {
                "clangd.arguments": ["--header-insertion=never"],
                "fake.unsupported": 123
            }
        }"#;
        let diagnostics = diagnose_vscode_settings_str(workspace_json, true, None);
        assert_eq!(diagnostics.len(), 2);
        assert_eq!(diagnostics[0].key, "clangd.arguments");
        assert_eq!(diagnostics[0].status, VsCodeSettingStatus::Active);
        assert_eq!(diagnostics[1].key, "fake.unsupported");
        assert_eq!(diagnostics[1].status, VsCodeSettingStatus::Unsupported);
    }
}
