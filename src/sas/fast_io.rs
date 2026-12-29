//! 远程 IOM 慢盘读写加速辅助：
//! 1. 提取当前 SAS 代码中只读引用的外部逻辑库与输入表（用于一键预热到服务器高速盘）。
//! 2. 透明暂存 ODS 输出（`RTF`/`PDF`/`Excel`/`HTML`）：提交副本中先写到服务器 `WORK` 高速目录，
//!    `ods ... close;` 后用 `fcopy` 整文件回传至原始慢盘路径，不修改源文件。
//! 3. 解析回传日志映射与 `sashelp.vlibnam` 逻辑库物理路径。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ops::Range;

pub const FAST_LOG_BEGIN: &str = "__SASIDE_FAST_BEGIN__";
pub const FAST_LOG_END: &str = "__SASIDE_FAST_END__";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedOdsCode {
    pub code: String,
    pub staged_count: usize,
}

#[derive(Clone, Debug)]
struct Tok {
    start: usize,
    end: usize,
    kind: TokKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokKind {
    Word,
    String,
    Punct,
}

fn lex_code(code: &str) -> Vec<Tok> {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut prev_sig = b';';

    while i < len {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b >= 0x80 {
            let ch = code[i..].chars().next().unwrap_or('\u{FFFD}');
            if ch != '\u{feff}' && !ch.is_whitespace() {
                prev_sig = b;
            }
            i += ch.len_utf8();
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = if i + 1 < len { i + 2 } else { len };
            continue;
        }
        if b == b'%' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            continue;
        }
        if b == b'*' && prev_sig == b';' {
            i += 1;
            while i < len && bytes[i] != b';' {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            prev_sig = b';';
            continue;
        }
        if b == b'\'' || b == b'"' {
            let q = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == q {
                    if i + 1 < len && bytes[i + 1] == q {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push(Tok {
                start,
                end: i,
                kind: TokKind::String,
            });
            prev_sig = q;
            continue;
        }
        if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'&' | b'.' | b'%') {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'_' | b'&' | b'.'))
            {
                i += 1;
            }
            let word = &code[start..i];
            out.push(Tok {
                start,
                end: i,
                kind: TokKind::Word,
            });
            let lower = word.to_ascii_lowercase();
            if prev_sig == b';'
                && matches!(
                    lower.as_str(),
                    "cards" | "datalines" | "cards4" | "datalines4" | "lines" | "lines4"
                )
            {
                let mut j = i;
                while j < len && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < len && bytes[j] == b';' {
                    let is_four = lower.ends_with('4');
                    out.push(Tok {
                        start: j,
                        end: j + 1,
                        kind: TokKind::Punct,
                    });
                    j += 1;
                    let term = if is_four { ";;;;" } else { ";" };
                    let mut pos = j;
                    let mut found = len;
                    while pos < len {
                        let line_end = code[pos..].find('\n').map_or(len, |r| pos + r);
                        let line_trim = code[pos..line_end].trim();
                        if line_trim == term || (!is_four && line_trim.starts_with(';')) {
                            found = line_end;
                            break;
                        }
                        pos = (line_end + 1).min(len);
                    }
                    i = found;
                    prev_sig = b';';
                    continue;
                }
            }
            prev_sig = b'a';
            continue;
        }
        out.push(Tok {
            start: i,
            end: i + 1,
            kind: TokKind::Punct,
        });
        prev_sig = b;
        i += 1;
    }
    out
}

fn tok_str<'a>(code: &'a str, t: &Tok) -> &'a str {
    &code[t.start..t.end]
}

fn is_valid_sas_ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn split_qualified_ds(raw: &str) -> Option<(String, String)> {
    let (lib, ds) = raw.trim().split_once('.')?;
    if !is_valid_sas_ident(lib) || !is_valid_sas_ident(ds) {
        return None;
    }
    Some((lib.to_ascii_uppercase(), ds.to_ascii_uppercase()))
}

