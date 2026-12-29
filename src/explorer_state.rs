//! 资源管理器文件夹结构持久化：记录上次打开的工作区、根目录折叠状态及每个工作区已展开的子文件夹。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use crate::projects::{data_dir, normalize_path, now_unix, path_key, resolve_path};

pub const MAX_STORED_WORKSPACES: usize = 50;

pub fn state_file() -> PathBuf {
    data_dir().join("explorer.json")
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkspaceExplorerState {
    pub root_path: String,
    pub collapsed: bool,
    pub expanded_dirs: Vec<String>,
    pub updated_at: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ExplorerState {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_workspace: Option<String>,
    pub workspaces: HashMap<String, WorkspaceExplorerState>,
}

impl ExplorerState {
    pub fn valid_last_workspace(&self) -> Option<PathBuf> {
        let raw = self.last_workspace.as_deref()?;
        let path = resolve_path(raw);
        path.is_dir().then_some(path)
    }

    pub fn workspace_for(&self, root: &Path) -> Option<&WorkspaceExplorerState> {
        let key = path_key(&root.to_string_lossy());
        self.workspaces.get(&key)
    }

    pub fn record_workspace(&mut self, root: &Path, collapsed: bool, expanded_dirs: Vec<String>) {
        let display = normalize_path(&root.to_string_lossy());
        let key = display.to_lowercase();
        if key.is_empty() {
            return;
        }
        self.last_workspace = Some(display.clone());
        self.workspaces.insert(
            key.clone(),
            WorkspaceExplorerState {
                root_path: display,
                collapsed,
                expanded_dirs,
                updated_at: now_unix(),
            },
        );
        if self.workspaces.len() > MAX_STORED_WORKSPACES {
            let mut entries: Vec<(String, u64)> = self
                .workspaces
                .iter()
                .filter(|(k, _)| *k != &key)
                .map(|(k, v)| (k.clone(), v.updated_at))
                .collect();
            entries.sort_by_key(|(_, ts)| *ts);
            let remove_count = self.workspaces.len() - MAX_STORED_WORKSPACES;
            for (old_key, _) in entries.into_iter().take(remove_count) {
                self.workspaces.remove(&old_key);
            }
        }
    }
}

/// 将绝对路径转换为相对工作区的 `/` 分隔路径，忽略工作区外的路径并按大小写无关去重排序。
pub fn relative_expanded_dirs(root: &Path, expanded: &[PathBuf]) -> Vec<String> {
    let root_norm = normalize_path(&root.to_string_lossy());
    let root_lower = root_norm.to_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in expanded {
        let rel = match path.strip_prefix(root) {
            Ok(stripped) => stripped
                .components()
                .filter_map(|c| {
                    let s = c.as_os_str().to_string_lossy();
                    (!s.is_empty() && s != "." && s != "..").then(|| s.into_owned())
                })
                .collect::<Vec<_>>()
                .join("/"),
            Err(_) => {
                let p_norm = normalize_path(&path.to_string_lossy());
                let p_lower = p_norm.to_lowercase();
                if p_lower == root_lower {
                    continue;
                }
                let prefix = if root_lower.ends_with('\\') {
                    root_lower.clone()
                } else {
                    format!("{root_lower}\\")
                };
                let Some(_) = p_lower.strip_prefix(&prefix) else {
                    continue;
                };
                let Some(rest) = p_norm.get(prefix.len()..) else {
                    continue;
                };
                rest.split(['\\', '/'])
                    .filter(|s| !s.is_empty() && *s != "." && *s != "..")
                    .collect::<Vec<_>>()
                    .join("/")
            }
        };
        if rel.is_empty() {
            continue;
        }
        if seen.insert(rel.to_lowercase()) {
            out.push(rel);
        }
    }
    out.sort_by_key(|s| s.to_lowercase());
    out
}

/// 根据相对路径列表还原工作区下的子文件夹绝对路径。
pub fn expanded_paths_for(root: &Path, rels: &[String]) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    for rel in rels {
        let mut path = root.to_path_buf();
        let mut pushed = false;
        for part in rel.split(['/', '\\']) {
            if part.is_empty() || part == "." || part == ".." {
                continue;
            }
            path.push(part);
            pushed = true;
        }
        if pushed {
            out.insert(path);
        }
    }
    out
}

pub fn load_from(path: &Path) -> Result<ExplorerState, String> {
    if !path.exists() {
        return Ok(ExplorerState::default());
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(ExplorerState::default());
    }
    serde_json::from_str(&text).map_err(|e| format!("explorer.json 格式错误: {e}"))
}

/// 读取最新磁盘状态后仅更新当前工作区并原子写回，避免多窗口相互覆盖其他工作区记录。
pub fn save_workspace(
    path: &Path,
    root: &Path,
    collapsed: bool,
    expanded_dirs: Vec<String>,
) -> Result<ExplorerState, String> {
    let mut state = load_from(path).unwrap_or_default();
    state.record_workspace(root, collapsed, expanded_dirs);
    let parent = path.parent().ok_or("状态目录不可用")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    let text = serde_json::to_string_pretty(&state).map_err(|e| format!("序列化失败: {e}"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    file.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    file.write_all(b"\n").map_err(|e| e.to_string())?;
    file.persist(path)
        .map_err(|e| format!("写入 explorer.json 失败: {e}"))?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_save_and_load_preserves_last_workspace_and_expanded_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("project");
        fs_create(&ws.join("a/b"));
        let state_path = dir.path().join("state").join("explorer.json");

        let saved = save_workspace(&state_path, &ws, true, vec!["a".into(), "a/b".into()]).unwrap();
        let loaded = load_from(&state_path).unwrap();
        assert_eq!(loaded, saved);
        assert_eq!(
            loaded.valid_last_workspace().map(|p| path_key(&p.to_string_lossy())),
            Some(path_key(&ws.to_string_lossy()))
        );
        let entry = loaded.workspace_for(&ws).unwrap();
        assert!(entry.collapsed);
        assert_eq!(entry.expanded_dirs, vec!["a", "a/b"]);
    }

    #[test]
    fn relative_and_expanded_paths_normalize_separators_and_deduplicate() {
        let root = Path::new(r"D:\work\proj");
        let expanded = vec![
            PathBuf::from(r"D:\work\proj\a\b"),
            PathBuf::from(r"d:\WORK\PROJ\A\B"),
            PathBuf::from(r"D:\work\proj\c"),
            PathBuf::from(r"D:\other\outside"),
            PathBuf::from(r"D:\work\proj"),
        ];
        let rels = relative_expanded_dirs(root, &expanded);
        assert_eq!(rels, vec!["a/b", "c"]);

        let restored = expanded_paths_for(root, &["a\\b".into(), "../escape".into(), "c".into()]);
        assert!(restored.contains(&root.join("a").join("b")));
        assert!(restored.contains(&root.join("c")));
        assert!(restored.contains(&root.join("escape")));
        assert_eq!(restored.len(), 3);
    }

    #[test]
    fn valid_last_workspace_returns_none_for_missing_dir() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone");
        let state = ExplorerState {
            last_workspace: Some(missing.to_string_lossy().into_owned()),
            workspaces: HashMap::new(),
        };
        assert_eq!(state.valid_last_workspace(), None);
    }

    #[test]
    fn prunes_oldest_workspaces_beyond_limit() {
        let mut state = ExplorerState::default();
        for i in 0..MAX_STORED_WORKSPACES {
            let root = PathBuf::from(format!(r"C:\ws\p{i:02}"));
            let key = path_key(&root.to_string_lossy());
            state.workspaces.insert(
                key,
                WorkspaceExplorerState {
                    root_path: root.to_string_lossy().into_owned(),
                    collapsed: false,
                    expanded_dirs: Vec::new(),
                    updated_at: i as u64,
                },
            );
        }
        let newest = PathBuf::from(r"C:\ws\newest");
        state.record_workspace(&newest, false, vec!["sub".into()]);
        assert_eq!(state.workspaces.len(), MAX_STORED_WORKSPACES);
        assert!(state.workspace_for(&newest).is_some());
        assert!(state.workspace_for(Path::new(r"C:\ws\p00")).is_none());
        assert!(state.workspace_for(Path::new(r"C:\ws\p01")).is_some());
    }

    fn fs_create(path: &Path) {
        std::fs::create_dir_all(path).unwrap();
    }
}
