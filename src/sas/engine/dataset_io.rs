//! 数据集分页读取、筛选构建、快速与双游标全量 QC 对比读取。

use super::*;
use crate::sas::log;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DatasetFilterMode {
    Auto,
    Where,
    If,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ParsedDatasetFilter {
    pub(super) mode: DatasetFilterMode,
    pub(super) expr: String,
}

pub(super) fn has_unquoted_semicolon(expr: &str) -> bool {
    let bytes = expr.as_bytes();
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                if i + 1 < bytes.len() && bytes[i + 1] == q {
                    i += 2;
                    continue;
                }
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b';' {
            return true;
        }
        i += 1;
    }
    false
}

pub(super) fn strip_trailing_semicolons(mut s: &str) -> &str {
    loop {
        let trimmed = s.trim();
        if let Some(rest) = trimmed.strip_suffix(';') {
            s = rest;
        } else {
            return trimmed;
        }
    }
}

pub(super) fn parse_dataset_filter(raw: &str) -> Result<Option<ParsedDatasetFilter>, String> {
    let trimmed = strip_trailing_semicolons(raw);
    if trimmed.is_empty() {
        return Ok(None);
    }
    let bytes = trimmed.as_bytes();
    let (mode, body) = if bytes.get(..5).is_some_and(|s| s.eq_ignore_ascii_case(b"where")) {
        let rest = &trimmed[5..];
        let rest_trim = rest.trim_start();
        if rest_trim.starts_with('=') {
            (DatasetFilterMode::Where, rest_trim[1..].trim())
        } else if rest.is_empty()
            || rest.starts_with(|c: char| c.is_whitespace() || c == '(')
        {
            (DatasetFilterMode::Where, rest_trim)
        } else {
            (DatasetFilterMode::Auto, trimmed)
        }
    } else if bytes.get(..2).is_some_and(|s| s.eq_ignore_ascii_case(b"if")) {
        let rest = &trimmed[2..];
        if rest.is_empty()
            || rest.starts_with(|c: char| c.is_whitespace() || c == '(')
        {
            (DatasetFilterMode::If, rest.trim_start())
        } else {
            (DatasetFilterMode::Auto, trimmed)
        }
    } else {
        (DatasetFilterMode::Auto, trimmed)
    };
    let expr = strip_trailing_semicolons(body);
    if expr.is_empty() {
        return Err("请输入有效的 SAS 筛选条件".into());
    }
    if has_unquoted_semicolon(expr) {
        return Err("筛选条件只能包含一条 SAS 表达式（请移除多余的分号 ';'）".into());
    }
    Ok(Some(ParsedDatasetFilter {
        mode,
        expr: expr.to_string(),
    }))
}

pub(super) fn build_filtered_dataset_code(
    lib: &str,
    name: &str,
    use_if: bool,
    expr: &str,
    max_rows: u64,
) -> String {
    let clause = if use_if { "if" } else { "where" };
    let cap = max_rows.saturating_add(1);
    format!(
        "%let _si_n=%sysfunc(getoption(notes));\n\
         options nonotes;\n\
         data work._si_flt_tmp(drop=__saside_filter_n__);\n\
             set {lib}.{name}(obs=max);\n\
             {clause} ({expr});\n\
             __saside_filter_n__ + 1;\n\
             if __saside_filter_n__ > {cap} then stop;\n\
         run;\n\
         options &_si_n;\n\
         %symdel _si_n / nowarn;"
    )
}

pub(super) fn build_cleanup_filtered_dataset_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "proc datasets lib=work nolist;\n",
        "    delete _si_flt_tmp (memtype=data);\n",
        "quit;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

pub(super) fn build_dataset_page_code(
    lib: &str,
    name: &str,
    filter: Option<(bool, &str)>,
    offset: u64,
    limit: u64,
) -> String {
    match filter {
        None => {
            let firstobs = offset.saturating_add(1);
            let obs = offset.saturating_add(limit).saturating_add(1);
            format!(
                "%let _si_n=%sysfunc(getoption(notes));\n\
                 options nonotes;\n\
                 data work._si_pg_tmp;\n\
                     set {lib}.{name}(firstobs={firstobs} obs={obs});\n\
                 run;\n\
                 options &_si_n;\n\
                 %symdel _si_n / nowarn;"
            )
        }
        Some((use_if, expr)) => {
            let clause = if use_if { "if" } else { "where" };
            let cap = offset.saturating_add(limit).saturating_add(1);
            format!(
                "%let _si_n=%sysfunc(getoption(notes));\n\
                 options nonotes;\n\
                 data work._si_pg_tmp(drop=__saside_pg_n__);\n\
                     set {lib}.{name}(obs=max);\n\
                     {clause} ({expr});\n\
                     __saside_pg_n__ + 1;\n\
                     if __saside_pg_n__ > {offset} then output;\n\
                     if __saside_pg_n__ > {cap} then stop;\n\
                 run;\n\
                 options &_si_n;\n\
                 %symdel _si_n / nowarn;"
            )
        }
    }
}

pub(super) fn build_cleanup_page_dataset_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "proc datasets lib=work nolist;\n",
        "    delete _si_pg_tmp (memtype=data);\n",
        "quit;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

pub(super) fn extract_sas_error_message(log: &str) -> Option<String> {
    let errors: Vec<&str> = log
        .lines()
        .filter(|l| log::classify_line(l) == log::LogKind::Error)
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(3)
        .collect();
    (!errors.is_empty()).then(|| errors.join("\n"))
}

pub(super) fn is_where_unsupported_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("not supported in where")
        || (lower.contains("where clause")
            && (lower.contains("not supported") || lower.contains("not valid")))
        || (err.contains("WHERE 子句")
            && (err.contains("不支持") || err.contains("不受支持")))
        || (lower.contains("where 子句")
            && (err.contains("不支持") || err.contains("不受支持")))
}

/// 绑定现有 IOM 工作区，复用用户的库分配、WORK 和格式目录，不要求共享文件系统。
pub(super) fn read_dataset(
    workspace: &IDispatch,
    language: &IDispatch,
    lib: &str,
    name: &str,
    max_rows: u64,
    filter: Option<&str>,
) -> Result<DatasetPayload, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    let parsed_filter = parse_dataset_filter(filter.unwrap_or(""))?;
    let id = com::get_property(workspace, "UniqueIdentifier")?.as_bstr()
        .filter(|s| !s.is_empty()).ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(&keeper, "AddObject", &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)])?;
    let table = format!("{lib}.{name}");
    let result = match parsed_filter {
        None => read_iom_table(&id, &table, max_rows)
            .map_err(|e| format!("读取数据集 {table} 失败: {e}")),
        Some(parsed) => {
            let before = SessionState::prepare_before_run(language);
            let run_step = |use_if: bool| -> Result<(), String> {
                let code = build_filtered_dataset_code(lib, name, use_if, &parsed.expr, max_rows);
                let log = internal_log(language, &code)?;
                if let Some(err) = extract_sas_error_message(&log) {
                    return Err(err);
                }
                Ok(())
            };
            let restore = |before: &Result<SessionState, String>, err_log: &str| {
                if let Ok(state) = before {
                    let _ = state.restore_after_run(language, err_log, true, false);
                } else if let Ok(st) = SessionState::read(language, "")
                    && st.is_poisoned()
                {
                    let _ = SessionState::recover_to_default(language);
                }
            };
            let mut step_res = match parsed.mode {
                DatasetFilterMode::Auto | DatasetFilterMode::Where => run_step(false),
                DatasetFilterMode::If => run_step(true),
            };
            if parsed.mode == DatasetFilterMode::Auto
                && let Err(ref err) = step_res
                && is_where_unsupported_error(err)
            {
                restore(&before, err);
                step_res = run_step(true);
            }
            let err_log = step_res.as_ref().err().map_or("", String::as_str);
            restore(&before, err_log);
            match step_res {
                Err(err) => {
                    let _ = internal_log(language, build_cleanup_filtered_dataset_code());
                    Err(format!("筛选条件执行失败：{err}"))
                }
                Ok(()) => {
                    let read_res = read_iom_table(&id, "WORK._SI_FLT_TMP", max_rows)
                        .map_err(|e| format!("读取筛选结果 {table} 失败: {e}"));
                    let _ = internal_log(language, build_cleanup_filtered_dataset_code());
                    read_res
                }
            }
        }
    };
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result
}

