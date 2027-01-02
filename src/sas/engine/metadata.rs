//! 逻辑库/数据集/列元数据查询、sasautos 发现与慢盘高速缓存。

use super::*;
use crate::sas::{fast_io, log};


pub(super) fn valid_sas_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_alphabetic() || c == '_' => {}
        _ => return false,
    }
    s.chars().count() <= 64 && chars.all(|c| c.is_alphanumeric() || c == '_')
}

pub(super) fn parse_uint(s: &str) -> Result<u64, String> {
    // 部分远程库不提供观测数，SAS 用缺失值表示。
    let s = s.trim();
    if s == "." {
        return Ok(0);
    }
    s.parse::<u64>()
        .ok()
        .or_else(|| s.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| v.max(0.0) as u64))
        .ok_or_else(|| format!("无法解析数据集统计值：{s}"))
}

pub(super) fn metadata_log_needs_syntaxcheck_recovery(log: &str) -> bool {
    let mut has_end = false;
    for line in log.split(['\r', '\n']) {
        let line = line.trim_start().trim_end_matches(' ');
        if line == "@SI:END" {
            has_end = true;
        } else if log::classify_line(line) == log::LogKind::Error {
            return false;
        }
    }
    !has_end
}

/// IOM 工作区可能在另一台机器上。只通过同一会话的 LanguageService 回传元数据，
/// 不把客户端临时路径交给 SAS，也不将内部查询输出并入用户日志。
pub(super) fn metadata_log(language: &IDispatch, body: &str) -> Result<String, String> {
    // SET 读到空表会立即结束当前 DATA 步，结束标记必须独立输出。
    let code = format!(
        "data _null_;\nif _n_=1 then putlog '@SI:BEGIN';\n{body}\nrun;\n\
         data _null_; putlog '@SI:END'; run;"
    );
    let log = internal_log(language, &code)?;
    if metadata_log_needs_syntaxcheck_recovery(&log)
        && let Ok(state) = SessionState::read(language, "")
        && state.is_poisoned()
        && SessionState::recover_to_default(language).is_ok()
    {
        return internal_log(language, &code);
    }
    Ok(log)
}

pub(super) fn internal_log(language: &IDispatch, code: &str) -> Result<String, String> {
    let submitted = com::call_method(language, "Submit", &[Var::bstr(code)]);
    // Submit 抛出 COM 异常时也可能已经写入了内部日志。
    let log = read_metadata_log(|| call_retry(language, "FlushLog", FLUSH_CHARS));
    submitted?;
    log
}

pub(super) fn read_metadata_log(mut flush: impl FnMut() -> Result<String, String>) -> Result<String, String> {
    // 一次 FlushLog 可能在任意位置断开。超限后仍排空，避免串入下一次运行。
    const MAX_METADATA: usize = 32 * 1024 * 1024;
    let mut log = String::new();
    let mut too_large = false;
    loop {
        let chunk = flush()?;
        if chunk.is_empty() {
            break;
        }
        if chunk.len() > MAX_METADATA - log.len() {
            too_large = true;
        } else if !too_large {
            log.push_str(&chunk);
        }
    }
    if too_large {
        return Err("SAS 元数据超过 32 MiB，请按库读取".into());
    }
    Ok(log)
}

pub(super) fn metadata_rows(log: &str) -> Result<Vec<&str>, String> {
    let mut rows = Vec::new();
    let mut started = false;
    let mut finished = false;
    for line in log.split(['\r', '\n']) {
        // $CHAR48. 只填充普通空格，制表符和全角空格可能属于标签。
        let line = line.trim_start().trim_end_matches(' ');
        // 仅匹配行首标记，忽略 SAS 语句回显、页眉和 NOTE。
        match line.strip_prefix("@SI:") {
            Some("BEGIN") if !started => started = true,
            Some("END") if started && !finished => finished = true,
            Some("BEGIN" | "END") => return Err("SAS 元数据起止标记异常".into()),
            Some(row) if started && !finished => rows.push(row),
            Some(_) => return Err("SAS 元数据记录超出标记范围".into()),
            None if log::classify_line(line) == log::LogKind::Error => {
                return Err(line.to_string());
            }
            None => {}
        }
    }
    if !finished {
        return Err("未收到完整的 SAS 元数据，请检查会话是否处于语法检查模式或日志已重定向".into());
    }
    Ok(rows)
}

// 每次使用独立回执，不能采信上次 FlushLog 中断后遗留的标记或源码回显。
pub(super) fn confirmed_internal_step(action: &str, execute: impl FnOnce(&str) -> Result<String, String>) -> Result<(), String> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let marker = format!("@SI:ACK:{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let log = execute(&marker).map_err(|_| format!("{action} 通信失败"))?;
    if extract_sas_error_message(&log).is_some() {
        return Err(format!("SAS 报告{action}失败"));
    }
    if log.split(['\r', '\n']).filter(|s| s.trim() == marker).count() != 1 {
        return Err(format!("未收到唯一的{action}完成回执"));
    }
    Ok(())
}

