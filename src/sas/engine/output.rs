//! 调试代码改写、ODS/RTF 输出文件解析、PROC COMPARE 提取与目标表分析。

use super::*;

/// 调试只改提交副本。LOG=LOG 是 SAS 的标准日志目标；保留 PRINT=、NEW 和原有行数。
pub(super) fn debug_code(code: &str) -> String {
    use std::sync::LazyLock;
    // 将引号（含双写转义）和注释当作一个词，避免改动示例文字和路径中的分号。
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(
        r#"(?s)/\*.*?(?:\*/|\z)|%\*[^;]*;|'(?:''|[^'])*'|"(?:""|[^"])*"|\s+|\w+|."#,
    ).unwrap());
    let mut out = String::with_capacity(code.len());
    let mut copied = 0;
    let mut pos = 0;
    let mut start = true;
    let mut proc_name = false;
    let mut printto = false;
    let mut data_end = None;
    let mut log = false;
    let mut value = false;
    while let Some(token) = TOKEN.find_at(code, pos) {
        let t = token.as_str();
        pos = token.end();
        if t.starts_with(char::is_whitespace) || t == "\u{feff}" || t.starts_with("/*") || t.starts_with("%*") {
            continue;
        }
        if start && t == "*" {
            let Some(end) = code[pos..].find(';') else { break };
            pos += end + 1;
            continue;
        }
        if t == ";" {
            // 行内数据不是 SAS 语句，即使其中有完整的 PROC PRINTTO 字样。
            if let Some(end) = data_end.take() {
                for line in code[pos..].split_inclusive('\n') {
                    pos += line.len();
                    if line.trim_start().starts_with(end) { break; }
                }
            }
            start = true;
            proc_name = false;
            printto = false;
            log = false;
            value = false;
            continue;
        }
        if value {
            // 文件引用、目录项和宏表达式可能由多个词组成，如 %sysfunc(pathname(mylog))。
            let mut depth = usize::from(t == "(");
            while let Some(next) = TOKEN.find_at(code, pos) {
                let part = next.as_str();
                if part == ";" || (depth == 0 && (part.starts_with(char::is_whitespace) || part.starts_with("/*"))) { break; }
                match part {
                    "(" => depth += 1,
                    ")" => depth = depth.saturating_sub(1),
                    _ => {}
                }
                pos = next.end();
            }
            out.push_str(&code[copied..token.start()]);
            out.push_str("log");
            out.extend(code[token.start()..pos].chars().filter(|c| matches!(c, '\r' | '\n')));
            copied = pos;
            value = false;
            continue;
        }
        data_end = if start {
            match t.to_ascii_lowercase().as_str() {
                "datalines" | "cards" | "lines" | "parmcards" => Some(";"),
                "datalines4" | "cards4" | "lines4" | "parmcards4" => Some(";;;;"),
                _ => None,
            }
        } else {
            None // 例如 lines=1; 是赋值语句，不是行内数据。
        };
        if proc_name { printto = t.eq_ignore_ascii_case("printto"); }
        proc_name = start && t.eq_ignore_ascii_case("proc");
        start = t.eq_ignore_ascii_case("then") || t.eq_ignore_ascii_case("else");
        value = log && t == "=";
        log = printto && t.eq_ignore_ascii_case("log");
    }
    out.push_str(&code[copied..]);
    out
}



pub(super) fn convert_rtf_to_pdf(
    workspace: Option<&IDispatch>,
    path: &str,
    seq: u64,
) -> Result<PathBuf, String> {
    let local = std::path::Path::new(path);
    let bytes = if local.is_file() {
        std::fs::read(local).map_err(|e| format!("读取 RTF 文件失败: {e}"))?
    } else {
        let ws = workspace.ok_or_else(|| "SAS 工作区尚未连接".to_string())?;
        com::read_remote_file(ws, path, MAX_REMOTE_OUTPUT_BYTES)?
    };
    let pdf = crate::rtf::convert_to_pdf(&bytes)?;
    let raw_name = path
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("output.rtf");
    let stem = raw_name
        .rsplit_once('.')
        .map_or(raw_name, |(name, _)| name);
    let pdf_name = format!("{stem}.pdf");
    let safe_name: String = pdf_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("saside-rtf-pdf")
        .join(format!("{}_{}", std::process::id(), seq));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let local_path = dir.join(safe_name);
    std::fs::write(&local_path, pdf).map_err(|e| format!("写入 PDF 文件失败: {e}"))?;
    Ok(local_path)
}