pub(super) fn read_dataset_page(
    workspace: &IDispatch,
    language: &IDispatch,
    lib: &str,
    name: &str,
    filter: Option<&str>,
    offset: u64,
    limit: u64,
) -> Result<DatasetPagePayload, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    if limit == 0 {
        return Ok(DatasetPagePayload::default());
    }
    let parsed_filter = parse_dataset_filter(filter.unwrap_or(""))?;
    let id = com::get_property(workspace, "UniqueIdentifier")?
        .as_bstr()
        .filter(|s| !s.is_empty())
        .ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(
        &keeper,
        "AddObject",
        &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)],
    )?;

    let before = SessionState::prepare_before_run(language);
    let run_step = |filt: Option<(bool, &str)>| -> Result<(), String> {
        let code = build_dataset_page_code(lib, name, filt, offset, limit);
        let log = internal_log(language, &code)?;
        if let Some(err) = extract_sas_error_message(&log) {
            return Err(err);
        }
        Ok(())
    };
    let restore = |before: &Result<SessionState, String>, err_log: &str| {
        if let Ok(state) = before {
            let _ = state.restore_after_run(language, err_log, true, false);
        } else if let Ok(st) = SessionState::read(language, "")
            && st.is_poisoned()
        {
            let _ = SessionState::recover_to_default(language);
        }
    };

    let mut step_res = match &parsed_filter {
        None => run_step(None),
        Some(parsed) => match parsed.mode {
            DatasetFilterMode::Auto | DatasetFilterMode::Where => {
                run_step(Some((false, &parsed.expr)))
            }
            DatasetFilterMode::If => run_step(Some((true, &parsed.expr))),
        },
    };
    if let Some(ref parsed) = parsed_filter
        && parsed.mode == DatasetFilterMode::Auto
        && let Err(ref err) = step_res
        && is_where_unsupported_error(err)
    {
        restore(&before, err);
        step_res = run_step(Some((true, &parsed.expr)));
    }
    let err_log = step_res.as_ref().err().map_or("", String::as_str);
    restore(&before, err_log);

    let result = match step_res {
        Err(err) => {
            let _ = internal_log(language, build_cleanup_page_dataset_code());
            Err(format!("读取分页 {lib}.{name} (offset={offset}) 失败: {err}"))
        }
        Ok(()) => {
            let read_res = read_iom_table(&id, "WORK._SI_PG_TMP", limit)
                .map(|payload| DatasetPagePayload {
                    rows: payload.rows,
                    has_more: payload.truncated,
                    total_rows: None,
                })
                .map_err(|e| format!("读取分页 {lib}.{name} (offset={offset}) 失败: {e}"));
            let _ = internal_log(language, build_cleanup_page_dataset_code());
            read_res
        }
    };
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result
}

pub(super) fn read_iom_table(id: &str, table: &str, max_rows: u64) -> Result<DatasetPayload, String> {
    let connection = com::create_dispatch("ADODB.Connection")?;
    let source = format!("Provider=SAS.IOMProvider.1;SAS Workspace ID={id}");
    com::call_method(&connection, "Open", &[Var::bstr(&source)])
        .map_err(|e| format!("无法连接当前工作区，请检查 64 位 SAS IOM OLE DB 提供程序: {e}"))?;
    let result = read_formatted_table(&connection, table, max_rows);
    let _ = com::call_method(&connection, "Close", &[]);
    result
}

pub(super) fn read_formatted_table(
    connection: &IDispatch,
    table: &str,
    max_rows: u64,
) -> Result<DatasetPayload, String> {
    const AD_OPEN_FORWARD_ONLY: i32 = 0;
    const AD_LOCK_READ_ONLY: i32 = 1;
    const AD_CMD_TABLE_DIRECT: i32 = 512;
    let rs = com::create_dispatch("ADODB.Recordset")?;
    com::put_property(&rs, "ActiveConnection", Var::dispatch(connection))?;
    let props = com::get_property(&rs, "Properties")?.as_dispatch()?;
    let formats = com::call_method(&props, "Item", &[Var::bstr("SAS Formats")])?.as_dispatch()?;
    com::put_property(&formats, "Value", Var::bstr("_ALL_"))?;
    // Open 时再次传入连接会重置 SAS Formats，导致日期和自定义格式退回到原始值。
    com::call_method(&rs, "Open", &[
        Var::bstr(table), Var::missing(), Var::i4(AD_OPEN_FORWARD_ONLY),
        Var::i4(AD_LOCK_READ_ONLY), Var::i4(AD_CMD_TABLE_DIRECT),
    ])?;
    let result = read_recordset(&rs, max_rows);
    let _ = com::call_method(&rs, "Close", &[]);
    result
}

pub(super) fn read_recordset(rs: &IDispatch, max_rows: u64) -> Result<DatasetPayload, String> {
    let fields = com::get_property(rs, "Fields")?.as_dispatch()?;
    let count = com::get_property(&fields, "Count")?.as_i32()?;
    if count <= 0 {
        return Err("数据集没有可读取的变量".into());
    }
    let mut columns = Vec::with_capacity(count as usize);
    for i in 0..count {
        let field = com::call_method(&fields, "Item", &[Var::i4(i)])?.as_dispatch()?;
        columns.push(com::get_property(&field, "Name")?.as_bstr().ok_or("无法读取变量名")?);
    }
    // 宽表缩小批次；空表只返回列名，不对 EOF 调用 GetRows。
    let batch = (32_768 / columns.len()).clamp(1, 512);
    let limit = usize::try_from(max_rows).unwrap_or(usize::MAX);
    let mut rows = Vec::new();
    while rows.len() < limit && !com::get_property(rs, "EOF")?.as_bool()? {
        let n = batch.min(limit - rows.len());
        let page = com::call_method(rs, "GetRows", &[Var::i4(n as i32)])?;
        rows.extend(page.formatted_rows(columns.len(), n)?);
    }
    let truncated = rows.len() >= limit && !com::get_property(rs, "EOF")?.as_bool().unwrap_or(true);
    Ok(DatasetPayload { columns, rows, truncated })
}

pub(super) fn read_diff_metadata(
    language: &IDispatch,
    lib: &str,
    name: &str,
) -> Result<(crate::diff::DatasetMetadata, Vec<crate::diff::ColumnMeta>), String> {
    let lib_u = lib.to_ascii_uppercase();
    let name_u = name.to_ascii_uppercase();
    let tbl_body = format!(
        r#"
        set sashelp.vtable(obs=max keep=libname memname memtype memlabel nobs nvar obslen compress crdate modate);
        where memtype='DATA' and upcase(libname)='{lib_u}' and upcase(memname)='{name_u}';
        putlog '@SI:M|' nobs :best32. '|' nvar :best32. '|' obslen :best32. '|' compress;
        putlog '@SI:T|' crdate datetime20. '|' modate datetime20.;
        if not missing(memlabel) then putlog '@SI:L|' memlabel;"#
    );
    let mut meta = crate::diff::DatasetMetadata {
        name: format!("{lib_u}.{name_u}"),
        ..crate::diff::DatasetMetadata::default()
    };
    if let Ok(log) = metadata_log(language, &tbl_body) {
        if let Ok(rows) = metadata_rows(&log) {
            for row in rows {
                if let Some(rest) = row.strip_prefix("M|") {
                    let mut it = rest.split('|');
                    meta.row_count = it.next().and_then(|s| parse_uint(s).ok()).unwrap_or(0);
                    meta.column_count = it.next().and_then(|s| parse_uint(s).ok()).unwrap_or(0) as usize;
                    meta.row_length = it.next().and_then(|s| parse_uint(s).ok()).unwrap_or(0);
                    meta.compression = it.next().unwrap_or("").trim().to_string();
                } else if let Some(rest) = row.strip_prefix("T|") {
                    let mut it = rest.split('|');
                    meta.created = it.next().unwrap_or("").trim().to_string();
                    meta.modified = it.next().unwrap_or("").trim().to_string();
                } else if let Some(rest) = row.strip_prefix("L|") {
                    meta.label = rest.trim().to_string();
                }
            }
        }
    }

    let col_body = format!(
        r#"
        set sashelp.vcolumn(obs=max keep=libname memname memtype varnum name type length format label);
        where memtype='DATA' and upcase(libname)='{lib_u}' and upcase(memname)='{name_u}';
        putlog '@SI:C|' varnum :best32. '|' name '|' type '|' length :best32. '|' format '|' label;"#
    );
    let mut cols = Vec::new();
    let log = metadata_log(language, &col_body)?;
    for row in metadata_rows(&log)? {
        if let Some(rest) = row.strip_prefix("C|") {
            let parts: Vec<&str> = rest.splitn(6, '|').collect();
            if parts.len() < 5 {
                continue;
            }
            let varnum = parse_uint(parts[0]).unwrap_or(0) as usize;
            let col_name = parts[1].trim().to_string();
            let is_numeric = parts[2].trim().eq_ignore_ascii_case("num");
            let length = parse_uint(parts[3]).unwrap_or(0) as u32;
            let format = parts[4].trim().to_string();
            let label = parts.get(5).copied().unwrap_or("").trim().to_string();
            cols.push(crate::diff::ColumnMeta {
                name: col_name,
                is_numeric,
                length,
                label,
                format,
                varnum,
            });
        }
    }
    cols.sort_by_key(|c| c.varnum);
    if meta.column_count == 0 {
        meta.column_count = cols.len();
    }
    Ok((meta, cols))
}

pub(super) fn column_needs_sas_format(meta: &crate::diff::ColumnMeta) -> bool {
    !crate::diff::SasFormat::is_handled_builtin(meta.is_numeric, &meta.format)
}

pub(super) fn extract_formatted_diff_columns(
    variables: &[crate::diff::ColumnMeta],
    raw_row_count: usize,
    payload: Option<&DatasetPayload>,
) -> Vec<Option<Vec<Box<str>>>> {
    let mut out = vec![None; variables.len()];
    let Some(payload) = payload else {
        return out;
    };
    if payload.rows.len() != raw_row_count {
        return out;
    }
    for (c, meta) in variables.iter().enumerate() {
        if !column_needs_sas_format(meta) {
            continue;
        }
        let fc = if payload
            .columns
            .get(c)
            .is_some_and(|name| name.eq_ignore_ascii_case(&meta.name))
        {
            Some(c)
        } else {
            payload
                .columns
                .iter()
                .position(|name| name.eq_ignore_ascii_case(&meta.name))
        };
        let Some(fc) = fc else {
            continue;
        };
        let vals: Vec<Box<str>> = payload
            .rows
            .iter()
            .map(|row| row.get(fc).map(String::as_str).unwrap_or("").into())
            .collect();
        out[c] = Some(vals);
    }
    out
}