fn is_excluded_cache_lib(lib_up: &str) -> bool {
    matches!(lib_up, "WORK" | "SASHELP" | "SASUSER") || lib_up.starts_with("MAPS")
}

struct Stmt<'a> {
    toks: &'a [Tok],
    end_byte: usize,
}

fn split_stmts<'a>(code: &str, toks: &'a [Tok]) -> Vec<Stmt<'a>> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for (i, t) in toks.iter().enumerate() {
        if t.kind == TokKind::Punct && tok_str(code, t) == ";" {
            if i > start {
                out.push(Stmt {
                    toks: &toks[start..i],
                    end_byte: t.end,
                });
            }
            start = i + 1;
        }
    }
    if start < toks.len() {
        out.push(Stmt {
            toks: &toks[start..],
            end_byte: toks.last().map_or(code.len(), |t| t.end),
        });
    }
    out
}

/// 提取脚本中只读引用的外部逻辑库及其输入数据集。
/// 排除 `WORK`/`SASHELP`/`SASUSER`/`MAPS*` 以及脚本内任何被写入的逻辑库。
pub fn extract_readonly_input_tables(code: &str) -> Vec<(String, Vec<String>)> {
    let toks = lex_code(code);
    let stmts = split_stmts(code, &toks);
    let mut written_libs: HashSet<String> = HashSet::new();
    let mut reads: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut cur_proc = String::new();

    for stmt in &stmts {
        let s = stmt.toks;
        if s.is_empty() {
            continue;
        }
        let first = tok_str(code, &s[0]).to_ascii_lowercase();
        if first == "proc" && s.len() >= 2 && s[1].kind == TokKind::Word {
            cur_proc = tok_str(code, &s[1]).to_ascii_lowercase();
        } else if first == "data" && s.get(1).is_none_or(|t| tok_str(code, t) != "=") {
            cur_proc.clear();
            let mut depth = 0usize;
            for t in &s[1..] {
                let txt = tok_str(code, t);
                if txt == "(" {
                    depth += 1;
                } else if txt == ")" {
                    depth = depth.saturating_sub(1);
                } else if txt == "/" && depth == 0 {
                    break;
                } else if depth == 0 && t.kind == TokKind::Word {
                    if let Some((lib, _)) = split_qualified_ds(txt) {
                        written_libs.insert(lib);
                    }
                }
            }
        } else if matches!(first.as_str(), "run" | "quit") {
            cur_proc.clear();
        }

        // 扫描数据集选项（out=/dupout=/data=/base=/compare=/comp=/cntlin=/cntlout=）
        let mut i = 0usize;
        while i + 2 < s.len() {
            if s[i].kind == TokKind::Word
                && tok_str(code, &s[i + 1]) == "="
                && s[i + 2].kind == TokKind::Word
            {
                let opt = tok_str(code, &s[i]).to_ascii_lowercase();
                if let Some((lib, ds)) = split_qualified_ds(tok_str(code, &s[i + 2])) {
                    match opt.as_str() {
                        "out" | "dupout" | "dupsout" | "uniqueout" | "outstat" | "outest"
                        | "outsurv" | "outp" | "cntlout" => {
                            written_libs.insert(lib);
                        }
                        "base" if cur_proc == "append" => {
                            written_libs.insert(lib);
                        }
                        "data" | "base" | "compare" | "comp" | "cntlin" => {
                            reads.entry(lib).or_default().insert(ds);
                        }
                        _ => {}
                    }
                }
            }
            i += 1;
        }

        // DATA 步 / SQL 写语句
        if first == "modify" && s.len() >= 2 && s[1].kind == TokKind::Word {
            if let Some((lib, _)) = split_qualified_ds(tok_str(code, &s[1])) {
                written_libs.insert(lib);
            }
        } else if matches!(first.as_str(), "update" | "insert" | "delete" | "drop" | "alter")
            && s.len() >= 2
        {
            let target_idx = if matches!(tok_str(code, &s[1]).to_ascii_lowercase().as_str(), "into" | "from" | "table" | "view") {
                2
            } else {
                1
            };
            if let Some(t) = s.get(target_idx).filter(|t| t.kind == TokKind::Word) {
                if let Some((lib, _)) = split_qualified_ds(tok_str(code, t)) {
                    written_libs.insert(lib);
                }
            }
        } else if first == "create"
            && s.len() >= 3
            && matches!(tok_str(code, &s[1]).to_ascii_lowercase().as_str(), "table" | "view")
            && s[2].kind == TokKind::Word
        {
            if let Some((lib, _)) = split_qualified_ds(tok_str(code, &s[2])) {
                written_libs.insert(lib);
            }
        }

        // 读取语句：SET / MERGE
        if matches!(first.as_str(), "set" | "merge") {
            let mut depth = 0usize;
            for t in &s[1..] {
                let txt = tok_str(code, t);
                if txt == "(" {
                    depth += 1;
                } else if txt == ")" {
                    depth = depth.saturating_sub(1);
                } else if depth == 0 && t.kind == TokKind::Word {
                    if let Some((lib, ds)) = split_qualified_ds(txt) {
                        reads.entry(lib).or_default().insert(ds);
                    }
                }
            }
        }

        // SQL 读取子句：FROM / JOIN
        let mut j = 0usize;
        while j + 1 < s.len() {
            if s[j].kind == TokKind::Word && s[j + 1].kind == TokKind::Word {
                let kw = tok_str(code, &s[j]).to_ascii_lowercase();
                if matches!(kw.as_str(), "from" | "join") && first != "delete" {
                    if let Some((lib, ds)) = split_qualified_ds(tok_str(code, &s[j + 1])) {
                        reads.entry(lib).or_default().insert(ds);
                    }
                }
            }
            j += 1;
        }
    }

    reads
        .into_iter()
        .filter(|(lib, tbls)| !is_excluded_cache_lib(lib) && !written_libs.contains(lib) && !tbls.is_empty())
        .map(|(lib, tbls)| (lib, tbls.into_iter().collect()))
        .collect()
}

