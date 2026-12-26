//! Project Manager：收藏项目、projects.json / settings.json 持久化与文件夹自动检测。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    #[serde(default)]
    pub name: String,
    #[serde(rename = "rootPath", default)]
    pub root_path: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(rename = "lastOpened", default)]
    pub last_opened: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

fn default_true() -> bool {
    true
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectSort {
    #[serde(rename = "Saved")]
    Saved,
    #[serde(rename = "Name")]
    Name,
    #[serde(rename = "Path")]
    Path,
    #[serde(rename = "Recent")]
    Recent,
}

impl ProjectSort {
    pub fn label(self) -> &'static str {
        match self {
            ProjectSort::Saved => "保存顺序",
            ProjectSort::Name => "名称",
            ProjectSort::Path => "路径",
            ProjectSort::Recent => "最近打开",
        }
    }

    pub fn next(self) -> Self {
        match self {
            ProjectSort::Saved => ProjectSort::Name,
            ProjectSort::Name => ProjectSort::Path,
            ProjectSort::Path => ProjectSort::Recent,
            ProjectSort::Recent => ProjectSort::Saved,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettings {
    #[serde(rename = "sortList")]
    pub sort_list: ProjectSort,
    #[serde(rename = "groupList")]
    pub group_list: bool,
    pub tags: Vec<String>,
    #[serde(rename = "baseFolders")]
    pub base_folders: Vec<String>,
    #[serde(rename = "anyFolders")]
    pub any_folders: Vec<String>,
    #[serde(rename = "ignoredFolders")]
    pub ignored_folders: Vec<String>,
    #[serde(rename = "maxDepthRecursion")]
    pub max_depth_recursion: u32,
    #[serde(rename = "detectGit")]
    pub detect_git: bool,
    #[serde(rename = "detectMercurial")]
    pub detect_mercurial: bool,
    #[serde(rename = "detectSvn")]
    pub detect_svn: bool,
    #[serde(rename = "detectVsCode")]
    pub detect_vscode: bool,
    #[serde(rename = "detectAny")]
    pub detect_any: bool,
    #[serde(rename = "showProjectNameInStatusBar")]
    pub show_project_name_in_status_bar: bool,
    #[serde(rename = "removeCurrentProjectFromList")]
    pub remove_current_project_from_list: bool,
    #[serde(rename = "openInNewWindowWhenClickingInStatusBar")]
    pub open_in_new_window_when_clicking_in_status_bar: bool,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            sort_list: ProjectSort::Name,
            group_list: true,
            tags: vec!["Personal".to_string(), "Work".to_string()],
            base_folders: Vec::new(),
            any_folders: Vec::new(),
            ignored_folders: vec![
                "node_modules".to_string(),
                "target".to_string(),
                "out".to_string(),
                "dist".to_string(),
                "build".to_string(),
                "bin".to_string(),
                "obj".to_string(),
                "vendor".to_string(),
                ".git".to_string(),
                ".hg".to_string(),
                ".svn".to_string(),
                ".vscode".to_string(),
            ],
            max_depth_recursion: 4,
            detect_git: true,
            detect_mercurial: true,
            detect_svn: true,
            detect_vscode: true,
            detect_any: true,
            show_project_name_in_status_bar: true,
            remove_current_project_from_list: false,
            open_in_new_window_when_clicking_in_status_bar: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetectedKind {
    Git,
    Mercurial,
    Svn,
    VsCode,
    Any,
}

impl DetectedKind {
    pub fn label(self) -> &'static str {
        match self {
            DetectedKind::Git => "Git",
            DetectedKind::Mercurial => "Mercurial",
            DetectedKind::Svn => "SVN",
            DetectedKind::VsCode => "VS Code",
            DetectedKind::Any => "其他文件夹",
        }
    }

    pub fn rank(self) -> u8 {
        match self {
            DetectedKind::Git => 0,
            DetectedKind::Mercurial => 1,
            DetectedKind::Svn => 2,
            DetectedKind::VsCode => 3,
            DetectedKind::Any => 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DetectedProject {
    pub name: String,
    pub root_path: String,
    pub kind: DetectedKind,
}

pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("SASIDE_DATA_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        if !appdata.trim().is_empty() {
            return PathBuf::from(appdata).join("saside");
        }
    }
    home_dir()
        .map(|h| h.join(".saside"))
        .unwrap_or_else(|| PathBuf::from(".saside"))
}

fn home_dir() -> Option<PathBuf> {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

pub fn projects_file() -> PathBuf {
    data_dir().join("projects.json")
}

pub fn settings_file() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn expand_path(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let home = home_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = s.to_ascii_lowercase();
    if lower == "$home" || lower == "~" {
        return home;
    }
    if lower.starts_with("$home\\") || lower.starts_with("$home/") {
        return format!("{}{}", home, &s[5..]);
    }
    if s.starts_with("~\\") || s.starts_with("~/") {
        return format!("{}{}", home, &s[1..]);
    }
    s.to_string()
}

/// 展开 `~` / `$home`，统一分隔符并去掉 `\\?\` 前缀与末尾分隔符。
pub fn normalize_path(raw: &str) -> String {
    let expanded = expand_path(raw);
    let s = expanded.trim().trim_end_matches(['\\', '/']);
    let s = s.strip_prefix(r"\\?\").unwrap_or(s);
    s.replace('/', "\\")
}

pub fn path_key(raw: &str) -> String {
    normalize_path(raw).to_lowercase()
}

pub fn resolve_path(raw: &str) -> PathBuf {
    PathBuf::from(expand_path(raw))
}

pub fn display_path_for_save(path: &Path) -> String {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canon.to_string_lossy().into_owned();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    s.trim_end_matches(['\\', '/']).replace('/', "\\")
}

pub fn fallback_name(raw_root: &str) -> String {
    let normalized = normalize_path(raw_root);
    Path::new(&normalized)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| normalized)
}

pub fn load_projects() -> Result<Vec<Project>, String> {
    let path = projects_file();
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut list: Vec<Project> = serde_json::from_str(&text)
        .map_err(|e| format!("projects.json 格式错误: {e}"))?;
    for p in &mut list {
        if p.name.trim().is_empty() {
            p.name = fallback_name(&p.root_path);
        }
    }
    Ok(list)
}

pub fn save_projects(list: &[Project]) -> Result<(), String> {
    let path = projects_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    }
    let text = serde_json::to_string_pretty(list).map_err(|e| format!("序列化失败: {e}"))?;
    std::fs::write(&path, format!("{text}\n")).map_err(|e| format!("写入 projects.json 失败: {e}"))
}

pub fn ensure_projects_file() -> Result<PathBuf, String> {
    let path = projects_file();
    if !path.exists() {
        save_projects(&[])?;
    }
    Ok(path)
}

pub fn load_settings() -> Result<ProjectSettings, String> {
    let path = settings_file();
    if !path.exists() {
        return Ok(ProjectSettings::default());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(ProjectSettings::default());
    }
    serde_json::from_str(&text).map_err(|e| format!("settings.json 格式错误: {e}"))
}

pub fn save_settings(settings: &ProjectSettings) -> Result<(), String> {
    let path = settings_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| format!("序列化失败: {e}"))?;
    std::fs::write(&path, format!("{text}\n")).map_err(|e| format!("写入 settings.json 失败: {e}"))
}

pub fn ensure_settings_file() -> Result<PathBuf, String> {
    let path = settings_file();
    if !path.exists() {
        save_settings(&ProjectSettings::default())?;
    }
    Ok(path)
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut match_i = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            match_i = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_i += 1;
            ti = match_i;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn is_ignored(name: &str, ignored: &[String]) -> bool {
    if name.starts_with('.') {
        return true;
    }
    ignored
        .iter()
        .any(|pat| wildcard_match(pat.trim(), name) || pat.trim().eq_ignore_ascii_case(name))
}

fn expand_base_folders(entries: &[String]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in entries {
        let normalized = normalize_path(raw);
        if normalized.is_empty() {
            continue;
        }
        if let Some(parent) = normalized
            .strip_suffix("\\*")
            .or_else(|| normalized.strip_suffix("/*"))
        {
            if let Ok(rd) = std::fs::read_dir(parent) {
                let mut children: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                    .map(|e| e.path())
                    .collect();
                children.sort();
                out.extend(children);
            }
        } else {
            out.push(PathBuf::from(&normalized));
        }
    }
    out
}

fn detect_kind(dir: &Path, settings: &ProjectSettings) -> Option<DetectedKind> {
    if settings.detect_git && dir.join(".git").exists() {
        Some(DetectedKind::Git)
    } else if settings.detect_mercurial && dir.join(".hg").exists() {
        Some(DetectedKind::Mercurial)
    } else if settings.detect_svn && dir.join(".svn").exists() {
        Some(DetectedKind::Svn)
    } else if settings.detect_vscode && dir.join(".vscode").exists() {
        Some(DetectedKind::VsCode)
    } else {
        None
    }
}

pub fn scan_projects(settings: &ProjectSettings) -> Vec<DetectedProject> {
    let mut found: Vec<DetectedProject> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    let ignored = &settings.ignored_folders;
    let max_depth = settings.max_depth_recursion as usize;

    let mut push = |dir: &Path, kind: DetectedKind, found: &mut Vec<DetectedProject>| {
        let display = display_path_for_save(dir);
        let key = display.to_lowercase();
        if let Some(&ix) = seen.get(&key) {
            if kind.rank() < found[ix].kind.rank() {
                found[ix].kind = kind;
            }
            return;
        }
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| display.clone());
        seen.insert(key, found.len());
        found.push(DetectedProject {
            name,
            root_path: display,
            kind,
        });
    };

    for base in expand_base_folders(&settings.base_folders) {
        if !base.is_dir() {
            continue;
        }
        let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
        queue.push_back((base, 0));
        while let Some((dir, depth)) = queue.pop_front() {
            if let Some(kind) = detect_kind(&dir, settings) {
                push(&dir, kind, &mut found);
                continue;
            }
            if depth >= max_depth {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut children: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .map(|n| !is_ignored(&n.to_string_lossy(), ignored))
                        .unwrap_or(false)
                })
                .collect();
            children.sort();
            for child in children {
                queue.push_back((child, depth + 1));
            }
        }
    }

    if settings.detect_any {
        for base in expand_base_folders(&settings.any_folders) {
            let Ok(rd) = std::fs::read_dir(&base) else {
                continue;
            };
            let mut children: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .map(|n| !n.to_string_lossy().starts_with('.') && !is_ignored(&n.to_string_lossy(), ignored))
                        .unwrap_or(false)
                })
                .collect();
            children.sort();
            for child in children {
                push(&child, DetectedKind::Any, &mut found);
            }
        }
    }

    found.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.root_path.to_lowercase().cmp(&b.root_path.to_lowercase()))
    });
    found
}

/// 读取 Git 当前分支名（不依赖 git 命令行，直接解析 .git/HEAD）。
pub fn git_branch(root: &Path) -> Option<String> {
    let git_dir = root.join(".git");
    let head_path = if git_dir.is_dir() {
        git_dir.join("HEAD")
    } else {
        let text = std::fs::read_to_string(&git_dir).ok()?;
        let line = text.trim().strip_prefix("gitdir:")?.trim();
        let p = Path::new(line);
        if p.is_absolute() {
            p.join("HEAD")
        } else {
            root.join(p).join("HEAD")
        }
    };
    let head = std::fs::read_to_string(head_path).ok()?;
    let head = head.trim();
    if let Some(rest) = head.strip_prefix("ref:") {
        let rest = rest.trim();
        Some(
            rest.strip_prefix("refs/heads/")
                .unwrap_or(rest)
                .to_string(),
        )
    } else if head.len() >= 7 {
        Some(head.chars().take(7).collect())
    } else {
        None
    }
}