// 两种 QC 读取共用工作区注册和只读 ADO 游标。所有对象只在引擎 STA 线程上使用。
pub(super) fn with_diff_source<T>(workspace: &IDispatch, read: impl FnOnce(&str) -> Result<T, String>) -> Result<T, String> {
    let id = com::get_property(workspace, "UniqueIdentifier")?
        .as_bstr()
        .filter(|s| !s.is_empty())
        .ok_or("无法获取 SAS 工作区标识")?;
    let keeper = com::create_dispatch("SASObjectManager.ObjectKeeper")?;
    com::call_method(&keeper, "AddObject", &[Var::i4(1), Var::bstr(&id), Var::dispatch(workspace)])?;
    let result = read(&format!("Provider=SAS.IOMProvider.1;SAS Workspace ID={id}"));
    let _ = com::call_method(&keeper, "RemoveObject", &[Var::dispatch(workspace)]);
    result
}

pub(super) struct DiffAdo(IDispatch);

impl Drop for DiffAdo {
    fn drop(&mut self) {
        let _ = com::call_method(&self.0, "Close", &[]);
    }
}

pub(super) fn diff_connection(source: &str) -> Result<DiffAdo, String> {
    let connection = com::create_dispatch("ADODB.Connection")?;
    com::call_method(&connection, "Open", &[Var::bstr(source)])
        .map_err(|e| format!("无法连接当前工作区，请检查 64 位 SAS IOM OLE DB 提供程序: {e}"))?;
    Ok(DiffAdo(connection))
}

pub(super) fn diff_cell(cell: com::RawCell, is_numeric: bool) -> crate::diff::Cell {
    use crate::diff::Cell;
    match cell {
        com::RawCell::Number(v) => Cell::number(v),
        com::RawCell::Text(s) => Cell::Text(s.into_boxed_str()),
        com::RawCell::Missing if is_numeric => Cell::Missing(None),
        com::RawCell::Missing => Cell::Text("".into()),
    }
}

pub(super) fn read_diff_dataset(
    workspace: &IDispatch,
    language: &IDispatch,
    lib: &str,
    name: &str,
    max_rows: u64,
) -> Result<crate::diff::Dataset, String> {
    if !valid_sas_name(lib) || !valid_sas_name(name) {
        return Err(format!("无效的数据集名称: {lib}.{name}"));
    }
    let lib_u = lib.to_ascii_uppercase();
    let name_u = name.to_ascii_uppercase();
    let (metadata, var_meta) = read_diff_metadata(language, &lib_u, &name_u)?;
    let wants_sas_format = var_meta.iter().any(column_needs_sas_format);

    let table = format!("{lib_u}.{name_u}");
    let read_res = with_diff_source(workspace, |source| {
        let connection = diff_connection(source)?;
        let (col_names, rows, truncated) = read_raw_table(&connection.0, &table, max_rows)?;
        let formatted = if wants_sas_format && !rows.is_empty() {
            read_formatted_table(&connection.0, &table, max_rows).ok()
        } else {
            None
        };
        Ok((col_names, rows, truncated, formatted))
    });
    let (col_names, rows, truncated, formatted_payload) =
        read_res.map_err(|e| format!("读取数据集 {table} 失败: {e}"))?;

    let mut variables = Vec::with_capacity(col_names.len());
    let mut formats = Vec::with_capacity(col_names.len());
    for (idx, col_name) in col_names.iter().enumerate() {
        let meta = var_meta
            .iter()
            .find(|m| m.name.eq_ignore_ascii_case(col_name))
            .cloned()
            .unwrap_or_else(|| crate::diff::ColumnMeta {
                name: col_name.clone(),
                is_numeric: false,
                length: 0,
                label: String::new(),
                format: String::new(),
                varnum: idx + 1,
            });
        let fmt = if meta.is_numeric {
            crate::diff::SasFormat::parse_spec(&meta.format)
        } else {
            None
        };
        variables.push(meta);
        formats.push(fmt);
    }

    let mut columns: Vec<Vec<crate::diff::Cell>> = (0..col_names.len())
        .map(|_| Vec::with_capacity(rows.len()))
        .collect();
    let row_count = rows.len();
    for row in rows {
        for (c, cell) in row.into_iter().enumerate() {
            columns[c].push(diff_cell(cell, variables[c].is_numeric));
        }
    }

    let formatted_columns =
        extract_formatted_diff_columns(&variables, row_count, formatted_payload.as_ref());

    Ok(crate::diff::Dataset {
        lib: lib_u,
        name: name_u,
        metadata: Some(metadata),
        variables,
        names: col_names,
        formats,
        formatted_columns,
        columns,
        rows: row_count,
        truncated: truncated || formatted_payload.is_some_and(|p| p.truncated),
    })
}

// 达到上限后仍检查 EOF；恰好读完与还有下一行是不同的 QC 结论。
pub(super) fn read_diff_pages<T>(
    limit: usize,
    batch: usize,
    mut eof: impl FnMut() -> Result<bool, String>,
    mut read: impl FnMut(usize) -> Result<Vec<T>, String>,
) -> Result<(Vec<T>, bool), String> {
    let mut rows = Vec::new();
    while !eof()? {
        if rows.len() == limit {
            return Ok((rows, true));
        }
        let n = batch.min(limit - rows.len());
        let page = read(n)?;
        if page.is_empty() || page.len() > n {
            return Err("QC 读取返回了异常的行数".into());
        }
        rows.extend(page);
    }
    Ok((rows, false))
}

#[test]
pub(super) fn diff_read_limit_requires_an_actual_extra_row() {
    for total in [0, 49_999, 50_000, 50_001] {
        let pos = std::cell::Cell::new(0usize);
        let (rows, truncated) = read_diff_pages(50_000, 512, || Ok(pos.get() == total), |n| {
            let start = pos.get();
            pos.set((start + n).min(total));
            Ok((start..pos.get()).collect())
        }).unwrap();
        assert_eq!(rows.len(), total.min(50_000));
        assert_eq!(truncated, total > 50_000);
    }
    assert!(read_diff_pages::<usize>(1, 1, || Ok(false), |_| Ok(vec![])).is_err());
}

pub(super) fn open_raw_recordset(
    connection: &IDispatch,
    table: &str,
    mut inspect: impl FnMut(&IDispatch) -> Result<(), String>,
) -> Result<(DiffAdo, Vec<String>), String> {
    const AD_OPEN_FORWARD_ONLY: i32 = 0;
    const AD_LOCK_READ_ONLY: i32 = 1;
    const AD_CMD_TABLE_DIRECT: i32 = 512;
    let rs = com::create_dispatch("ADODB.Recordset")?;
    com::put_property(&rs, "ActiveConnection", Var::dispatch(connection))?;
    // 不设置 SAS Formats="_ALL_"，以获取数值列的精确 f64 原始值。
    com::call_method(
        &rs,
        "Open",
        &[
            Var::bstr(table),
            Var::missing(),
            Var::i4(AD_OPEN_FORWARD_ONLY),
            Var::i4(AD_LOCK_READ_ONLY),
            Var::i4(AD_CMD_TABLE_DIRECT),
        ],
    )?;
    let rs = DiffAdo(rs);
    let fields = com::get_property(&rs.0, "Fields")?.as_dispatch()?;
    let count = com::get_property(&fields, "Count")?.as_i32()?;
    if count <= 0 {
        return Err("数据集没有可读取的变量".into());
    }
    let mut columns = Vec::with_capacity(count as usize);
    for i in 0..count {
        let field = com::call_method(&fields, "Item", &[Var::i4(i)])?.as_dispatch()?;
        columns.push(com::get_property(&field, "Name")?.as_bstr().ok_or("无法读取变量名")?);
        inspect(&field)?;
    }
    Ok((rs, columns))
}

pub(super) fn raw_page(rs: &IDispatch, columns: usize, n: usize) -> Result<Vec<Vec<com::RawCell>>, String> {
    com::call_method(rs, "GetRows", &[Var::i4(n as i32)])?.raw_rows(columns, n)
}

pub(super) fn read_raw_table(
    connection: &IDispatch,
    table: &str,
    max_rows: u64,
) -> Result<(Vec<String>, Vec<Vec<com::RawCell>>, bool), String> {
    let (rs, columns) = open_raw_recordset(connection, table, |_| Ok(()))?;
    let batch = (32_768 / columns.len()).clamp(1, 512);
    let limit = usize::try_from(max_rows).unwrap_or(usize::MAX);
    let (rows, truncated) = read_diff_pages(
        limit, batch,
        || com::get_property(&rs.0, "EOF")?.as_bool(),
        |n| raw_page(&rs.0, columns.len(), n),
    )?;
    Ok((columns, rows, truncated))
}