pub(super) fn fetch_remote_output_file(
    workspace: &IDispatch,
    remote_path: &str,
    seq: u64,
) -> Result<PathBuf, String> {
    let bytes = com::read_remote_file(workspace, remote_path, MAX_REMOTE_OUTPUT_BYTES)?;
    let raw_name = remote_path
        .rsplit(['\\', '/'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("output");
    let safe_name: String = raw_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let dir = std::env::temp_dir()
        .join("saside-outputs")
        .join(format!("{}_{}", std::process::id(), seq));
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let local_path = dir.join(safe_name);
    std::fs::write(&local_path, bytes).map_err(|e| format!("写入临时文件失败: {e}"))?;
    Ok(local_path)
}

pub(super) fn normalize_output_key(path: &str) -> String {
    let trimmed = path.trim();
    let is_windows = trimmed.starts_with(r"\\")
        || (trimmed.len() >= 3
            && trimmed.as_bytes()[0].is_ascii_alphabetic()
            && trimmed.as_bytes()[1] == b':'
            && matches!(trimmed.as_bytes()[2], b'\\' | b'/'));
    if is_windows {
        trimmed.replace('/', "\\").to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub(super) fn output_extension(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?;
    let (_, ext) = name.rsplit_once('.')?;
    if !ext.is_empty() && ext.len() <= 10 && ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        Some(ext.to_ascii_uppercase())
    } else {
        None
    }
}

pub(super) fn is_known_output_ext(ext: &str) -> bool {
    matches!(
        ext,
        "RTF" | "PDF" | "XLSX" | "XLS" | "XLSM" | "HTML" | "HTM" | "DOCX" | "DOC"
            | "PPTX" | "PPT" | "PNG" | "SVG" | "JPG" | "JPEG" | "BMP" | "TIF" | "TIFF"
            | "CSV" | "TXT" | "XML" | "JSON" | "XPT"
    )
}

pub(super) fn output_kind(path: &str, dest: &str, sub_type: &str) -> String {
    let sub = sub_type.trim();
    if !sub.is_empty() {
        return sub.to_ascii_uppercase();
    }
    if let Some(ext) = output_extension(path) {
        return ext;
    }
    let d = dest.trim().to_ascii_uppercase();
    if !d.is_empty() && d != "PRINTER" {
        d
    } else {
        "FILE".to_string()
    }
}

pub(super) fn is_valid_output_path(path: &str) -> bool {
    let p = path.trim();
    if p.is_empty() || p.contains("@SI:") {
        return false;
    }
    if p.contains('\n') || p.contains('\r') {
        return false;
    }
    let Some(name) = p.rsplit(['\\', '/']).next() else {
        return false;
    };
    !name.is_empty()
}

pub(super) fn is_note_continuation_boundary(trimmed: &str) -> bool {
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits < trimmed.len() && trimmed.as_bytes()[digits].is_ascii_whitespace() {
        return true;
    }
    let upper = trimmed.to_ascii_uppercase();
    upper.starts_with("WARNING:")
        || upper.starts_with("ERROR")
        || upper.starts_with("MPRINT(")
        || upper.starts_with("MLOGIC(")
        || upper.starts_with("SYMBOLGEN:")
        || upper.starts_with("MACROGEN(")
        || upper.starts_with("MFILE:")
        || trimmed.starts_with("警告:")
        || trimmed.starts_with("警告：")
        || trimmed.starts_with("错误:")
        || trimmed.starts_with("错误：")
}

pub(super) fn clean_output_path(raw_path: &str) -> &str {
    raw_path
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '“' | '”' | '。' | '.'))
        .trim_end_matches(|c| matches!(c, '。' | '.'))
        .trim()
}

/// 汇总 `CIODSFileEvents` 与日志中的输出文件路径（如 PROC EXPORT、SGPLOT PNG 或兜底 ODS 日志）。
pub(super) fn extract_output_files(ods_events: &[com::OdsFileEvent], run_log: &str) -> Vec<OutputFileInfo> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out: Vec<OutputFileInfo> = Vec::new();
    let mut push = |raw_path: &str, dest: &str, sub_type: &str, require_known_ext: bool| {
        let path = clean_output_path(raw_path);
        if !is_valid_output_path(path) {
            return;
        }
        let Some(ext) = output_extension(path) else {
            return;
        };
        if require_known_ext && !is_known_output_ext(&ext) {
            return;
        }
        let key = normalize_output_key(path);
        if seen.insert(key) {
            out.push(OutputFileInfo {
                path: path.to_string(),
                kind: output_kind(path, dest, sub_type),
            });
        }
    };

    for ev in ods_events {
        push(&ev.path, &ev.dest, &ev.sub_type, false);
    }

    // 把 NOTE: 及其续行拼成单行（SAS 日志会按行宽强行折断长路径）。
    let mut notes: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for raw in run_log.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("NOTE:") || trimmed.starts_with("注意:") || trimmed.starts_with("注意：") {
            if let Some(prev) = current.take() {
                notes.push(prev);
            }
            current = Some(trimmed.to_string());
        } else if let Some(buf) = current.as_mut() {
            if line.starts_with(char::is_whitespace)
                && !trimmed.is_empty()
                && !is_note_continuation_boundary(trimmed)
            {
                let needs_space = !trimmed.starts_with(['\\', '/'])
                    && buf.ends_with([':', '：', ',', '，'])
                    || trimmed.starts_with("location")
                    || trimmed.starts_with("to ");
                if needs_space && !buf.ends_with(' ') {
                    buf.push(' ');
                }
                buf.push_str(trimmed);
            } else {
                notes.push(current.take().unwrap());
            }
        }
    }
    if let Some(last) = current.take() {
        notes.push(last);
    }

    static RE_EXPORT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)(?:"([^"]+)"|'([^']+)')\s+file\s+was\s+successfully\s+created"#).unwrap()
    });
    static RE_SGPLOT_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"列出写入\s+(.+?)\s+的图像输出").unwrap()
    });
    static RE_SGPLOT_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)(?:Listing|Writing)\s+image\s+output\s+(?:written\s+)?to\s+(.+)$").unwrap()
    });
    static RE_ODS_WRITING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)(?:Writing\s+([A-Z]+).*?file:|正在写入\s+([A-Z]+).*?文件[:：])\s*(.+)$").unwrap()
    });
    static RE_ODS_PDF_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"ODS\s+PDF.*?位置[:：]\s*(.+)$").unwrap()
    });
    static RE_ODS_PDF_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)ODS\s+PDF\s+printed.*?to\s+(.+)$").unwrap()
    });
    static RE_DATA_FILE_NAME: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)^(?:NOTE:|注意[:：])\s*(?:The\s+file|FILE)\b.*?(?:File\s*name|文件名)\s*=\s*([^,，\r\n]+)").unwrap()
    });
    static RE_DATA_FILE_QUOTED: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r#"(?i)^(?:NOTE:|注意[:：])\s*(?:The\s+file|FILE)\s+(?:'([^']+)'|"([^"]+)")"#).unwrap()
    });

    for note in &notes {
        if let Some(caps) = RE_EXPORT.captures(note) {
            if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
                push(m.as_str(), "", "", true);
            }
        }
        if let Some(caps) = RE_SGPLOT_ZH.captures(note) {
            push(&caps[1], "IMAGE", "", true);
        }
        if let Some(caps) = RE_SGPLOT_EN.captures(note) {
            push(&caps[1], "IMAGE", "", true);
        }
        if let Some(caps) = RE_ODS_WRITING.captures(note) {
            let dest = caps.get(1).or_else(|| caps.get(2)).map_or("", |m| m.as_str());
            push(&caps[3], dest, "", true);
        }
        if let Some(caps) = RE_ODS_PDF_ZH.captures(note) {
            push(&caps[1], "PRINTER", "PDF", true);
        }
        if let Some(caps) = RE_ODS_PDF_EN.captures(note) {
            push(&caps[1], "PRINTER", "PDF", true);
        }
        let mut data_file_matched = false;
        if let Some(caps) = RE_DATA_FILE_NAME.captures(note) {
            let candidate = clean_output_path(&caps[1]);
            if output_extension(candidate).as_deref() == Some("RTF") {
                push(candidate, "RTF", "", true);
                data_file_matched = true;
            }
        }
        if !data_file_matched && let Some(caps) = RE_DATA_FILE_QUOTED.captures(note) {
            if let Some(m) = caps.get(1).or_else(|| caps.get(2)) {
                let candidate = clean_output_path(m.as_str());
                if output_extension(candidate).as_deref() == Some("RTF") {
                    push(candidate, "RTF", "", true);
                }
            }
        }
    }

    out
}

