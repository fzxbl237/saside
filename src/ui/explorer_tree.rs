//! 资源管理器文件树、文件属性检查与磁盘读写/编码校验。

use super::*;

pub(super) struct ExplorerClipboard {
    pub(super) paths: Vec<PathBuf>,
    pub(super) cut: bool,
}

pub(super) struct ExplorerDeleteModal {
    pub(super) items: Vec<(PathBuf, bool)>,
    pub(super) dirty_versions: HashMap<u64, u64>,
    pub(super) permanent: bool,
    pub(super) error_hint: Option<String>,
    pub(super) busy: bool,
    pub(super) focus_handle: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
}

pub(super) struct FilePropertiesInfo {
    pub(super) is_folder: bool,
    pub(super) kind_label: &'static str,
    pub(super) entry_path: String,
    pub(super) physical_path: Result<String, String>,
    pub(super) size_bytes: Option<u64>,
}

pub(super) struct FilePropertiesModal {
    pub(super) name: String,
    pub(super) is_folder: bool,
    pub(super) kind_label: &'static str,
    pub(super) entry_path: String,
    pub(super) physical_path: Result<String, String>,
    pub(super) size_bytes: Option<u64>,
    pub(super) loading: bool,
    pub(super) copied: bool,
    pub(super) focus_handle: FocusHandle,
    pub(super) previous_focus: Option<FocusHandle>,
}

pub(super) fn inspect_file_properties(path: &Path, is_folder_hint: bool) -> FilePropertiesInfo {
    let entry_path = crate::projects::clean_windows_path(&path.to_string_lossy());
    let link_meta = std::fs::symlink_metadata(path).ok();
    let is_reparse = link_meta.as_ref().is_some_and(is_link);
    let target_meta = std::fs::metadata(path).ok();
    let is_folder = target_meta
        .as_ref()
        .map(|m| m.is_dir())
        .or_else(|| link_meta.as_ref().map(|m| m.is_dir()))
        .unwrap_or(is_folder_hint);
    let kind_label = match (is_reparse, target_meta.as_ref()) {
        (true, Some(m)) if m.is_dir() => "符号链接 / 联接点（文件夹）",
        (true, Some(m)) if m.is_file() => "符号链接（文件）",
        (true, Some(_)) => "符号链接 / 联接点",
        (true, None) => "符号链接 / 联接点（目标不可用）",
        (false, Some(m)) if m.is_dir() => "文件夹",
        (false, Some(m)) if m.is_file() => "文件",
        (false, Some(_)) => "其他条目",
        (false, None) => {
            if is_folder_hint {
                "文件夹（无法访问）"
            } else {
                "文件（无法访问）"
            }
        }
    };
    let size_bytes = target_meta.as_ref().filter(|m| m.is_file()).map(|m| m.len());
    let physical_path = crate::projects::canonicalize_display_path(path);
    FilePropertiesInfo {
        is_folder,
        kind_label,
        entry_path,
        physical_path,
        size_bytes,
    }
}

pub(super) fn open_in_file_explorer(path: &str, is_folder: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("explorer.exe");
        if is_folder {
            cmd.arg(path);
        } else {
            let safe = path.replace('"', "");
            cmd.raw_arg(format!("/select,\"{safe}\""));
        }
        cmd.spawn()
            .map(|_| ())
            .map_err(|e| format!("无法打开文件资源管理器：{e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = (path, is_folder);
        Err("当前平台暂不支持此操作".to_string())
    }
}


pub(super) fn file_title(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

// 与精确搜索使用相同的工作区相对路径，避免通过目录别名打开时漏掉未保存的编辑。
pub(super) fn workspace_file_path(root: &Path, path: PathBuf) -> PathBuf {
    let (Ok(base), Ok(file)) = (std::fs::canonicalize(root), std::fs::canonicalize(&path)) else {
        return path;
    };
    match file.strip_prefix(base) {
        Ok(relative) => root.join(relative),
        Err(_) => path,
    }
}

pub(super) fn is_sas_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("sas"))
}

pub(super) fn is_rtf_path(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("rtf"))
}

