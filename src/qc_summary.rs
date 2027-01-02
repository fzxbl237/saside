//! QC 比较结果汇总、程序关联归并与安全 UTF-8 CSV 导出（不依赖 GPUI）。

use std::io::Write as _;
use std::path::Path;

use crate::diff::engine::{FullReportMetrics, QuickDiffMetrics};

pub const QC_HISTORY_LIMIT: usize = 1_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QcOrigin {
    pub workspace_epoch: u64,
    pub session_epoch: u64,
    pub batch: Option<u64>,
    pub ordinal: Option<usize>,
    /// 仅存工作区相对路径；手工比较或无法确认来源时保持 `None`。
    pub program_display: Option<String>,
}

impl QcOrigin {
    pub fn manual(workspace_epoch: u64, session_epoch: u64) -> Self {
        Self {
            workspace_epoch,
            session_epoch,
            batch: None,
            ordinal: None,
            program_display: None,
        }
    }

    pub fn is_linked_to_batch(&self, batch: u64, ordinal: usize) -> bool {
        self.batch == Some(batch) && self.ordinal == Some(ordinal)
    }

    pub fn origin_label(&self) -> &'static str {
        if self.batch.is_some() && self.ordinal.is_some() {
            "批次关联"
        } else if self.program_display.is_some() {
            "程序关联"
        } else {
            "手工比较"
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QcCompareMode {
    Quick,
    Full,
}

impl QcCompareMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Quick => "快速",
            Self::Full => "全量",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QcTaskStatus {
    Running,
    PartialWithDiffs,
    PartialNoDiffs,
    RawValuesEqual,
    DiffsFound,
    NoCommonColumns,
    Cancelled,
    Failed,
    Stale,
}

impl QcTaskStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "比较中",
            Self::PartialWithDiffs => "部分范围，已发现差异",
            Self::PartialNoDiffs => "部分范围，未发现差异",
            Self::RawValuesEqual => "所选列原始值无差异",
            Self::DiffsFound => "发现差异",
            Self::NoCommonColumns => "无公共可比列",
            Self::Cancelled => "已取消",
            Self::Failed => "失败",
            Self::Stale => "已过期",
        }
    }
}

#[derive(Clone, Debug)]
pub enum QcEvent {
    Started {
        seq: u64,
        left_table: String,
        right_table: String,
        mode: QcCompareMode,
        keys: Vec<String>,
        tolerance: f64,
        hidden_columns: Vec<String>,
    },
    QuickCompleted {
        seq: u64,
        left_table: String,
        right_table: String,
        metrics: QuickDiffMetrics,
    },
    FullCompleted {
        seq: u64,
        left_table: String,
        right_table: String,
        metrics: FullReportMetrics,
    },
    Cancelled {
        seq: u64,
    },
    Failed {
        seq: u64,
        error: String,
    },
    MarkedStale {
        seq: u64,
    },
}

#[derive(Clone, Debug)]
pub struct QcTaskRecord {
    pub seq: u64,
    pub tab_nav_id: u64,
    pub origin: QcOrigin,
    pub left_table: String,
    pub right_table: String,
    pub mode: QcCompareMode,
    pub keys: Vec<String>,
    pub tolerance: f64,
    pub hidden_columns: Vec<String>,
    pub scope_text: String,
    pub diff_count: Option<usize>,
    pub changed_cells: Option<usize>,
    pub left_only_rows: Option<usize>,
    pub right_only_rows: Option<usize>,
    pub left_only_cols: Option<usize>,
    pub right_only_cols: Option<usize>,
    pub status: QcTaskStatus,
    pub detail: String,
}

fn ensure_record<'a>(
    records: &'a mut Vec<QcTaskRecord>,
    seq: u64,
    tab_nav_id: u64,
    origin: &QcOrigin,
    left_table: String,
    right_table: String,
    mode: QcCompareMode,
) -> &'a mut QcTaskRecord {
    if let Some(pos) = records.iter().position(|r| {
        r.seq == seq
            && r.origin.workspace_epoch == origin.workspace_epoch
            && r.origin.session_epoch == origin.session_epoch
    }) {
        return &mut records[pos];
    }
    records.insert(
        0,
        QcTaskRecord {
            seq,
            tab_nav_id,
            origin: origin.clone(),
            left_table,
            right_table,
            mode,
            keys: Vec::new(),
            tolerance: 0.0,
            hidden_columns: Vec::new(),
            scope_text: String::new(),
            diff_count: None,
            changed_cells: None,
            left_only_rows: None,
            right_only_rows: None,
            left_only_cols: None,
            right_only_cols: None,
            status: QcTaskStatus::Running,
            detail: String::new(),
        },
    );
    records.truncate(QC_HISTORY_LIMIT);
    &mut records[0]
}

