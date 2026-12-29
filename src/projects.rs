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
    #[serde(rename = "workbench.colorTheme")]
    pub color_theme: String,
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
    #[serde(rename = "autoCheckUpdates", default = "default_true")]
    pub auto_check_updates: bool,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            color_theme: "Dark Modern".into(),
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
            auto_check_updates: true,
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

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len())
        .filter(|head| head.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
}

fn has_unc_server_and_share(rest: &str) -> bool {
    let mut parts = rest.split('\\').filter(|part| !part.is_empty());
    parts.next().is_some() && parts.next().is_some()
}

/// 去掉 Windows `\\?\` 前缀：`\\?\UNC\server\share` 还原为 `\\server\share`，
/// `\\?\C:\...` 还原为 `C:\...`；同时修复旧版本误存成 `UNC\server\share` 的路径。
fn strip_windows_verbatim_prefix(s: &str) -> String {
    if let Some(rest) = strip_prefix_ignore_case(s, r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = strip_prefix_ignore_case(s, r"\\?\") {
        return rest.to_string();
    }
    if let Some(rest) = strip_prefix_ignore_case(s, "UNC\\") {
        if has_unc_server_and_share(rest) {
            return format!(r"\\{rest}");
        }
    }
    s.to_string()
}

fn trim_trailing_separators(s: &str) -> String {
    let trimmed = s.trim_end_matches(['\\', '/']);
    if trimmed.is_empty() {
        return if s.starts_with('\\') || s.starts_with('/') {
            "\\".to_string()
        } else {
            String::new()
        };
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return format!("{trimmed}\\");
    }
    trimmed.to_string()
}

pub fn clean_windows_path(s: &str) -> String {
    let replaced = s.trim().replace('/', "\\");
    let unprefixed = strip_windows_verbatim_prefix(&replaced);
    trim_trailing_separators(&unprefixed)
}

/// 展开 `~` / `$home`，统一分隔符并去掉 `\\?\` 前缀与末尾分隔符。
pub fn normalize_path(raw: &str) -> String {
    clean_windows_path(&expand_path(raw))
}

pub fn path_key(raw: &str) -> String {
    normalize_path(raw).to_lowercase()
}

pub fn resolve_path(raw: &str) -> PathBuf {
    PathBuf::from(normalize_path(raw))
}

pub fn display_path_for_save(path: &Path) -> String {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    clean_windows_path(&canon.to_string_lossy())
}

/// 解析真实物理路径（解析符号链接、联接点、8.3 短名与映射盘等），并去掉 Windows `\\?\` 前缀。
pub fn canonicalize_display_path(path: &Path) -> Result<String, String> {
    let canon = std::fs::canonicalize(path).map_err(|e| format!("无法解析真实路径：{e}"))?;
    Ok(clean_windows_path(&canon.to_string_lossy()))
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
        p.root_path = normalize_path(&p.root_path);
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

pub fn load_settings(path: &Path) -> Result<ProjectSettings, String> {
    if !path.exists() {
        return Ok(ProjectSettings::default());
    }
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("无法读取 {}: {e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(ProjectSettings::default());
    }
    let mut settings: ProjectSettings =
        serde_json::from_str(&text).map_err(|e| format!("settings.json 格式错误: {e}"))?;
    for folder in settings
        .base_folders
        .iter_mut()
        .chain(settings.any_folders.iter_mut())
    {
        *folder = normalize_path(folder);
    }
    Ok(settings)
}

pub fn save_settings(settings: &ProjectSettings) -> Result<(), String> {
    let path = settings_file();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    }
    let text = serde_json::to_string_pretty(settings).map_err(|e| format!("序列化失败: {e}"))?;
    std::fs::write(&path, format!("{text}\n")).map_err(|e| format!("写入 settings.json 失败: {e}"))
}

/// 预览不写盘。确认时只改一个键，保留其他窗口刚写入的设置和未知字段。
pub fn save_color_theme(path: &Path, id: &str) -> Result<String, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("无法读取 settings.json: {e}")),
    };
    let mut settings: serde_json::Map<String, serde_json::Value> = if text.trim().is_empty() {
        Default::default()
    } else {
        serde_json::from_str(&text).map_err(|e| format!("settings.json 格式错误: {e}"))?
    };
    settings.insert("workbench.colorTheme".into(), id.into());
    let updated = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())? + "\n";
    let parent = path.parent().ok_or("设置目录不可用")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, updated.as_bytes()).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| format!("写入 settings.json 失败: {e}"))?;
    Ok(updated)
}