// 用户的 PRINTTO 可能仍在写文件。先确认内部输出回到当前工作区，再查询或提交含目录的代码。
pub(super) fn verify_library_log(language: &IDispatch) -> Result<(), String> {
    confirmed_internal_step("逻辑库日志探测", |marker| internal_log(language, &format!("%put {marker};")))
        .map_err(|_| "无法确认 SAS 日志目标，请检查连接或日志重定向".into())
}

pub(super) fn query_libraries(ws: Option<&Workspace>) -> Result<Vec<LibraryInfo>, String> {
    let ws = ws.ok_or("SAS 工作区尚未连接")?;
    let log = verify_library_log(&ws.language).and_then(|_| metadata_log(
        &ws.language,
        // 不回传数据库连接串。满宽 PATH 可能已被视图截断；按 10 个字符分段，
        // 末尾哨兵防止 FlushLog 去空格，日志行长在最小 LINESIZE 内。
        r#"length _si_part $40;
        set sashelp.vlibnam(obs=max keep=libname engine level path);
        putlog '@SI:L|' libname;
        if upcase(engine) in ('V9','BASE','V8','V7','V6') and level=0
           and not missing(path) and lengthn(path)<vlength(path)
           and not indexc(path,'0D0A'x) then do;
            _si_len=klength(path);
            putlog '@SI:H|' engine '|' level :best8. '|' _si_len :best8.;
            do _si_i=1 to _si_len by 10;
                _si_part=ksubstr(path,_si_i,min(10,_si_len-_si_i+1));
                putlog '@SI:P|' _si_part $char40. '|';
            end;
        end;"#,
    ));
    // 此查询的 COM / SAS 异常可能回显服务器目录，不转发原文到 UI 或运行存档。
    ws.library_map.borrow_mut().refresh(log)
        .map_err(|_| "无法确认 SAS 逻辑库，请检查连接、语法检查模式或日志重定向后刷新".into())
}

// 只做服务器端路径的词法归一化。不能用客户端 canonicalize，也不推断盘符映射或符号链接。
pub(super) fn server_directory(path: &str) -> Option<Arc<str>> {
    if path.is_empty() || path.trim() != path || path.contains('\u{fffd}') || path.chars().any(char::is_control) {
        return None;
    }
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let unc = path.starts_with("\\\\") || path.starts_with("//");
    let windows = drive || unc;
    let (prefix, body) = if drive { (&path[..2], &path[3..]) }
        else if unc { ("/", &path[2..]) } else { ("", path.strip_prefix('/')?) };
    let mut parts = Vec::new();
    for part in body.split(|c| c == '/' || (windows && c == '\\')) {
        if part.is_empty() || part == "." { continue; }
        if part == ".." || (windows && (part.ends_with([' ', '.']) || part.contains(['?', '*', ':', '|', '<', '>', '"']))) {
            return None;
        }
        parts.push(part);
    }
    if unc && parts.len() < 2 { return None; }
    let key = format!("{prefix}/{}", parts.join("/"));
    Some(Arc::from(if windows { key.to_lowercase() } else { key }))
}

pub(super) type LibraryRows = std::collections::BTreeMap<String, Option<(String, Arc<str>)>>;

pub(super) fn parse_library_rows(log: &str) -> Result<LibraryRows, String> {
    let mut libs = LibraryRows::new();
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    while let Some(row) = rows.next() {
        let name = row.strip_prefix("L|").ok_or("无法解析 SAS 逻辑库记录")?.trim();
        if !valid_sas_name(name) { return Err("无效的 SAS 逻辑库名".into()); }
        // 旧协议仅有 L 行；拼接库、残缺分段、混合引擎或冲突记录一律降级，不影响库名展示。
        let header = rows.next_if(|r| r.starts_with("H|"));
        let mut parts = Vec::new();
        while let Some(part) = rows.next_if(|r| r.starts_with("P|")) { parts.push(&part[2..]); }
        let mapping = header.and_then(|h| {
            let mut fields = h[2..].split('|').map(str::trim);
            let engine = fields.next()?.to_ascii_uppercase();
            if !matches!(engine.as_str(), "V9" | "BASE" | "V8" | "V7" | "V6") || fields.next()? != "0" { return None; }
            let len = fields.next()?.parse::<usize>().ok()?;
            if fields.next().is_some() || !(1..=4096).contains(&len) || parts.len() != len.div_ceil(10) { return None; }
            let mut path = String::new();
            for (i, part) in parts.into_iter().enumerate() {
                let part = part.strip_suffix('|')?.trim_end_matches(' ');
                let count = (len - i * 10).min(10);
                let padding = count.checked_sub(part.chars().count())?;
                if i * 10 + count == len && padding != 0 { return None; }
                path.push_str(part);
                path.extend(std::iter::repeat_n(' ', padding));
            }
            Some((engine, server_directory(&path)?))
        });
        libs.entry(name.to_ascii_uppercase())
            .and_modify(|previous| { if *previous != mapping { *previous = None; } })
            .or_insert(mapping);
    }
    if libs.is_empty() { return Err("SASHELP.VLIBNAM 未返回逻辑库".into()); }
    Ok(libs)
}

