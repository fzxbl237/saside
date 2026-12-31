//! 资源管理器文件操作辅助模块：名称校验、复制递增命名、剪贴板路径格式化、
//! 安全重命名/复制/移动/删除（含回收站）以及打开标签路径映射。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use crate::projects::{clean_windows_path, path_key};

const MAX_COPY_NUMBER: u64 = 1u64 << 30;

/// 判断元数据是否表示符号链接或 Windows 重解析点（联接点/符号链接等）。
pub fn is_reparse_or_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.is_symlink()
    }
}

/// 校验单个文件或文件夹名称（不允许路径分隔符、保留设备名、非法字符及末尾空格/点）。
pub fn validate_single_entry_name(name: &str) -> Result<&str, String> {
    if name.trim().is_empty() {
        return Err("请输入名称".into());
    }
    if name == "." || name == ".." {
        return Err("名称无效或为系统保留名".into());
    }
    if name.contains(['/', '\\']) {
        return Err("名称不能包含路径分隔符".into());
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if name.ends_with([' ', '.'])
        || name.encode_utf16().count() > 255
        || name.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c))
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || stem
            .strip_prefix("COM")
            .or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
    {
        return Err("名称无效或为系统保留名".into());
    }
    Ok(name)
}

/// 返回文件名后缀（含前导 `.`）。对 `.env` 这类前导点文件、无后缀或仅由点组成的名称返回空串。
pub fn extname(name: &str) -> &str {
    match name.rfind('.') {
        Some(0) | None => "",
        Some(dot) if dot == name.len() - 1 && name[..dot].chars().all(|c| c == '.') => "",
        Some(dot) => &name[dot..],
    }
}

/// 重命名输入框的选区字节范围（支持 F2 三态循环：主名 -> 全名 -> 扩展名）。
pub fn rename_selection_range(name: &str, is_folder: bool, cycle: u8) -> std::ops::Range<usize> {
    if is_folder {
        return 0..name.len();
    }
    let ext = extname(name);
    if ext.is_empty() || ext.len() == name.len() {
        return 0..name.len();
    }
    let dot = name.len() - ext.len();
    match cycle % 3 {
        0 => 0..dot,
        1 => 0..name.len(),
        _ => (dot + 1)..name.len(),
    }
}

/// 参照 VS Code / rscode `Simple` 递增命名规则生成副本名。
pub fn increment_copy_name(name: &str, is_folder: bool) -> String {
    let ext = if is_folder { "" } else { extname(name) };
    let prefix = &name[..name.len() - ext.len()];
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.+ copy)( \d+)?$").unwrap());
    if let Some(caps) = SUFFIX.captures(prefix) {
        let base = &caps[1];
        let num = caps
            .get(2)
            .and_then(|m| m.as_str().trim_start().parse::<u64>().ok())
            .unwrap_or(1);
        let next_prefix = match num {
            0 => base.to_string(),
            n if n < MAX_COPY_NUMBER => format!("{base} {}", n + 1),
            _ => format!("{base}{} copy", &caps[2]),
        };
        return format!("{next_prefix}{ext}");
    }
    format!("{prefix} copy{ext}")
}

/// 在目标目录内寻找不冲突的副本路径。
pub fn unique_copy_target(dest_dir: &Path, name: &str, is_folder: bool) -> PathBuf {
    let mut candidate = name.to_string();
    while std::fs::symlink_metadata(dest_dir.join(&candidate)).is_ok() {
        candidate = increment_copy_name(&candidate, is_folder);
    }
    dest_dir.join(candidate)
}

fn normalized_lower(path: &Path) -> String {
    clean_windows_path(&path.to_string_lossy()).to_lowercase()
}

/// 判断 `path` 是否与 `ancestor` 相同或位于其内部（按归一化路径边界匹配，避免 `C:\a` 误匹配 `C:\ab`）。
pub fn path_is_same_or_descendant(path: &Path, ancestor: &Path) -> bool {
    let p = normalized_lower(path);
    let a = normalized_lower(ancestor);
    if p == a {
        return true;
    }
    if a.is_empty() {
        return false;
    }
    if a.ends_with('\\') {
        p.starts_with(&a)
    } else {
        p.strip_prefix(&a)
            .is_some_and(|rest| rest.starts_with('\\'))
    }
}