pub fn save_auto_check_updates(path: &Path, enabled: bool) -> Result<String, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("无法读取 settings.json: {e}")),
    };
    let mut settings: serde_json::Map<String, serde_json::Value> = if text.trim().is_empty() {
        Default::default()
    } else {
        serde_json::from_str(&text).map_err(|e| format!("settings.json 格式错误: {e}"))?
    };
    settings.insert("autoCheckUpdates".into(), enabled.into());
    let updated = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())? + "\n";
    let parent = path.parent().ok_or("设置目录不可用")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("无法创建目录: {e}"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    std::io::Write::write_all(&mut file, updated.as_bytes()).map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| format!("写入 settings.json 失败: {e}"))?;
    Ok(updated)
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

/// 工作区搜索保留命中文件的原文。替换只消费已勾选的快照，不再按模式重新枚举文件。
pub mod search {
    use super::{is_ignored, path_key};
    use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
    use regex::{Regex, RegexBuilder};
    use std::collections::{HashMap, HashSet};
    use std::fs;
    use std::io::{self, Write};
    use std::ops::Range;
    use std::path::{Path, PathBuf};
    use walkdir::WalkDir;

    const MAX_FILE: usize = 8 * 1024 * 1024;
    const MAX_SNAPSHOT: usize = 64 * 1024 * 1024;
    const MAX_HITS: usize = 50_000;

    #[derive(Default)]
    pub struct Query {
        pub text: String,
        pub match_case: bool,
        pub whole_word: bool,
        pub regex: bool,
        pub include: String,
        pub exclude: String,
        pub only: Option<HashSet<PathBuf>>,
    }

    impl Query {
        // 工作区、编辑器和日志使用相同的大小写、单词边界和正则规则。
        pub fn pattern(&self) -> Result<Regex, String> {
            let mut expr = if self.regex { self.text.clone() } else { regex::escape(&self.text) };
            if self.whole_word {
                expr = format!(r"\b(?:{expr})\b");
            }
            RegexBuilder::new(&expr)
                .case_insensitive(!self.match_case)
                .multi_line(true)
                .crlf(true)
                .build()
                .map_err(|e| format!("正则错误：{}", e.to_string().lines().last().unwrap_or_default()))
        }
    }

    pub struct Buffer {
        pub text: String,
        pub dirty: bool,
    }

    pub struct Hit {
        pub line: usize,
        pub range: Range<usize>,
    }

    pub struct FileMatches {
        pub path: PathBuf,
        pub text: String,
        pub hits: Vec<Hit>,
    }

    pub struct Results {
        pub files: Vec<FileMatches>,
        pub skipped: usize,
        pub limited: bool,
        pattern: Regex,
        regex: bool,
        root: PathBuf,
    }

    pub struct Change {
        pub index: usize,
        pub text: String,
        pub buffer_only: bool,
    }

    #[derive(Default)]
    pub struct Report {
        pub changes: Vec<Change>,
        pub errors: Vec<String>,
    }

    fn globs(value: &str) -> Result<GlobSet, String> {
        let mut set = GlobSetBuilder::new();
        for part in value.split([',', '，']).map(str::trim).filter(|s| !s.is_empty()) {
            let mut pattern = part.replace('\\', "/");
            if !pattern.contains('/') {
                pattern = format!("**/{pattern}");
            }
            let glob = GlobBuilder::new(&pattern)
                .case_insensitive(true)
                .literal_separator(true)
                .build()
                .map_err(|e| format!("文件匹配规则错误：{e}"))?;
            set.add(glob);
        }
        set.build().map_err(|e| e.to_string())
    }

    fn body(text: &str) -> &str {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    }