pub(super) fn parse_data_member(lib: &str, member: &str) -> Option<(String, String)> {
    let lib = lib.trim().to_ascii_uppercase();
    if !valid_sas_name(&lib) {
        return None;
    }
    let member = member.trim();
    let name = match member.rsplit_once('.') {
        Some((stem, memtype)) => {
            if !memtype.trim().eq_ignore_ascii_case("DATA") {
                return None;
            }
            stem.trim()
        }
        None => member,
    };
    if name.is_empty() || name.contains(['\r', '\n']) {
        return None;
    }
    Some((lib, name.to_ascii_uppercase()))
}

/// 汇总单次运行中真正输出/更新的数据集（不包含只读取的数据集或库中已有表）。
pub(super) fn extract_output_dataset_targets(
    mem_events: &[com::DataMemberEvent],
    has_mem_sub: bool,
    run_log: &str,
) -> Vec<(String, String)> {
    let mut targets: Vec<(String, String)> = Vec::new();
    let mut deleted_after: HashSet<(String, String)> = HashSet::new();

    let upsert = |targets: &mut Vec<(String, String)>,
                  deleted_after: &mut HashSet<(String, String)>,
                  lib: String,
                  name: String| {
        let key = (lib, name);
        deleted_after.remove(&key);
        if !targets.iter().any(|t| t == &key) {
            targets.push(key);
        }
    };

    for ev in mem_events {
        let Some((lib, name)) = parse_data_member(&ev.lib, &ev.member) else {
            continue;
        };
        match ev.kind {
            com::DataMemberEventKind::Create
            | com::DataMemberEventKind::Replace
            | com::DataMemberEventKind::Rename => {
                upsert(&mut targets, &mut deleted_after, lib, name);
            }
            com::DataMemberEventKind::Delete => {
                let key = (lib, name);
                targets.retain(|t| t != &key);
                deleted_after.insert(key);
            }
        }
    }

    // 拼接 NOTE/注意 续行，避免 SAS 日志换行截断表名或关键字。
    let mut notes: Vec<String> = Vec::new();
    let mut current: Option<String> = None;
    for raw in run_log.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("NOTE:") || trimmed.starts_with("注意:") || trimmed.starts_with("注意：") {
            if let Some(prev) = current.take() {
                notes.push(prev);
            }
            current = Some(trimmed.to_string());
        } else if let Some(buf) = current.as_mut() {
            if line.starts_with(char::is_whitespace) && !trimmed.is_empty() {
                if !buf.ends_with(' ') {
                    buf.push(' ');
                }
                buf.push_str(trimmed);
            } else {
                notes.push(current.take().unwrap());
            }
        }
    }
    if let Some(last) = current.take() {
        notes.push(last);
    }

    let push_note_target = |targets: &mut Vec<(String, String)>,
                            deleted_after: &HashSet<(String, String)>,
                            lib: &str,
                            name: &str| {
        let Some(key) = parse_data_member(lib, name) else {
            return;
        };
        if deleted_after.contains(&key) {
            return;
        }
        if !targets.iter().any(|t| t == &key) {
            targets.push(key);
        }
    };

    // 始终补充原位修改/追加/重命名（部分 IOM 场景不会触发 MemberCreate/MemberReplace）。
    static RE_SQL_MOD_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)rows?\s+(?:were|was)\s+(?:inserted\s+into|updated\s+in|deleted\s+from)\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_APPEND_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Appending\s+[^\s]+\s+to\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\b").unwrap()
    });
    static RE_SQL_MOD_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"行已(?:插入至|在|从)\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_APPEND_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"正在向\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s*追加").unwrap()
    });
    static RE_RENAME_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Changing\s+the\s+name\s+[A-Za-z0-9_.]+\s+to\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_RENAME_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"已将\s*[A-Za-z0-9_.]+\s*的名称更改为\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });

    // 仅在 CIDataServiceMemEvents 不可用时，使用日志兜底提取新建数据集。
    static RE_DS_CREATED_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)The\s+data\s+set\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s+has\s+\d+\s+observations").unwrap()
    });
    static RE_SQL_CREATED_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Table\s+([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s+created").unwrap()
    });
    static RE_DS_CREATED_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"数据集\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s*有\s*\d+\s*个观测").unwrap()
    });
    static RE_SQL_CREATED_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"表\s*([A-Za-z_][A-Za-z0-9_]*)\.([A-Za-z_][A-Za-z0-9_]*)\s*创建完成").unwrap()
    });

    for note in &notes {
        for re in [
            &*RE_SQL_MOD_EN,
            &*RE_APPEND_EN,
            &*RE_SQL_MOD_ZH,
            &*RE_APPEND_ZH,
            &*RE_RENAME_EN,
            &*RE_RENAME_ZH,
        ] {
            if let Some(caps) = re.captures(note) {
                push_note_target(&mut targets, &deleted_after, &caps[1], &caps[2]);
            }
        }
        if !has_mem_sub {
            for re in [
                &*RE_DS_CREATED_EN,
                &*RE_SQL_CREATED_EN,
                &*RE_DS_CREATED_ZH,
                &*RE_SQL_CREATED_ZH,
            ] {
                if let Some(caps) = re.captures(note) {
                    push_note_target(&mut targets, &deleted_after, &caps[1], &caps[2]);
                }
            }
        }
    }

    targets
}