fn fast_ods_helper_macros() -> &'static str {
    concat!(
        "/* __SASIDE_FAST_BEGIN__ */\n",
        "%macro _saside_fast_make_path(id=, ext=);\n",
        "    %global _si_fast_&id;\n",
        "    %local _w _sep;\n",
        "    %let _w = %sysfunc(pathname(work));\n",
        "    %if %index(&_w, \\) > 0 %then %let _sep = \\;\n",
        "    %else %let _sep = /;\n",
        "    %let _si_fast_&id = &_w.&_sep._saside_out_&id..&ext.;\n",
        "%mend _saside_fast_make_path;\n",
        "%macro _saside_fast_flush(id=);\n",
        "    %local _oldnotes _rc;\n",
        "    %let _oldnotes = %sysfunc(getoption(notes));\n",
        "    options nonotes;\n",
        "    %let _rc = -1;\n",
        "    %if %sysfunc(fileexist(\"&&_si_fast_&id\")) %then %do;\n",
        "        filename _si_src \"&&_si_fast_&id\" recfm=n;\n",
        "        filename _si_dst \"&&_si_orig_&id\" recfm=n;\n",
        "        data _null_;\n",
        "            rc = fcopy('_si_src', '_si_dst');\n",
        "            call symputx('_rc', rc, 'L');\n",
        "        run;\n",
        "        filename _si_src clear;\n",
        "        filename _si_dst clear;\n",
        "    %end;\n",
        "    options &_oldnotes;\n",
        "    %if &_rc = 0 %then %do;\n",
        "        %put NOTE: [SASIDE 高速输出] 已回传: &&_si_fast_&id.. -> &&_si_orig_&id.;\n",
        "    %end;\n",
        "    %else %do;\n",
        "        %put WARNING: [SASIDE 高速输出] 回传失败 (rc=&_rc.): &&_si_orig_&id..（暂存文件: &&_si_fast_&id..）;\n",
        "    %end;\n",
        "    %symdel _si_orig_&id _si_fast_&id / nowarn;\n",
        "%mend _saside_fast_flush;\n",
        "/* __SASIDE_FAST_END__ */\n",
    )
}