    pub fn run(
        root: &Path,
        ignored: &[String],
        query: Query,
        mut buffers: HashMap<String, Buffer>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Results, String> {
        if query.text.is_empty() {
            return Err("请输入搜索内容".into());
        }
        let pattern = query.pattern()?;
        let mut results = Results {
            root: fs::canonicalize(root).map_err(|e| format!("无法访问工作区：{e}"))?,
            pattern,
            regex: query.regex,
            files: Vec::new(),
            skipped: 0,
            limited: false,
        };
        let (mut bytes, mut count) = (0, 0);
        let paths: Box<dyn Iterator<Item = Result<PathBuf, walkdir::Error>> + '_> = if let Some(only) = query.only {
            // 精确范围不遍历其余目录，也不应用界面上已隐藏的通配符。
            let mut paths = HashSet::new();
            for path in only {
                if cancelled() {
                    return Ok(results);
                }
                let path = root.join(path);
                if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                    results.skipped += 1;
                    continue;
                }
                let real = fs::canonicalize(&path).map_err(|e| format!("{}：{e}", path.display()))?;
                let relative = real.strip_prefix(&results.root)
                    .map_err(|_| format!("文件不在当前工作区：{}", path.display()))?;
                paths.insert(root.join(relative));
            }
            let mut paths: Vec<_> = paths.into_iter().collect();
            paths.sort();
            Box::new(paths.into_iter().map(Ok))
        } else {
            let include = globs(if query.include.trim().is_empty() { "*.sas" } else { &query.include })?;
            let exclude = globs(&query.exclude)?;
            let entries = WalkDir::new(root).into_iter().filter_entry(|entry| {
                entry.depth() == 0 || !entry.file_type().is_dir()
                    || !is_ignored(&entry.file_name().to_string_lossy(), ignored)
            });
            Box::new(entries.take_while(|_| !cancelled()).filter_map(move |entry| {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(e) => return Some(Err(e)),
                };
                if !entry.file_type().is_file() || entry.path_is_symlink() {
                    return None;
                }
                let relative = entry.path().strip_prefix(root).ok()?;
                (include.is_match(relative) && !exclude.is_match(relative))
                    .then(|| Ok(entry.into_path()))
            }))
        };
        'scan: for path in paths {
            if cancelled() {
                break;
            }
            let Ok(path) = path else {
                results.skipped += 1;
                continue;
            };
            let text = match buffers.remove(&path_key(&path.to_string_lossy())) {
                Some(buf) if buf.dirty => Some(buf.text),
                _ if fs::metadata(&path).is_ok_and(|m| m.len() <= MAX_FILE as u64) => {
                    fs::read_to_string(&path).ok()
                }
                _ => None,
            };
            let Some(text) = text.filter(|s| s.len() <= MAX_FILE && !s.contains('\0')) else {
                results.skipped += 1;
                continue;
            };
            let source = body(&text);
            let offset = text.len() - source.len();
            let (mut line, mut prev) = (1, 0);
            let mut hits = Vec::new();
            for m in results.pattern.find_iter(source).take(MAX_HITS - count + 1) {
                if cancelled() {
                    break 'scan;
                }
                line += source[prev..m.start()].bytes().filter(|b| *b == b'\n').count();
                prev = m.start();
                hits.push(Hit { line, range: offset + m.start()..offset + m.end() });
            }
            if hits.is_empty() {
                continue;
            }
            bytes += text.len();
            count += hits.len();
            // 只展示完整文件，不能把未展示的匹配一并替换。
            if bytes > MAX_SNAPSHOT || count > MAX_HITS {
                results.limited = true;
                break;
            }
            results.files.push(FileMatches { path, text, hits });
        }
        results.files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(results)
    }

    impl Results {
        fn replacement(&self, text: &str, replacement: &str) -> Result<String, String> {
            let source = body(text);
            let mut out = String::from(&text[..text.len() - source.len()]);
            let mut end = 0;
            for caps in self.pattern.captures_iter(source) {
                let m = caps.get(0).unwrap();
                out.push_str(&source[end..m.start()]);
                if self.regex {
                    caps.expand(replacement, &mut out);
                } else {
                    out.push_str(replacement);
                }
                if out.len() > MAX_FILE {
                    return Err("替换后超过 8 MiB".into());
                }
                end = m.end();
            }
            out.push_str(&source[end..]);
            if out.len() > MAX_FILE {
                return Err("替换后超过 8 MiB".into());
            }
            Ok(out)
        }

        fn write_checked(&self, file: &FileMatches, text: &str) -> io::Result<()> {
            let path = &file.path;
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_file() || !fs::canonicalize(path)?.starts_with(&self.root) {
                return Err(io::Error::other("文件已移出工作区"));
            }
            if meta.permissions().readonly() {
                return Err(io::Error::other("文件只读"));
            }
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            tmp.write_all(text.as_bytes())?;
            tmp.as_file().set_permissions(meta.permissions())?;
            tmp.as_file().sync_all()?;
            if meta.len() != file.text.len() as u64 || fs::read(path)? != file.text.as_bytes() {
                return Err(io::Error::other("磁盘内容已变化，请重新搜索"));
            }
            tmp.persist(path)?;
            Ok(())
        }

        pub fn replace(
            &self,
            checked: &HashSet<PathBuf>,
            buffers: &HashMap<String, Buffer>,
            replacement: &str,
        ) -> Report {
            let mut report = Report::default();
            let mut bytes = 0;
            for (index, file) in self.files.iter().enumerate() {
                if !checked.contains(&file.path) {
                    continue;
                }
                let buffer = buffers.get(&path_key(&file.path.to_string_lossy()));
                let result = (|| -> Result<(), String> {
                    if buffer.is_some_and(|b| b.text != file.text) {
                        return Err("编辑器内容已变化，请重新搜索".into());
                    }
                    let text = self.replacement(&file.text, replacement)?;
                    if text == file.text {
                        return Ok(());
                    }
                    if bytes + text.len() > MAX_SNAPSHOT {
                        return Err("替换内容过大，请缩小范围".into());
                    }
                    let buffer_only = buffer.is_some_and(|b| b.dirty);
                    if !buffer_only {
                        self.write_checked(file, &text).map_err(|e| e.to_string())?;
                    }
                    bytes += text.len();
                    report.changes.push(Change { index, text, buffer_only });
                    Ok(())
                })();
                if let Err(e) = result {
                    report.errors.push(format!("{}：{e}", file.path.display()));
                }
            }
            report
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_replaces_only_checked_paths_and_preserves_bom_and_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let nested = root.join("子目录");
        std::fs::create_dir(&nested).unwrap();
        let a = root.join("a.sas");
        let b = nested.join("a.sas");
        let original = "\u{feff}中文\r\nDATA data dataset\r\n";
        for path in [&a, &b] {
            std::fs::write(path, original).unwrap();
        }
        std::fs::write(root.join("test.txt"), "data").unwrap();
        std::fs::write(root.join("binary.sas"), b"data\0").unwrap();
        std::fs::write(root.join("legacy.sas"), b"data\xff").unwrap();
        let query = search::Query { text: "data".into(), whole_word: true, ..Default::default() };
        let result = search::run(root, &[], query, HashMap::new(), || false).unwrap();
        assert_eq!((result.files.len(), result.skipped), (2, 2));
        let file = &result.files[0];
        assert_eq!(file.hits.len(), 2);
        assert_eq!(file.hits[0].line, 2);
        assert_eq!(&file.text[file.hits[1].range.clone()], "data");
        let empty = result.replace(&Default::default(), &HashMap::new(), "bad");
        assert!(empty.changes.is_empty());
        let report = result.replace(&[b.clone()].into(), &HashMap::new(), "$1");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.changes.len(), 1);
        assert_eq!(std::fs::read_to_string(a).unwrap(), original);
        assert_eq!(std::fs::read_to_string(b).unwrap(), "\u{feff}中文\r\n$1 $1 dataset\r\n");
    }

    #[test]
    fn search_uses_exact_scope_and_protects_dirty_and_stale_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let paths = ["a.sas", "b.sas", "c.sas", "d.sas"].map(|name| root.join(name));
        for path in &paths {
            std::fs::write(path, "item1").unwrap();
        }
        let checked = paths[..3].iter().cloned().collect::<std::collections::HashSet<_>>();
        let query = search::Query {
            text: r"item(\d)".into(), regex: true, only: Some(checked.clone()), ..Default::default()
        };
        let buffer = |i: usize, text: &str| (
            path_key(&paths[i].to_string_lossy()),
            search::Buffer { dirty: true, text: text.into() },
        );
        let result = search::run(root, &[], query, [buffer(0, "item2")].into(), || false).unwrap();
        assert_eq!(result.files.len(), 3);
        std::fs::write(&paths[1], "item3").unwrap();
        let buffers = [buffer(0, "item2"), buffer(2, "later")].into();
        let report = result.replace(&checked, &buffers, "row$1");
        assert_eq!(report.errors.len(), 2);
        assert_eq!(report.changes.len(), 1);
        assert!(report.changes[0].buffer_only);
        assert_eq!(report.changes[0].text, "row2");
        for (i, path) in paths.iter().enumerate() {
            assert_eq!(std::fs::read_to_string(path).unwrap(), if i == 1 { "item3" } else { "item1" });
        }
    }

    #[test]
    fn search_exact_paths_ignore_hidden_filters_but_never_leave_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("one.txt");
        let outside = dir.path().join("other.sas");
        for file in [&path, &root.join("other.sas"), &outside] {
            std::fs::write(file, "target").unwrap();
        }
        let run = |only| {
            let query = search::Query {
                text: "target".into(),
                include: "[".into(),
                exclude: "*".into(),
                only: Some(only),
                ..Default::default()
            };
            search::run(&root, &[], query, HashMap::new(), || false)
        };
        let relative = if cfg!(windows) { "ONE.TXT" } else { "one.txt" };
        let result = run([path.clone(), relative.into(), "missing.sas".into()].into()).unwrap();
        assert_eq!((result.files.len(), result.skipped), (1, 1));
        assert_eq!(result.files[0].path, path);
        assert!(run(Default::default()).unwrap().files.is_empty());
        assert!(run(["../other.sas".into(), path].into()).is_err());
        assert!(run([outside].into()).is_err());
    }

    #[test]
    fn search_filters_paths_and_rejects_invalid_expressions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["a.SAS", "a.log", "b.log", "a.txt"] {
            std::fs::write(root.join(name), "a.b axb A.B").unwrap();
        }
        let run = |query| search::run(root, &[], query, HashMap::new(), || false);
        let result = run(search::Query {
            text: "a.b".into(), match_case: true, include: "*.sas, *.log".into(),
            exclude: "b.*".into(), ..Default::default()
        }).unwrap();
        assert_eq!(result.files.len(), 2);
        assert!(result.files.iter().all(|f| f.hits.len() == 1));
        assert!(run(search::Query::default()).is_err());
        assert!(run(search::Query { text: "(".into(), regex: true, ..Default::default() }).is_err());
    }

    #[test]
    fn normalize_path_restores_unc_from_verbatim_and_legacy_prefixes() {
        let expected = r"\\ieedc-vnasc01\BIOSdata\KUNTUO\RGT-419B\HAB00834_common\Biostatistics\Temporary\MAB61551";
        assert_eq!(
            normalize_path(r"\\?\UNC\ieedc-vnasc01\BIOSdata\KUNTUO\RGT-419B\HAB00834_common\Biostatistics\Temporary\MAB61551"),
            expected
        );
        assert_eq!(
            normalize_path(r"\\ieedc-vnasc01\BIOSdata\KUNTUO\RGT-419B\HAB00834_common\Biostatistics\Temporary\MAB61551"),
            expected
        );
        assert_eq!(
            normalize_path("//ieedc-vnasc01/BIOSdata/KUNTUO/RGT-419B/HAB00834_common/Biostatistics/Temporary/MAB61551"),
            expected
        );
        assert_eq!(
            normalize_path(r"UNC\ieedc-vnasc01\BIOSdata\KUNTUO\RGT-419B\HAB00834_common\Biostatistics\Temporary\MAB61551"),
            expected
        );
        assert_eq!(
            normalize_path(r"\\?\unc\ieedc-vnasc01\BIOSdata\share"),
            r"\\ieedc-vnasc01\BIOSdata\share"
        );
    }

    #[test]
    fn normalize_path_handles_verbatim_drive_and_roots() {
        assert_eq!(normalize_path(r"\\?\C:\Users\zhi\project"), r"C:\Users\zhi\project");
        assert_eq!(normalize_path("C:/Users/zhi/project/"), r"C:\Users\zhi\project");
        assert_eq!(normalize_path(r"C:\"), r"C:\");
        assert_eq!(normalize_path(r"\\server\share\"), r"\\server\share");
        assert_eq!(normalize_path(r"UNC\folder"), r"UNC\folder");
    }

    #[test]
    fn path_key_matches_corrupted_and_clean_unc_paths() {
        let broken = r"UNC\ieedc-vnasc01\BIOSdata\KUNTUO\proj";
        let clean = r"\\ieedc-vnasc01\BIOSdata\KUNTUO\proj";
        assert_eq!(path_key(broken), path_key(clean));
    }

    #[test]
    fn resolve_path_uses_clean_unc_path() {
        let broken = r"UNC\ieedc-vnasc01\BIOSdata\KUNTUO\proj";
        let resolved = resolve_path(broken);
        assert_eq!(
            resolved.to_string_lossy(),
            r"\\ieedc-vnasc01\BIOSdata\KUNTUO\proj"
        );
    }

    #[test]
    fn display_path_for_save_does_not_leak_verbatim_prefix() {
        let dir = std::env::temp_dir().join(format!(
            "saside-projects-display-test-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let display = display_path_for_save(&dir);
        assert!(!display.starts_with(r"\\?\"), "unexpected prefix: {display}");
        assert!(!display.starts_with("UNC\\"), "unexpected UNC prefix: {display}");
        assert!(!display.contains('/'), "unexpected separator: {display}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