#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ListingGpathEffect {
    Unchanged,
    UserCustom,
    ResetToDefault,
}

pub(super) fn scan_sas_code_tokens<'a>(code: &'a str, mut on_stmt: impl FnMut(&[&'a str])) {
    use std::sync::LazyLock;
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)/\*.*?(?:\*/|\z)|%\*[^;]*;|'(?:''|[^'])*'|"(?:""|[^"])*"|\s+|\w+|."#)
            .unwrap()
    });
    let mut stmt: Vec<&'a str> = Vec::new();
    let mut pos = 0usize;
    let mut start = true;
    let mut data_end: Option<&str> = None;
    while let Some(token) = TOKEN.find_at(code, pos) {
        let t = token.as_str();
        pos = token.end();
        if t.starts_with(char::is_whitespace)
            || t == "\u{feff}"
            || t.starts_with("/*")
            || t.starts_with("%*")
        {
            continue;
        }
        if start && t == "*" {
            let Some(end) = code[pos..].find(';') else {
                break;
            };
            pos += end + 1;
            continue;
        }
        if t == ";" {
            if !stmt.is_empty() {
                on_stmt(&stmt);
                stmt.clear();
            }
            if let Some(end) = data_end.take() {
                for line in code[pos..].split_inclusive('\n') {
                    pos += line.len();
                    if line.trim_start().starts_with(end) {
                        break;
                    }
                }
            }
            start = true;
            continue;
        }
        data_end = if start {
            match t.to_ascii_lowercase().as_str() {
                "datalines" | "cards" | "lines" | "parmcards" => Some(";"),
                "datalines4" | "cards4" | "lines4" | "parmcards4" => Some(";;;;"),
                _ => None,
            }
        } else {
            None
        };
        if !t.starts_with('\'') && !t.starts_with('"') {
            stmt.push(t);
        }
        start = t.eq_ignore_ascii_case("then") || t.eq_ignore_ascii_case("else");
    }
    if !stmt.is_empty() {
        on_stmt(&stmt);
    }
}

