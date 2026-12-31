//! Project Manager：收藏项目、projects.json / settings.json 持久化与文件夹自动检测。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

static RECOVERY_NOTICES: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

pub(crate) fn take_recovery_notice(path: &Path) -> Option<String> {
    let mut notices = RECOVERY_NOTICES.lock().unwrap_or_else(|e| e.into_inner());
    let index = notices.iter().position(|(p, _)| p == path)?;
    Some(notices.remove(index).1)
}

fn push_recovery_notice(path: &Path, message: String) {
    let mut notices = match RECOVERY_NOTICES.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    };
    if notices.iter().any(|(p, _)| p == path) {
        return;
    }
    if notices.len() >= 64 {
        notices.remove(0);
    }
    notices.push((path.to_owned(), message));
}

pub(crate) fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

fn parent_or_current(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

// 锁由操作系统随句柄释放。不要按时间删除锁文件，否则慢写入会失去互斥保护。
fn acquire_file_lock(path: &Path) -> Result<std::fs::File, String> {
    let mut lock_name = path.as_os_str().to_os_string();
    lock_name.push(".lock");
    let lock_path = PathBuf::from(lock_name);
    std::fs::create_dir_all(parent_or_current(&lock_path))
        .map_err(|e| format!("无法创建目录: {e}"))?;
    let file = std::fs::OpenOptions::new().read(true).write(true).create(true)
        .truncate(false).open(lock_path).map_err(|e| format!("无法打开配置文件锁: {e}"))?;
    let deadline = Instant::now() + Duration::from_millis(500);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(format!("无法锁定配置文件 {}: {e}", path.display())),
        }
    }
}

pub(crate) fn with_file_lock<T>(
    path: &Path,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let _file_guard = acquire_file_lock(path)?;
    f()
}

// 只在解析时忽略文件开头的一个 UTF-8 BOM，备份仍写入原始内容。
fn config_body(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

pub(crate) fn load_json_with_backup<T, F>(
    path: &Path,
    label: &str,
    parse: F,
) -> Result<Option<T>, String>
where
    F: Fn(&str) -> Result<T, String>,
{
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("无法读取 {}: {e}", path.display())),
    };
    let main_result = match std::str::from_utf8(&bytes).map(config_body) {
        Ok(text) if text.trim_ascii().is_empty() && !backup_path(path).exists() => return Ok(None),
        Ok(text) => parse(text),
        Err(_) => Err(format!("{label} 格式错误: 文件编码无效")),
    };
    let main_err = match main_result {
        Ok(value) => return Ok(Some(value)),
        Err(err) => err,
    };
    let backup = backup_path(path);
    let backup_bytes = match std::fs::read(&backup) {
        Ok(bytes) => bytes,
        Err(_) => return Err(main_err),
    };
    let backup_result = match std::str::from_utf8(&backup_bytes).map(config_body) {
        Ok(text) if text.trim_ascii().is_empty() => return Err(main_err),
        Ok(text) => parse(text),
        Err(_) => Err(format!("{label} 备份格式错误: 文件编码无效")),
    };
    match backup_result {
        Ok(value) => {
            push_recovery_notice(path, format!(
                "{label} 文件损坏，已从备份 {} 读取配置。",
                backup.display()
            ));
            Ok(Some(value))
        }
        Err(_) => Err(main_err),
    }
}

fn atomic_write_validated<F>(
    path: &Path,
    text: &str,
    label: &str,
    validate: &F,
) -> Result<(), String>
where
    F: Fn(&str) -> Result<(), String>,
{
    let parent = parent_or_current(path);
    let mut file = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| format!("创建 {label} 临时文件失败: {e}"))?;
    std::io::Write::write_all(&mut file, text.as_bytes())
        .map_err(|e| format!("写入 {label} 失败: {e}"))?;
    file.as_file()
        .sync_all()
        .map_err(|e| format!("同步 {label} 失败: {e}"))?;
    let written =
        std::fs::read(file.path()).map_err(|e| format!("验证 {label} 失败: {e}"))?;
    if written != text.as_bytes() {
        return Err(format!("验证 {label} 失败：写入内容不一致"));
    }
    let written_text = std::str::from_utf8(&written)
        .map_err(|_| format!("验证 {label} 失败：文件编码无效"))?;
    validate(config_body(written_text))?;
    file.persist(path)
        .map_err(|e| format!("写入 {label} 失败: {}", e.error))?;
    Ok(())
}

pub(crate) fn write_text_with_backup<F>(
    path: &Path,
    text: &str,
    label: &str,
    validate: &F,
) -> Result<(), String>
where
    F: Fn(&str) -> Result<(), String>,
{
    validate(config_body(text))?;
    std::fs::create_dir_all(parent_or_current(path))
        .map_err(|e| format!("无法创建目录: {e}"))?;
    let had_bom = backup_valid_copy(path, label, validate)?;
    let prefixed = (had_bom && !text.starts_with('\u{feff}')).then(|| format!("\u{feff}{text}"));
    atomic_write_validated(path, prefixed.as_deref().unwrap_or(text), label, validate)
}