pub(super) fn prefers_default_app_in_explorer(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "rtf"
            | "xlsx"
            | "xls"
            | "xlsm"
            | "xlsb"
            | "xltx"
            | "xltm"
            | "docx"
            | "doc"
            | "docm"
            | "dotx"
            | "pptx"
            | "ppt"
            | "pptm"
            | "pdf"
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "bmp"
            | "webp"
            | "ico"
            | "tif"
            | "tiff"
            | "zip"
            | "7z"
            | "rar"
            | "gz"
            | "tar"
            | "exe"
            | "msi"
            | "dll"
            | "sas7bdat"
            | "sas7bcat"
            | "xpt"
            | "mp4"
            | "mp3"
            | "wav"
            | "avi"
            | "mov"
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FileKind {
    Folder { expanded: bool },
    File,
    Special,
    Hint(&'static str),
}

pub(super) struct FileRow {
    pub(super) path: PathBuf,
    pub(super) depth: usize,
    pub(super) kind: FileKind,
}

impl FileRow {
    pub(super) fn file(&self) -> Option<&PathBuf> {
        (self.kind == FileKind::File).then_some(&self.path)
    }
}

pub(super) struct ExplorerCreate {
    pub(super) parent: PathBuf,
    pub(super) index: usize,
    pub(super) depth: usize,
    pub(super) folder: bool,
    pub(super) input: Entity<InputState>,
    pub(super) _sub: Subscription,
    pub(super) error: Option<String>,
}

impl ExplorerCreate {
    // 输入框占一个虚拟行，出错时下一行显示提示，不把临时条目混入文件选择或搜索范围。
    pub(super) fn extra_rows(&self, rows: &[FileRow]) -> usize {
        let empty = rows.get(self.index).is_some_and(|row| row.kind == FileKind::Hint("空文件夹"));
        1 + usize::from(self.error.is_some()) - usize::from(empty)
    }

    pub(super) fn create(
        root: &Path,
        parent: &Path,
        is_folder: bool,
        value: &str,
    ) -> Result<(PathBuf, bool), String> {
        let folder = is_folder || value.ends_with(['/', '\\']);
        let name = value.strip_suffix(['/', '\\']).unwrap_or(value);
        if name.is_empty() {
            return Err("请输入名称".into());
        }
        let mut target = parent.to_owned();
        for part in name.split(['/', '\\']) {
            let stem = part.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
            if part.is_empty() || part.ends_with([' ', '.']) || part.encode_utf16().count() > 255
                || part.chars().any(|c| c.is_control() || "<>:\"|?*".contains(c))
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
                    .is_some_and(|n| matches!(n, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
            {
                return Err("名称无效或为系统保留名".into());
            }
            target.push(part);
        }
        // 逐层检查，避免通过链接、联接点或已被替换的父目录写到工作区外。
        let relative = target.strip_prefix(root).map_err(|_| "路径不在工作区内")?;
        let root_meta = std::fs::symlink_metadata(root).map_err(|e| e.to_string())?;
        if !root_meta.is_dir() || is_link(&root_meta) {
            return Err("工作区目录不可用或为链接".into());
        }
        let mut dir = root.to_owned();
        for part in relative.parent().ok_or("路径无效")?.iter() {
            dir.push(part);
            match std::fs::symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() && !is_link(&meta) => {}
                Ok(_) => return Err("不能在文件或链接下新建".into()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !parent.starts_with(&dir) => {
                    std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        let result = if folder {
            std::fs::create_dir(&target)
        } else {
            std::fs::File::create_new(&target).map(drop)
        };
        result.map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => "同名文件或文件夹已存在".to_owned(),
            _ => e.to_string(),
        })?;
        Ok((workspace_file_path(root, target), folder))
    }
}

pub(super) struct ExplorerRenameState {
    pub(super) path: PathBuf,
    pub(super) is_folder: bool,
    pub(super) input: Entity<InputState>,
    pub(super) _sub: Subscription,
    pub(super) error: Option<String>,
    pub(super) f2_cycle: u8,
}

pub(super) fn encode_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16()
        .filter(|&u| u != 0)
        .chain(std::iter::once(0))
        .collect()
}

pub(super) fn cmp_windows_explorer_name_wide(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    use windows::Win32::UI::Shell::StrCmpLogicalW;
    use windows::core::PCWSTR;
    // SAFETY: Both slices are NUL-terminated UTF-16 buffers produced by `encode_wide_nul`.
    unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) }.cmp(&0)
}

pub(super) struct FileTree {
    pub(super) rows: Vec<FileRow>,
    pub(super) focused: Option<PathBuf>,
    pub(super) creating: Option<ExplorerCreate>,
    pub(super) renaming: Option<ExplorerRenameState>,
    pub(super) collapsed: bool,
    pub(super) selected: HashSet<PathBuf>,
    pub(super) anchor: Option<PathBuf>,
    pub(super) scroll: UniformListScrollHandle,
}

impl FileTree {
    pub(super) fn from_rows(rows: Vec<FileRow>) -> Self {
        Self {
            rows,
            focused: None,
            creating: None,
            renaming: None,
            collapsed: false,
            selected: HashSet::new(),
            anchor: None,
            scroll: UniformListScrollHandle::new(),
        }
    }

    pub(super) fn extra_rows(&self) -> usize {
        if let Some(edit) = &self.creating {
            return edit.extra_rows(&self.rows);
        }
        if let Some(edit) = &self.renaming
            && edit.error.is_some()
            && self.rows.iter().any(|r| r.path == edit.path)
        {
            return 1;
        }
        0
    }

    // 仅枚举一层，不应用项目扫描或搜索的忽略规则。链接和联接点只展示，不跟随。
    pub(super) fn children(dir: &Path, depth: usize) -> Vec<FileRow> {
        let hint = |text| FileRow { path: dir.to_owned(), depth, kind: FileKind::Hint(text) };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return vec![hint("无法读取此文件夹")];
        };
        let mut rows = Vec::new();
        let mut incomplete = false;
        for entry in entries {
            let Ok(entry) = entry else {
                incomplete = true;
                continue;
            };
            let kind = match entry.file_type() {
                Ok(ft) if ft.is_symlink() => FileKind::Special,
                Ok(ft) if ft.is_dir() => FileKind::Folder { expanded: false },
                Ok(ft) if ft.is_file() => FileKind::File,
                _ => FileKind::Special,
            };
            rows.push(FileRow { path: entry.path(), depth, kind });
        }
        let mut keyed: Vec<(bool, String, Vec<u16>, FileRow)> = rows
            .into_iter()
            .map(|row| {
                let is_not_folder = !matches!(row.kind, FileKind::Folder { .. });
                let title = file_title(&row.path);
                let wide = encode_wide_nul(&title);
                (is_not_folder, title, wide, row)
            })
            .collect();
        keyed.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| cmp_windows_explorer_name_wide(&a.2, &b.2))
                .then_with(|| a.1.cmp(&b.1))
        });
        let mut rows: Vec<FileRow> = keyed.into_iter().map(|(_, _, _, row)| row).collect();
        if incomplete {
            rows.push(hint("部分条目无法读取"));
        } else if rows.is_empty() {
            rows.push(hint("空文件夹"));
        }
        rows
    }

    pub(super) fn toggle(&mut self, index: usize) {
        let Some(row) = self.rows.get_mut(index) else { return };
        let FileKind::Folder { expanded } = &mut row.kind else { return };
        *expanded = !*expanded;
        let start = index + 1;
        let depth = row.depth;
        if *expanded {
            let children = Self::children(&row.path, depth + 1);
            self.rows.splice(start..start, children);
        } else {
            let count = self.rows[start..].iter().take_while(|r| r.depth > depth).count();
            for row in self.rows.drain(start..start + count) {
                self.selected.remove(&row.path);
                if self.anchor.as_ref() == Some(&row.path) {
                    self.anchor = None;
                }
            }
        }
    }

    pub(super) fn collapse_folders(&mut self) {
        self.creating = None;
        self.renaming = None;
        self.focused = None;
        self.rows.retain(|row| row.depth == 0);
        for row in &mut self.rows {
            if let FileKind::Folder { expanded } = &mut row.kind {
                *expanded = false;
            }
        }
        self.retain_visible_selection();
        self.scroll.scroll_to_item_strict(0, ScrollStrategy::Top);
    }

    pub(super) fn collect(root: &Path, expanded: &HashSet<PathBuf>, reveal: Option<&Path>) -> Vec<FileRow> {
        let expanded_keys: HashSet<String> = expanded
            .iter()
            .map(|p| path_key(&p.to_string_lossy()))
            .collect();
        let mut rows = Vec::new();
        let mut pending = Self::children(root, 0);
        pending.reverse();
        while let Some(mut row) = pending.pop() {
            if let FileKind::Folder { expanded: open } = &mut row.kind {
                let is_expanded = !expanded_keys.is_empty()
                    && expanded_keys.contains(&path_key(&row.path.to_string_lossy()));
                if is_expanded
                    || reveal.is_some_and(|p| {
                        path_key(&p.to_string_lossy()) != path_key(&row.path.to_string_lossy())
                            && crate::explorer_ops::path_is_same_or_descendant(p, &row.path)
                    })
                {
                    *open = true;
                    pending.extend(Self::children(&row.path, row.depth + 1).into_iter().rev());
                }
            }
            rows.push(row);
        }
        rows
    }

    pub(super) fn retain_visible_selection(&mut self) {
        self.focused = self.focused.take().filter(|p| self.rows.iter().any(|r| {
            r.path == *p && matches!(r.kind, FileKind::File | FileKind::Folder { .. })
        }));
        let visible: HashSet<_> = self.rows.iter().filter_map(FileRow::file).collect();
        self.selected.retain(|p| visible.contains(p));
        self.anchor = self.anchor.take().filter(|p| visible.contains(p));
    }
}