pub(super) fn analyze_listing_gpath_effect(code: &str) -> ListingGpathEffect {
    let mut effect = ListingGpathEffect::Unchanged;
    scan_sas_code_tokens(code, |stmt| {
        if stmt.len() >= 2
            && stmt[0].eq_ignore_ascii_case("ods")
            && stmt[1].eq_ignore_ascii_case("listing")
        {
            let has_gpath = stmt[2..].windows(2).any(|w| {
                w[0].eq_ignore_ascii_case("gpath") && w[1] == "="
            });
            effect = if has_gpath {
                ListingGpathEffect::UserCustom
            } else {
                ListingGpathEffect::ResetToDefault
            };
        }
    });
    effect
}

pub(super) fn code_may_reopen_listing(code: &str, ods_events: &[com::OdsFileEvent]) -> bool {
    if !ods_events.is_empty() {
        return true;
    }
    let mut found = false;
    scan_sas_code_tokens(code, |stmt| {
        if !found && stmt.iter().any(|t| t.eq_ignore_ascii_case("ods")) {
            found = true;
        }
    });
    found
}

pub(super) fn build_init_workspace_session_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes nosyntaxcheck;\n",
        "data _null_;\n",
        "    set sashelp.vdest(obs=max keep=destination);\n",
        "    if upcase(strip(destination))='LISTING' then do;\n",
        "        call execute('ods listing gpath=' || quote(strip(pathname('work')), \"'\") || ';');\n",
        "        stop;\n",
        "    end;\n",
        "run;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