fn infer_ods_ext(dest: &str, quoted_orig: &str) -> &'static str {
    let inner = if quoted_orig.len() >= 2 {
        &quoted_orig[1..quoted_orig.len() - 1]
    } else {
        quoted_orig
    };
    let lower = inner.to_ascii_lowercase();
    for ext in ["rtf", "pdf", "xlsx", "xls", "html", "htm"] {
        if lower.ends_with(&format!(".{ext}")) {
            return ext;
        }
    }
    match dest {
        "rtf" => "rtf",
        "pdf" => "pdf",
        "excel" => "xlsx",
        "html" | "html5" => "html",
        _ => "out",
    }
}

struct OpenOds {
    id: usize,
    dest: String,
    open_start: usize,
    file_val_span: Range<usize>,
    quoted_orig: String,
    ext: &'static str,
    close_end: Option<usize>,
}

/// 在提交副本中将成对开关的 `ODS RTF/PDF/Excel/HTML file='...'` 改写为先写服务器 `WORK` 目录，
/// 并在对应的 `ods ... close;` 后通过 `fcopy` 整文件回传至原始慢盘路径。
pub fn stage_ods_outputs(code: &str) -> StagedOdsCode {
    let toks = lex_code(code);
    let stmts = split_stmts(code, &toks);
    let mut opens: Vec<OpenOds> = Vec::new();
    let mut next_id = 1usize;

    for stmt in &stmts {
        let s = stmt.toks;
        if s.len() < 3 || !tok_str(code, &s[0]).eq_ignore_ascii_case("ods") {
            continue;
        }
        let dest = tok_str(code, &s[1]).to_ascii_lowercase();
        if dest == "_all_" || dest == "all" {
            if s.iter()
                .skip(2)
                .any(|t| tok_str(code, t).eq_ignore_ascii_case("close"))
            {
                for o in &mut opens {
                    if o.close_end.is_none() {
                        o.close_end = Some(stmt.end_byte);
                    }
                }
            }
            continue;
        }
        if !matches!(dest.as_str(), "rtf" | "pdf" | "excel" | "html" | "html5") {
            continue;
        }
        if s.iter()
            .skip(2)
            .any(|t| tok_str(code, t).eq_ignore_ascii_case("close"))
        {
            if let Some(o) = opens
                .iter_mut()
                .rev()
                .find(|o| o.dest == dest && o.close_end.is_none())
            {
                o.close_end = Some(stmt.end_byte);
            }
            continue;
        }
        let mut i = 2usize;
        while i + 2 < s.len() {
            if s[i].kind == TokKind::Word
                && matches!(
                    tok_str(code, &s[i]).to_ascii_lowercase().as_str(),
                    "file" | "body"
                )
                && tok_str(code, &s[i + 1]) == "="
                && s[i + 2].kind == TokKind::String
            {
                let quoted = tok_str(code, &s[i + 2]);
                let ext = infer_ods_ext(&dest, quoted);
                opens.push(OpenOds {
                    id: next_id,
                    dest: dest.clone(),
                    open_start: s[0].start,
                    file_val_span: s[i + 2].start..s[i + 2].end,
                    quoted_orig: quoted.to_string(),
                    ext,
                    close_end: None,
                });
                next_id += 1;
                break;
            }
            i += 1;
        }
    }

    let matched: Vec<OpenOds> = opens.into_iter().filter(|o| o.close_end.is_some()).collect();
    if matched.is_empty() {
        return StagedOdsCode {
            code: code.to_string(),
            staged_count: 0,
        };
    }

    // 收集非重叠字节编辑：(replace_start, replace_end, replacement)
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for o in &matched {
        let id = o.id;
        edits.push((
            o.open_start,
            o.open_start,
            format!(
                "/* {FAST_LOG_BEGIN} */\n\
                 %let _si_orig_{id} = %sysfunc(dequote({}));\n\
                 %_saside_fast_make_path(id={id}, ext={});\n\
                 /* {FAST_LOG_END} */\n",
                o.quoted_orig, o.ext
            ),
        ));
        edits.push((
            o.file_val_span.start,
            o.file_val_span.end,
            format!("\"&_si_fast_{id}\""),
        ));
        if let Some(close_end) = o.close_end {
            edits.push((
                close_end,
                close_end,
                format!(
                    "\n/* {FAST_LOG_BEGIN} */\n\
                     %_saside_fast_flush(id={id});\n\
                     /* {FAST_LOG_END} */\n"
                ),
            ));
        }
    }

    edits.sort_by_key(|(s, e, _)| (*s, *e));
    let mut out = String::with_capacity(code.len() + 1200 + matched.len() * 160);
    out.push_str(fast_ods_helper_macros());
    let mut cursor = if code.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    for (s, e, rep) in edits {
        let cs = s.clamp(cursor, code.len());
        let ce = e.clamp(cs, code.len());
        out.push_str(&code[cursor..cs]);
        out.push_str(&rep);
        cursor = ce;
    }
    out.push_str(&code[cursor..]);

    StagedOdsCode {
        code: out,
        staged_count: matched.len(),
    }
}