fn format_quick_scope(metrics: &QuickDiffMetrics) -> String {
    if metrics.left_truncated || metrics.right_truncated {
        format!(
            "左表前 {} 行 / 右表前 {} 行（已截断）",
            metrics.left_rows, metrics.right_rows
        )
    } else {
        format!("完整读取（左 {} 行 / 右 {} 行）", metrics.left_rows, metrics.right_rows)
    }
}

fn format_col_diff_detail(left_only_cols: usize, right_only_cols: usize, base: &str) -> String {
    let mut parts = Vec::new();
    if !base.is_empty() {
        parts.push(base.to_string());
    }
    if left_only_cols > 0 {
        parts.push(format!("左表独有 {left_only_cols} 列"));
    }
    if right_only_cols > 0 {
        parts.push(format!("右表独有 {right_only_cols} 列"));
    }
    parts.join("；")
}

pub fn apply_qc_event(
    records: &mut Vec<QcTaskRecord>,
    tab_nav_id: u64,
    origin: &QcOrigin,
    event: QcEvent,
) {
    match event {
        QcEvent::Started {
            seq,
            left_table,
            right_table,
            mode,
            keys,
            tolerance,
            hidden_columns,
        } => {
            let rec = ensure_record(records, seq, tab_nav_id, origin, left_table.clone(), right_table.clone(), mode);
            rec.tab_nav_id = tab_nav_id;
            rec.origin = origin.clone();
            rec.left_table = left_table;
            rec.right_table = right_table;
            rec.mode = mode;
            rec.keys = keys;
            rec.tolerance = tolerance;
            rec.hidden_columns = hidden_columns;
            rec.scope_text = if mode == QcCompareMode::Full {
                "全量（读取中）".to_string()
            } else {
                "快速（读取中）".to_string()
            };
            rec.diff_count = None;
            rec.changed_cells = None;
            rec.left_only_rows = None;
            rec.right_only_rows = None;
            rec.left_only_cols = None;
            rec.right_only_cols = None;
            rec.status = QcTaskStatus::Running;
            rec.detail.clear();
        }
        QcEvent::QuickCompleted {
            seq,
            left_table,
            right_table,
            metrics,
        } => {
            let rec = ensure_record(
                records,
                seq,
                tab_nav_id,
                origin,
                left_table.clone(),
                right_table.clone(),
                QcCompareMode::Quick,
            );
            rec.left_table = left_table;
            rec.right_table = right_table;
            rec.mode = QcCompareMode::Quick;
            rec.keys = metrics.keys.clone();
            rec.tolerance = metrics.tolerance;
            rec.hidden_columns = metrics.hidden_columns.clone();
            rec.scope_text = format_quick_scope(&metrics);
            rec.diff_count = Some(metrics.diff_total);
            rec.changed_cells = Some(metrics.changed_cells);
            rec.left_only_rows = Some(metrics.left_only_rows);
            rec.right_only_rows = Some(metrics.right_only_rows);
            rec.left_only_cols = Some(metrics.left_only_cols);
            rec.right_only_cols = Some(metrics.right_only_cols);
            let truncated = metrics.left_truncated || metrics.right_truncated;
            rec.status = if !metrics.has_visible_shared_columns {
                QcTaskStatus::NoCommonColumns
            } else if truncated {
                if metrics.diff_total > 0 {
                    QcTaskStatus::PartialWithDiffs
                } else {
                    QcTaskStatus::PartialNoDiffs
                }
            } else if metrics.diff_total > 0 {
                QcTaskStatus::DiffsFound
            } else {
                QcTaskStatus::RawValuesEqual
            };
            let base = if !metrics.has_visible_shared_columns {
                "所有共有列均已隐藏或无同名列"
            } else if rec.status == QcTaskStatus::RawValuesEqual {
                "仅比较所选列原始值，不含格式/标签/类型"
            } else if truncated {
                "快速模式已截断，不代表完整数据集"
            } else {
                ""
            };
            rec.detail = format_col_diff_detail(metrics.left_only_cols, metrics.right_only_cols, base);
        }
        QcEvent::FullCompleted {
            seq,
            left_table,
            right_table,
            metrics,
        } => {
            let rec = ensure_record(
                records,
                seq,
                tab_nav_id,
                origin,
                left_table.clone(),
                right_table.clone(),
                QcCompareMode::Full,
            );
            rec.left_table = left_table;
            rec.right_table = right_table;
            rec.mode = QcCompareMode::Full;
            rec.keys = metrics.keys.clone();
            rec.tolerance = metrics.tolerance;
            rec.hidden_columns = metrics.hidden_columns.clone();
            rec.scope_text = format!("全量（左 {} 行 / 右 {} 行）", metrics.left_rows, metrics.right_rows);
            rec.diff_count = Some(metrics.diff_total);
            rec.changed_cells = Some(metrics.changed_cells);
            rec.left_only_rows = Some(metrics.left_only_rows);
            rec.right_only_rows = Some(metrics.right_only_rows);
            rec.left_only_cols = Some(metrics.left_only_cols);
            rec.right_only_cols = Some(metrics.right_only_cols);
            rec.status = if metrics.common_visible_cols == 0 {
                QcTaskStatus::NoCommonColumns
            } else if metrics.diff_total > 0 {
                QcTaskStatus::DiffsFound
            } else {
                QcTaskStatus::RawValuesEqual
            };
            let base = if metrics.common_visible_cols == 0 {
                "所有共有列均已隐藏或无同名列"
            } else if rec.status == QcTaskStatus::RawValuesEqual {
                "仅比较所选列原始值，不含格式/标签/类型"
            } else {
                ""
            };
            rec.detail = format_col_diff_detail(metrics.left_only_cols, metrics.right_only_cols, base);
        }
        QcEvent::Cancelled { seq } => {
            if let Some(rec) = records.iter_mut().find(|r| {
                r.seq == seq
                    && r.origin.workspace_epoch == origin.workspace_epoch
                    && r.origin.session_epoch == origin.session_epoch
            }) {
                rec.status = QcTaskStatus::Cancelled;
                rec.detail = "比较被取消，无通过结论".to_string();
            }
        }
        QcEvent::Failed { seq, error } => {
            if let Some(rec) = records.iter_mut().find(|r| {
                r.seq == seq
                    && r.origin.workspace_epoch == origin.workspace_epoch
                    && r.origin.session_epoch == origin.session_epoch
            }) {
                rec.status = QcTaskStatus::Failed;
                rec.detail = error;
            }
        }
        QcEvent::MarkedStale { seq } => {
            if let Some(rec) = records.iter_mut().find(|r| {
                r.seq == seq
                    && r.origin.workspace_epoch == origin.workspace_epoch
                    && r.origin.session_epoch == origin.session_epoch
            }) {
                rec.status = QcTaskStatus::Stale;
                rec.detail = "比较参数已变更，结果已过期".to_string();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QcRollupKind {
    Unlinked,
    AllRawValuesEqual,
    PartialNoDiffs,
    Incomplete,
    HasDiffs,
    Failed,
    Stale,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProgramQcRollup {
    pub kind: QcRollupKind,
    pub total_tasks: usize,
    pub label: String,
}

pub fn summarize_program_qc(
    records: &[QcTaskRecord],
    workspace_epoch: u64,
    session_epoch: u64,
    batch: u64,
    ordinal: usize,
) -> ProgramQcRollup {
    let matched: Vec<&QcTaskRecord> = records
        .iter()
        .filter(|r| {
            r.origin.workspace_epoch == workspace_epoch
                && r.origin.session_epoch == session_epoch
                && r.origin.is_linked_to_batch(batch, ordinal)
        })
        .collect();
    let total = matched.len();
    if total == 0 {
        return ProgramQcRollup {
            kind: QcRollupKind::Unlinked,
            total_tasks: 0,
            label: "未关联".to_string(),
        };
    }
    let mut equal = 0usize;
    let mut partial_no_diff = 0usize;
    let mut partial_with_diff = 0usize;
    let mut diffs_found = 0usize;
    let mut total_diff_sum = 0usize;
    let mut failed = 0usize;
    let mut cancelled = 0usize;
    let mut running = 0usize;
    let mut no_common = 0usize;
    let mut stale = 0usize;

    for rec in &matched {
        match rec.status {
            QcTaskStatus::RawValuesEqual => equal += 1,
            QcTaskStatus::PartialNoDiffs => partial_no_diff += 1,
            QcTaskStatus::PartialWithDiffs => {
                partial_with_diff += 1;
                total_diff_sum += rec.diff_count.unwrap_or(0);
            }
            QcTaskStatus::DiffsFound => {
                diffs_found += 1;
                total_diff_sum += rec.diff_count.unwrap_or(0);
            }
            QcTaskStatus::Failed => failed += 1,
            QcTaskStatus::Cancelled => cancelled += 1,
            QcTaskStatus::Running => running += 1,
            QcTaskStatus::NoCommonColumns => no_common += 1,
            QcTaskStatus::Stale => stale += 1,
        }
    }

    if stale == total {
        return ProgramQcRollup {
            kind: QcRollupKind::Stale,
            total_tasks: total,
            label: format!("结果已过期（{total} 项）"),
        };
    }
    if diffs_found + partial_with_diff > 0 {
        let diff_tasks = diffs_found + partial_with_diff;
        let label = if partial_with_diff > 0 && diffs_found == 0 {
            format!("部分范围有差异（{diff_tasks}/{total} 项，共 {total_diff_sum} 处）")
        } else {
            format!("发现差异（{diff_tasks}/{total} 项，共 {total_diff_sum} 处）")
        };
        return ProgramQcRollup {
            kind: QcRollupKind::HasDiffs,
            total_tasks: total,
            label,
        };
    }
    if failed > 0 {
        return ProgramQcRollup {
            kind: QcRollupKind::Failed,
            total_tasks: total,
            label: format!("比较失败（{failed}/{total} 项）"),
        };
    }
    if cancelled + running + no_common + stale > 0 {
        let mut parts = Vec::new();
        if equal > 0 {
            parts.push(format!("{equal} 项无差异"));
        }
        if partial_no_diff > 0 {
            parts.push(format!("{partial_no_diff} 项部分无差异"));
        }
        if running > 0 {
            parts.push(format!("{running} 项比较中"));
        }
        if cancelled > 0 {
            parts.push(format!("{cancelled} 项已取消"));
        }
        if no_common > 0 {
            parts.push(format!("{no_common} 项无公共可比列"));
        }
        if stale > 0 {
            parts.push(format!("{stale} 项已过期"));
        }
        return ProgramQcRollup {
            kind: QcRollupKind::Incomplete,
            total_tasks: total,
            label: format!("未完成（{}）", parts.join("，")),
        };
    }
    if partial_no_diff > 0 {
        return ProgramQcRollup {
            kind: QcRollupKind::PartialNoDiffs,
            total_tasks: total,
            label: format!("部分范围，未发现差异（{total} 项）"),
        };
    }
    ProgramQcRollup {
        kind: QcRollupKind::AllRawValuesEqual,
        total_tasks: total,
        label: format!("所选列原始值无差异（{total} 项）"),
    }
}

/// 遵循 RFC 4180 并中和电子表格公式注入前缀（`=`、`+`、`-`、`@`、`\t`、`\r`）。
pub fn sanitize_csv_cell(value: &str) -> String {
    let needs_formula_guard = value.starts_with(['=', '+', '-', '@', '\t', '\r'])
        || value
            .trim_start_matches(' ')
            .starts_with(['=', '+', '-', '@', '\t', '\r']);
    let guarded = if needs_formula_guard {
        format!("'{value}")
    } else {
        value.to_string()
    };
    if guarded.contains([',', '"', '\r', '\n']) {
        format!("\"{}\"", guarded.replace('"', "\"\""))
    } else {
        guarded
    }
}

/// 导出 UTF-8 BOM CSV 摘要（默认不含原始数据值、源码、完整日志与绝对路径）。
pub fn export_qc_summary_csv(records: &[QcTaskRecord]) -> String {
    let mut out = String::from(
        "\u{feff}关联来源,程序(相对路径),批次,请求编号,左表,右表,比较模式,主键,数值容差,隐藏列,实际比较范围,差异数,完成状态,说明\r\n",
    );
    for rec in records {
        let program = rec.origin.program_display.as_deref().unwrap_or("");
        let batch = rec.origin.batch.map(|b| format!("#{b}")).unwrap_or_default();
        let keys = rec.keys.join(" ");
        let tol = if rec.tolerance > 0.0 {
            rec.tolerance.to_string()
        } else {
            "0".to_string()
        };
        let hidden = rec.hidden_columns.join(" ");
        let diffs = rec.diff_count.map(|d| d.to_string()).unwrap_or_default();
        let cols = [
            rec.origin.origin_label(),
            program,
            batch.as_str(),
            &rec.seq.to_string(),
            rec.left_table.as_str(),
            rec.right_table.as_str(),
            rec.mode.label(),
            keys.as_str(),
            tol.as_str(),
            hidden.as_str(),
            rec.scope_text.as_str(),
            diffs.as_str(),
            rec.status.label(),
            rec.detail.as_str(),
        ];
        let line = cols
            .into_iter()
            .map(sanitize_csv_cell)
            .collect::<Vec<_>>()
            .join(",");
        out.push_str(&line);
        out.push_str("\r\n");
    }
    out
}

pub fn write_qc_summary_csv_no_overwrite(path: &Path, csv: &str) -> Result<(), String> {
    let exists_err = || format!("导出失败：目标文件已存在，不覆盖：{}", path.display());
    if path.exists() {
        return Err(exists_err());
    }
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(dir)
        .map_err(|e| format!("导出失败：无法创建临时文件：{e}"))?;
    temp.write_all(csv.as_bytes())
        .map_err(|e| format!("导出失败：写入 CSV 失败：{e}"))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("导出失败：刷新磁盘失败：{e}"))?;
    temp.persist_noclobber(path).map_err(|err| {
        if err.error.kind() == std::io::ErrorKind::AlreadyExists {
            exists_err()
        } else {
            format!("导出失败：保存 CSV 失败：{}", err.error)
        }
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn linked_origin(batch: u64, ordinal: usize, program: &str) -> QcOrigin {
        QcOrigin {
            workspace_epoch: 1,
            session_epoch: 2,
            batch: Some(batch),
            ordinal: Some(ordinal),
            program_display: Some(program.into()),
        }
    }

    fn full_metrics(diff_total: usize, common_visible_cols: usize) -> FullReportMetrics {
        FullReportMetrics {
            left_rows: 100,
            right_rows: 100,
            common_visible_cols,
            left_only_cols: 0,
            right_only_cols: 0,
            keys: vec!["USUBJID".into()],
            hidden_columns: vec![],
            tolerance: 1e-6,
            diff_total,
            changed_cells: diff_total,
            left_only_rows: 0,
            right_only_rows: 0,
        }
    }

    #[test]
    fn program_rollup_marks_incomplete_when_one_equal_and_one_cancelled() {
        let mut records = Vec::new();
        let origin = linked_origin(5, 1, "adam/adsl.sas");

        apply_qc_event(
            &mut records,
            10,
            &origin,
            QcEvent::Started {
                seq: 1,
                left_table: "PROD.ADSL".into(),
                right_table: "QC.ADSL".into(),
                mode: QcCompareMode::Full,
                keys: vec!["USUBJID".into()],
                tolerance: 1e-6,
                hidden_columns: vec![],
            },
        );
        apply_qc_event(
            &mut records,
            10,
            &origin,
            QcEvent::FullCompleted {
                seq: 1,
                left_table: "PROD.ADSL".into(),
                right_table: "QC.ADSL".into(),
                metrics: full_metrics(0, 5),
            },
        );
        apply_qc_event(
            &mut records,
            11,
            &origin,
            QcEvent::Started {
                seq: 2,
                left_table: "PROD.AE".into(),
                right_table: "QC.AE".into(),
                mode: QcCompareMode::Full,
                keys: vec!["USUBJID".into()],
                tolerance: 0.0,
                hidden_columns: vec![],
            },
        );
        apply_qc_event(&mut records, 11, &origin, QcEvent::Cancelled { seq: 2 });

        let rollup = summarize_program_qc(&records, 1, 2, 5, 1);
        assert_eq!(rollup.kind, QcRollupKind::Incomplete);
        assert_eq!(rollup.total_tasks, 2);
        assert_eq!(rollup.label, "未完成（1 项无差异，1 项已取消）");
        // 不同会话/工作区绝不混淆
        assert_eq!(summarize_program_qc(&records, 1, 3, 5, 1).kind, QcRollupKind::Unlinked);
    }

    #[test]
    fn quick_truncated_no_common_cols_and_stale_never_report_equal() {
        let mut records = Vec::new();
        let origin = QcOrigin::manual(1, 1);

        let partial_zero = QuickDiffMetrics {
            left_rows: 50_000,
            right_rows: 50_000,
            left_truncated: true,
            right_truncated: true,
            common_visible_cols: 4,
            left_only_cols: 0,
            right_only_cols: 0,
            keys: vec![],
            hidden_columns: vec![],
            tolerance: 0.0,
            diff_total: 0,
            changed_cells: 0,
            left_only_rows: 0,
            right_only_rows: 0,
            has_visible_shared_columns: true,
        };
        apply_qc_event(
            &mut records,
            1,
            &origin,
            QcEvent::QuickCompleted {
                seq: 1,
                left_table: "WORK.A".into(),
                right_table: "WORK.B".into(),
                metrics: partial_zero,
            },
        );
        assert_eq!(records[0].status, QcTaskStatus::PartialNoDiffs);

        let no_common = FullReportMetrics {
            common_visible_cols: 0,
            ..full_metrics(0, 0)
        };
        apply_qc_event(
            &mut records,
            2,
            &origin,
            QcEvent::FullCompleted {
                seq: 2,
                left_table: "WORK.C".into(),
                right_table: "WORK.D".into(),
                metrics: no_common,
            },
        );
        assert_eq!(records[0].status, QcTaskStatus::NoCommonColumns);

        apply_qc_event(&mut records, 2, &origin, QcEvent::MarkedStale { seq: 2 });
        assert_eq!(records[0].status, QcTaskStatus::Stale);
    }

    #[test]
    fn csv_export_escapes_quotes_newlines_formula_prefixes_and_never_overwrites() {
        assert_eq!(sanitize_csv_cell("=SUM(A1:A2)"), "'=SUM(A1:A2)");
        assert_eq!(sanitize_csv_cell("  +cmd"), "'  +cmd");
        assert_eq!(sanitize_csv_cell("a,\"b\"\nc"), "\"a,\"\"b\"\"\nc\"");
        assert_eq!(sanitize_csv_cell("@bad"), "'@bad");

        let origin = linked_origin(3, 0, "sdtm/dm.sas");
        let mut records = Vec::new();
        apply_qc_event(
            &mut records,
            1,
            &origin,
            QcEvent::Failed {
                seq: 7,
                error: "=cmd\n\"err\",x".into(),
            },
        );
        records.push(QcTaskRecord {
            seq: 8,
            tab_nav_id: 1,
            origin,
            left_table: "RAW.DM".into(),
            right_table: "QC.DM".into(),
            mode: QcCompareMode::Full,
            keys: vec!["USUBJID".into()],
            tolerance: 0.0,
            hidden_columns: vec!["COMMENT".into()],
            scope_text: "全量（左 10 行 / 右 10 行）".into(),
            diff_count: Some(0),
            changed_cells: Some(0),
            left_only_rows: Some(0),
            right_only_rows: Some(0),
            left_only_cols: Some(0),
            right_only_cols: Some(0),
            status: QcTaskStatus::RawValuesEqual,
            detail: "=inject,\"note\"\nline2".into(),
        });

        let csv = export_qc_summary_csv(&records);
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("关联来源,程序(相对路径),批次,请求编号,左表,右表,比较模式,主键,数值容差,隐藏列,实际比较范围,差异数,完成状态,说明\r\n"));
        assert!(csv.contains("\"'=inject,\"\"note\"\"\nline2\""));
        assert!(csv.contains("所选列原始值无差异"));

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("summary.csv");
        write_qc_summary_csv_no_overwrite(&target, &csv).unwrap();
        let err = write_qc_summary_csv_no_overwrite(&target, "overwrite").unwrap_err();
        assert!(err.contains("不覆盖"));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), csv);
    }
}