pub(super) fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(super) fn read_editor_text_with_stamp(path: &Path) -> Result<(String, FileDiskStamp), OpenPathLoadError> {
    use std::io::Read;
    const LIMIT: u64 = 16 * 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|e| OpenPathLoadError::Io(e.to_string()))?;
    let meta = file.metadata().map_err(|e| OpenPathLoadError::Io(e.to_string()))?;
    if !meta.is_file() {
        return Err(OpenPathLoadError::Io("不是普通文件".into()));
    }
    if meta.len() > LIMIT {
        return Err(OpenPathLoadError::UnsupportedByEditor(
            "仅支持打开不超过 16 MiB 的文本文件".into(),
        ));
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| OpenPathLoadError::Io(e.to_string()))?;
    if bytes.len() as u64 > LIMIT || bytes.contains(&0) {
        return Err(OpenPathLoadError::UnsupportedByEditor(
            "文件过大或包含二进制数据".into(),
        ));
    }
    let (text, encoding) = crate::macro_nav::decode_editor_bytes(&bytes, is_sas_path(path))
        .map_err(|e| OpenPathLoadError::UnsupportedByEditor(e.to_string()))?;
    let stamp = FileDiskStamp {
        encoding,
        len: bytes.len() as u64,
        modified: meta.modified().ok(),
        content_crc32: crc32fast::hash(&bytes),
    };
    Ok((text, stamp))
}