/// 从运行日志中解析 `[SASIDE 高速输出] 已回传: <fast_path> -> <orig_path>` 映射。
/// 支持 SAS 在 80 列处硬折行的续行拼接。
pub fn parse_fast_flush_mappings(run_log: &str) -> Vec<(String, String)> {
    const MARKER: &str = "[SASIDE 高速输出] 已回传:";
    let mut joined: Vec<String> = Vec::new();
    let mut current: Option<String> = None;

    for raw in run_log.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = line.trim_start();
        let is_note = trimmed.to_ascii_uppercase().starts_with("NOTE:");
        let is_stmt = {
            let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
            digits > 0
                && digits < trimmed.len()
                && trimmed.as_bytes()[digits].is_ascii_whitespace()
        };
        if is_note {
            if let Some(prev) = current.take() {
                joined.push(prev);
            }
            if trimmed.contains(MARKER) {
                current = Some(trimmed.to_string());
            }
        } else if let Some(buf) = current.as_mut() {
            if trimmed.is_empty()
                || is_stmt
                || trimmed.starts_with("WARNING:")
                || trimmed.starts_with("ERROR")
                || trimmed.starts_with("/*")
            {
                joined.push(current.take().unwrap());
            } else {
                buf.push_str(trimmed);
            }
        }
    }
    if let Some(last) = current.take() {
        joined.push(last);
    }

    let mut out = Vec::new();
    for line in joined {
        let Some((_, rest)) = line.split_once(MARKER) else {
            continue;
        };
        let Some((fast, orig)) = rest.split_once("->") else {
            continue;
        };
        let fast = fast.trim();
        let orig = orig.trim();
        if !fast.is_empty() && !orig.is_empty() {
            out.push((fast.to_string(), orig.to_string()));
        }
    }
    out
}