/// 过滤掉被列表中其他祖先路径包含的子路径，保留独立顶层条目。
pub fn distinct_parents(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let keys: Vec<String> = paths.iter().map(|p| normalized_lower(p)).collect();
    let mut out = Vec::new();
    for (i, path) in paths.iter().enumerate() {
        let key_i = &keys[i];
        let covered = keys.iter().enumerate().any(|(j, key_j)| {
            if i == j || key_i == key_j {
                return false;
            }
            if key_j.is_empty() {
                return false;
            }
            if key_j.ends_with('\\') {
                key_i.starts_with(key_j.as_str())
            } else {
                key_i
                    .strip_prefix(key_j.as_str())
                    .is_some_and(|rest| rest.starts_with('\\'))
            }
        });
        if !covered {
            out.push(path.clone());
        }
    }
    out
}

/// 计算相对于工作区根目录的路径（使用平台默认分隔符）。相等返回空串；工作区外返回清理后的绝对路径。
pub fn relative_workspace_path(root: &Path, path: &Path) -> String {
    let root_clean = clean_windows_path(&root.to_string_lossy());
    let path_clean = clean_windows_path(&path.to_string_lossy());
    let root_lower = root_clean.to_lowercase();
    let path_lower = path_clean.to_lowercase();
    if path_lower == root_lower {
        return String::new();
    }
    let rest = if root_lower.ends_with('\\') {
        if path_lower.starts_with(&root_lower) {
            path_clean.get(root_clean.len()..)
        } else {
            None
        }
    } else if path_lower
        .strip_prefix(&root_lower)
        .is_some_and(|r| r.starts_with('\\'))
    {
        path_clean.get(root_clean.len() + 1..)
    } else {
        None
    };
    let Some(rest) = rest else {
        return path_clean;
    };
    rest.split(['\\', '/'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(std::path::MAIN_SEPARATOR_STR)
}

/// 将路径列表格式化为剪贴板文本（Windows 使用 `\r\n` 分隔）。
pub fn format_clipboard_paths(root: &Path, paths: &[PathBuf], relative: bool) -> String {
    let sep = if cfg!(windows) { "\r\n" } else { "\n" };
    paths
        .iter()
        .map(|p| {
            if relative {
                relative_workspace_path(root, p)
            } else {
                clean_windows_path(&p.to_string_lossy())
            }
        })
        .collect::<Vec<_>>()
        .join(sep)
}

/// 在系统文件资源管理器中显示指定文件或文件夹（非盘符根目录时使用 `/select,` 高亮选中条目）。
#[cfg_attr(test, allow(dead_code))]
pub fn reveal_in_os_explorer(path: &Path) -> Result<(), String> {
    let clean = clean_windows_path(&path.to_string_lossy());
    if clean.is_empty() {
        return Err("路径无效".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer.exe");
        if Path::new(&clean).parent().is_some() {
            let safe = clean.replace('"', "");
            cmd.raw_arg(format!("/select,\"{safe}\""));
        } else {
            cmd.arg(&clean);
        }
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("无法打开文件资源管理器：{e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = clean;
        Err("当前平台暂不支持此操作".into())
    }
}

/// 逐层校验 `root` 及到 `dir` 的每一级目录均为真实目录且非链接/联接点，防止逃逸工作区。
pub fn ensure_dir_in_workspace(root: &Path, dir: &Path) -> Result<(), String> {
    let root_meta = std::fs::symlink_metadata(root).map_err(|e| e.to_string())?;
    if !root_meta.is_dir() || is_reparse_or_link(&root_meta) {
        return Err("工作区目录不可用或为链接".into());
    }
    let rel = strip_root_relative(root, dir).ok_or_else(|| "路径不在工作区内".to_string())?;
    let mut cur = root.to_path_buf();
    for part in rel {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.is_dir() && !is_reparse_or_link(&meta) => {}
            Ok(_) => return Err("不能在文件或链接下执行此操作".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn strip_root_relative(root: &Path, path: &Path) -> Option<Vec<String>> {
    if let Ok(stripped) = path.strip_prefix(root) {
        let mut parts = Vec::new();
        for c in stripped.components() {
            let s = c.as_os_str().to_string_lossy();
            if s == "." {
                continue;
            }
            if s == ".." {
                return None;
            }
            if !s.is_empty() {
                parts.push(s.into_owned());
            }
        }
        return Some(parts);
    }
    let root_clean = clean_windows_path(&root.to_string_lossy());
    let path_clean = clean_windows_path(&path.to_string_lossy());
    let root_lower = root_clean.to_lowercase();
    let path_lower = path_clean.to_lowercase();
    if path_lower == root_lower {
        return Some(Vec::new());
    }
    let rest = if root_lower.ends_with('\\') {
        path_lower
            .starts_with(&root_lower)
            .then(|| &path_clean[root_clean.len()..])?
    } else {
        path_lower
            .strip_prefix(&root_lower)
            .is_some_and(|r| r.starts_with('\\'))
            .then(|| &path_clean[root_clean.len() + 1..])?
    };
    let mut parts = Vec::new();
    for s in rest.split(['\\', '/']) {
        if s.is_empty() || s == "." {
            continue;
        }
        if s == ".." {
            return None;
        }
        parts.push(s.to_string());
    }
    Some(parts)
}

/// 在工作区内安全重命名单个文件或文件夹（支持仅修改大小写，拒绝覆盖已存在的不同名条目）。
pub fn rename_entry(root: &Path, old_path: &Path, new_name: &str) -> Result<PathBuf, String> {
    if path_key(&old_path.to_string_lossy()) == path_key(&root.to_string_lossy()) {
        return Err("不能重命名工作区根目录".into());
    }
    let new_name = validate_single_entry_name(new_name)?;
    let parent = old_path
        .parent()
        .ok_or_else(|| "无法确定父目录".to_string())?;
    ensure_dir_in_workspace(root, parent)?;
    let old_name = old_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| "无法确定原名称".to_string())?;
    if old_name == new_name {
        return Ok(old_path.to_path_buf());
    }
    let new_path = parent.join(new_name);
    if !new_name.eq_ignore_ascii_case(&old_name)
        && std::fs::symlink_metadata(&new_path).is_ok()
    {
        return Err("同名文件或文件夹已存在".into());
    }
    std::fs::rename(old_path, &new_path).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => "同名文件或文件夹已存在".to_string(),
        _ => format!("重命名失败：{e}"),
    })?;
    Ok(new_path)
}

/// 递归复制文件或目录（保留符号链接本身而不跟随进入其目标）。
pub fn copy_entry_recursive(source: &Path, target: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(source).map_err(|e| format!("无法读取源文件：{e}"))?;
    if is_reparse_or_link(&meta) {
        let link_target =
            std::fs::read_link(source).map_err(|e| format!("无法读取链接目标：{e}"))?;
        recreate_symlink(&link_target, source, target)
            .map_err(|e| format!("复制符号链接失败：{e}"))?;
        return Ok(());
    }
    if !meta.is_dir() {
        std::fs::copy(source, target).map_err(|e| format!("复制文件失败：{e}"))?;
        return Ok(());
    }
    std::fs::create_dir(target).map_err(|e| format!("创建文件夹失败：{e}"))?;
    let _ = std::fs::set_permissions(target, meta.permissions());
    let entries = std::fs::read_dir(source).map_err(|e| format!("无法读取文件夹内容：{e}"))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("读取目录项失败：{e}"))?;
        copy_entry_recursive(&entry.path(), &target.join(entry.file_name()))?;
    }
    Ok(())
}

#[cfg(windows)]
fn recreate_symlink(link: &Path, source: &Path, target: &Path) -> std::io::Result<()> {
    if std::fs::metadata(source).is_ok_and(|m| m.is_dir()) {
        std::os::windows::fs::symlink_dir(link, target)
    } else {
        std::os::windows::fs::symlink_file(link, target)
    }
}

#[cfg(not(windows))]
fn recreate_symlink(link: &Path, _source: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(link, target)
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    if err.kind() == ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn remove_entry_permanent(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("无法访问条目：{e}"))?;
    let res = if is_reparse_or_link(&meta) {
        if meta.is_dir() {
            std::fs::remove_dir(path)
        } else {
            std::fs::remove_file(path)
        }
    } else if meta.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    res.map_err(|e| format!("删除失败：{e}"))
}

#[derive(Debug)]
pub struct PasteError {
    pub message: String,
    // 前面已经完成的移动不会因后续失败而回滚，调用方仍需同步这些路径。
    pub completed: Vec<(PathBuf, PathBuf)>,
}

/// 粘贴（复制或剪切移动）条目到目标文件夹，返回成功的 `(原路径, 新路径)` 列表。
pub fn paste_entries(
    root: &Path,
    sources: &[PathBuf],
    dest_dir: &Path,
    cut: bool,
) -> Result<Vec<(PathBuf, PathBuf)>, PasteError> {
    let mut completed = Vec::new();
    match paste_into(root, sources, dest_dir, cut, &mut completed) {
        Ok(()) => Ok(completed),
        Err(message) => Err(PasteError { message, completed }),
    }
}

fn paste_into(
    root: &Path,
    sources: &[PathBuf],
    dest_dir: &Path,
    cut: bool,
    results: &mut Vec<(PathBuf, PathBuf)>,
) -> Result<(), String> {
    ensure_dir_in_workspace(root, dest_dir)?;
    let deduped = distinct_parents(sources.to_vec());
    for source in deduped {
        let meta = std::fs::symlink_metadata(&source)
            .map_err(|_| format!("源文件或文件夹不存在：{}", source.display()))?;
        let is_dir = meta.is_dir() && !is_reparse_or_link(&meta);
        let same_path = path_key(&dest_dir.to_string_lossy()) == path_key(&source.to_string_lossy());
        if is_dir && !same_path && path_is_same_or_descendant(dest_dir, &source) {
            return Err("无法将文件夹粘贴到其自身或子文件夹中".into());
        }
        let target_dir = if same_path {
            if cut {
                continue;
            }
            let parent = source
                .parent()
                .ok_or_else(|| "无法确定目标文件夹".to_string())?
                .to_path_buf();
            ensure_dir_in_workspace(root, &parent)?;
            parent
        } else {
            dest_dir.to_path_buf()
        };
        if cut
            && source.parent().is_some_and(|p| {
                path_key(&p.to_string_lossy()) == path_key(&target_dir.to_string_lossy())
            })
        {
            continue;
        }
        let name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| "无法确定源条目名称".to_string())?;
        let target = if cut {
            let candidate = target_dir.join(&name);
            if std::fs::symlink_metadata(&candidate).is_ok() {
                return Err(format!("目标位置已存在同名文件或文件夹：{name}"));
            }
            if let Err(err) = std::fs::rename(&source, &candidate) {
                if is_cross_device_error(&err) {
                    copy_entry_recursive(&source, &candidate)?;
                    remove_entry_permanent(&source)?;
                } else {
                    return Err(format!("移动失败：{err}"));
                }
            }
            candidate
        } else {
            let candidate = unique_copy_target(&target_dir, &name, is_dir);
            copy_entry_recursive(&source, &candidate)?;
            candidate
        };
        results.push((source, target));
    }
    Ok(())
}

/// 将路径编码为 Windows `SHFileOperationW` 要求的双 NUL 结尾 UTF-16 缓冲区。
pub fn encode_double_null_utf16(path: &str) -> Vec<u16> {
    let mut wide: Vec<u16> = path.encode_utf16().collect();
    wide.push(0);
    wide.push(0);
    wide
}

/// 调用 Windows Shell API 将文件或文件夹移至回收站。
pub fn move_to_trash(path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::Shell::{
            FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
            SHFILEOPSTRUCTW, SHFileOperationW,
        };
        use windows::core::PCWSTR;

        let clean = clean_windows_path(&path.to_string_lossy());
        if clean.is_empty() {
            return Err("路径无效".into());
        }
        let wide = encode_double_null_utf16(&clean);
        let mut op = SHFILEOPSTRUCTW {
            hwnd: HWND::default(),
            wFunc: FO_DELETE,
            pFrom: PCWSTR(wide.as_ptr()),
            pTo: PCWSTR::null(),
            fFlags: (FOF_ALLOWUNDO.0
                | FOF_NOCONFIRMATION.0
                | FOF_NOERRORUI.0
                | FOF_SILENT.0) as u16,
            ..Default::default()
        };
        let ret = unsafe { SHFileOperationW(&mut op) };
        if ret != 0 || op.fAnyOperationsAborted.as_bool() {
            return Err(format!("无法移至回收站（错误码 {ret}）"));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err("当前平台暂不支持移至回收站".into())
    }
}

/// 安全删除工作区内的文件、文件夹或符号链接（根目录与工作区外路径会被拒绝）。
pub fn delete_entry(root: &Path, path: &Path, use_trash: bool) -> Result<(), String> {
    if path_key(&path.to_string_lossy()) == path_key(&root.to_string_lossy()) {
        return Err("不能删除工作区根目录".into());
    }
    let parent = path.parent().ok_or_else(|| "无法确定父目录".to_string())?;
    ensure_dir_in_workspace(root, parent)?;
    if use_trash && !cfg!(test) {
        move_to_trash(path)
    } else {
        remove_entry_permanent(path)
    }
}

/// 若 `path` 等于某条移动/重命名记录的源路径或位于其下，则返回映射后的新路径。
pub fn remap_path_after_move(path: &Path, moves: &[(PathBuf, PathBuf)]) -> Option<PathBuf> {
    let p_clean = clean_windows_path(&path.to_string_lossy());
    let p_lower = p_clean.to_lowercase();
    for (old, new) in moves {
        let o_clean = clean_windows_path(&old.to_string_lossy());
        let o_lower = o_clean.to_lowercase();
        if p_lower == o_lower {
            return Some(new.clone());
        }
        let rest = if o_lower.ends_with('\\') {
            p_lower
                .starts_with(&o_lower)
                .then(|| &p_clean[o_clean.len()..])
        } else {
            p_lower
                .strip_prefix(&o_lower)
                .is_some_and(|r| r.starts_with('\\'))
                .then(|| &p_clean[o_clean.len() + 1..])
        };
        if let Some(rest) = rest {
            let mut out = new.clone();
            for part in rest.split(['\\', '/']) {
                if !part.is_empty() {
                    out.push(part);
                }
            }
            return Some(out);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_single_entry_names() {
        assert!(validate_single_entry_name("adae.sas").is_ok());
        assert!(validate_single_entry_name(".gitignore").is_ok());
        assert!(validate_single_entry_name("中文 文件").is_ok());
        for bad in [
            "",
            "   ",
            ".",
            "..",
            "a/b",
            "a\\b",
            "bad:name",
            "bad*name",
            "trail ",
            "trail.",
            "CON",
            "nul.sas",
            "COM1",
            "LPT9.txt",
            "com¹",
        ] {
            assert!(validate_single_entry_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn rename_selection_cycles_stem_full_and_extension() {
        assert_eq!(rename_selection_range("adae.sas", false, 0), 0..4);
        assert_eq!(rename_selection_range("adae.sas", false, 1), 0..8);
        assert_eq!(rename_selection_range("adae.sas", false, 2), 5..8);
        assert_eq!(rename_selection_range("adae.sas", false, 3), 0..4);
        assert_eq!(rename_selection_range("my.dir", true, 0), 0..6);
        assert_eq!(rename_selection_range(".env", false, 0), 0..4);
        assert_eq!(rename_selection_range("Makefile", false, 0), 0..8);
    }

    #[test]
    fn increments_copy_names_simple() {
        assert_eq!(increment_copy_name("a.sas", false), "a copy.sas");
        assert_eq!(increment_copy_name("a copy.sas", false), "a copy 2.sas");
        assert_eq!(increment_copy_name("a copy 5.sas", false), "a copy 6.sas");
        assert_eq!(increment_copy_name("a copy 0.sas", false), "a copy.sas");
        assert_eq!(increment_copy_name("dir.v1", true), "dir.v1 copy");
        assert_eq!(increment_copy_name("dir.v1 copy", true), "dir.v1 copy 2");
        assert_eq!(increment_copy_name(".env", false), ".env copy");
    }

    #[test]
    fn distinct_parents_and_relative_paths_respect_boundaries() {
        let paths = vec![
            PathBuf::from(r"D:\ws\a\b"),
            PathBuf::from(r"d:\WS\A"),
            PathBuf::from(r"D:\ws\ab"),
        ];
        let dedup = distinct_parents(paths);
        assert_eq!(
            dedup,
            vec![PathBuf::from(r"d:\WS\A"), PathBuf::from(r"D:\ws\ab")]
        );
        assert_eq!(
            relative_workspace_path(Path::new(r"D:\ws"), Path::new(r"d:\WS\sub\adae.sas")),
            r"sub\adae.sas"
        );
        assert_eq!(
            relative_workspace_path(Path::new(r"D:\ws"), Path::new(r"D:\ws")),
            ""
        );
        assert_eq!(
            relative_workspace_path(Path::new(r"D:\ws"), Path::new(r"D:\ws2\a.sas")),
            r"D:\ws2\a.sas"
        );
        assert_eq!(
            format_clipboard_paths(
                Path::new(r"D:\ws"),
                &[
                    PathBuf::from(r"D:\ws\a.sas"),
                    PathBuf::from(r"D:\ws\sub\b.sas")
                ],
                true
            ),
            if cfg!(windows) {
                "a.sas\r\nsub\\b.sas"
            } else {
                "a.sas\nsub/b.sas"
            }
        );
    }

    #[test]
    fn encodes_double_null_utf16() {
        let encoded = encode_double_null_utf16(r"C:\a");
        assert_eq!(encoded.len(), 6);
        assert_eq!(&encoded[4..], &[0, 0]);
    }

    #[test]
    fn rename_entry_handles_normal_case_only_and_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = root.join("adae.sas");
        let b = root.join("adsl.sas");
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();

        assert!(rename_entry(root, root, "other").is_err());
        assert!(rename_entry(root, &a, "adsl.sas").is_err());
        assert!(rename_entry(root, &a, "bad/name").is_err());

        let upper = rename_entry(root, &a, "ADAE.sas").unwrap();
        assert_eq!(upper.file_name().unwrap(), "ADAE.sas");
        assert!(upper.exists());

        let renamed = rename_entry(root, &upper, "adae_v2.sas").unwrap();
        assert_eq!(renamed, root.join("adae_v2.sas"));
        assert!(renamed.exists());
    }

    #[test]
    fn paste_entries_supports_copy_self_copy_cut_and_rejects_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let src_dir = root.join("src");
        let sub_dir = src_dir.join("nested");
        let dst_dir = root.join("dst");
        std::fs::create_dir_all(&sub_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        let file = src_dir.join("a.sas");
        std::fs::write(&file, "run;").unwrap();

        // 复制文件到自身目录 -> 生成副本
        let copies = paste_entries(root, &[file.clone()], &src_dir, false).unwrap();
        assert_eq!(copies, vec![(file.clone(), src_dir.join("a copy.sas"))]);
        assert_eq!(
            std::fs::read_to_string(src_dir.join("a copy.sas")).unwrap(),
            "run;"
        );

        // 复制文件夹到自身 -> 同级生成 src copy
        let dir_copies = paste_entries(root, &[src_dir.clone()], &src_dir, false).unwrap();
        assert_eq!(dir_copies, vec![(src_dir.clone(), root.join("src copy"))]);
        assert!(root.join("src copy/nested").is_dir());

        // 拒绝将祖先文件夹粘贴进子文件夹
        assert!(paste_entries(root, &[src_dir.clone()], &sub_dir, false).is_err());

        // 剪切冲突拒绝
        std::fs::write(dst_dir.join("a.sas"), "existing").unwrap();
        assert!(paste_entries(root, &[file.clone()], &dst_dir, true).is_err());
        assert!(file.exists());

        // 剪切移动文件夹
        let moves = paste_entries(root, &[root.join("src copy")], &dst_dir, true).unwrap();
        assert_eq!(
            moves,
            vec![(root.join("src copy"), dst_dir.join("src copy"))]
        );
        assert!(!root.join("src copy").exists());
        assert!(dst_dir.join("src copy/nested").is_dir());
    }

    #[test]
    fn delete_entry_and_remap_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let folder = root.join("f");
        let file = folder.join("a.sas");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&file, "x").unwrap();

        assert!(delete_entry(root, root, true).is_err());
        delete_entry(root, &folder, false).unwrap();
        assert!(!folder.exists());

        let moves = vec![(PathBuf::from(r"D:\ws\old"), PathBuf::from(r"D:\ws\new"))];
        assert_eq!(
            remap_path_after_move(Path::new(r"D:\ws\old"), &moves),
            Some(PathBuf::from(r"D:\ws\new"))
        );
        assert_eq!(
            remap_path_after_move(Path::new(r"d:\WS\OLD\sub\t.sas"), &moves),
            Some(PathBuf::from(r"D:\ws\new\sub\t.sas"))
        );
        assert_eq!(
            remap_path_after_move(Path::new(r"D:\ws\old2\t.sas"), &moves),
            None
        );
    }
}