// 每侧只保留当前页。只有明确的 EOF 才能结束，异常的空页不能当成读完。
pub(super) fn stream_diff_rows<'a>(
    numeric: &'a [bool],
    batch: usize,
    active: &'a std::sync::Weak<()>,
    mut eof: impl FnMut() -> Result<bool, String> + 'a,
    mut read: impl FnMut(usize) -> Result<Vec<Vec<com::RawCell>>, String> + 'a,
) -> impl Iterator<Item = Result<Vec<crate::diff::Cell>, String>> + 'a {
    let mut page = Vec::<Vec<com::RawCell>>::new().into_iter();
    let mut done = false;
    std::iter::from_fn(move || {
        if done { return None; }
        done = true;
        if active.strong_count() == 0 { return Some(Err("比较已取消".into())); }
        if page.len() == 0 {
            match eof() {
                Ok(true) => return None,
                Err(e) => return Some(Err(e)),
                Ok(false) => {}
            }
            if active.strong_count() == 0 { return Some(Err("比较已取消".into())); }
            page = match read(batch) {
                Ok(rows) if !rows.is_empty() && rows.len() <= batch => rows.into_iter(),
                Ok(_) => return Some(Err("QC 读取返回了异常的行数".into())),
                Err(e) => return Some(Err(e)),
            };
        }
        let row = page.next()?;
        if row.len() != numeric.len() { return Some(Err("QC 读取返回了异常的列数".into())); }
        done = false;
        Some(Ok(row.into_iter().zip(numeric).map(|(cell, &num)| diff_cell(cell, num)).collect()))
    })
}

pub(super) struct FullCursor {
    // 字段按声明顺序释放，先关游标，再关它自己的连接。
    rs: DiffAdo,
    _connection: DiffAdo,
    names: Vec<String>,
    numeric: Vec<bool>,
    batch: usize,
}

impl FullCursor {
    pub(super) fn open(source: &str, table: &str, active: &std::sync::Weak<()>) -> Result<Self, String> {
        if active.strong_count() == 0 { return Err("比较已取消".into()); }
        let connection = diff_connection(source)?;
        let mut numeric = Vec::new();
        let mut width = 0usize;
        let (rs, names) = open_raw_recordset(&connection.0, table, |field| {
            if active.strong_count() == 0 { return Err("比较已取消".into()); }
            // 用实际游标的 ADO DataTypeEnum 区分字符空值与数值缺失，不另跑 SAS 元数据程序。
            let is_num = match com::get_property(field, "Type")?.as_i32()? {
                8 | 129 | 130 | 200..=203 => false, // BSTR、Char、WChar 及长/变长文本
                2..=7 | 14 | 16..=21 | 131 | 133..=135 | 139 => true,
                t => return Err(format!("全量 QC 不支持该 ADO 列类型: {t}")),
            };
            numeric.push(is_num);
            width += if is_num { 8 } else {
                com::get_property(field, "DefinedSize")?.as_i32()?.max(1) as usize
            };
            Ok(())
        })?;
        let batch = (32_768 / names.len()).min(4 * 1024 * 1024 / width).clamp(1, 512);
        Ok(Self { rs, _connection: connection, names, numeric, batch })
    }

    pub(super) fn rows<'a>(&'a self, active: &'a std::sync::Weak<()>) -> impl Iterator<Item = Result<Vec<crate::diff::Cell>, String>> + 'a {
        stream_diff_rows(&self.numeric, self.batch, active,
            || {
                com::pump_messages();
                com::get_property(&self.rs.0, "EOF")?.as_bool()
            },
            |n| raw_page(&self.rs.0, self.names.len(), n),
        )
    }
}

pub(super) fn read_full_diff(
    workspace: &IDispatch,
    req: &crate::diff::CompareRequest,
    options: &FullOptions,
    seq: u64,
    events: &AsyncSender<EngineEvent>,
) -> Result<FullReport, String> {
    let active = &options.active;
    if active.strong_count() == 0 { return Err("比较已取消".into()); }
    for (lib, name) in [(&req.base_lib, &req.base_name), (&req.comp_lib, &req.comp_name)] {
        if !valid_sas_name(lib) || !valid_sas_name(name) {
            return Err(format!("无效的数据集名称: {lib}.{name}"));
        }
    }
    with_diff_source(workspace, |source| {
        let open = |table: String| FullCursor::open(source, &table.to_ascii_uppercase(), active)
            .map_err(|e| format!("读取数据集 {table} 失败: {e}"));
        let left = open(req.base_label())?;
        let right = open(req.comp_label())?;
        let mut last = Instant::now();
        compare_full(
            &left.names, &right.names, left.rows(active), right.rows(active),
            &req.keys, &options.hidden, req.tolerance,
            |left, right| {
                if active.strong_count() == 0 { return false; }
                if (left == 0 && right == 0) || last.elapsed() >= Duration::from_millis(150) {
                    last = Instant::now();
                    return events.send_blocking(EngineEvent::FullDiffProgress { seq, left, right }).is_ok();
                }
                true
            },
        ).map(|report| report.for_request(req))
    })
}

#[test]
pub(super) fn full_diff_stream_is_lazy_and_compares_past_quick_limit() {
    use std::cell::Cell;
    let job = Arc::new(());
    let active = Arc::downgrade(&job);
    let position = Cell::new(0usize);
    let total = 50_001;
    let mut rows = stream_diff_rows(&[true, false], 128, &active, || Ok(position.get() == total), |n| {
        let start = position.get();
        position.set((start + n.min(77)).min(total));
        Ok((start..position.get()).map(|i| vec![com::RawCell::Number(i as f64), com::RawCell::Missing]).collect())
    });
    assert_eq!(position.get(), 0);
    let first = rows.next().unwrap().unwrap();
    assert_eq!(position.get(), 77);
    assert_eq!(first[1], crate::diff::Cell::Text("".into()));
    let right = (0..total).map(|i| Ok(vec![
        crate::diff::Cell::number(if i == total - 1 { -1.0 } else { i as f64 }),
        crate::diff::Cell::Text("".into()),
    ]));
    let names = ["X".into(), "Y".into()];
    let report = compare_full(&names, &names, std::iter::once(Ok(first)).chain(rows), right,
        &[], &HashSet::new(), 0., |_, _| true).unwrap();
    assert_eq!(report.page(0).unwrap().len(), 1);
    assert!(report.page(0).unwrap()[0].contains("左行 50001"));
    assert_eq!(position.get(), total);
}

#[test]
pub(super) fn full_diff_stream_fails_closed_on_bad_pages_and_cancellation() {
    let job = Arc::new(());
    let active = Arc::downgrade(&job);
    for bad in [Ok(vec![]), Ok(vec![vec![], vec![]]), Ok(vec![vec![]]), Err("GetRows".into())] {
        let mut bad = Some(bad);
        let mut rows = stream_diff_rows(&[true], 1, &active, || Ok(false), |_| bad.take().unwrap());
        assert!(rows.next().unwrap().is_err());
        assert!(rows.next().is_none());
    }
    let mut rows = stream_diff_rows(&[true], 1, &active, || Err("EOF".into()), |_| panic!());
    assert_eq!(rows.next().unwrap().unwrap_err(), "EOF");
    let mut rows = stream_diff_rows(&[true], 2, &active, || Ok(false), |_| {
        Ok(vec![vec![com::RawCell::Missing], vec![com::RawCell::Number(5.)]])
    });
    assert_eq!(rows.next().unwrap().unwrap(), vec![crate::diff::Cell::Missing(None)]);
    drop(job);
    assert!(rows.next().unwrap().unwrap_err().contains("取消"));
    assert!(stream_diff_rows(&[true], 1, &active, || panic!(), |_| panic!()).next().unwrap().is_err());
}

// ---------- 快速出表（TFL / SOC-PT）数据集投影读取 ----------

const MAX_TFL_ROWS: u64 = 500_000;

pub(super) fn build_tfl_projection_code(
    lib: &str,
    name: &str,
    keep_cols: &[&str],
    filter: Option<(bool, &str)>,
) -> String {
    let keep = keep_cols.join(" ");
    match filter {
        None => format!(
            "%let _si_n=%sysfunc(getoption(notes));\n\
             options nonotes;\n\
             data work._si_tfl_tmp(keep={keep});\n\
                 set {lib}.{name}(obs=max keep={keep});\n\
             run;\n\
             options &_si_n;\n\
             %symdel _si_n / nowarn;"
        ),
        Some((use_if, expr)) => {
            let clause = if use_if { "if" } else { "where" };
            // 筛选表达式可能引用不在 keep 列表中的标记变量（如 SAFFL/TRTEMFL），
            // 因此 keep= 只能放在输出数据集上，不能放在 set 语句上。
            format!(
                "%let _si_n=%sysfunc(getoption(notes));\n\
                 options nonotes;\n\
                 data work._si_tfl_tmp(keep={keep});\n\
                     set {lib}.{name}(obs=max);\n\
                     {clause} ({expr});\n\
                 run;\n\
                 options &_si_n;\n\
                 %symdel _si_n / nowarn;"
            )
        }
    }
}

pub(super) fn build_cleanup_tfl_code() -> &'static str {
    concat!(
        "%let _si_n=%sysfunc(getoption(notes));\n",
        "options nonotes;\n",
        "proc datasets lib=work nolist;\n",
        "    delete _si_tfl_tmp (memtype=data);\n",
        "quit;\n",
        "options &_si_n;\n",
        "%symdel _si_n / nowarn;"
    )
}