#[cfg(test)]
pub(super) fn parse_libraries(log: &str) -> Result<Vec<LibraryInfo>, String> {
    LibraryMap::default().refresh(Ok(log.to_string()))
}

/// 按需展开逻辑库和输出数据集查询共用一套元数据查询。按字符拆分长标签，避免日志折行截断中文。
pub(super) fn query_datasets_where(language: &IDispatch, filter: &str) -> Result<Vec<DatasetMeta>, String> {
    let body = format!(r#"
        length _si_part $48;
        set sashelp.vtable(obs=max keep=libname memname memtype nobs nvar modate memlabel);
        where memtype='DATA' and ({filter});
        putlog '@SI:D|' libname '|' memname;
        if missing(nobs) then nobs=0;
        if missing(nvar) then nvar=0;
        if missing(modate) then modate=0;
        putlog '@SI:N|' nobs :best32. '|' nvar :best32. '|' modate :best32.;
        if not missing(memlabel) then do;
            memlabel=translate(memlabel,'  ','0D0A'x);
            _si_len=klength(memlabel);
            do _si_i=1 to _si_len by 12;
                _si_part=ksubstr(memlabel,_si_i,min(12,_si_len-_si_i+1));
                putlog '@SI:A|' _si_part $char48.;
            end;
        end;"#);
    parse_datasets(&metadata_log(language, &body)?)
}

pub(super) fn parse_datasets(log: &str) -> Result<Vec<DatasetMeta>, String> {
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    let mut out = Vec::new();
    while let Some(row) = rows.next() {
        let (lib, name) = row.strip_prefix("D|").and_then(|r| r.split_once('|'))
            .ok_or("无法解析数据集名称")?;
        if !valid_sas_name(lib.trim()) || name.trim().is_empty() {
            return Err("无法解析数据集名称".into());
        }
        let numbers = rows.next().and_then(|r| r.strip_prefix("N|"))
            .ok_or("缺少数据集统计信息")?;
        let mut fields = numbers.split('|');
        let nobs = parse_uint(fields.next().ok_or("缺少观测数")?)?;
        let nvar = parse_uint(fields.next().ok_or("缺少变量数")?)? as usize;
        let modate = fields.next().ok_or("缺少数据集修改时间")?.trim();
        if fields.next().is_some() || modate.is_empty() {
            return Err("无法解析数据集统计信息".into());
        }
        let mut label = String::new();
        while let Some(part) = rows.peek().and_then(|r| r.strip_prefix("A|")) {
            // FlushLog 可能移除片段末尾的空格，非末段固定为 12 个字符。
            label.push_str(part);
            rows.next();
            if rows.peek().is_some_and(|r| r.starts_with("A|")) {
                label.extend(std::iter::repeat_n(' ', 12usize.saturating_sub(part.chars().count())));
            }
        }
        out.push(DatasetMeta {
            lib: lib.trim().to_ascii_uppercase(),
            name: name.trim().to_string(),
            label,
            nobs,
            nvar,
            modate: modate.to_string(),
        });
    }
    Ok(out)
}

pub(super) fn query_library_datasets(language: &IDispatch, lib: &str) -> Result<Vec<DatasetInfo>, String> {
    if !valid_sas_name(lib) {
        return Err(format!("无效的逻辑库名: {lib}"));
    }
    let filter = format!("libname='{}'", lib.to_ascii_uppercase());
    let mut out: Vec<_> = query_datasets_where(language, &filter)?.into_iter()
        .map(|m| DatasetInfo {
            lib: m.lib,
            name: m.name,
            label: m.label,
            nobs: m.nobs,
            nvar: m.nvar,
            updated: false,
        }).collect();
    out.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    Ok(out)
}

pub(super) fn query_completion_catalog(
    language: &IDispatch,
    libs: Option<&[String]>,
) -> Result<Vec<(String, Vec<String>)>, String> {
    let where_clause = match libs {
        Some(list) if !list.is_empty() => {
            let mut quoted = Vec::new();
            for lib in list {
                let up = lib.trim().to_ascii_uppercase();
                if valid_sas_name(&up) {
                    quoted.push(format!("'{up}'"));
                }
            }
            if quoted.is_empty() {
                return Ok(Vec::new());
            }
            format!("memtype in ('DATA', 'VIEW') and upcase(libname) in ({})", quoted.join(", "))
        }
        Some(_) => return Ok(Vec::new()),
        None => {
            "memtype in ('DATA', 'VIEW') and upcase(libname) not in ('MAPS', 'MAPSSAS', 'MAPSGFK')"
                .to_string()
        }
    };
    let body = format!(
        r#"
        set sashelp.vmember(obs=max keep=libname memname memtype);
        where {where_clause};
        if _n_ > 5000 then stop;
        putlog '@SI:M|' libname '|' memname;"#
    );
    parse_completion_catalog(&metadata_log(language, &body)?)
}

pub(super) fn sas_quote_str(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

pub(super) fn parse_sasautos_log(log: &str) -> Result<Vec<String>, String> {
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    let mut opt_raw = String::new();
    let mut filerefs: HashMap<String, Vec<String>> = HashMap::new();
    let mut cur_ref: Option<String> = None;

    while let Some(row) = rows.next() {
        if let Some(part) = row.strip_prefix("O|") {
            opt_raw.push_str(part);
            if rows.peek().is_some_and(|r| r.starts_with("O|")) {
                opt_raw.extend(std::iter::repeat_n(
                    ' ',
                    12usize.saturating_sub(part.chars().count()),
                ));
            }
        } else if let Some(ref_name) = row.strip_prefix("F|") {
            let name = ref_name.trim().to_ascii_uppercase();
            if !name.is_empty() {
                cur_ref = Some(name);
            }
        } else if row.starts_with("P|") {
            let mut xpath = String::new();
            let mut part = row.strip_prefix("P|").unwrap_or("");
            loop {
                xpath.push_str(part);
                if let Some(next_part) = rows.peek().and_then(|r| r.strip_prefix("P|")) {
                    xpath.extend(std::iter::repeat_n(
                        ' ',
                        12usize.saturating_sub(part.chars().count()),
                    ));
                    rows.next();
                    part = next_part;
                } else {
                    break;
                }
            }
            let xpath = xpath.trim();
            if let (Some(rf), false) = (&cur_ref, xpath.is_empty()) {
                let entry = filerefs.entry(rf.clone()).or_default();
                if !entry.iter().any(|existing| existing == xpath) {
                    entry.push(xpath.to_string());
                }
            }
        }
    }

    let mut dirs = Vec::new();
    let mut push_unique = |path: String| {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }
        let key = normalize_sasautos_dir_key(trimmed);
        if !dirs.iter().any(|d: &String| normalize_sasautos_dir_key(d) == key) {
            dirs.push(trimmed.to_string());
        }
    };

    for (val, quoted) in parse_sasautos_option_tokens(&opt_raw) {
        if quoted {
            push_unique(val);
        } else if let Some(paths) = filerefs.get(&val.to_ascii_uppercase()) {
            for p in paths {
                push_unique(p.clone());
            }
        }
    }

    Ok(dirs)
}

pub(super) fn normalize_sasautos_dir_key(dir: &str) -> String {
    let t = dir.trim().trim_end_matches(['\\', '/']);
    if t.contains('\\') || t.as_bytes().get(1) == Some(&b':') {
        t.replace('/', "\\").to_ascii_lowercase()
    } else {
        t.to_string()
    }
}

pub(super) fn parse_sasautos_option_tokens(raw: &str) -> Vec<(String, bool)> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(trimmed);
    let bytes = inner.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= len {
            break;
        }
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let q = bytes[i];
            i += 1;
            let mut val = String::new();
            while i < len {
                if bytes[i] == q {
                    if i + 1 < len && bytes[i + 1] == q {
                        val.push(q as char);
                        i += 2;
                    } else {
                        i += 1;
                        break;
                    }
                } else {
                    let ch = inner[i..].chars().next().unwrap();
                    val.push(ch);
                    i += ch.len_utf8();
                }
            }
            if !val.is_empty() {
                out.push((val, true));
            }
        } else {
            let start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b','
                && bytes[i] != b')'
            {
                i += 1;
            }
            let tok = inner[start..i].trim();
            if !tok.is_empty() {
                out.push((tok.to_string(), false));
            }
        }
    }
    out
}