pub(super) fn build_ensure_listing_gpath_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "data _null_;\n",
        "    set sashelp.vdest(obs=max keep=destination);\n",
        "    if upcase(strip(destination))='LISTING' then do;\n",
        "        call execute('ods listing gpath=' || quote(strip(pathname('work')), \"'\") || ';');\n",
        "        stop;\n",
        "    end;\n",
        "run;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

pub(super) fn split_sas_dataset_ref(raw: &str) -> Option<(String, String)> {
    let s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '.'));
    if s.is_empty() || s.contains('&') || s.contains('%') {
        return None;
    }
    let (lib, name) = match s.split_once('.') {
        Some((l, n)) => (l.trim(), n.trim()),
        None => ("WORK", s),
    };
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return None;
    }
    Some((lib.to_ascii_uppercase(), name.to_ascii_uppercase()))
}

pub(super) fn strip_sas_block_comments(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let bytes = code.as_bytes();
    let mut i = 0;
    let mut in_comment = false;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if in_comment {
            if b == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                in_comment = false;
                i += 2;
                out.push(' ');
            } else {
                i += 1;
            }
            continue;
        }
        if let Some(q) = quote {
            out.push(b as char);
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            in_comment = true;
            i += 2;
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
        }
        out.push(b as char);
        i += 1;
    }
    out
}