fn dedup_cols_ci(cols: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for &c in cols {
        let trimmed = c.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing| existing.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn col_index_ci(columns: &[String], name: &str) -> Option<usize> {
    columns.iter().position(|c| c.eq_ignore_ascii_case(name))
}

fn read_tfl_projected_table(
    source: &str,
    language: &IDispatch,
    lib: &str,
    name: &str,
    keep_cols: &[String],
    filter: Option<&ParsedDatasetFilter>,
    need_raw: bool,
) -> Result<(DatasetPayload, Option<(Vec<String>, Vec<Vec<com::RawCell>>)>), String> {
    let keep_refs: Vec<&str> = keep_cols.iter().map(String::as_str).collect();
    let before = SessionState::prepare_before_run(language);
    let run_step = |filt: Option<(bool, &str)>| -> Result<(), String> {
        let code = build_tfl_projection_code(lib, name, &keep_refs, filt);
        let log = internal_log(language, &code)?;
        if let Some(err) = extract_sas_error_message(&log) {
            return Err(err);
        }
        Ok(())
    };
    let restore = |before: &Result<SessionState, String>, err_log: &str| {
        if let Ok(state) = before {
            let _ = state.restore_after_run(language, err_log, true, false);
        } else if let Ok(st) = SessionState::read(language, "")
            && st.is_poisoned()
        {
            let _ = SessionState::recover_to_default(language);
        }
    };

    let mut step_res = match filter {
        None => run_step(None),
        Some(parsed) => match parsed.mode {
            DatasetFilterMode::Auto | DatasetFilterMode::Where => {
                run_step(Some((false, &parsed.expr)))
            }
            DatasetFilterMode::If => run_step(Some((true, &parsed.expr))),
        },
    };
    if let Some(parsed) = filter
        && parsed.mode == DatasetFilterMode::Auto
        && let Err(ref err) = step_res
        && is_where_unsupported_error(err)
    {
        restore(&before, err);
        step_res = run_step(Some((true, &parsed.expr)));
    }
    let err_log = step_res.as_ref().err().map_or("", String::as_str);
    restore(&before, err_log);

    if let Err(err) = step_res {
        let _ = internal_log(language, build_cleanup_tfl_code());
        return Err(format!("读取 {lib}.{name} 失败：{err}"));
    }

    let read_res = (|| {
        let connection = diff_connection(source)?;
        let formatted = read_formatted_table(&connection.0, "WORK._SI_TFL_TMP", MAX_TFL_ROWS)?;
        let raw = if need_raw && !formatted.rows.is_empty() {
            read_raw_table(&connection.0, "WORK._SI_TFL_TMP", MAX_TFL_ROWS)
                .ok()
                .map(|(cols, rows, _)| (cols, rows))
        } else {
            None
        };
        Ok((formatted, raw))
    })();
    let _ = internal_log(language, build_cleanup_tfl_code());
    read_res.map_err(|e: String| format!("读取 {lib}.{name} 失败：{e}"))
}

fn raw_cell_to_f64(cell: Option<&com::RawCell>) -> Option<f64> {
    match cell {
        Some(com::RawCell::Number(v)) if v.is_finite() => Some(*v),
        _ => None,
    }
}

pub(super) fn read_socpt_data(
    workspace: &IDispatch,
    language: &IDispatch,
    req: &crate::tfl::socpt::SocPtFetchRequest,
) -> Result<crate::tfl::socpt::SocPtRawData, String> {
    use crate::tfl::socpt::{DenomRecord, EventRecord, SocPtRawData};

    for (label, name) in [
        ("分母逻辑库", req.denom_lib.as_str()),
        ("分母数据集", req.denom_ds.as_str()),
        ("分母受试者变量", req.denom_usubjid.as_str()),
        ("分母组别排序变量", req.denom_trt_num.as_str()),
        ("分母组别标签变量", req.denom_trt_label.as_str()),
        ("事件逻辑库", req.event_lib.as_str()),
        ("事件数据集", req.event_ds.as_str()),
        ("事件受试者变量", req.event_usubjid.as_str()),
        ("SOC 变量", req.event_soc.as_str()),
        ("PT 变量", req.event_pt.as_str()),
    ] {
        if !valid_sas_name(name) {
            return Err(format!("无效的{label}名称: {name}"));
        }
    }
    if let Some((ref tnum, ref tlbl)) = req.event_trt {
        if !valid_sas_name(tnum) || !valid_sas_name(tlbl) {
            return Err(format!("无效的事件表组别变量名: {tnum}, {tlbl}"));
        }
    }

    let denom_filter = parse_dataset_filter(req.denom_filter.as_deref().unwrap_or(""))?;
    let event_filter = parse_dataset_filter(req.event_filter.as_deref().unwrap_or(""))?;

    let denom_keep = dedup_cols_ci(&[
        &req.denom_usubjid,
        &req.denom_trt_num,
        &req.denom_trt_label,
    ]);
    let mut event_col_refs = vec![
        req.event_usubjid.as_str(),
        req.event_soc.as_str(),
        req.event_pt.as_str(),
    ];
    if let Some((ref tnum, ref tlbl)) = req.event_trt {
        event_col_refs.push(tnum.as_str());
        event_col_refs.push(tlbl.as_str());
    }
    let event_keep = dedup_cols_ci(&event_col_refs);

    with_diff_source(workspace, |source| {
        let (denom_fmt, denom_raw) = read_tfl_projected_table(
            source,
            language,
            &req.denom_lib.to_ascii_uppercase(),
            &req.denom_ds.to_ascii_uppercase(),
            &denom_keep,
            denom_filter.as_ref(),
            true,
        )?;
        let d_subj_ix = col_index_ci(&denom_fmt.columns, &req.denom_usubjid)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_usubjid))?;
        let d_num_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_num)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_num))?;
        let d_lbl_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_label)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_label))?;
        let d_raw_num_ix = denom_raw
            .as_ref()
            .and_then(|(cols, _)| col_index_ci(cols, &req.denom_trt_num));

        let mut denom = Vec::with_capacity(denom_fmt.rows.len());
        for (ri, row) in denom_fmt.rows.iter().enumerate() {
            let trt_num = denom_raw
                .as_ref()
                .zip(d_raw_num_ix)
                .and_then(|((_, rrows), ci)| rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci))));
            denom.push(DenomRecord {
                usubjid: row.get(d_subj_ix).cloned().unwrap_or_default(),
                trt_num,
                trt_num_text: row.get(d_num_ix).cloned().unwrap_or_default(),
                trt_label: row.get(d_lbl_ix).cloned().unwrap_or_default(),
            });
        }

        let (event_fmt, event_raw) = read_tfl_projected_table(
            source,
            language,
            &req.event_lib.to_ascii_uppercase(),
            &req.event_ds.to_ascii_uppercase(),
            &event_keep,
            event_filter.as_ref(),
            req.event_trt.is_some(),
        )?;
        let e_subj_ix = col_index_ci(&event_fmt.columns, &req.event_usubjid)
            .ok_or_else(|| format!("事件表缺少变量 {}", req.event_usubjid))?;
        let e_soc_ix = col_index_ci(&event_fmt.columns, &req.event_soc)
            .ok_or_else(|| format!("事件表缺少变量 {}", req.event_soc))?;
        let e_pt_ix = col_index_ci(&event_fmt.columns, &req.event_pt)
            .ok_or_else(|| format!("事件表缺少变量 {}", req.event_pt))?;
        let e_trt_ix = match &req.event_trt {
            Some((tnum, tlbl)) => Some((
                col_index_ci(&event_fmt.columns, tnum)
                    .ok_or_else(|| format!("事件表缺少变量 {tnum}"))?,
                col_index_ci(&event_fmt.columns, tlbl)
                    .ok_or_else(|| format!("事件表缺少变量 {tlbl}"))?,
                event_raw
                    .as_ref()
                    .and_then(|(cols, _)| col_index_ci(cols, tnum)),
            )),
            None => None,
        };

        let mut events = Vec::with_capacity(event_fmt.rows.len());
        for (ri, row) in event_fmt.rows.iter().enumerate() {
            let (trt_num, trt_num_text, trt_label) = match e_trt_ix {
                Some((ni, li, raw_ni)) => {
                    let tn = event_raw
                        .as_ref()
                        .zip(raw_ni)
                        .and_then(|((_, rrows), ci)| {
                            rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci)))
                        });
                    (
                        tn,
                        row.get(ni).cloned().unwrap_or_default(),
                        row.get(li).cloned().unwrap_or_default(),
                    )
                }
                None => (None, String::new(), String::new()),
            };
            events.push(EventRecord {
                usubjid: row.get(e_subj_ix).cloned().unwrap_or_default(),
                soc: row.get(e_soc_ix).cloned().unwrap_or_default(),
                pt: row.get(e_pt_ix).cloned().unwrap_or_default(),
                trt_num,
                trt_num_text,
                trt_label,
            });
        }

        Ok(SocPtRawData {
            denom,
            events,
            denom_truncated: denom_fmt.truncated,
            event_truncated: event_fmt.truncated,
        })
    })
}