pub(super) fn query_sasautos(language: &IDispatch) -> Result<SasautosInfo, String> {
    let body = r#"
        length _si_opt $2048 _si_cur $32 _si_part $48 _si_xp $1024;
        retain _si_cur '';
        if _n_=1 then do;
            _si_opt=strip(getoption('sasautos'));
            _si_olen=klength(_si_opt);
            do _si_i=1 to _si_olen by 12;
                _si_part=ksubstr(_si_opt,_si_i,min(12,_si_olen-_si_i+1));
                putlog '@SI:O|' _si_part $char48.;
            end;
        end;
        set sashelp.vextfl(obs=max keep=fileref xpath);
        if not missing(fileref) then _si_cur=upcase(strip(fileref));
        if not missing(_si_cur) and not missing(xpath) then do;
            _si_xp=strip(translate(xpath,'  ','0D0A'x));
            putlog '@SI:F|' _si_cur;
            _si_len=klength(_si_xp);
            do _si_i=1 to _si_len by 12;
                _si_part=ksubstr(_si_xp,_si_i,min(12,_si_len-_si_i+1));
                putlog '@SI:P|' _si_part $char48.;
            end;
        end;"#;
    let dirs = parse_sasautos_log(&metadata_log(language, body)?)?;
    let remote_dirs: Vec<String> = dirs
        .iter()
        .filter(|d| !std::path::Path::new(d.as_str()).is_dir())
        .cloned()
        .collect();
    let remote_files = if remote_dirs.is_empty() {
        HashMap::new()
    } else {
        query_remote_sasautos_files(language, &remote_dirs).unwrap_or_default()
    };
    Ok(SasautosInfo { dirs, remote_files })
}