pub(super) fn read_editor_text_checked(path: &Path) -> Result<String, OpenPathLoadError> {
    read_editor_text_with_stamp(path).map(|(text, _)| text)
}

pub(super) fn stamp_from_bytes(path: &Path, bytes: &[u8], encoding: SourceEncoding) -> FileDiskStamp {
    FileDiskStamp {
        encoding,
        len: bytes.len() as u64,
        modified: std::fs::metadata(path).ok().and_then(|m| m.modified().ok()),
        content_crc32: crc32fast::hash(bytes),
    }
}

#[derive(Debug)]
pub(super) enum SaveError {
    Conflict(Option<FileDiskStamp>),
    Io(std::io::Error),
}

impl From<std::io::Error> for SaveError {
    fn from(err: std::io::Error) -> Self { Self::Io(err) }
}

pub(super) fn write_editor_checked(
    path: &Path,
    text: &str,
    original_encoding: Option<SourceEncoding>,
    expected: Option<&FileDiskStamp>,
) -> Result<FileDiskStamp, SaveError> {
    use std::io::{Error, ErrorKind, Read, Write};
    // 不替换符号链接本身。不存在的目标必须用不覆盖模式提交。
    let target = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_symlink() => std::fs::canonicalize(path)?,
        Ok(_) => path.to_path_buf(),
        Err(e) if e.kind() == ErrorKind::NotFound => path.to_path_buf(),
        Err(e) => return Err(e.into()),
    };
    let encoding = original_encoding.unwrap_or(if is_sas_path(path) {
        SourceEncoding::Utf8Bom
    } else { SourceEncoding::Utf8 });
    let bytes = encoding.encode(if encoding == SourceEncoding::Utf8Bom {
        text.strip_prefix('\u{feff}').unwrap_or(text)
    } else { text })?;
    let mut temp = tempfile::NamedTempFile::new_in(target.parent().unwrap_or(Path::new(".")))?;
    if expected.is_some() && let Ok(original) = std::fs::File::open(&target) {
        let meta = original.metadata()?;
        if meta.permissions().readonly() {
            return Err(Error::new(ErrorKind::PermissionDenied, "文件为只读").into());
        }
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    // 不依赖轮询结果或时间戳：同长度、同时间的外部写入也要在替换前核对。
    let actual = match std::fs::File::open(&target) {
        Ok(mut file) => {
            let meta = file.metadata()?;
            if !meta.is_file() { return Err(Error::other("不是普通文件").into()); }
            let mut crc = crc32fast::Hasher::new();
            let mut len = 0;
            let mut buf = [0; 32 * 1024];
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 { break; }
                crc.update(&buf[..n]);
                len += n as u64;
            }
            Some(FileDiskStamp { encoding, len, modified: meta.modified().ok(), content_crc32: crc.finalize() })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    let content = |s: &FileDiskStamp| (s.len, s.content_crc32);
    if actual.as_ref().map(content) != expected.map(content) {
        return Err(SaveError::Conflict(actual));
    }
    if actual.is_some() {
        temp.persist(&target).map_err(|e| e.error)?;
    } else {
        temp.persist_noclobber(&target).map_err(|e| e.error)?;
    }
    Ok(stamp_from_bytes(&target, &bytes, encoding))
}

pub(super) fn probe_disk_stamp(path: &Path, latest_seen: &FileDiskStamp) -> Option<FileDiskStamp> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let len = meta.len();
    let modified = meta.modified().ok();
    if len == latest_seen.len && modified == latest_seen.modified {
        let old_enough = modified
            .and_then(|t| std::time::SystemTime::now().duration_since(t).ok())
            .is_some_and(|age| age >= std::time::Duration::from_secs(2));
        if old_enough {
            return None;
        }
    }
    read_editor_text_with_stamp(path).ok().map(|(_, stamp)| stamp)
}