pub(super) fn read_shift_data(
    workspace: &IDispatch,
    language: &IDispatch,
    req: &crate::tfl::shift::ShiftFetchRequest,
) -> Result<crate::tfl::shift::ShiftRawData, String> {
    use crate::tfl::shift::{ShiftRawData, ShiftRecord};
    use crate::tfl::socpt::DenomRecord;

    for (label, name) in [
        ("分母逻辑库", req.denom_lib.as_str()),
        ("分母数据集", req.denom_ds.as_str()),
        ("分母受试者变量", req.denom_usubjid.as_str()),
        ("分母组别排序变量", req.denom_trt_num.as_str()),
        ("分母组别标签变量", req.denom_trt_label.as_str()),
        ("检查逻辑库", req.data_lib.as_str()),
        ("检查数据集", req.data_ds.as_str()),
        ("检查受试者变量", req.data_usubjid.as_str()),
        ("参数变量", req.param_col.as_str()),
        ("基线分类变量", req.baseline_col.as_str()),
        ("基线后分类变量", req.post_col.as_str()),
    ] {
        if !valid_sas_name(name) {
            return Err(format!("无效的{label}名称: {name}"));
        }
    }
    for (label, opt) in [
        ("参数排序变量", req.param_order_col.as_deref()),
        ("访视变量", req.visit_col.as_deref()),
        ("访视排序变量", req.visit_order_col.as_deref()),
    ] {
        if let Some(name) = opt
            && !valid_sas_name(name)
        {
            return Err(format!("无效的{label}名称: {name}"));
        }
    }
    if let Some((ref tnum, ref tlbl)) = req.data_trt
        && (!valid_sas_name(tnum) || !valid_sas_name(tlbl))
    {
        return Err(format!("无效的检查表组别变量名: {tnum}, {tlbl}"));
    }

    let denom_filter = parse_dataset_filter(req.denom_filter.as_deref().unwrap_or(""))?;
    let data_filter = parse_dataset_filter(req.data_filter.as_deref().unwrap_or(""))?;

    let denom_keep = dedup_cols_ci(&[
        &req.denom_usubjid,
        &req.denom_trt_num,
        &req.denom_trt_label,
    ]);
    let mut data_col_refs = vec![
        req.data_usubjid.as_str(),
        req.param_col.as_str(),
        req.baseline_col.as_str(),
        req.post_col.as_str(),
    ];
    if let Some(ref c) = req.param_order_col {
        data_col_refs.push(c.as_str());
    }
    if let Some(ref c) = req.visit_col {
        data_col_refs.push(c.as_str());
    }
    if let Some(ref c) = req.visit_order_col {
        data_col_refs.push(c.as_str());
    }
    if let Some((ref tnum, ref tlbl)) = req.data_trt {
        data_col_refs.push(tnum.as_str());
        data_col_refs.push(tlbl.as_str());
    }
    let data_keep = dedup_cols_ci(&data_col_refs);
    let need_raw = req.param_order_col.is_some()
        || req.visit_order_col.is_some()
        || req.data_trt.is_some();

    with_diff_source(workspace, |source| {
        let (denom_fmt, denom_raw) = read_tfl_projected_table(
            source,
            language,
            &req.denom_lib.to_ascii_uppercase(),
            &req.denom_ds.to_ascii_uppercase(),
            &denom_keep,
            denom_filter.as_ref(),
            true,
        )?;
        let d_subj_ix = col_index_ci(&denom_fmt.columns, &req.denom_usubjid)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_usubjid))?;
        let d_num_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_num)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_num))?;
        let d_lbl_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_label)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_label))?;
        let d_raw_num_ix = denom_raw
            .as_ref()
            .and_then(|(cols, _)| col_index_ci(cols, &req.denom_trt_num));

        let mut denom = Vec::with_capacity(denom_fmt.rows.len());
        for (ri, row) in denom_fmt.rows.iter().enumerate() {
            let trt_num = denom_raw
                .as_ref()
                .zip(d_raw_num_ix)
                .and_then(|((_, rrows), ci)| rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci))));
            denom.push(DenomRecord {
                usubjid: row.get(d_subj_ix).cloned().unwrap_or_default(),
                trt_num,
                trt_num_text: row.get(d_num_ix).cloned().unwrap_or_default(),
                trt_label: row.get(d_lbl_ix).cloned().unwrap_or_default(),
            });
        }

        let (data_fmt, data_raw) = read_tfl_projected_table(
            source,
            language,
            &req.data_lib.to_ascii_uppercase(),
            &req.data_ds.to_ascii_uppercase(),
            &data_keep,
            data_filter.as_ref(),
            need_raw,
        )?;
        let subj_ix = col_index_ci(&data_fmt.columns, &req.data_usubjid)
            .ok_or_else(|| format!("检查表缺少变量 {}", req.data_usubjid))?;
        let param_ix = col_index_ci(&data_fmt.columns, &req.param_col)
            .ok_or_else(|| format!("检查表缺少变量 {}", req.param_col))?;
        let base_ix = col_index_ci(&data_fmt.columns, &req.baseline_col)
            .ok_or_else(|| format!("检查表缺少变量 {}", req.baseline_col))?;
        let post_ix = col_index_ci(&data_fmt.columns, &req.post_col)
            .ok_or_else(|| format!("检查表缺少变量 {}", req.post_col))?;
        let pnum_ix = match req.param_order_col.as_deref() {
            Some(name) => Some((
                col_index_ci(&data_fmt.columns, name)
                    .ok_or_else(|| format!("检查表缺少变量 {name}"))?,
                data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, name)),
            )),
            None => None,
        };
        let visit_ix = match req.visit_col.as_deref() {
            Some(name) => Some(
                col_index_ci(&data_fmt.columns, name)
                    .ok_or_else(|| format!("检查表缺少变量 {name}"))?,
            ),
            None => None,
        };
        let vnum_ix = match req.visit_order_col.as_deref() {
            Some(name) => Some((
                col_index_ci(&data_fmt.columns, name)
                    .ok_or_else(|| format!("检查表缺少变量 {name}"))?,
                data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, name)),
            )),
            None => None,
        };
        let trt_ix = match &req.data_trt {
            Some((tnum, tlbl)) => Some((
                col_index_ci(&data_fmt.columns, tnum)
                    .ok_or_else(|| format!("检查表缺少变量 {tnum}"))?,
                col_index_ci(&data_fmt.columns, tlbl)
                    .ok_or_else(|| format!("检查表缺少变量 {tlbl}"))?,
                data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, tnum)),
            )),
            None => None,
        };

        let mut records = Vec::with_capacity(data_fmt.rows.len());
        for (ri, row) in data_fmt.rows.iter().enumerate() {
            let (param_num, param_num_text) = match pnum_ix {
                Some((fi, rci)) => (
                    data_raw.as_ref().zip(rci).and_then(|((_, rrows), ci)| {
                        rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci)))
                    }),
                    row.get(fi).cloned().unwrap_or_default(),
                ),
                None => (None, String::new()),
            };
            let visit = visit_ix
                .and_then(|ci| row.get(ci).cloned())
                .unwrap_or_default();
            let (visit_num, visit_num_text) = match vnum_ix {
                Some((fi, rci)) => (
                    data_raw.as_ref().zip(rci).and_then(|((_, rrows), ci)| {
                        rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci)))
                    }),
                    row.get(fi).cloned().unwrap_or_default(),
                ),
                None => (None, String::new()),
            };
            let (trt_num, trt_num_text, trt_label) = match trt_ix {
                Some((ni, li, rci)) => (
                    data_raw.as_ref().zip(rci).and_then(|((_, rrows), ci)| {
                        rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci)))
                    }),
                    row.get(ni).cloned().unwrap_or_default(),
                    row.get(li).cloned().unwrap_or_default(),
                ),
                None => (None, String::new(), String::new()),
            };
            records.push(ShiftRecord {
                usubjid: row.get(subj_ix).cloned().unwrap_or_default(),
                param: row.get(param_ix).cloned().unwrap_or_default(),
                param_num,
                param_num_text,
                baseline: row.get(base_ix).cloned().unwrap_or_default(),
                post: row.get(post_ix).cloned().unwrap_or_default(),
                visit,
                visit_num,
                visit_num_text,
                trt_num,
                trt_num_text,
                trt_label,
            });
        }

        Ok(ShiftRawData {
            denom,
            records,
            denom_truncated: denom_fmt.truncated,
            data_truncated: data_fmt.truncated,
        })
    })
}

fn cell_to_opt_f64(
    raw_rows: Option<&(Vec<String>, Vec<Vec<com::RawCell>>)>,
    raw_col_ix: Option<usize>,
    fmt_text: &str,
    row_ix: usize,
) -> Option<f64> {
    raw_rows
        .zip(raw_col_ix)
        .and_then(|((_, rrows), ci)| rrows.get(row_ix).and_then(|r| raw_cell_to_f64(r.get(ci))))
        .or_else(|| {
            let t = fmt_text.trim();
            if t.is_empty() || t == "." {
                None
            } else {
                t.parse::<f64>().ok().filter(|v| v.is_finite())
            }
        })
}