pub(super) fn query_remote_sasautos_files(
    language: &IDispatch,
    remote_dirs: &[String],
) -> Result<HashMap<String, Vec<String>>, String> {
    let mut blocks = String::new();
    for (idx, dir) in remote_dirs.iter().take(24).enumerate() {
        let dir_q = sas_quote_str(dir);
        blocks.push_str(&format!(
            "_si_rc=filename('_si_sd',{dir_q});\n\
             if _si_rc=0 then do;\n\
               _si_did=dopen('_si_sd');\n\
               if _si_did>0 then do;\n\
                 _si_n=min(dnum(_si_did),2000);\n\
                 putlog '@SI:D|{idx}';\n\
                 do _si_k=1 to _si_n;\n\
                   _si_fn=strip(dread(_si_did,_si_k));\n\
                   if index(_si_fn,'.')>0 and lowcase(scan(_si_fn,-1,'.'))='sas' then do;\n\
                     _si_len=klength(_si_fn);\n\
                     do _si_i=1 to _si_len by 12;\n\
                       _si_part=ksubstr(_si_fn,_si_i,min(12,_si_len-_si_i+1));\n\
                       putlog '@SI:M|' _si_part $char48.;\n\
                     end;\n\
                     putlog '@SI:E|';\n\
                   end;\n\
                 end;\n\
                 _si_rc=dclose(_si_did);\n\
               end;\n\
               _si_rc=filename('_si_sd');\n\
             end;\n"
        ));
    }
    let body = format!("length _si_fn $256 _si_part $48;\n{blocks}");
    parse_remote_sasautos_files(&metadata_log(language, &body)?, remote_dirs)
}

pub(super) fn parse_remote_sasautos_files(
    log: &str,
    remote_dirs: &[String],
) -> Result<HashMap<String, Vec<String>>, String> {
    let mut rows = metadata_rows(log)?.into_iter().peekable();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut cur_dir: Option<&str> = None;
    let mut cur_name = String::new();

    while let Some(row) = rows.next() {
        if let Some(idx_s) = row.strip_prefix("D|") {
            cur_name.clear();
            cur_dir = idx_s
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| remote_dirs.get(i))
                .map(String::as_str);
        } else if let Some(part) = row.strip_prefix("M|") {
            cur_name.push_str(part);
            if rows.peek().is_some_and(|r| r.starts_with("M|")) {
                cur_name.extend(std::iter::repeat_n(
                    ' ',
                    12usize.saturating_sub(part.chars().count()),
                ));
            }
        } else if row.starts_with("E|") {
            let name = cur_name.trim();
            if let (Some(dir), false) = (cur_dir, name.is_empty()) {
                if let Some((stem, ext)) = name.rsplit_once('.') {
                    if ext.eq_ignore_ascii_case("sas") && !stem.is_empty() {
                        let sep = if dir.contains('/') && !dir.contains('\\') {
                            '/'
                        } else {
                            '\\'
                        };
                        let full = format!("{}{sep}{name}", dir.trim_end_matches(['\\', '/']));
                        let list = out.entry(stem.to_ascii_lowercase()).or_default();
                        if !list.iter().any(|existing| existing == &full) {
                            list.push(full);
                        }
                    }
                }
            }
            cur_name.clear();
        }
    }

    Ok(out)
}

pub(super) fn fetch_remote_macro_source(workspace: &IDispatch, remote_path: &str) -> Result<String, String> {
    const MAX_MACRO_BYTES: usize = 4 * 1024 * 1024;
    let bytes = com::read_remote_file(workspace, remote_path, MAX_MACRO_BYTES)?;
    if bytes.contains(&0) {
        return Err("远程宏文件包含二进制内容，无法作为源码打开".to_string());
    }
    Ok(crate::macro_nav::decode_sas_bytes(&bytes))
}

pub(super) fn apply_io_tuning(language: &IDispatch, enabled: bool) -> Result<(), String> {
    let opts = if enabled {
        "options bufsize=64k bufno=20 ibufsize=max ibufno=16;"
    } else {
        "options bufsize=0 bufno=1 ibufsize=0 ibufno=0;"
    };
    let code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         {opts}\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let log = internal_log(language, &code)?;
    if let Some(err) = log
        .lines()
        .find(|l| log::classify_line(l) == log::LogKind::Error)
    {
        return Err(err.trim().to_string());
    }
    Ok(())
}