// 编辑器也能直接打开这两个配置文件。保留编辑器自己的冲突检查和替换流程，
// 仅在内容有效时写备份，并将锁一直持有到提交完成。
pub(crate) fn guard_config_edit(
    path: &Path, settings_path: &Path, text: &str,
) -> Result<Option<std::fs::File>, String> {
    let key = path_key(&path.to_string_lossy());
    let (label, validate): (_, fn(&str) -> Result<(), String>) =
        if key == path_key(&settings_path.to_string_lossy()) {
            ("settings.json", validate_settings)
        } else if key == path_key(&projects_file().to_string_lossy()) {
            ("projects.json", validate_projects)
        } else {
            return Ok(None);
        };
    validate(config_body(text))?;
    let lock = acquire_file_lock(path)?;
    backup_valid_copy(path, label, &validate)?;
    Ok(Some(lock))
}

// 返回原文件是否带 BOM，让设置界面和自动保存沿用原编码。
fn backup_valid_copy(
    path: &Path,
    label: &str,
    validate: &impl Fn(&str) -> Result<(), String>,
) -> Result<bool, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("无法读取 {}: {e}", path.display())),
    };
    let Ok(existing) = std::str::from_utf8(&bytes) else { return Ok(false) };
    let body = config_body(existing);
    if !body.trim_ascii().is_empty() && validate(body).is_ok() {
        let backup_label = format!("{label} 备份");
        atomic_write_validated(&backup_path(path), existing, &backup_label, validate)?;
    }
    Ok(existing.starts_with('\u{feff}'))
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

fn parse_projects(text: &str) -> Result<Vec<Project>, String> {
    serde_json::from_str::<Vec<Project>>(text)
        .map_err(|e| format!("projects.json 格式错误: {e}"))
}

fn validate_projects(text: &str) -> Result<(), String> {
    parse_projects(text).map(|_| ())
}

fn load_projects_from(path: &Path) -> Result<Vec<Project>, String> {
    let mut list = load_json_with_backup(path, "projects.json", parse_projects)?
        .unwrap_or_default();
    for p in &mut list {
        p.root_path = normalize_path(&p.root_path);
        if p.name.trim().is_empty() {
            p.name = fallback_name(&p.root_path);
        }
    }
    Ok(list)
}

pub fn load_projects() -> Result<Vec<Project>, String> {
    load_projects_from(&projects_file())
}

fn save_projects_to(path: &Path, list: &[Project]) -> Result<(), String> {
    let mut text = serde_json::to_string_pretty(list).map_err(|e| format!("序列化失败: {e}"))?;
    text.push('\n');
    with_file_lock(path, || {
        write_text_with_backup(path, &text, "projects.json", &validate_projects)
    })
}

pub fn save_projects(list: &[Project]) -> Result<(), String> {
    save_projects_to(&projects_file(), list)
}

// 切换项目时只更新仍在收藏中的原记录，不用旧窗口的列表覆盖后来的编辑。
pub(crate) fn mark_project_opened(
    path: &Path, target_key: &str, display_key: &str, opened: u64,
) -> Result<(), String> {
    with_file_lock(path, || {
        let text = std::fs::read_to_string(path).map_err(|e| format!("无法读取 projects.json: {e}"))?;
        let body = config_body(&text);
        validate_projects(body)?;
        let mut records: Vec<serde_json::Value> = serde_json::from_str(body).map_err(|e| e.to_string())?;
        let mut changed = false;
        for record in &mut records {
            let Some(root) = record.get("rootPath").and_then(|value| value.as_str()) else { continue };
            let key = path_key(root);
            if (key == target_key || key == display_key)
                && record.get("lastOpened").and_then(|v| v.as_u64()).unwrap_or_default() < opened
            {
                record["lastOpened"] = opened.into();
                changed = true;
            }
        }
        if !changed { return Ok(()); }
        let mut updated = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
        updated.push('\n');
        write_text_with_backup(path, &updated, "projects.json", &validate_projects)
    })
}

pub fn ensure_projects_file() -> Result<PathBuf, String> {
    let path = projects_file();
    if !path.exists() {
        save_projects(&[])?;
    }
    Ok(path)
}

fn parse_settings(text: &str) -> Result<ProjectSettings, String> {
    serde_json::from_str::<ProjectSettings>(text)
        .map_err(|e| format!("settings.json 格式错误: {e}"))
}

fn validate_settings(text: &str) -> Result<(), String> {
    parse_settings(text).map(|_| ())
}

fn load_settings_from(path: &Path) -> Result<ProjectSettings, String> {
    let mut settings = load_json_with_backup(path, "settings.json", parse_settings)?
        .unwrap_or_default();
    for folder in settings
        .base_folders
        .iter_mut()
        .chain(settings.any_folders.iter_mut())
    {
        *folder = normalize_path(folder);
    }
    Ok(settings)
}

pub fn load_settings(path: &Path) -> Result<ProjectSettings, String> {
    load_settings_from(path)
}

fn save_settings_to(path: &Path, settings: &ProjectSettings) -> Result<(), String> {
    let value = serde_json::to_value(settings).map_err(|e| format!("序列化失败: {e}"))?;
    with_file_lock(path, || {
        let mut map = load_json_with_backup(path, "settings.json", |text| {
            validate_settings(text)?;
            serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(text)
                .map_err(|e| format!("settings.json 格式错误: {e}"))
        })?.unwrap_or_default();
        if let serde_json::Value::Object(fields) = value {
            for (key, value) in fields {
                map.insert(key, value);
            }
        }
        let mut text =
            serde_json::to_string_pretty(&map).map_err(|e| format!("序列化失败: {e}"))?;
        text.push('\n');
        write_text_with_backup(path, &text, "settings.json", &validate_settings)
    })
}