pub(super) fn read_chg_base_data(
    workspace: &IDispatch,
    language: &IDispatch,
    req: &crate::tfl::chg_base::ChgBaseFetchRequest,
) -> Result<crate::tfl::chg_base::ChgBaseRawData, String> {
    use crate::tfl::chg_base::{ChgBaseRawData, ChgBaseRecord};
    use crate::tfl::socpt::DenomRecord;

    for (label, name) in [
        ("分母逻辑库", req.denom_lib.as_str()),
        ("分母数据集", req.denom_ds.as_str()),
        ("分母受试者变量", req.denom_usubjid.as_str()),
        ("分母组别排序变量", req.denom_trt_num.as_str()),
        ("分母组别标签变量", req.denom_trt_label.as_str()),
        ("分析逻辑库", req.data_lib.as_str()),
        ("分析数据集", req.data_ds.as_str()),
        ("分析受试者变量", req.data_usubjid.as_str()),
        ("参数变量", req.param_col.as_str()),
        ("实测值变量", req.aval_col.as_str()),
    ] {
        if !valid_sas_name(name) {
            return Err(format!("无效的{label}名称: {name}"));
        }
    }
    for (label, opt) in [
        ("参数排序变量", req.param_order_col.as_deref()),
        ("访视变量", req.visit_col.as_deref()),
        ("访视排序变量", req.visit_order_col.as_deref()),
        ("基线值变量", req.base_col.as_deref()),
        ("变化值变量", req.chg_col.as_deref()),
        ("百分比变化变量", req.pchg_col.as_deref()),
        ("基线标识变量", req.ablfl_col.as_deref()),
    ] {
        if let Some(name) = opt
            && !valid_sas_name(name)
        {
            return Err(format!("无效的{label}名称: {name}"));
        }
    }
    if req.chg_col.is_none() && req.base_col.is_none() {
        return Err("请至少选择「基线值变量 (BASE)」或「变化值变量 (CHG)」之一".into());
    }
    if let Some((ref tnum, ref tlbl)) = req.data_trt
        && (!valid_sas_name(tnum) || !valid_sas_name(tlbl))
    {
        return Err(format!("无效的分析表组别变量名: {tnum}, {tlbl}"));
    }

    let denom_filter = parse_dataset_filter(req.denom_filter.as_deref().unwrap_or(""))?;
    let data_filter = parse_dataset_filter(req.data_filter.as_deref().unwrap_or(""))?;

    let denom_keep = dedup_cols_ci(&[
        &req.denom_usubjid,
        &req.denom_trt_num,
        &req.denom_trt_label,
    ]);
    let mut data_col_refs = vec![
        req.data_usubjid.as_str(),
        req.param_col.as_str(),
        req.aval_col.as_str(),
    ];
    for opt in [
        req.param_order_col.as_deref(),
        req.visit_col.as_deref(),
        req.visit_order_col.as_deref(),
        req.base_col.as_deref(),
        req.chg_col.as_deref(),
        req.pchg_col.as_deref(),
        req.ablfl_col.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        data_col_refs.push(opt);
    }
    if let Some((ref tnum, ref tlbl)) = req.data_trt {
        data_col_refs.push(tnum.as_str());
        data_col_refs.push(tlbl.as_str());
    }
    let data_keep = dedup_cols_ci(&data_col_refs);

    with_diff_source(workspace, |source| {
        let (denom_fmt, denom_raw) = read_tfl_projected_table(
            source,
            language,
            &req.denom_lib.to_ascii_uppercase(),
            &req.denom_ds.to_ascii_uppercase(),
            &denom_keep,
            denom_filter.as_ref(),
            true,
        )?;
        let d_subj_ix = col_index_ci(&denom_fmt.columns, &req.denom_usubjid)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_usubjid))?;
        let d_num_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_num)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_num))?;
        let d_lbl_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_label)
            .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_label))?;
        let d_raw_num_ix = denom_raw
            .as_ref()
            .and_then(|(cols, _)| col_index_ci(cols, &req.denom_trt_num));

        let mut denom = Vec::with_capacity(denom_fmt.rows.len());
        for (ri, row) in denom_fmt.rows.iter().enumerate() {
            let trt_num = denom_raw
                .as_ref()
                .zip(d_raw_num_ix)
                .and_then(|((_, rrows), ci)| rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci))));
            denom.push(DenomRecord {
                usubjid: row.get(d_subj_ix).cloned().unwrap_or_default(),
                trt_num,
                trt_num_text: row.get(d_num_ix).cloned().unwrap_or_default(),
                trt_label: row.get(d_lbl_ix).cloned().unwrap_or_default(),
            });
        }

        let (data_fmt, data_raw) = read_tfl_projected_table(
            source,
            language,
            &req.data_lib.to_ascii_uppercase(),
            &req.data_ds.to_ascii_uppercase(),
            &data_keep,
            data_filter.as_ref(),
            true,
        )?;
        let opt_ix_pair = |opt: Option<&str>| -> Result<Option<(usize, Option<usize>)>, String> {
            match opt {
                Some(name) => Ok(Some((
                    col_index_ci(&data_fmt.columns, name)
                        .ok_or_else(|| format!("分析表缺少变量 {name}"))?,
                    data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, name)),
                ))),
                None => Ok(None),
            }
        };
        let subj_ix = col_index_ci(&data_fmt.columns, &req.data_usubjid)
            .ok_or_else(|| format!("分析表缺少变量 {}", req.data_usubjid))?;
        let param_ix = col_index_ci(&data_fmt.columns, &req.param_col)
            .ok_or_else(|| format!("分析表缺少变量 {}", req.param_col))?;
        let aval_ix = (
            col_index_ci(&data_fmt.columns, &req.aval_col)
                .ok_or_else(|| format!("分析表缺少变量 {}", req.aval_col))?,
            data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, &req.aval_col)),
        );
        let pnum_ix = opt_ix_pair(req.param_order_col.as_deref())?;
        let visit_ix = match req.visit_col.as_deref() {
            Some(name) => Some(
                col_index_ci(&data_fmt.columns, name)
                    .ok_or_else(|| format!("分析表缺少变量 {name}"))?,
            ),
            None => None,
        };
        let vnum_ix = opt_ix_pair(req.visit_order_col.as_deref())?;
        let base_ix = opt_ix_pair(req.base_col.as_deref())?;
        let chg_ix = opt_ix_pair(req.chg_col.as_deref())?;
        let pchg_ix = opt_ix_pair(req.pchg_col.as_deref())?;
        let ablfl_ix = match req.ablfl_col.as_deref() {
            Some(name) => Some(
                col_index_ci(&data_fmt.columns, name)
                    .ok_or_else(|| format!("分析表缺少变量 {name}"))?,
            ),
            None => None,
        };
        let trt_ix = match &req.data_trt {
            Some((tnum, tlbl)) => Some((
                col_index_ci(&data_fmt.columns, tnum)
                    .ok_or_else(|| format!("分析表缺少变量 {tnum}"))?,
                col_index_ci(&data_fmt.columns, tlbl)
                    .ok_or_else(|| format!("分析表缺少变量 {tlbl}"))?,
                data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, tnum)),
            )),
            None => None,
        };

        let mut records = Vec::with_capacity(data_fmt.rows.len());
        for (ri, row) in data_fmt.rows.iter().enumerate() {
            let (param_num, param_num_text) = match pnum_ix {
                Some((fi, rci)) => {
                    let txt = row.get(fi).cloned().unwrap_or_default();
                    let num = cell_to_opt_f64(data_raw.as_ref(), rci, &txt, ri);
                    (num, txt)
                }
                None => (None, String::new()),
            };
            let visit = visit_ix
                .and_then(|ci| row.get(ci).cloned())
                .unwrap_or_default();
            let (visit_num, visit_num_text) = match vnum_ix {
                Some((fi, rci)) => {
                    let txt = row.get(fi).cloned().unwrap_or_default();
                    let num = cell_to_opt_f64(data_raw.as_ref(), rci, &txt, ri);
                    (num, txt)
                }
                None => (None, String::new()),
            };
            let aval = cell_to_opt_f64(
                data_raw.as_ref(),
                aval_ix.1,
                row.get(aval_ix.0).map(String::as_str).unwrap_or(""),
                ri,
            );
            let base = base_ix.and_then(|(fi, rci)| {
                cell_to_opt_f64(data_raw.as_ref(), rci, row.get(fi).map(String::as_str).unwrap_or(""), ri)
            });
            let chg = chg_ix.and_then(|(fi, rci)| {
                cell_to_opt_f64(data_raw.as_ref(), rci, row.get(fi).map(String::as_str).unwrap_or(""), ri)
            });
            let pchg = pchg_ix.and_then(|(fi, rci)| {
                cell_to_opt_f64(data_raw.as_ref(), rci, row.get(fi).map(String::as_str).unwrap_or(""), ri)
            });
            let ablfl = ablfl_ix
                .and_then(|ci| row.get(ci).cloned())
                .unwrap_or_default();
            let (trt_num, trt_num_text, trt_label) = match trt_ix {
                Some((ni, li, rci)) => {
                    let txt = row.get(ni).cloned().unwrap_or_default();
                    let tn = cell_to_opt_f64(data_raw.as_ref(), rci, &txt, ri);
                    (tn, txt, row.get(li).cloned().unwrap_or_default())
                }
                None => (None, String::new(), String::new()),
            };
            records.push(ChgBaseRecord {
                usubjid: row.get(subj_ix).cloned().unwrap_or_default(),
                param: row.get(param_ix).cloned().unwrap_or_default(),
                param_num,
                param_num_text,
                visit,
                visit_num,
                visit_num_text,
                aval,
                base,
                chg,
                pchg,
                ablfl,
                trt_num,
                trt_num_text,
                trt_label,
            });
        }

        Ok(ChgBaseRawData {
            denom,
            records,
            denom_truncated: denom_fmt.truncated,
            data_truncated: data_fmt.truncated,
        })
    })
}