pub(super) fn emit_fast_cache_status(
    w: &Workspace,
    notice: Result<String, String>,
    refresh_map: bool,
    ev_tx: &AsyncSender<EngineEvent>,
) {
    let mut cached_libs: Vec<CachedLibState> = w
        .cached_libs
        .iter()
        .map(|(lib, rec)| CachedLibState {
            lib: lib.clone(),
            cached_tables: rec.cached_tables.len(),
            full_cached: rec.full_cached,
        })
        .collect();
    cached_libs.sort_by(|a, b| a.lib.cmp(&b.lib));
    let mut sasfile_pins: Vec<(String, String)> = w.access.pins.keys().cloned().collect();
    sasfile_pins.sort();
    // 即使缓存命令失败，LIBNAME 也可能已经部分重绑。
    let _ = ev_tx.send_blocking(EngineEvent::FastCacheStatus {
        libraries: refresh_map.then(|| query_libraries(Some(w))),
        cached_libs,
        sasfile_pins,
        notice,
    });
}

// 缓存查询和 COPY 的错误可能回显服务器目录或连接信息。只向 UI 返回操作和故障类别。
pub(super) fn cache_metadata<T>(action: &str, log: Result<String, String>, parse: impl FnOnce(&[&str]) -> Option<T>) -> Result<T, String> {
    let log = log.map_err(|_| format!("{action}通信失败，请检查 SAS 连接"))?;
    let rows = metadata_rows(&log).map_err(|_| format!("{action}失败，请检查库分配、访问权限和日志重定向"))?;
    if rows.contains(&"UNSUPPORTED") {
        return Err(format!("{action}失败，存在不支持的引擎或无法确认的目录"));
    }
    parse(&rows).ok_or_else(|| format!("{action}失败，未收到有效的元数据"))
}