pub(super) fn read_editor_text(path: &Path) -> std::io::Result<String> {
    read_editor_text_checked(path).map_err(|err| match err {
        OpenPathLoadError::Directory => std::io::Error::other("不是普通文件"),
        OpenPathLoadError::UnsupportedByEditor(msg) | OpenPathLoadError::Io(msg) => {
            std::io::Error::other(msg)
        }
    })
}

pub(super) fn startup_iom_fallback(
    env_conn: &ConnectionConfig,
    persisted_iom: Option<&crate::iom_config::IomConfig>,
) -> Option<ConnectionConfig> {
    if !env_conn.is_local_default() {
        return None;
    }
    persisted_iom.and_then(crate::iom_config::IomConfig::to_connection_config)
}

pub(super) async fn choose_save_path(dir: &Path, title: &str) -> Option<PathBuf> {
    // 无界面测试模拟取消另存为，不能弹出系统文件对话框。
    if cfg!(test) { return None; }
    let file = rfd::AsyncFileDialog::new()
        .add_filter("SAS 程序", &["sas"])
        .set_directory(dir)
        .set_file_name(title)
        .save_file().await?;
    let mut path = file.path().to_path_buf();
    if path.extension().is_none() { path.set_extension("sas"); }
    Some(path)
}

pub(super) fn source_encoding(stamp: Option<&FileDiskStamp>) -> Option<SourceEncoding> {
    // 新建空文件首次保存沿用 SAS 加 BOM 的默认值；清空旧编码文件不能改变其编码。
    stamp.filter(|s| s.len != 0 || s.encoding != SourceEncoding::Utf8).map(|s| s.encoding)
}