/// 解析 `sashelp.vlibnam` 返回的逻辑库引擎与物理路径列表（`@SI:P|engine|level|path`）。
pub fn parse_lib_meta_rows(rows: &[&str]) -> Option<(String, Vec<String>)> {
    let mut engine = String::new();
    let mut paths: Vec<(i32, String)> = Vec::new();
    for row in rows {
        let Some(rest) = row.strip_prefix("P|") else {
            continue;
        };
        let mut fields = rest.splitn(3, '|');
        let eng = fields.next().unwrap_or("").trim();
        let lvl = fields.next().unwrap_or("0").trim().parse::<i32>().unwrap_or(0);
        let path = fields.next().unwrap_or("").trim();
        if engine.is_empty() && !eng.is_empty() {
            engine = eng.to_ascii_uppercase();
        }
        if !path.is_empty() {
            paths.push((lvl, path.to_string()));
        }
    }
    if paths.is_empty() {
        return None;
    }
    paths.sort_by_key(|(lvl, _)| *lvl);
    let mut deduped = Vec::new();
    for (_, p) in paths {
        if !deduped.iter().any(|x: &String| x.eq_ignore_ascii_case(&p)) {
            deduped.push(p);
        }
    }
    Some((engine, deduped))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_readonly_external_input_tables() {
        let src = concat!(
            "\u{feff}/* ignore set fake.tbl; */\n",
            "data work.dm1;\n",
            "  merge raw.dm sdtm.sv(keep=usubjid);\n",
            "  set sashelp.class;\n",
            "run;\n",
            "data outlib.final;\n",
            "  set work.dm1 raw.ae;\n",
            "run;\n",
            "proc sql;\n",
            "  create table work.q as select * from raw.lb a left join sdtm.se b on a.id=b.id;\n",
            "quit;\n",
            "proc compare base=raw.dm compare=outlib.final; run;\n",
            "proc append base=applib.all data=raw.vs; run;\n",
        );
        let got = extract_readonly_input_tables(src);
        assert_eq!(
            got,
            vec![
                (
                    "RAW".to_string(),
                    vec!["AE".to_string(), "DM".to_string(), "LB".to_string(), "VS".to_string()]
                ),
                ("SDTM".to_string(), vec!["SE".to_string(), "SV".to_string()]),
            ]
        );
    }

    #[test]
    fn stages_paired_ods_outputs_and_skips_fileref_or_unclosed() {
        let src = concat!(
            "\u{feff}/* ods rtf file='ignore.rtf'; ods rtf close; */\n",
            "ods rtf file='\\\\srv\\share\\report.rtf' style=journal;\n",
            "ods pdf file=\"&outdir./t1.pdf\";\n",
            "ods html file=myref;\n",
            "ods excel file='C:\\unclosed.xlsx';\n",
            "proc print data=sashelp.class; run;\n",
            "ods rtf close;\n",
            "ods pdf close;\n",
        );
        let staged = stage_ods_outputs(src);
        assert_eq!(staged.staged_count, 2);
        assert!(!staged.code.contains('\u{feff}'));
        assert!(staged.code.contains("%macro _saside_fast_make_path("));
        assert!(staged.code.contains("%macro _saside_fast_flush("));
        assert!(staged.code.contains("%let _si_orig_1 = %sysfunc(dequote('\\\\srv\\share\\report.rtf'));"));
        assert!(staged.code.contains("ods rtf file=\"&_si_fast_1\" style=journal;"));
        assert!(staged.code.contains("%_saside_fast_flush(id=1);"));
        assert!(staged.code.contains("ods pdf file=\"&_si_fast_2\";"));
        assert!(staged.code.contains("%_saside_fast_flush(id=2);"));
        assert!(staged.code.contains("ods html file=myref;"));
        assert!(staged.code.contains("ods excel file='C:\\unclosed.xlsx';"));
    }

    #[test]
    fn parses_fast_flush_mappings_including_wrapped_lines() {
        let log = concat!(
            "NOTE: [SASIDE 高速输出] 已回传: C:\\saswork\\_saside_out_1.rtf -> \n",
            "\\\\server\\very\\long\\share\\path\\report.rtf\n",
            "1 run;\n",
        );
        let got = parse_fast_flush_mappings(log);
        assert_eq!(
            got,
            vec![(
                r"C:\saswork\_saside_out_1.rtf".to_string(),
                r"\\server\very\long\share\path\report.rtf".to_string()
            )]
        );
    }

    #[test]
    fn parses_vlibnam_meta_rows_ordered_by_level() {
        let rows = [
            "P|v9|1|\\\\nas\\orig_b",
            "P|V9|0|\\\\nas\\orig_a",
            "P|V9|2|\\\\nas\\orig_a",
        ];
        let (eng, paths) = parse_lib_meta_rows(&rows).unwrap();
        assert_eq!(eng, "V9");
        assert_eq!(paths, vec![r"\\nas\orig_a", r"\\nas\orig_b"]);
    }
}