pub(super) fn cache_library(
    w: &mut Workspace,
    lib: &str,
    tables: Option<&[String]>,
    refresh: bool,
) -> Result<String, String> {
    let started = Instant::now();
    let lib_up = lib.trim().to_ascii_uppercase();
    if !valid_sas_name(&lib_up) {
        return Err(format!("无效的逻辑库名: {lib}"));
    }
    if matches!(lib_up.as_str(), "WORK" | "SASHELP" | "SASUSER") || lib_up.starts_with("MAPS") {
        return Err(format!("系统库 {lib_up} 无需缓存到高速盘"));
    }

    let _lease = w.access.acquire(AccessPlan::exclusive())?;
    verify_library_log(&w.language)?;
    if !w.cached_libs.contains_key(&lib_up) {
        let meta_body = format!(
            r#"
            set sashelp.vlibnam(obs=max keep=libname engine level path);
            where upcase(libname)='{lib_up}';
            if upcase(engine) in ('V9','BASE','V8','V7','V6') and not missing(path)
               and lengthn(path)<vlength(path) and not indexc(path,'0D0A'x) then
                putlog '@SI:P|' engine '|' level :best32. '|' path;
            else putlog '@SI:UNSUPPORTED';"#
        );
        let (eng, orig_paths) = cache_metadata(
            &format!("读取逻辑库 {lib_up}"), metadata_log(&w.language, &meta_body), fast_io::parse_lib_meta_rows,
        )?;
        if !matches!(eng.as_str(), "V9" | "BASE" | "V8" | "V7" | "V6") {
            return Err(format!("逻辑库 {lib_up} 的引擎不支持高速盘缓存"));
        }
        let dir_body = format!(
            r#"
            length _w _d $512;
            _w = pathname('work');
            _d = dcreate('_saside_cache_{lib_up}', _w);
            if missing(_d) then _d = cats(_w, ifc(index(_w, '\') > 0, '\', '/'), '_saside_cache_{lib_up}');
            putlog '@SI:DIR|' _d;"#
        );
        let cache_dir = cache_metadata(
            &format!("在服务器 WORK 下创建缓存目录（{lib_up}）"), metadata_log(&w.language, &dir_body),
            |rows| rows.iter().find_map(|r| r.strip_prefix("DIR|")).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
        )?;
        w.cached_libs.insert(
            lib_up.clone(),
            CachedLibRecord {
                orig_paths,
                cache_dir,
                cached_tables: HashSet::new(),
                full_cached: false,
            },
        );
    }

    let (orig_paths, cache_dir, to_copy, skip_copy) = {
        let rec = w.cached_libs.get(&lib_up).expect("inserted above");
        let to_copy = match tables {
            Some(list) => {
                let mut valid = Vec::new();
                for t in list {
                    let tu = t.trim().to_ascii_uppercase();
                    if valid_sas_name(&tu)
                        && (refresh || !rec.cached_tables.contains(&tu))
                        && !valid.contains(&tu)
                    {
                        valid.push(tu);
                    }
                }
                Some(valid)
            }
            None => None,
        };
        let skip = match (&to_copy, refresh) {
            (Some(v), false) => v.is_empty(),
            (None, false) => rec.full_cached,
            _ => false,
        };
        (rec.orig_paths.clone(), rec.cache_dir.clone(), to_copy, skip)
    };

    if skip_copy {
        let count = w.cached_libs.get(&lib_up).map_or(0, |r| r.cached_tables.len());
        return Ok(format!("{lib_up} 所需数据已在服务器高速盘缓存中（共 {count} 张表）"));
    }

    let orig_list = orig_paths
        .iter()
        .map(|p| sas_quote_str(p))
        .collect::<Vec<_>>()
        .join(" ");
    let cache_q = sas_quote_str(&cache_dir);
    let select_stmt = match &to_copy {
        Some(list) if !list.is_empty() => format!("select {};", list.join(" ")),
        _ => String::new(),
    };
    let copy_code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         libname _si_orig ({orig_list}) access=readonly;\n\
         libname _si_fast {cache_q};\n\
         proc copy in=_si_orig out=_si_fast memtype=data;\n\
           {select_stmt}\n\
         run;\n\
         %put @SI:BEGIN;\n\
         data _null_;\n\
           set sashelp.vtable(obs=max keep=libname memname memtype);\n\
           where libname='_SI_FAST' and memtype='DATA';\n\
           putlog '@SI:T|' memname;\n\
         run;\n\
         %put @SI:END;\n\
         libname _si_orig clear;\n\
         libname _si_fast clear;\n\
         libname {lib_up} ({cache_q} {orig_list}) access=readonly;\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let copied_tables: HashSet<String> = cache_metadata(
        &format!("缓存 {lib_up}"), internal_log(&w.language, &copy_code), |rows| {
            Some(rows.iter()
                .filter_map(|r| r.strip_prefix("T|").map(|s| s.trim().to_ascii_uppercase()))
                .filter(|s| !s.is_empty())
                .collect())
        },
    )?;
    let count = {
        let rec = w.cached_libs.get_mut(&lib_up).expect("present");
        rec.cached_tables = copied_tables;
        if tables.is_none() {
            rec.full_cached = true;
        }
        rec.cached_tables.len()
    };
    Ok(format!(
        "已缓存 {lib_up} 到服务器高速盘（共 {count} 张表，用时 {} ms）",
        started.elapsed().as_millis()
    ))
}

pub(super) fn restore_library(w: &mut Workspace, lib: &str) -> Result<String, String> {
    let lib_up = lib.trim().to_ascii_uppercase();
    let Some(rec) = w.cached_libs.get(&lib_up) else {
        return Ok(format!("{lib_up} 当前未使用高速盘缓存"));
    };
    let orig_list = rec
        .orig_paths
        .iter()
        .map(|p| sas_quote_str(p))
        .collect::<Vec<_>>()
        .join(" ");
    let pins: Vec<_> = w.access.pins.keys().filter(|(l, _)| l == &lib_up).cloned().collect();
    for (lib, name) in pins { sasfile_pin(w, &lib, &name, false)?; }
    // 只在本会话重绑库，不复制或改写表；等待确认后才移除恢复记录。
    let _lease = w.access.acquire(AccessPlan::read_all())?;
    verify_library_log(&w.language)?;
    let code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         libname {lib_up} ({orig_list});\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    confirmed_internal_step(&format!("恢复逻辑库 {lib_up}"), |marker| {
        internal_log(&w.language, &format!("{code}\ndata _null_; putlog '{marker}'; run;"))
    })?;
    w.cached_libs.remove(&lib_up);
    Ok(format!("已恢复逻辑库 {lib_up} 为原始路径"))
}

pub(super) fn sasfile_pin(w: &mut Workspace, lib: &str, name: &str, load: bool) -> Result<String, String> {
    let lib_up = lib.trim().to_ascii_uppercase();
    let name_up = name.trim().to_ascii_uppercase();
    if !valid_sas_name(&lib_up) || !valid_sas_name(&name_up) {
        return Err(format!("无效的数据集名: {lib}.{name}"));
    }
    let action = if load { "load" } else { "close" };
    let code = format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         sasfile {lib_up}.{name_up} {action};\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    );
    let plan = w.library_map.borrow().read(&lib_up, &name_up);
    w.access.update_pin((lib_up.clone(), name_up.clone()), plan, load, |marker| {
        internal_log(&w.language, &format!("{code}\ndata _null_; putlog '{marker}'; run;"))
    })
        .map_err(|e| format!("SASFILE {} {lib_up}.{name_up} 失败: {e}", action.to_ascii_uppercase()))?;
    if load {
        Ok(format!("已将 {lib_up}.{name_up} 常驻服务器内存 (SASFILE LOAD)"))
    } else {
        Ok(format!("已释放 {lib_up}.{name_up} 服务器内存 (SASFILE CLOSE)"))
    }
}

pub(super) fn clear_all_fast_cache(w: &mut Workspace) -> Result<String, String> {
    let pins: Vec<_> = w.access.pins.keys().cloned().collect();
    for (lib, name) in pins {
        sasfile_pin(w, &lib, &name, false)?;
    }
    let libs: Vec<String> = w.cached_libs.keys().cloned().collect();
    let count = libs.len();
    for lib in libs {
        restore_library(w, &lib)?;
    }
    Ok(if count > 0 {
        format!("已清除 {count} 个逻辑库的服务器高速缓存并释放内存钉住")
    } else {
        "已释放全部服务器内存钉住".to_string()
    })
}

pub(super) fn reconnect_workspace_with<W, Close, Create, Query>(
    ws: &mut Option<W>,
    close_old: Close,
    create_new: Create,
    query_libs: Query,
    info: &str,
) -> (Result<Vec<LibraryInfo>, String>, Result<String, String>, bool)
where
    Close: FnOnce(W),
    Create: FnOnce() -> Result<W, String>,
    Query: FnOnce(&W) -> Result<Vec<LibraryInfo>, String>,
{
    // 先销毁旧会话，确保被占用的逻辑库、数据集句柄、WORK 与会话锁在重连前释放。
    if let Some(old) = ws.take() {
        close_old(old);
    }
    match create_new() {
        Ok(created) => {
            let libraries = query_libs(&created);
            *ws = Some(created);
            let notice = match &libraries {
                Ok(_) => Ok(format!("已重连 SAS 服务器并重置逻辑库（{info}）")),
                Err(e) => Err(format!("已重连 SAS 服务器，但查询逻辑库失败：{e}")),
            };
            (libraries, notice, true)
        }
        Err(error) => (
            Err(error.clone()),
            Err(format!("重连 SAS 服务器失败：{error}")),
            false,
        ),
    }
}

pub(super) fn parse_completion_catalog(log: &str) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut grouped: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for row in metadata_rows(log)? {
        let Some((lib, mem)) = row.strip_prefix("M|").and_then(|r| r.split_once('|')) else {
            continue;
        };
        let lib = lib.trim().to_ascii_uppercase();
        let mem = mem.trim();
        if !valid_sas_name(&lib) || mem.is_empty() {
            continue;
        }
        grouped.entry(lib).or_default().push(mem.to_string());
    }
    let out = grouped
        .into_iter()
        .map(|(lib, mut list)| {
            list.sort_by(|a, b| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));
            list.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
            (lib, list)
        })
        .collect();
    Ok(out)
}