#[derive(Clone, Debug, Default)]
pub(super) struct ParsedCompareBlock {
    base: Option<(String, String)>,
    comp: Option<(String, String)>,
    keys: Vec<String>,
    tolerance: f64,
}

pub(super) fn parse_proc_compare_blocks(code: &str) -> Vec<ParsedCompareBlock> {
    static RE_BLOCK: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?is)\bproc\s+compare\b(.*?);(.*?)(?:\brun\s*;|\bquit\s*;|$)").unwrap()
    });
    static RE_BASE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:base|data)\s*=\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)").unwrap()
    });
    static RE_COMP: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:compare|comp|c)\s*=\s*([A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)?)").unwrap()
    });
    static RE_CRIT: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:criterion|crit)\s*=\s*([0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?)").unwrap()
    });
    static RE_ID: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?is)(?:^|;)\s*id\s+([^;]+);").unwrap()
    });

    let cleaned = strip_sas_block_comments(code);
    let mut blocks = Vec::new();
    for caps in RE_BLOCK.captures_iter(&cleaned) {
        let header = &caps[1];
        let body = &caps[2];
        let base = RE_BASE.captures(header).and_then(|c| split_sas_dataset_ref(&c[1]));
        let comp = RE_COMP.captures(header).and_then(|c| split_sas_dataset_ref(&c[1]));
        let tolerance = RE_CRIT
            .captures(header)
            .and_then(|c| c[1].parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        let mut keys = Vec::new();
        for id_caps in RE_ID.captures_iter(body) {
            for tok in id_caps[1].split_whitespace() {
                if valid_sas_name(tok) {
                    keys.push(tok.to_ascii_uppercase());
                }
            }
        }
        blocks.push(ParsedCompareBlock {
            base,
            comp,
            keys,
            tolerance,
        });
    }
    blocks
}