pub(super) fn read_baseline_data(
    workspace: &IDispatch,
    language: &IDispatch,
    req: &crate::tfl::baseline::BaselineFetchRequest,
) -> Result<crate::tfl::baseline::BaselineRawData, String> {
    use crate::tfl::baseline::{BaselineCell, BaselineRawData, BaselineRecord};
    use crate::tfl::socpt::DenomRecord;

    for (label, name) in [
        ("分母逻辑库", req.denom_lib.as_str()),
        ("分母数据集", req.denom_ds.as_str()),
        ("分母受试者变量", req.denom_usubjid.as_str()),
        ("分母组别排序变量", req.denom_trt_num.as_str()),
        ("分母组别标签变量", req.denom_trt_label.as_str()),
    ] {
        if !valid_sas_name(name) {
            return Err(format!("无效的{label}名称: {name}"));
        }
    }
    if req.vars.is_empty() {
        return Err("请至少选择一个基线特征变量".into());
    }
    for v in &req.vars {
        if !valid_sas_name(v) {
            return Err(format!("无效的基线变量名: {v}"));
        }
    }
    if let Some(ref src) = req.data_source {
        for (label, name) in [
            ("基线逻辑库", src.data_lib.as_str()),
            ("基线数据集", src.data_ds.as_str()),
            ("基线受试者变量", src.data_usubjid.as_str()),
        ] {
            if !valid_sas_name(name) {
                return Err(format!("无效的{label}名称: {name}"));
            }
        }
        if let Some((ref tnum, ref tlbl)) = src.data_trt
            && (!valid_sas_name(tnum) || !valid_sas_name(tlbl))
        {
            return Err(format!("无效的基线表组别变量名: {tnum}, {tlbl}"));
        }
    }

    let denom_filter = parse_dataset_filter(req.denom_filter.as_deref().unwrap_or(""))?;
    let var_refs: Vec<&str> = req.vars.iter().map(String::as_str).collect();
    let var_names = dedup_cols_ci(&var_refs);

    with_diff_source(workspace, |source| match &req.data_source {
        None => {
            // 与分母表相同：合并为单次投影读取。
            let mut keep_refs = vec![
                req.denom_usubjid.as_str(),
                req.denom_trt_num.as_str(),
                req.denom_trt_label.as_str(),
            ];
            for v in &var_names {
                keep_refs.push(v.as_str());
            }
            let keep = dedup_cols_ci(&keep_refs);
            let (fmt, raw) = read_tfl_projected_table(
                source,
                language,
                &req.denom_lib.to_ascii_uppercase(),
                &req.denom_ds.to_ascii_uppercase(),
                &keep,
                denom_filter.as_ref(),
                true,
            )?;
            let d_subj_ix = col_index_ci(&fmt.columns, &req.denom_usubjid)
                .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_usubjid))?;
            let d_num_ix = col_index_ci(&fmt.columns, &req.denom_trt_num)
                .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_num))?;
            let d_lbl_ix = col_index_ci(&fmt.columns, &req.denom_trt_label)
                .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_label))?;
            let d_raw_num_ix = raw
                .as_ref()
                .and_then(|(cols, _)| col_index_ci(cols, &req.denom_trt_num));
            let var_ixs: Vec<(usize, Option<usize>)> = var_names
                .iter()
                .map(|vn| {
                    Ok((
                        col_index_ci(&fmt.columns, vn)
                            .ok_or_else(|| format!("数据集缺少变量 {vn}"))?,
                        raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, vn)),
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;

            let mut denom = Vec::with_capacity(fmt.rows.len());
            let mut records = Vec::with_capacity(fmt.rows.len());
            for (ri, row) in fmt.rows.iter().enumerate() {
                let subj = row.get(d_subj_ix).cloned().unwrap_or_default();
                let trt_num_text = row.get(d_num_ix).cloned().unwrap_or_default();
                let trt_num = cell_to_opt_f64(raw.as_ref(), d_raw_num_ix, &trt_num_text, ri);
                let trt_label = row.get(d_lbl_ix).cloned().unwrap_or_default();
                denom.push(DenomRecord {
                    usubjid: subj.clone(),
                    trt_num,
                    trt_num_text: trt_num_text.clone(),
                    trt_label: trt_label.clone(),
                });
                let values = var_ixs
                    .iter()
                    .map(|&(fi, rci)| {
                        let text = row.get(fi).cloned().unwrap_or_default();
                        let num = raw
                            .as_ref()
                            .zip(rci)
                            .and_then(|((_, rrows), ci)| {
                                rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci)))
                            });
                        BaselineCell { num, text }
                    })
                    .collect();
                records.push(BaselineRecord {
                    usubjid: subj,
                    trt_num,
                    trt_num_text,
                    trt_label,
                    values,
                });
            }

            Ok(BaselineRawData {
                denom,
                var_names,
                records,
                denom_truncated: fmt.truncated,
                data_truncated: fmt.truncated,
            })
        }
        Some(src) => {
            let data_filter = parse_dataset_filter(src.data_filter.as_deref().unwrap_or(""))?;
            let denom_keep = dedup_cols_ci(&[
                &req.denom_usubjid,
                &req.denom_trt_num,
                &req.denom_trt_label,
            ]);
            let (denom_fmt, denom_raw) = read_tfl_projected_table(
                source,
                language,
                &req.denom_lib.to_ascii_uppercase(),
                &req.denom_ds.to_ascii_uppercase(),
                &denom_keep,
                denom_filter.as_ref(),
                true,
            )?;
            let d_subj_ix = col_index_ci(&denom_fmt.columns, &req.denom_usubjid)
                .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_usubjid))?;
            let d_num_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_num)
                .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_num))?;
            let d_lbl_ix = col_index_ci(&denom_fmt.columns, &req.denom_trt_label)
                .ok_or_else(|| format!("分母表缺少变量 {}", req.denom_trt_label))?;
            let d_raw_num_ix = denom_raw
                .as_ref()
                .and_then(|(cols, _)| col_index_ci(cols, &req.denom_trt_num));

            let mut denom = Vec::with_capacity(denom_fmt.rows.len());
            for (ri, row) in denom_fmt.rows.iter().enumerate() {
                let trt_num_text = row.get(d_num_ix).cloned().unwrap_or_default();
                let trt_num = cell_to_opt_f64(denom_raw.as_ref(), d_raw_num_ix, &trt_num_text, ri);
                denom.push(DenomRecord {
                    usubjid: row.get(d_subj_ix).cloned().unwrap_or_default(),
                    trt_num,
                    trt_num_text,
                    trt_label: row.get(d_lbl_ix).cloned().unwrap_or_default(),
                });
            }

            let mut data_keep_refs = vec![src.data_usubjid.as_str()];
            if let Some((ref tnum, ref tlbl)) = src.data_trt {
                data_keep_refs.push(tnum.as_str());
                data_keep_refs.push(tlbl.as_str());
            }
            for v in &var_names {
                data_keep_refs.push(v.as_str());
            }
            let data_keep = dedup_cols_ci(&data_keep_refs);
            let (data_fmt, data_raw) = read_tfl_projected_table(
                source,
                language,
                &src.data_lib.to_ascii_uppercase(),
                &src.data_ds.to_ascii_uppercase(),
                &data_keep,
                data_filter.as_ref(),
                true,
            )?;
            let subj_ix = col_index_ci(&data_fmt.columns, &src.data_usubjid)
                .ok_or_else(|| format!("基线表缺少变量 {}", src.data_usubjid))?;
            let trt_ix = match &src.data_trt {
                Some((tnum, tlbl)) => Some((
                    col_index_ci(&data_fmt.columns, tnum)
                        .ok_or_else(|| format!("基线表缺少变量 {tnum}"))?,
                    col_index_ci(&data_fmt.columns, tlbl)
                        .ok_or_else(|| format!("基线表缺少变量 {tlbl}"))?,
                    data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, tnum)),
                )),
                None => None,
            };
            let var_ixs: Vec<(usize, Option<usize>)> = var_names
                .iter()
                .map(|vn| {
                    Ok((
                        col_index_ci(&data_fmt.columns, vn)
                            .ok_or_else(|| format!("基线表缺少变量 {vn}"))?,
                        data_raw.as_ref().and_then(|(cols, _)| col_index_ci(cols, vn)),
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;

            let mut records = Vec::with_capacity(data_fmt.rows.len());
            for (ri, row) in data_fmt.rows.iter().enumerate() {
                let (trt_num, trt_num_text, trt_label) = match trt_ix {
                    Some((ni, li, rci)) => {
                        let txt = row.get(ni).cloned().unwrap_or_default();
                        let tn = cell_to_opt_f64(data_raw.as_ref(), rci, &txt, ri);
                        (tn, txt, row.get(li).cloned().unwrap_or_default())
                    }
                    None => (None, String::new(), String::new()),
                };
                let values = var_ixs
                    .iter()
                    .map(|&(fi, rci)| {
                        let text = row.get(fi).cloned().unwrap_or_default();
                        let num = data_raw
                            .as_ref()
                            .zip(rci)
                            .and_then(|((_, rrows), ci)| {
                                rrows.get(ri).and_then(|r| raw_cell_to_f64(r.get(ci)))
                            });
                        BaselineCell { num, text }
                    })
                    .collect();
                records.push(BaselineRecord {
                    usubjid: row.get(subj_ix).cloned().unwrap_or_default(),
                    trt_num,
                    trt_num_text,
                    trt_label,
                    values,
                });
            }

            Ok(BaselineRawData {
                denom,
                var_names,
                records,
                denom_truncated: denom_fmt.truncated,
                data_truncated: data_fmt.truncated,
            })
        }
    })
}