pub(super) fn query_dataset_columns(
    language: &IDispatch,
    lib: &str,
    name: &str,
) -> Result<Vec<crate::annotations::ColumnMeta>, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名: {lib}.{name}"));
    }
    let lib_up = lib.to_ascii_uppercase();
    let name_up = name.to_ascii_uppercase();
    let body = format!(
        r#"
        set sashelp.vcolumn(obs=max keep=libname memname name type length format);
        where upcase(libname)='{lib_up}' and upcase(memname)='{name_up}';
        putlog '@SI:C|' name '|' type '|' length :best32. '|' format;"#
    );
    parse_dataset_columns(&metadata_log(language, &body)?)
}

pub(super) fn parse_dataset_columns(log: &str) -> Result<Vec<crate::annotations::ColumnMeta>, String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in metadata_rows(log)? {
        let Some(rest) = row.strip_prefix("C|") else {
            continue;
        };
        let mut fields = rest.splitn(4, '|');
        let name = fields.next().unwrap_or("").trim();
        if name.is_empty() || !seen.insert(name.to_ascii_uppercase()) {
            continue;
        }
        let col_type = fields.next().unwrap_or("").trim();
        let is_char = col_type.eq_ignore_ascii_case("char");
        let length = fields
            .next()
            .and_then(|s| parse_uint(s.trim()).ok())
            .unwrap_or(0) as usize;
        let format = fields.next().unwrap_or("").trim().to_string();
        out.push(crate::annotations::ColumnMeta {
            name: name.to_string(),
            is_char,
            length,
            format,
        });
    }
    Ok(out)
}

/// 仅查询本次运行实际输出/更新的目标数据集元数据；若无输出数据集则跳过 SAS 查询。
pub(super) fn query_specific_datasets(
    language: &IDispatch,
    targets: &[(String, String)],
) -> Result<Vec<DatasetInfo>, String> {
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let mut fetched: Vec<DatasetMeta> = Vec::new();
    for chunk in targets.chunks(25) {
        let clauses: Vec<String> = chunk
            .iter()
            .map(|(lib, name)| {
                let lib_esc = lib.replace('\'', "''");
                let name_esc = name.replace('\'', "''");
                format!("(upcase(libname)='{lib_esc}' and upcase(memname)='{name_esc}')")
            })
            .collect();
        let filter = clauses.join(" or ");
        fetched.extend(query_datasets_where(language, &filter)?);
    }

    let mut out = Vec::with_capacity(targets.len());
    for (lib, name) in targets {
        if let Some(m) = fetched.iter().find(|m| {
            m.lib.eq_ignore_ascii_case(lib) && m.name.eq_ignore_ascii_case(name)
        }) {
            out.push(DatasetInfo {
                lib: m.lib.clone(),
                name: m.name.clone(),
                label: m.label.clone(),
                nobs: m.nobs,
                nvar: m.nvar,
                updated: true,
            });
        }
    }
    Ok(out)
}