/// 从 listing、提交代码和日志中提取本次运行执行过的 `PROC COMPARE` 对比对。
pub(super) fn extract_proc_compare_requests(
    code: &str,
    run_log: &str,
    listing: &str,
) -> Vec<crate::diff::CompareRequest> {
    static RE_LIST_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"比较\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)\s+与\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_LIST_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)Comparison\s+of\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)\s+with\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });
    static RE_READ_ZH: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"从数据集\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)\.?\s+读取了").unwrap()
    });
    static RE_READ_EN: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| {
        Regex::new(r"(?i)observations?\s+read\s+from\s+the\s+data\s+set\s+([A-Za-z_][A-Za-z0-9_]*\.[A-Za-z_][A-Za-z0-9_]*)").unwrap()
    });

    let blocks = parse_proc_compare_blocks(code);
    let mut out: Vec<crate::diff::CompareRequest> = Vec::new();
    let push_pair = |out: &mut Vec<crate::diff::CompareRequest>,
                     base: (String, String),
                     comp: (String, String),
                     hint: Option<&ParsedCompareBlock>| {
        let matched = blocks
            .iter()
            .find(|b| b.base.as_ref() == Some(&base) && b.comp.as_ref() == Some(&comp))
            .or(hint);
        let req = crate::diff::CompareRequest {
            base_lib: base.0,
            base_name: base.1,
            comp_lib: comp.0,
            comp_name: comp.1,
            keys: matched.map(|b| b.keys.clone()).unwrap_or_default(),
            tolerance: matched.map_or(0.0, |b| b.tolerance),
        };
        if !out.iter().any(|existing| existing.same_pair(&req)) {
            out.push(req);
        }
    };

    // 1. 优先从 listing 解析（可准确覆盖宏内调用的 PROC COMPARE）。
    for re in [&*RE_LIST_ZH, &*RE_LIST_EN] {
        for caps in re.captures_iter(listing) {
            if let (Some(base), Some(comp)) = (
                split_sas_dataset_ref(&caps[1]),
                split_sas_dataset_ref(&caps[2]),
            ) {
                let single_hint = (blocks.len() == 1).then(|| &blocks[0]);
                push_pair(&mut out, base, comp, single_hint);
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 2. listing 为空（如 noprint / ods listing close）时，结合日志中 PROCEDURE COMPARE 前的两条读取记录。
    if run_log.to_ascii_uppercase().contains("PROCEDURE COMPARE") {
        let mut recent_reads: Vec<(String, String)> = Vec::new();
        for line in run_log.lines() {
            if let Some(caps) = RE_READ_ZH.captures(line).or_else(|| RE_READ_EN.captures(line)) {
                if let Some(ds) = split_sas_dataset_ref(&caps[1]) {
                    recent_reads.push(ds);
                    if recent_reads.len() > 2 {
                        recent_reads.remove(0);
                    }
                }
            } else if line.to_ascii_uppercase().contains("PROCEDURE COMPARE") {
                if recent_reads.len() == 2 {
                    let single_hint = (blocks.len() == 1).then(|| &blocks[0]);
                    push_pair(&mut out, recent_reads[0].clone(), recent_reads[1].clone(), single_hint);
                }
                recent_reads.clear();
            }
        }
    }
    if !out.is_empty() {
        return out;
    }

    // 3. 兜底：若代码包含字面量 proc compare 且日志确有 COMPARE 执行记录。
    if run_log.to_ascii_uppercase().contains("COMPARE") {
        for block in &blocks {
            if let (Some(base), Some(comp)) = (&block.base, &block.comp) {
                push_pair(&mut out, base.clone(), comp.clone(), Some(block));
            }
        }
    }

    out
}

pub(super) fn remap_staged_outputs(
    mut output_files: Vec<OutputFileInfo>,
    fast_mappings: &[(String, String)],
) -> (Vec<OutputFileInfo>, HashMap<String, String>) {
    let mut fast_path_map: HashMap<String, String> = HashMap::new();
    if fast_mappings.is_empty() {
        return (output_files, fast_path_map);
    }
    for (fast, orig) in fast_mappings {
        fast_path_map.insert(normalize_output_key(orig), fast.clone());
    }
    let mut seen = HashSet::new();
    for file in &mut output_files {
        let file_key = normalize_output_key(&file.path);
        if let Some((_, orig)) = fast_mappings
            .iter()
            .find(|(fast, _)| normalize_output_key(fast) == file_key)
        {
            file.path = orig.clone();
        }
    }
    output_files.retain(|f| seen.insert(normalize_output_key(&f.path)));
    for (_, orig) in fast_mappings {
        if seen.insert(normalize_output_key(orig)) {
            output_files.push(OutputFileInfo {
                path: orig.clone(),
                kind: output_kind(orig, "", ""),
            });
        }
    }
    (output_files, fast_path_map)
}

pub(super) fn check_rtf_output_pages(
    workspace: &IDispatch,
    output_files: &[OutputFileInfo],
    fast_path_map: &HashMap<String, String>,
) -> Vec<RtfPageCheck> {
    let mut checks = Vec::new();
    for file in output_files {
        let is_rtf = file.kind.eq_ignore_ascii_case("RTF")
            || file.path.to_ascii_lowercase().ends_with(".rtf");
        if !is_rtf {
            continue;
        }
        let read_path = fast_path_map
            .get(&normalize_output_key(&file.path))
            .map_or(file.path.as_str(), String::as_str);
        let local = std::path::Path::new(read_path);
        let bytes = if local.is_file() {
            std::fs::read(local).map_err(|e| format!("读取 RTF 文件失败: {e}"))
        } else {
            com::read_remote_file(workspace, read_path, MAX_REMOTE_OUTPUT_BYTES)
        };
        let result = bytes.and_then(|data| crate::rtf::analyze_rtf_pages(&data));
        checks.push(RtfPageCheck {
            path: file.path.clone(),
            file_name: file.file_name().to_string(),
            result,
        });
    }
    checks
}