pub fn save_settings(settings: &ProjectSettings) -> Result<(), String> {
    save_settings_to(&settings_file(), settings)
}

fn update_settings_key(
    path: &Path,
    key: &str,
    value: serde_json::Value,
) -> Result<String, String> {
    with_file_lock(path, || {
        let mut settings: serde_json::Map<String, serde_json::Value> = match std::fs::read(path) {
            Ok(bytes) => {
                let text = std::str::from_utf8(&bytes).map(config_body)
                    .map_err(|_| "settings.json 格式错误: 文件编码无效".to_string())?;
                if text.trim_ascii().is_empty() && !backup_path(path).exists() {
                    Default::default()
                } else {
                    serde_json::from_str(text)
                        .map_err(|e| format!("settings.json 格式错误: {e}"))?
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Default::default(),
            Err(e) => return Err(format!("无法读取 settings.json: {e}")),
        };
        settings.insert(key.to_string(), value);
        let mut updated = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
        updated.push('\n');
        write_text_with_backup(path, &updated, "settings.json", &validate_settings)?;
        Ok(updated)
    })
}

/// 预览不写盘。确认时只改一个键，保留其他窗口刚写入的设置和未知字段。
pub fn save_color_theme(path: &Path, id: &str) -> Result<String, String> {
    update_settings_key(path, "workbench.colorTheme", serde_json::Value::String(id.into()))
}

pub fn save_auto_check_updates(path: &Path, enabled: bool) -> Result<String, String> {
    update_settings_key(path, "autoCheckUpdates", serde_json::Value::Bool(enabled))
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
    use crate::macro_nav::{decode_editor_bytes, SourceEncoding};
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
        /// 磁盘快照的原始编码；脏编辑器缓冲区快照为 `None`。
        pub encoding: Option<SourceEncoding>,
    }

    impl FileMatches {
        /// 只按 `encoding` 处理开头 BOM：磁盘 UTF-8 BOM 快照在 `text` 中保留一个 BOM，
        /// 编辑器正文视图需要剥离；其余编码以及脏缓冲区原样返回。
        pub fn editor_text<'a>(&self, text: &'a str) -> &'a str {
            if self.encoding == Some(SourceEncoding::Utf8Bom) {
                text.strip_prefix('\u{feff}').unwrap_or(text)
            } else {
                text
            }
        }
    }

    pub struct Results {
        pub files: Vec<FileMatches>,
        pub skipped: usize,
        /// 最多保留 5 个跳过原因样例，每条包含文件名。
        pub skip_reasons: Vec<String>,
        pub limited: bool,
        pattern: Regex,
        regex: bool,
        root: PathBuf,
    }

    pub struct Change {
        pub index: usize,
        pub text: String,
        pub buffer_only: bool,
        pub written: Option<(u64, u32)>,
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

    fn decode_search_bytes(
        path: &Path,
        bytes: &[u8],
    ) -> Result<(String, SourceEncoding), String> {
        let sas = path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("sas"));
        if bytes.len() > MAX_FILE { return Err("超过 8 MiB".into()); }
        if bytes.contains(&0) { return Err("包含 NUL 字节（二进制）".into()); }
        // 编辑器解码器已逐字节核验旧编码的往返结果；避免再复制和转码整个文件。
        let (mut text, encoding) =
            decode_editor_bytes(bytes, sas).map_err(|e| format!("无法按原编码解码：{e}"))?;
        if encoding == SourceEncoding::Utf8Bom { text.insert(0, '\u{feff}'); }
        Ok((text, encoding))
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
            skip_reasons: Vec::new(),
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
                    results.skip(&path, "文件不存在或不是普通文件");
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
            let path = match path {
                Ok(path) => path,
                Err(e) => {
                    let at = e.path().map(Path::to_path_buf);
                    let reason = e.to_string();
                    match at {
                        Some(at) => results.skip(&at, reason),
                        None => results.skip(Path::new("<未知路径>"), reason),
                    }
                    continue;
                }
            };
            let (text, encoding) = match buffers.remove(&path_key(&path.to_string_lossy())) {
                Some(buf) if buf.dirty => (buf.text, None),
                _ => {
                    let meta = match fs::metadata(&path) {
                        Ok(meta) => meta,
                        Err(e) => {
                            results.skip(&path, format!("无法读取：{e}"));
                            continue;
                        }
                    };
                    if !meta.is_file() || meta.len() > MAX_FILE as u64 {
                        results.skip(&path, "不是普通文件或超过 8 MiB");
                        continue;
                    }
                    let bytes = match fs::read(&path) {
                        Ok(bytes) => bytes,
                        Err(e) => {
                            results.skip(&path, format!("无法读取：{e}"));
                            continue;
                        }
                    };
                    match decode_search_bytes(&path, &bytes) {
                        Ok((text, encoding)) => (text, Some(encoding)),
                        Err(reason) => {
                            results.skip(&path, reason);
                            continue;
                        }
                    }
                }
            };
            if text.len() > MAX_FILE {
                results.skip(&path, "超过 8 MiB");
                continue;
            }
            if text.contains('\0') {
                results.skip(&path, "包含 NUL 字节（二进制）");
                continue;
            }
            let source = match encoding {
                Some(SourceEncoding::Utf8Bom) => text.strip_prefix('\u{feff}').unwrap_or(&text),
                _ => &text,
            };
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
            results.files.push(FileMatches { path, text, hits, encoding });
        }
        results.files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(results)
    }

    impl Results {
        fn skip(&mut self, path: &Path, reason: impl Into<String>) {
            self.skipped += 1;
            if self.skip_reasons.len() < 5 {
                self.skip_reasons.push(format!("{}：{}", path.display(), reason.into()));
            }
        }

        fn replacement(&self, file: &FileMatches, replacement: &str) -> Result<String, String> {
            let text = &file.text;
            let source = file.editor_text(text);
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

        fn write_checked(&self, file: &FileMatches, text: &str) -> io::Result<(u64, u32)> {
            let encoding = file
                .encoding
                .ok_or_else(|| io::Error::other("无法确定原文件编码"))?;
            // 旧快照按原编码重新编码得到磁盘原字节，包含 BOM 与原始换行字节。
            let original = encoding
                .encode(file.editor_text(&file.text))
                .map_err(|e| io::Error::new(e.kind(), format!("无法按原编码核验旧快照：{e}")))?;
            let new_bytes = encoding
                .encode(file.editor_text(text))
                .map_err(|e| {
                    io::Error::new(e.kind(), format!("无法按 {} 保存替换内容：{e}", encoding.label()))
                })?;
            if new_bytes.len() > MAX_FILE || new_bytes.contains(&0) {
                return Err(io::Error::other("替换后的文件超过 8 MiB 或包含 NUL 字节"));
            }
            let path = &file.path;
            let meta = fs::symlink_metadata(path)?;
            if !meta.is_file() || !fs::canonicalize(path)?.starts_with(&self.root) {
                return Err(io::Error::other("文件已移出工作区"));
            }
            if meta.permissions().readonly() {
                return Err(io::Error::other("文件只读"));
            }
            if meta.len() != original.len() as u64 {
                return Err(io::Error::other("磁盘内容已变化，请重新搜索"));
            }
            let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
            tmp.write_all(&new_bytes)?;
            tmp.as_file().set_permissions(meta.permissions())?;
            tmp.as_file().sync_all()?;
            // 临时文件提交前复核：写出的字节必须与原编码严格一致。
            if fs::read(tmp.path())? != new_bytes {
                return Err(io::Error::other("临时文件校验失败"));
            }
            // 提交前再次按原字节核验磁盘，不能只比较正文。
            if fs::read(path)? != original {
                return Err(io::Error::other("磁盘内容已变化，请重新搜索"));
            }
            tmp.persist(path)?;
            Ok((new_bytes.len() as u64, crc32fast::hash(&new_bytes)))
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
                    match file.encoding {
                        None => {
                            // 脏快照必须仍有完全相同的脏缓冲区，否则不能写回编辑器或磁盘。
                            if !buffer.is_some_and(|b| b.dirty && b.text == file.text) {
                                return Err("编辑器内容已变化，请重新搜索".into());
                            }
                        }
                        Some(_) => {
                            if buffer.is_some_and(|b| b.dirty || b.text != file.text) {
                                return Err("编辑器内容已变化，请重新搜索".into());
                            }
                        }
                    }
                    let text = self.replacement(file, replacement)?;
                    if text == file.text {
                        return Ok(());
                    }
                    if bytes + text.len() > MAX_SNAPSHOT {
                        return Err("替换内容过大，请缩小范围".into());
                    }
                    let buffer_only = file.encoding.is_none();
                    let written = if buffer_only { None } else {
                        Some(self.write_checked(file, &text).map_err(|e| e.to_string())?)
                    };
                    bytes += text.len();
                    report.changes.push(Change { index, text, buffer_only, written });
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
    use crate::macro_nav::SourceEncoding;
    use std::collections::HashSet;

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
        // 单个 0xff 可能是合法 ANSI；明确声明 UTF-8 后的非法字节才必须拒绝。
        std::fs::write(root.join("broken.sas"), b"\xef\xbb\xbfdata\xff").unwrap();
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
    fn search_encodings_roundtrip_utf8_bom_and_editor_text_bom_policy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bom_path = root.join("bom.sas");
        let plain_path = root.join("plain.sas");
        let txt_path = root.join("bom.txt");
        let bom_text = "\u{feff}中文\r\nold\r\n";
        std::fs::write(&bom_path, bom_text).unwrap();
        std::fs::write(&plain_path, "中文\nold\n").unwrap();
        std::fs::write(&txt_path, "\u{feff}old").unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "old".into(), include: "*.sas, *.txt".into(), ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!((result.files.len(), result.skipped), (3, 0));
        let file = |name: &str| {
            result.files.iter().find(|f| f.path == root.join(name)).unwrap()
        };
        let bom = file("bom.sas");
        assert_eq!(bom.encoding, Some(SourceEncoding::Utf8Bom));
        assert_eq!(bom.text, bom_text);
        assert_eq!(bom.editor_text(&bom.text), "中文\r\nold\r\n");
        assert_eq!(&bom.text[bom.hits[0].range.clone()], "old");
        assert_eq!(bom.hits[0].line, 2);
        let txt = file("bom.txt");
        assert_eq!(txt.encoding, Some(SourceEncoding::Utf8Bom));
        assert_eq!(txt.editor_text(&txt.text), "old");
        let plain = file("plain.sas");
        assert_eq!(plain.encoding, Some(SourceEncoding::Utf8));
        assert_eq!(plain.text, "中文\nold\n");
        assert_eq!(plain.editor_text(&plain.text), plain.text);
        // 非 BOM 编码即使传入以 U+FEFF 开头的正文也不剥除。
        assert_eq!(plain.editor_text("\u{feff}raw"), "\u{feff}raw");

        // 干净编辑器缓冲：UI 对 UTF-8 BOM 磁盘快照传入带一个 BOM 的正文。
        let checked: HashSet<PathBuf> = [bom_path.clone()].into();
        let buffers: HashMap<String, search::Buffer> = [(
            path_key(&bom_path.to_string_lossy()),
            search::Buffer { text: bom_text.into(), dirty: false },
        )]
        .into();
        let report = result.replace(&checked, &buffers, "new");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.changes.len(), 1);
        assert!(!report.changes[0].buffer_only);
        assert_eq!(report.changes[0].text, "\u{feff}中文\r\nnew\r\n");
        assert_eq!(std::fs::read_to_string(&bom_path).unwrap(), "\u{feff}中文\r\nnew\r\n");
        assert_eq!(std::fs::read_to_string(&plain_path).unwrap(), "中文\nold\n");
    }

    #[test]
    fn search_dirty_buffer_is_raw_utf8_and_rejects_missing_or_changed_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("dirty.sas");
        let disk = "old disk\r\n";
        std::fs::write(&path, disk).unwrap();
        let dirty = "\u{feff}old 脏文本\r\n";
        let key = path_key(&path.to_string_lossy());
        let buffers: HashMap<String, search::Buffer> = [(
            key.clone(),
            search::Buffer { text: dirty.into(), dirty: true },
        )]
        .into();
        let result = search::run(
            root,
            &[],
            search::Query { text: "old".into(), ..Default::default() },
            buffers,
            || false,
        )
        .unwrap();
        assert_eq!(result.files.len(), 1);
        let file = &result.files[0];
        assert_eq!(file.encoding, None);
        assert_eq!(file.text, dirty);
        assert_eq!(file.editor_text(&file.text), dirty);
        assert_eq!(&file.text[file.hits[0].range.clone()], "old");

        let checked: HashSet<PathBuf> = [path.clone()].into();
        let stale_cases: [HashMap<String, search::Buffer>; 3] = [
            HashMap::new(),
            [(key.clone(), search::Buffer { text: dirty.into(), dirty: false })].into(),
            [(key.clone(), search::Buffer { text: "old 改过\r\n".into(), dirty: true })].into(),
        ];
        for stale in stale_cases {
            let report = result.replace(&checked, &stale, "new");
            assert_eq!(report.changes.len(), 0);
            assert_eq!(report.errors.len(), 1);
            assert!(report.errors[0].contains("dirty.sas"), "{:?}", report.errors);
            assert!(report.errors[0].contains("编辑器内容已变化"), "{:?}", report.errors);
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), disk);

        let matching: HashMap<String, search::Buffer> = [(
            key,
            search::Buffer { text: dirty.into(), dirty: true },
        )]
        .into();
        let report = result.replace(&checked, &matching, "new");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.changes.len(), 1);
        assert!(report.changes[0].buffer_only);
        assert_eq!(report.changes[0].text, "\u{feff}new 脏文本\r\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), disk);
    }

    #[test]
    fn search_rejects_same_length_disk_change_before_writing_bom_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("same.sas");
        let original = "\u{feff}中文\r\nold\r\n";
        let changed = "\u{feff}中文\r\nOLD\r\n";
        assert_eq!(original.len(), changed.len());
        std::fs::write(&path, original).unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "old".into(), match_case: true, ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!(result.files.len(), 1);
        std::fs::write(&path, changed).unwrap();
        let report = result.replace(&[path.clone()].into(), &HashMap::new(), "new");
        assert_eq!(report.changes.len(), 0);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("磁盘内容已变化"), "{:?}", report.errors);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
    }

    #[test]
    fn search_skip_counts_and_reason_samples_are_bounded_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("good.sas"), "old").unwrap();
        for i in 1..=7 {
            std::fs::write(root.join(format!("bad{i}.sas")), b"\xef\xbb\xbfold \xff").unwrap();
        }
        std::fs::write(root.join("notes.txt"), b"old \xd6\xd0\xce\xc4").unwrap();
        std::fs::write(root.join("binary.sas"), b"old\0").unwrap();
        std::fs::write(root.join("big.sas"), vec![b'a'; 8 * 1024 * 1024 + 1]).unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "old".into(), ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, root.join("good.sas"));
        assert_eq!(result.skipped, 9); // 7 个无效 SAS + 二进制 + 超过 8 MiB；notes.txt 不在默认范围。
        assert!(result.skip_reasons.iter().all(|r| !r.contains("notes.txt")));
        assert_eq!(result.skip_reasons.len(), 5);
        for reason in &result.skip_reasons {
            let (path, why) = reason.split_once('：').unwrap();
            assert!(Path::new(path).is_file(), "{reason}");
            assert!(!why.is_empty(), "{reason}");
        }
        let run_only = |name: &str| {
            search::run(
                root,
                &[],
                search::Query {
                    text: "old".into(),
                    only: Some([PathBuf::from(name)].into()),
                    ..Default::default()
                },
                HashMap::new(),
                || false,
            )
            .unwrap()
        };
        let notes = run_only("notes.txt");
        assert_eq!(notes.skipped, 1);
        assert_eq!(notes.skip_reasons.len(), 1);
        assert!(notes.skip_reasons[0].contains("notes.txt"), "{:?}", notes.skip_reasons);
        assert!(notes.skip_reasons[0].contains("UTF-8"), "{:?}", notes.skip_reasons);
        let binary = run_only("binary.sas");
        assert_eq!(binary.skipped, 1);
        assert!(binary.skip_reasons[0].contains("binary.sas"), "{:?}", binary.skip_reasons);
        assert!(binary.skip_reasons[0].contains("NUL"), "{:?}", binary.skip_reasons);
        let big = run_only("big.sas");
        assert_eq!(big.skipped, 1);
        assert!(big.skip_reasons[0].contains("big.sas"), "{:?}", big.skip_reasons);
        assert!(big.skip_reasons[0].contains("8 MiB"), "{:?}", big.skip_reasons);
    }

    #[cfg(windows)]
    #[test]
    fn search_gb18030_chinese_four_byte_and_crlf_preserve_original_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("legacy.sas");
        let text = "/* 中文 */\r\n%let x = 值;\r\n";
        let original = SourceEncoding::Gb18030.encode(text).unwrap();
        assert!(std::str::from_utf8(&original).is_err());
        assert_ne!(original.len(), text.len());
        std::fs::write(&path, &original).unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "值".into(), ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!((result.files.len(), result.skipped), (1, 0));
        let file = &result.files[0];
        assert_eq!(file.encoding, Some(SourceEncoding::Gb18030));
        assert_eq!(file.text, text);
        assert_eq!(file.editor_text(&file.text), text);
        assert_eq!(&file.text[file.hits[0].range.clone()], "值");
        assert_eq!(file.hits[0].line, 2);
        // 干净编辑器缓冲传入的是解码后的 UTF-8 正文（无 BOM）。
        let buffers: HashMap<String, search::Buffer> = [(
            path_key(&path.to_string_lossy()),
            search::Buffer { text: text.into(), dirty: false },
        )]
        .into();
        let report = result.replace(&[path.clone()].into(), &buffers, "新值");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.changes.len(), 1);
        let expected = SourceEncoding::Gb18030.encode("/* 中文 */\r\n%let x = 新值;\r\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), expected);

        let four = root.join("four.sas");
        let four_text = "中文㐀 old\r\n";
        let four_bytes = SourceEncoding::Gb18030.encode(four_text).unwrap();
        assert!(std::str::from_utf8(&four_bytes).is_err());
        std::fs::write(&four, &four_bytes).unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "㐀".into(), ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!((result.files.len(), result.skipped), (1, 0));
        let file = &result.files[0];
        assert_eq!(file.encoding, Some(SourceEncoding::Gb18030));
        assert_eq!(file.text, four_text);
        assert_eq!(&file.text[file.hits[0].range.clone()], "㐀");
        let report = result.replace(&[four.clone()].into(), &HashMap::new(), "𠀀");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.changes.len(), 1);
        let expected = SourceEncoding::Gb18030.encode("中文𠀀 old\r\n").unwrap();
        assert_ne!(expected, four_bytes);
        assert_eq!(std::fs::read(&four).unwrap(), expected);
    }

    #[cfg(windows)]
    #[test]
    fn search_gb18030_rejects_same_length_disk_change() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("changed.sas");
        let original = SourceEncoding::Gb18030.encode("中文 old\r\n").unwrap();
        let changed = SourceEncoding::Gb18030.encode("英文 old\r\n").unwrap();
        assert_eq!(original.len(), changed.len());
        std::fs::write(&path, &original).unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "old".into(), match_case: true, ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].encoding, Some(SourceEncoding::Gb18030));
        std::fs::write(&path, &changed).unwrap();
        let report = result.replace(&[path.clone()].into(), &HashMap::new(), "new");
        assert_eq!(report.changes.len(), 0);
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("磁盘内容已变化"), "{:?}", report.errors);
        assert_eq!(std::fs::read(&path).unwrap(), changed);
    }

    #[cfg(windows)]
    #[test]
    fn search_rejects_ansi_loss_and_clean_to_dirty_transition() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sas");
        std::fs::write(&path, "old").unwrap();
        let mut result = search::run(dir.path(), &[], search::Query {
            text: "old".into(), ..Default::default()
        }, HashMap::new(), || false).unwrap();
        let checked = [path.clone()].into();
        let buf = search::Buffer { text: "old".into(), dirty: true };
        let report = result.replace(&checked, &[(path_key(&path.to_string_lossy()), buf)].into(), "new");
        assert!(report.changes.is_empty() && report.errors[0].contains("编辑器"));
        // 固定代码页，确保在中文或 UTF-8 系统上也覆盖不可表示字符。
        result.files[0].encoding = Some(SourceEncoding::Ansi(1252));
        let report = result.replace(&checked, &HashMap::new(), "中文");
        assert!(report.changes.is_empty() && report.errors[0].contains("ANSI"));
        assert_eq!(std::fs::read(&path).unwrap(), b"old");
    }

    #[cfg(windows)]
    #[test]
    fn search_acp_roundtrip_and_rejects_unrepresentable_replacement() {
        let acp = unsafe { windows::Win32::Globalization::GetACP() };
        if acp == 65001 || acp == 54936 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("ansi.sas");
        // 优先用真实样例验证原样往返；非双字节 ACP 若可被 GB18030 优先识别，则改测 ACP 分支。
        let sample = if acp == 936 { "中文 old\r\n" } else { "café old\r\n" };
        let original = match SourceEncoding::Ansi(acp).encode(sample) {
            Ok(bytes) => bytes,
            Err(_) => return,
        };
        let detected = crate::macro_nav::decode_editor_bytes(&original, true).map(|(_, e)| e);
        let (path, sample, original) = if acp == 936 || detected.as_ref().ok() == Some(&SourceEncoding::Ansi(acp)) {
            (path, sample, original)
        } else {
            // 高位单字节无法被 UTF-8 / GB18030 严格解码，强制走 ACP 分支验证搜索与写回。
            let sample = "\u{80} old\r\n";
            let original = match SourceEncoding::Ansi(acp).encode(sample) {
                Ok(bytes) => bytes,
                Err(_) => return,
            };
            if crate::macro_nav::decode_editor_bytes(&original, true).map(|(_, e)| e).ok()
                != Some(SourceEncoding::Ansi(acp))
            {
                return;
            }
            (root.join("acp.sas"), sample, original)
        };
        std::fs::write(&path, &original).unwrap();
        let result = search::run(
            root,
            &[],
            search::Query { text: "old".into(), ..Default::default() },
            HashMap::new(),
            || false,
        )
        .unwrap();
        assert_eq!((result.files.len(), result.skipped), (1, 0));
        let file = &result.files[0];
        let enc = file.encoding.unwrap();
        assert!(
            enc == SourceEncoding::Gb18030 || enc == SourceEncoding::Ansi(acp),
            "unexpected encoding: {enc:?}"
        );
        assert_eq!(enc.encode(file.editor_text(&file.text)).unwrap(), original);
        if acp != 936 && enc == SourceEncoding::Ansi(acp) {
            let bad = ["𠀀", "中", "é"]
                .into_iter()
                .find(|s| enc.encode(s).is_err())
                .expect("expected an unrepresentable replacement");
            let report = result.replace(&[path.clone()].into(), &HashMap::new(), bad);
            assert_eq!(report.changes.len(), 0);
            assert_eq!(report.errors.len(), 1);
            assert!(report.errors[0].contains("ANSI"), "{:?}", report.errors);
            assert_eq!(std::fs::read(&path).unwrap(), original);
        } else {
            let report = result.replace(&[path.clone()].into(), &HashMap::new(), "新");
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            assert_eq!(report.changes.len(), 1);
            let expected = enc.encode(&sample.replace("old", "新")).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), expected);
        }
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

    fn project(name: &str, root: &str) -> Project {
        Project {
            name: name.to_string(),
            root_path: root.to_string(),
            tags: Vec::new(),
            enabled: true,
            last_opened: 1,
            profile: None,
        }
    }

    #[test]
    fn projects_keep_valid_backup_and_recover_corrupt_main_without_overwriting_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        let backup = backup_path(&path);
        let alpha = project("Alpha", r"C:\work\alpha");
        let beta = project("Beta", r"C:\work\beta");
        let gamma = project("Gamma", r"C:\work\gamma");

        save_projects_to(&path, &[alpha.clone()]).unwrap();
        assert!(!backup.exists());
        save_projects_to(&path, &[beta.clone()]).unwrap();
        assert_eq!(load_projects_from(&backup).unwrap().len(), 1);
        assert_eq!(load_projects_from(&backup).unwrap()[0].name, "Alpha");

        // 损坏的主文件不能覆盖已有有效备份。
        std::fs::write(&path, "{broken").unwrap();
        save_projects_to(&path, &[gamma.clone()]).unwrap();
        let backup_list = load_projects_from(&backup).unwrap();
        assert_eq!(backup_list.len(), 1);
        assert_eq!(backup_list[0].name, "Alpha");
        assert_eq!(load_projects_from(&path).unwrap()[0].name, "Gamma");

        // 读取时从备份恢复，但不静默改写损坏的原文件。
        std::fs::write(&path, "{broken").unwrap();
        let _ = take_recovery_notice(&path);
        let recovered = load_projects_from(&path).unwrap();
        assert_eq!(recovered.len(), 1);
        assert_eq!(recovered[0].name, "Alpha");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{broken");
        let notices = take_recovery_notice(&path);
        assert!(
            notices.iter().any(|n| n.contains("projects.json")),
            "expected recovery notice, got {notices:?}"
        );
    }

    #[test]
    fn project_recent_merges_latest_rows_and_never_restores_removed_projects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        let text = format!("\u{feff}{}", r#"[{"name":"新名称","rootPath":"D:/A","custom":42},{"rootPath":"D:/B","lastOpened":100}]"#);
        std::fs::write(&path, &text).unwrap();
        mark_project_opened(&path, "removed", &path_key("d:/a"), 50).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.starts_with('\u{feff}'));
        assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), text);
        let rows: Vec<serde_json::Value> = serde_json::from_str(config_body(&saved)).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["name"], "新名称");
        assert_eq!(rows[0]["custom"], 42);
        assert_eq!(rows[0]["lastOpened"], 50);
        mark_project_opened(&path, &path_key("d:/b"), "removed", 30).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
        std::fs::write(&path, "{bad").unwrap();
        assert!(mark_project_opened(&path, &path_key("d:/a"), "removed", 80).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{bad");
    }

    #[test]
    fn projects_bom_recovery_preserves_original_bytes_and_rejects_double_bom() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("projects.json");
        let original = "\u{feff}[{\"name\":\"项目甲\"}]\r\n";
        std::fs::write(&path, original).unwrap();
        assert_eq!(load_projects_from(&path).unwrap()[0].name, "项目甲");
        save_projects_to(&path, &[]).unwrap();
        assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\u{feff}[]\n");
        assert!(load_projects_from(&path).unwrap().is_empty());
        assert!(take_recovery_notice(&path).is_none());

        let broken = "\u{feff}\u{feff}[]";
        std::fs::write(&path, broken).unwrap();
        assert_eq!(load_projects_from(&path).unwrap()[0].name, "项目甲");
        assert!(take_recovery_notice(&path).is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn settings_bom_updates_keep_encoding_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let original = "\u{feff}{\"custom\":\"中文\",\"groupList\":false}\r\n";
        std::fs::write(&path, original).unwrap();
        let updated = save_color_theme(&path, "One Dark").unwrap();
        assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), original);
        assert!(!updated.starts_with('\u{feff}'));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("\u{feff}{updated}"));
        let mut settings = load_settings_from(&path).unwrap();
        assert_eq!(settings.color_theme, "One Dark");
        assert!(!settings.group_list);
        settings.group_list = true;
        save_settings_to(&path, &settings).unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(saved.strip_prefix('\u{feff}').unwrap()).unwrap();
        assert_eq!(json["custom"], "中文");
        assert_eq!(json["groupList"], true);
        assert!(take_recovery_notice(&path).is_none());
        std::fs::write(&path, "\u{feff}{broken").unwrap();
        assert!(save_auto_check_updates(&path, false).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "\u{feff}{broken");
        assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), format!("\u{feff}{updated}"));
    }

    #[test]
    fn settings_partial_updates_preserve_unknown_fields_and_good_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let backup = backup_path(&path);
        std::fs::write(
            &path,
            r#"{"groupList":false,"custom":{"a":42},"autoCheckUpdates":true}"#,
        )
        .unwrap();

        let updated = save_color_theme(&path, "One Dark").unwrap();
        assert!(updated.contains("\"custom\""));
        let saved = save_auto_check_updates(&path, false).unwrap();
        let json: serde_json::Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(json["workbench.colorTheme"], "One Dark");
        assert_eq!(json["autoCheckUpdates"], false);
        assert_eq!(json["groupList"], false);
        assert_eq!(json["custom"]["a"], 42);
        assert!(backup.exists());
        save_color_theme(&path, "Light Modern").unwrap();

        // 主文件损坏时局部更新失败，且不能用坏内容覆盖好备份。
        let backup_before = std::fs::read_to_string(&backup).unwrap();
        std::fs::write(&path, "{invalid").unwrap();
        assert!(save_color_theme(&path, "Solarized Light").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{invalid");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), backup_before);
        assert_eq!(load_settings_from(&backup).unwrap().color_theme, "One Dark");
        assert!(!load_settings_from(&backup).unwrap().auto_check_updates);

        // 读取主文件失败时从备份恢复，不覆盖损坏原文件。
        let recovered = load_settings_from(&path).unwrap();
        assert_eq!(recovered.color_theme, "One Dark");
        assert!(!recovered.auto_check_updates);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{invalid");
    }

    #[test]
    fn save_settings_merges_unknown_fields_and_keeps_previous_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let backup = backup_path(&path);
        std::fs::write(&path, r#"{"custom":{"a":42},"groupList":false}"#).unwrap();
        let mut settings = ProjectSettings::default();
        settings.color_theme = "System".into();
        settings.group_list = false;
        save_settings_to(&path, &settings).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["custom"]["a"], 42);
        assert_eq!(json["workbench.colorTheme"], "System");
        assert_eq!(json["groupList"], false);
        let backup_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&backup).unwrap()).unwrap();
        assert_eq!(backup_json["custom"]["a"], 42);
        assert!(backup_json.get("workbench.colorTheme").is_none());
    }

    #[test]
    fn editor_config_guard_rejects_invalid_json_before_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{}").unwrap();
        assert!(guard_config_edit(&path, &path, "{bad").is_err());
        assert!(!backup_path(&path).exists());
        let _lock = guard_config_edit(&path, &path, r#"{"groupList":false}"#).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), "{}");
    }

    #[test]
    fn invalid_settings_candidate_never_replaces_main_or_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let backup = backup_path(&path);
        std::fs::write(&path, r#"{"groupList":false}"#).unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        assert!(write_text_with_backup(&path, "{bad", "settings.json", &validate_settings).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        assert!(!backup.exists());
    }

    #[test]
    fn concurrent_settings_updates_keep_both_keys_and_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"custom":{"keep":true}}"#).unwrap();
        let mut handles = Vec::new();
        for i in 0..6 {
            let path = path.clone();
            handles.push(std::thread::spawn(move || {
                for round in 0..4 {
                    if (i + round) % 2 == 0 {
                        save_color_theme(&path, if round % 2 == 0 { "One Dark" } else { "Light Modern" })
                            .unwrap();
                    } else {
                        save_auto_check_updates(&path, round % 2 == 0).unwrap();
                    }
                }
            }));
        }
        for handle in handles {
            handle.join().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["custom"]["keep"], true);
        assert!(
            json["workbench.colorTheme"] == "One Dark"
                || json["workbench.colorTheme"] == "Light Modern"
        );
        assert!(json["autoCheckUpdates"].is_boolean());
        let loaded = load_settings_from(&path).unwrap();
        assert!(loaded.color_theme == "One Dark" || loaded.color_theme == "Light Modern");
        let backup = backup_path(&path);
        let backup_text = std::fs::read_to_string(&backup).unwrap();
        assert!(validate_settings(&backup_text).is_ok());
    }
}
