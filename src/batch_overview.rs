//! 批次质量总览、诊断摘要与数据集变量结构的纯逻辑聚合模块（不依赖 GPUI）。

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use crate::annotations::ColumnMeta;
use crate::sas::log::{Diagnostics, LogKind, LogLine, LogSummary};

pub const ARCHIVE_BUDGET: usize = 16 * 1024 * 1024;
const RUN_LOG_BUDGET: usize = 1024 * 1024;

/// 与批次项一起移动。仅保存解析后的日志前缀，不保存提交源码或可跳转的行号映射。
#[derive(Default)]
pub struct RunMonitor {
    pub queued: Option<Instant>,
    pub started: Option<Instant>,
    pub access_hint: String,
    pub log: Vec<LogLine>,
    pub truncated: bool,
    pub removed: Option<&'static str>,
    bytes: usize,
}

impl RunMonitor {
    pub fn capture(&mut self, lines: &[LogLine]) {
        if self.removed.is_some() || self.truncated { return; }
        for line in lines {
            // 保守计入 Vec 的预留容量，空行也占预算。绝不截断 UTF-8 行。
            let cost = line.text.len() + 4 * std::mem::size_of::<LogLine>();
            if self.bytes + cost > RUN_LOG_BUDGET {
                self.truncated = true;
                break;
            }
            self.bytes += cost;
            self.log.push(line.clone());
        }
    }

    pub fn clear(&mut self, reason: &'static str) {
        self.log = Vec::new();
        self.bytes = 0;
        self.removed = Some(reason);
    }

    pub fn has_archive(&self) -> bool {
        self.removed.is_none() && (!self.log.is_empty() || self.truncated)
    }

    pub fn wait_ms(&self) -> Option<u128> {
        Some(self.started?.checked_duration_since(self.queued?)?.as_millis())
    }

    pub fn live_label(&self) -> String {
        match (self.started, self.queued) {
            (Some(t), _) => format!("已运行 {} s", t.elapsed().as_secs()),
            (_, Some(t)) => format!("已等待 {} s", t.elapsed().as_secs()),
            _ => String::new(),
        }
    }
}

pub fn trim_archives<'a>(newest_first: impl Iterator<Item = &'a mut RunMonitor>, mut budget: usize) {
    for monitor in newest_first {
        if monitor.bytes > budget {
            monitor.clear("存档已淘汰");
            budget = 0;
        } else {
            budget -= monitor.bytes;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    RiskNote,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticPreview {
    pub category: &'static str,
    pub count: usize,
    pub row: usize,
    pub severity: DiagnosticSeverity,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunDiagnosticDigest {
    /// 原始 SAS ERROR 计数，绝不被风险 NOTE 改写。
    pub errors: usize,
    /// 原始 SAS WARNING 计数。
    pub warnings: usize,
    /// 去重后的诊断分组总数。
    pub diagnostic_groups: usize,
    /// 去重后的风险 NOTE 分组数。
    pub risk_note_groups: usize,
    /// 风险 NOTE 累计出现次数。
    pub risk_note_occurrences: usize,
    /// 最多 4 条高优先级诊断预览，按严重级别与行号排序。
    pub top_diagnostics: Vec<DiagnosticPreview>,
}

impl RunDiagnosticDigest {
    pub fn first_diagnostic(&self) -> Option<&DiagnosticPreview> {
        self.top_diagnostics.first()
    }

    pub fn has_any_issue(&self) -> bool {
        self.errors > 0
            || self.warnings > 0
            || self.risk_note_groups > 0
            || self.diagnostic_groups > 0
    }

    pub fn format_log_check(&self, rtf_mismatch: bool) -> String {
        let mut parts: Vec<String> = Vec::new();
        if rtf_mismatch {
            parts.push("RTF 页码不一致".to_string());
        }
        if self.errors > 0 {
            parts.push(format!("{} 错", self.errors));
        } else {
            parts.push("无 ERROR".to_string());
        }
        if self.warnings > 0 {
            parts.push(format!("{} 警", self.warnings));
        }
        if self.risk_note_groups > 0 {
            if let Some(first_note) = self
                .top_diagnostics
                .iter()
                .find(|d| d.severity == DiagnosticSeverity::RiskNote)
            {
                if first_note.count > 1 {
                    parts.push(format!(
                        "{} 组风险 NOTE（{}，重复 {} 次）",
                        self.risk_note_groups, first_note.category, first_note.count
                    ));
                } else {
                    parts.push(format!(
                        "{} 组风险 NOTE（{}）",
                        self.risk_note_groups, first_note.category
                    ));
                }
            } else {
                parts.push(format!(
                    "{} 组风险 NOTE（{} 次）",
                    self.risk_note_groups, self.risk_note_occurrences
                ));
            }
        } else if self.diagnostic_groups > 0 && (self.errors > 0 || self.warnings > 0) {
            if let Some(first) = self.first_diagnostic() {
                if first.count > 1 {
                    parts.push(format!(
                        "{} 组诊断（{} ×{}）",
                        self.diagnostic_groups, first.category, first.count
                    ));
                } else {
                    parts.push(format!("{} 组诊断（{}）", self.diagnostic_groups, first.category));
                }
            }
        }
        parts.join(" · ")
    }
}

pub fn summarize_diagnostics(
    lines: &[LogLine],
    diagnostics: &Diagnostics,
    summary: LogSummary,
) -> RunDiagnosticDigest {
    let mut digest = RunDiagnosticDigest {
        errors: summary.errors,
        warnings: summary.warnings,
        ..Default::default()
    };
    let mut previews: Vec<DiagnosticPreview> = Vec::new();
    for &row in &diagnostics.rows {
        let Some(line) = lines.get(row) else { continue };
        let Some(diag) = diagnostics.get(row) else { continue };
        let severity = match line.kind {
            LogKind::Error => DiagnosticSeverity::Error,
            LogKind::Warning => DiagnosticSeverity::Warning,
            LogKind::Note => DiagnosticSeverity::RiskNote,
            _ => continue,
        };
        digest.diagnostic_groups += 1;
        if severity == DiagnosticSeverity::RiskNote {
            digest.risk_note_groups += 1;
            digest.risk_note_occurrences += diag.count;
        }
        previews.push(DiagnosticPreview {
            category: diag.category,
            count: diag.count,
            row,
            severity,
        });
    }
    previews.sort_by_key(|p| (p.severity, p.row));
    previews.truncate(4);
    digest.top_diagnostics = previews;
    digest
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatchFilter {
    pub issues_only: bool,
    pub batch: Option<u64>,
}

impl BatchFilter {
    pub fn is_active(self) -> bool {
        self.issues_only || self.batch.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverviewStatus {
    Running,
    WaitingStop,
    Submitted,
    Pending,
    Finished,
    RtfMismatch,
    Failed,
    Unknown,
    Cancelled,
    Skipped,
    Blocked,
}

impl OverviewStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "运行中",
            Self::WaitingStop => "等待停止回执",
            Self::Submitted => "已提交",
            Self::Pending => "待运行",
            Self::Finished => "完成",
            Self::RtfMismatch => "RTF 页码不一致",
            Self::Failed => "失败",
            Self::Unknown => "结果未知",
            Self::Cancelled => "已停止",
            Self::Skipped => "跳过",
            Self::Blocked => "依赖阻断",
        }
    }

    pub fn is_active_or_pending(self) -> bool {
        matches!(
            self,
            Self::Running | Self::WaitingStop | Self::Submitted | Self::Pending
        )
    }
}

#[derive(Clone, Debug)]
pub struct OverviewInput {
    pub batch: u64,
    pub ordinal: usize,
    pub path: PathBuf,
    pub display_path: String,
    pub source: &'static str,
    pub status: OverviewStatus,
    pub status_detail: String,
    pub elapsed_ms: Option<u128>,
    pub wait_ms: Option<u128>,
    pub digest: Option<RunDiagnosticDigest>,
    pub log_available: bool,
}

#[derive(Clone, Debug)]
pub struct OverviewRow {
    pub batch: u64,
    pub ordinal: usize,
    pub path: PathBuf,
    pub display_path: String,
    pub source: &'static str,
    pub status: OverviewStatus,
    pub status_label: &'static str,
    pub status_detail: String,
    pub elapsed_ms: Option<u128>,
    pub wait_ms: Option<u128>,
    pub digest: Option<RunDiagnosticDigest>,
    pub log_available: bool,
    pub has_issue: bool,
    pub log_check_text: String,
    pub first_diagnostic_row: Option<usize>,
    pub next_action_label: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct BatchOverviewSnapshot {
    pub batch_ids: Vec<u64>,
    pub total_programs: usize,
    pub issue_programs: usize,
    pub error_programs: usize,
    pub warning_programs: usize,
    pub risk_note_programs: usize,
    pub failed_or_unknown_programs: usize,
    pub cancelled_programs: usize,
    pub skipped_programs: usize,
    pub blocked_programs: usize,
    pub total_errors: usize,
    pub total_warnings: usize,
    pub total_risk_note_groups: usize,
    pub evicted_count: usize,
    pub rows: Vec<OverviewRow>,
}

pub fn build_overview(
    inputs: &[OverviewInput],
    evicted: &HashMap<u64, usize>,
    filter: BatchFilter,
) -> BatchOverviewSnapshot {
    let mut batch_set: BTreeSet<u64> = BTreeSet::new();
    for input in inputs {
        batch_set.insert(input.batch);
    }
    for (&batch_id, &count) in evicted {
        if count > 0 {
            batch_set.insert(batch_id);
        }
    }
    let batch_ids: Vec<u64> = batch_set.into_iter().rev().collect();

    let evicted_count = match filter.batch {
        Some(id) => evicted.get(&id).copied().unwrap_or(0),
        None => evicted.values().copied().sum(),
    };

    let mut snap = BatchOverviewSnapshot {
        batch_ids,
        evicted_count,
        ..Default::default()
    };

    for input in inputs {
        if let Some(target_batch) = filter.batch
            && input.batch != target_batch
        {
            continue;
        }
        snap.total_programs += 1;

        let digest = input.digest.as_ref();
        let errs = digest.map_or(0, |d| d.errors);
        let warns = digest.map_or(0, |d| d.warnings);
        let risk_groups = digest.map_or(0, |d| d.risk_note_groups);
        snap.total_errors += errs;
        snap.total_warnings += warns;
        snap.total_risk_note_groups += risk_groups;

        let status_label = input.status.label();
        let has_issue = match input.status {
            OverviewStatus::RtfMismatch
            | OverviewStatus::Failed
            | OverviewStatus::Unknown
            | OverviewStatus::Cancelled
            | OverviewStatus::Blocked => true,
            OverviewStatus::Finished => digest.is_some_and(RunDiagnosticDigest::has_any_issue),
            OverviewStatus::Running
            | OverviewStatus::WaitingStop
            | OverviewStatus::Submitted
            | OverviewStatus::Pending
            | OverviewStatus::Skipped => false,
        };
        if has_issue {
            snap.issue_programs += 1;
        }

        match input.status {
            OverviewStatus::Failed | OverviewStatus::Unknown => {
                snap.failed_or_unknown_programs += 1;
            }
            OverviewStatus::Cancelled => {
                snap.cancelled_programs += 1;
            }
            OverviewStatus::Skipped => {
                snap.skipped_programs += 1;
            }
            OverviewStatus::Blocked => {
                snap.blocked_programs += 1;
            }
            OverviewStatus::RtfMismatch => {
                snap.error_programs += 1;
            }
            OverviewStatus::Finished => {
                if errs > 0 {
                    snap.error_programs += 1;
                } else if warns > 0 {
                    snap.warning_programs += 1;
                } else if risk_groups > 0 {
                    snap.risk_note_programs += 1;
                }
            }
            OverviewStatus::Running
            | OverviewStatus::WaitingStop
            | OverviewStatus::Submitted
            | OverviewStatus::Pending => {}
        }

        let log_check_text = match input.status {
            OverviewStatus::Running => "正在执行…".to_string(),
            OverviewStatus::WaitingStop => "等待停止回执…".to_string(),
            OverviewStatus::Submitted => "已提交，等待执行".to_string(),
            OverviewStatus::Pending => "排队等待".to_string(),
            OverviewStatus::Blocked => input.status_detail.clone(),
            OverviewStatus::Skipped => {
                if input.status_detail.is_empty() {
                    "已跳过".to_string()
                } else {
                    input.status_detail.clone()
                }
            }
            OverviewStatus::Failed => {
                if input.status_detail.is_empty() {
                    "执行失败".to_string()
                } else {
                    input.status_detail.clone()
                }
            }
            OverviewStatus::Unknown => match digest {
                Some(d) if d.diagnostic_groups > 0 => {
                    format!("日志不完整 · {}", d.format_log_check(false))
                }
                _ => "日志不完整".to_string(),
            },
            OverviewStatus::Cancelled => match digest {
                Some(d) if d.has_any_issue() => format!("已停止 · {}", d.format_log_check(false)),
                _ => "已停止（输出可能不完整）".to_string(),
            },
            OverviewStatus::RtfMismatch => match digest {
                Some(d) => d.format_log_check(true),
                None => "RTF 页码不一致".to_string(),
            },
            OverviewStatus::Finished => match digest {
                Some(d) => d.format_log_check(false),
                None => "无 ERROR".to_string(),
            },
        };

        let first_diagnostic_row = digest
            .and_then(RunDiagnosticDigest::first_diagnostic)
            .map(|d| d.row);

        let next_action_label = if matches!(input.status, OverviewStatus::Pending) {
            "排队中"
        } else if input.status.is_active_or_pending() {
            "运行中"
        } else if input.log_available && first_diagnostic_row.is_some() {
            "打开首条诊断"
        } else if input.log_available {
            "查看日志"
        } else if matches!(input.status, OverviewStatus::Blocked) {
            "检查上游程序"
        } else if matches!(input.status, OverviewStatus::Skipped) {
            "已跳过"
        } else if matches!(input.status, OverviewStatus::Failed) {
            "查看失败原因"
        } else {
            "原日志不可用"
        };

        if filter.issues_only && !has_issue {
            continue;
        }

        snap.rows.push(OverviewRow {
            batch: input.batch,
            ordinal: input.ordinal,
            path: input.path.clone(),
            display_path: input.display_path.clone(),
            source: input.source,
            status: input.status,
            status_label,
            status_detail: input.status_detail.clone(),
            elapsed_ms: input.elapsed_ms,
            wait_ms: input.wait_ms,
            digest: input.digest.clone(),
            log_available: input.log_available,
            has_issue,
            log_check_text,
            first_diagnostic_row,
            next_action_label,
        });
    }

    snap
}

#[derive(Debug, PartialEq, Eq)]
pub struct TimingStats {
    pub samples: usize,
    pub total_ms: u128,
    pub p50_ms: u128,
    pub p95_ms: u128,
    pub max_ms: u128,
}

impl TimingStats {
    // 最近秩法：第 ceil(p * n) 个样本。无回执与实测 0 ms 必须区分。
    fn measure(mut values: Vec<u128>) -> Option<Self> {
        let samples = values.len();
        if samples == 0 { return None; }
        values.sort_unstable();
        let percentile = |p: usize| values[(samples * p).div_ceil(100) - 1];
        Some(Self {
            samples,
            total_ms: values.iter().sum(),
            p50_ms: percentile(50),
            p95_ms: percentile(95),
            max_ms: values[samples - 1],
        })
    }
}

pub struct BatchPerformance {
    pub finished: usize,
    pub execution: Option<TimingStats>,
    pub waiting: Option<TimingStats>,
    pub ranked: Vec<OverviewRow>,
}

/// 使用总览已筛选的逐次记录。收到完成回执不等于日志或 QC 通过；
/// 停止回执也可能带耗时，但不能混入完整执行的分布。
pub fn analyze_performance(mut rows: Vec<OverviewRow>) -> BatchPerformance {
    rows.retain(|r| matches!(r.status, OverviewStatus::Finished | OverviewStatus::RtfMismatch));
    let finished = rows.len();
    let waiting = TimingStats::measure(rows.iter().filter_map(|r| r.wait_ms).collect());
    let execution = TimingStats::measure(rows.iter().filter_map(|r| r.elapsed_ms).collect());
    rows.retain(|r| r.elapsed_ms.is_some());
    rows.sort_unstable_by_key(|r| (std::cmp::Reverse(r.elapsed_ms), r.batch, r.ordinal));
    BatchPerformance { finished, execution, waiting, ranked: rows }
}

/// 按列名、格式或类型（字符/char/数值/num）过滤变量元数据。
pub fn filter_column_metas<'a>(cols: &'a [ColumnMeta], query: &str) -> Vec<&'a ColumnMeta> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return cols.iter().collect();
    }
    cols.iter()
        .filter(|col| {
            let type_label = if col.is_char { "字符 char" } else { "数值 num" };
            col.name.to_ascii_lowercase().contains(&q)
                || col.format.to_ascii_lowercase().contains(&q)
                || type_label.contains(&q)
        })
        .collect()
}

pub fn format_column_names(cols: &[&ColumnMeta]) -> String {
    cols.iter()
        .map(|c| c.name.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn format_column_structure_tsv(cols: &[&ColumnMeta]) -> String {
    let mut out = String::from("列名\t类型\t长度\t格式");
    for col in cols {
        let typ = if col.is_char { "字符" } else { "数值" };
        out.push('\n');
        out.push_str(&format!("{}\t{}\t{}\t{}", col.name, typ, col.length, col.format));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log_line(kind: LogKind, text: &str) -> LogLine {
        LogLine {
            kind,
            chklog: false,
            text: text.to_string(),
        }
    }

    #[test]
    fn archive_caps_whole_lines_and_evicts_oldest_without_resurrection() {
        let mut runs: [RunMonitor; 3] = Default::default();
        let line = log_line(LogKind::Note, "NOTE: 中文");
        for run in &mut runs { run.capture(std::slice::from_ref(&line)); }
        runs[0].capture(&[log_line(LogKind::Error, &"界".repeat(RUN_LOG_BUDGET / 3)), line.clone()]);
        assert!(runs[0].truncated);
        assert_eq!(runs[0].log.len(), 1);
        let budget = runs[0].bytes * 2;
        trim_archives(runs.iter_mut(), budget);
        runs[2].capture(&[line]);
        assert!(runs[0].has_archive() && runs[1].has_archive());
        assert!(!runs[2].has_archive() && runs[2].log.is_empty());
        assert_eq!(runs[2].removed, Some("存档已淘汰"));
    }

    #[test]
    fn summarize_diagnostics_keeps_raw_error_counts_and_ranks_risk_notes() {
        let mut lines = Vec::new();
        let mut diags = Diagnostics::default();
        let samples = [
            (LogKind::Note, "NOTE: Variable x is uninitialized."),
            (LogKind::Note, "NOTE: Variable x is uninitialized."),
            (LogKind::Note, "NOTE: Variable x is uninitialized."),
            (LogKind::Warning, "WARNING: Data set WORK.A may be incomplete."),
            (LogKind::Error, "ERROR 180-322: Statement is not valid."),
        ];
        for (row, (kind, text)) in samples.into_iter().enumerate() {
            let line = log_line(kind, text);
            diags.append(row, &line);
            lines.push(line);
        }

        // 仅有风险 NOTE 时，errors 必须保持为 0
        let mut note_only_diags = Diagnostics::default();
        let mut note_only_lines = Vec::new();
        for row in 0..6 {
            let line = log_line(LogKind::Note, "NOTE: Variable age is uninitialized.");
            note_only_diags.append(row, &line);
            note_only_lines.push(line);
        }
        let note_digest = summarize_diagnostics(
            &note_only_lines,
            &note_only_diags,
            LogSummary {
                errors: 0,
                warnings: 0,
                notes: 6,
            },
        );
        assert_eq!(note_digest.errors, 0);
        assert_eq!(note_digest.warnings, 0);
        assert_eq!(note_digest.risk_note_groups, 1);
        assert_eq!(note_digest.risk_note_occurrences, 6);
        assert!(note_digest.has_any_issue());
        assert_eq!(
            note_digest.format_log_check(false),
            "无 ERROR · 1 组风险 NOTE（变量未初始化，重复 6 次）"
        );

        let mixed = summarize_diagnostics(
            &lines,
            &diags,
            LogSummary {
                errors: 1,
                warnings: 1,
                notes: 3,
            },
        );
        assert_eq!(mixed.errors, 1);
        assert_eq!(mixed.warnings, 1);
        assert_eq!(mixed.diagnostic_groups, 3);
        assert_eq!(mixed.risk_note_groups, 1);
        assert_eq!(mixed.risk_note_occurrences, 3);
        assert_eq!(mixed.first_diagnostic().unwrap().severity, DiagnosticSeverity::Error);
        assert_eq!(mixed.first_diagnostic().unwrap().row, 4);
    }

    #[test]
    fn build_overview_filters_mixed_batch_and_tracks_evictions() {
        let ok_input = OverviewInput {
            batch: 2,
            ordinal: 0,
            path: PathBuf::from("a/ok.sas"),
            display_path: "a/ok.sas".into(),
            source: "磁盘",
            status: OverviewStatus::Finished,
            status_detail: String::new(),
            elapsed_ms: Some(12),
            wait_ms: Some(0),
            digest: Some(RunDiagnosticDigest::default()),
            log_available: true,
        };
        let note_input = OverviewInput {
            batch: 2,
            ordinal: 1,
            path: PathBuf::from("a/note.sas"),
            display_path: "a/note.sas".into(),
            source: "磁盘",
            status: OverviewStatus::Finished,
            status_detail: String::new(),
            elapsed_ms: Some(25),
            wait_ms: Some(18),
            digest: Some(RunDiagnosticDigest {
                errors: 0,
                warnings: 0,
                diagnostic_groups: 1,
                risk_note_groups: 1,
                risk_note_occurrences: 6,
                top_diagnostics: vec![DiagnosticPreview {
                    category: "变量未初始化",
                    count: 6,
                    row: 10,
                    severity: DiagnosticSeverity::RiskNote,
                }],
            }),
            log_available: true,
        };
        let err_input = OverviewInput {
            batch: 1,
            ordinal: 0,
            path: PathBuf::from("b/err.sas"),
            display_path: "b/err.sas".into(),
            source: "未保存编辑器",
            status: OverviewStatus::Finished,
            status_detail: String::new(),
            elapsed_ms: Some(30),
            wait_ms: None,
            digest: Some(RunDiagnosticDigest {
                errors: 2,
                warnings: 1,
                diagnostic_groups: 2,
                risk_note_groups: 0,
                risk_note_occurrences: 0,
                top_diagnostics: vec![DiagnosticPreview {
                    category: "语法错误",
                    count: 2,
                    row: 3,
                    severity: DiagnosticSeverity::Error,
                }],
            }),
            log_available: false,
        };
        let unknown_input = OverviewInput {
            batch: 1,
            ordinal: 1,
            path: PathBuf::from("b/lost.sas"),
            display_path: "b/lost.sas".into(),
            source: "磁盘",
            status: OverviewStatus::Unknown,
            status_detail: "连接中断，未重跑".into(),
            elapsed_ms: None,
            wait_ms: None,
            digest: None,
            log_available: false,
        };
        let skip_input = OverviewInput {
            batch: 1,
            ordinal: 2,
            path: PathBuf::from("b/skip.sas"),
            display_path: "b/skip.sas".into(),
            source: "磁盘",
            status: OverviewStatus::Skipped,
            status_detail: "本批前序程序出错".into(),
            elapsed_ms: None,
            wait_ms: None,
            digest: None,
            log_available: false,
        };
        let inputs = vec![ok_input, note_input, err_input, unknown_input, skip_input];
        let mut evicted = HashMap::new();
        evicted.insert(1, 5);

        let all = build_overview(&inputs, &evicted, BatchFilter::default());
        assert_eq!(all.batch_ids, vec![2, 1]);
        assert_eq!(all.total_programs, 5);
        assert_eq!(all.issue_programs, 3);
        assert_eq!(all.error_programs, 1);
        assert_eq!(all.risk_note_programs, 1);
        assert_eq!(all.failed_or_unknown_programs, 1);
        assert_eq!(all.skipped_programs, 1);
        assert_eq!(all.total_errors, 2);
        assert_eq!(all.total_warnings, 1);
        assert_eq!(all.total_risk_note_groups, 1);
        assert_eq!(all.evicted_count, 5);
        assert_eq!(all.rows.len(), 5);
        assert_eq!(all.rows[1].next_action_label, "打开首条诊断");
        assert_eq!(all.rows[2].next_action_label, "原日志不可用");
        assert_eq!(all.rows[4].next_action_label, "已跳过");

        let only_batch2_issues = build_overview(
            &inputs,
            &evicted,
            BatchFilter {
                issues_only: true,
                batch: Some(2),
            },
        );
        assert_eq!(only_batch2_issues.total_programs, 2);
        assert_eq!(only_batch2_issues.issue_programs, 1);
        assert_eq!(only_batch2_issues.evicted_count, 0);
        assert_eq!(only_batch2_issues.rows.len(), 1);
        assert_eq!(only_batch2_issues.rows[0].display_path, "a/note.sas");

        let only_batch1 = build_overview(
            &inputs,
            &evicted,
            BatchFilter {
                issues_only: false,
                batch: Some(1),
            },
        );
        assert_eq!(only_batch1.evicted_count, 5);
        assert_eq!(only_batch1.total_programs, 3);

        let stats = analyze_performance(all.rows);
        assert_eq!(stats.execution.unwrap().total_ms, 67);
        assert_eq!(stats.waiting.unwrap().samples, 2);
        assert_eq!(analyze_performance(only_batch2_issues.rows).execution.unwrap().total_ms, 25);
        assert!(analyze_performance(only_batch1.rows).waiting.is_none());
    }

    #[test]
    fn batch_blocked_is_an_issue_without_execution_or_log_errors() {
        let blocked = OverviewInput {
            batch: 7, ordinal: 2, path: "read.sas".into(), display_path: "read.sas".into(), source: "磁盘",
            status: OverviewStatus::Blocked, status_detail: "#7-1 未成功 · 依赖 WORK.X".into(),
            elapsed_ms: None, wait_ms: None, digest: None, log_available: false,
        };
        let skipped = OverviewInput {
            ordinal: 0, status: OverviewStatus::Skipped, status_detail: "已从队列移除".into(),
            ..blocked.clone()
        };
        let filter = BatchFilter { batch: Some(7), issues_only: true };
        let snap = build_overview(&[skipped, blocked], &HashMap::new(), filter);
        assert_eq!((snap.total_programs, snap.issue_programs, snap.rows.len()), (2, 1, 1));
        assert_eq!((snap.skipped_programs, snap.blocked_programs, snap.failed_or_unknown_programs), (1, 1, 0));
        assert_eq!((snap.error_programs, snap.total_errors, snap.total_warnings), (0, 0, 0));
        let row = &snap.rows[0];
        assert_eq!(row.status_label, "依赖阻断");
        assert_eq!(row.log_check_text, "#7-1 未成功 · 依赖 WORK.X");
        assert_eq!(row.next_action_label, "检查上游程序");
        assert!(row.has_issue && !row.log_available && row.first_diagnostic_row.is_none());
        assert_eq!(analyze_performance(snap.rows).finished, 0);
    }

    #[test]
    fn performance_percentiles_use_nearest_rank_and_preserve_zero() {
        assert_eq!(TimingStats::measure(vec![]), None);
        assert_eq!(TimingStats::measure(vec![0]).unwrap().p95_ms, 0);
        assert_eq!(TimingStats::measure((1..=20).rev().collect()), Some(TimingStats {
            samples: 20, total_ms: 210, p50_ms: 10, p95_ms: 19, max_ms: 20,
        }));
        let mut monitor = RunMonitor::default();
        let now = Instant::now();
        monitor.queued = Some(now);
        assert_eq!(monitor.wait_ms(), None);
        monitor.started = Some(now + std::time::Duration::from_millis(87));
        assert_eq!(monitor.wait_ms(), Some(87));
        monitor.queued = Some(now + std::time::Duration::from_secs(1));
        assert_eq!(monitor.wait_ms(), None);
    }

    #[test]
    fn performance_ranks_runs_not_paths_and_excludes_partial_outcomes() {
        use OverviewStatus::*;
        let sample = |batch, ordinal, path: &str, status, elapsed_ms, wait_ms| OverviewInput {
            batch, ordinal, path: path.into(), display_path: path.into(), source: "磁盘",
            status, status_detail: String::new(), elapsed_ms, wait_ms, digest: None, log_available: false,
        };
        let mut inputs: Vec<_> = [Cancelled, Skipped, Blocked, Failed, Unknown, Submitted, Running, WaitingStop, Pending]
            .into_iter().enumerate().map(|(i, s)| sample(3, i, "x.sas", s, Some(999), Some(999))).collect();
        let analyze = |inputs: &[OverviewInput]| analyze_performance(
            build_overview(inputs, &HashMap::new(), BatchFilter::default()).rows
        );
        let empty = analyze(&inputs);
        assert!(empty.ranked.is_empty() && empty.execution.is_none() && empty.waiting.is_none());
        inputs.extend([
            sample(2, 0, "a/q.sas", Finished, Some(100), None),
            sample(1, 0, "a/q.sas", Finished, Some(0), Some(0)),
            sample(1, 1, "b/q.sas", RtfMismatch, Some(100), Some(40)),
            sample(2, 1, "b/q.sas", Finished, None, Some(10)),
        ]);
        let stats = analyze(&inputs);
        assert_eq!(stats.finished, 4);
        assert_eq!(stats.execution.unwrap(), TimingStats {
            samples: 3, total_ms: 200, p50_ms: 100, p95_ms: 100, max_ms: 100,
        });
        assert_eq!(stats.waiting.unwrap().p50_ms, 10);
        assert_eq!(stats.ranked.iter().map(|r| (r.batch, r.ordinal)).collect::<Vec<_>>(), [(1, 1), (2, 0), (1, 0)]);
        assert_eq!(stats.ranked[0].display_path, "b/q.sas");
    }

    #[test]
    fn column_meta_filter_and_copy_formatters_work() {
        let cols = vec![
            ColumnMeta {
                name: "USUBJID".into(),
                is_char: true,
                length: 40,
                format: "$40.".into(),
            },
            ColumnMeta {
                name: "AGE".into(),
                is_char: false,
                length: 8,
                format: "BEST12.".into(),
            },
            ColumnMeta {
                name: "SEX".into(),
                is_char: true,
                length: 1,
                format: "$1.".into(),
            },
        ];
        assert_eq!(filter_column_metas(&cols, "").len(), 3);
        let by_name = filter_column_metas(&cols, "age");
        assert_eq!(by_name.len(), 1);
        assert_eq!(by_name[0].name, "AGE");
        assert_eq!(filter_column_metas(&cols, "字符").len(), 2);
        assert_eq!(filter_column_metas(&cols, "num").len(), 1);
        assert_eq!(filter_column_metas(&cols, "$40").len(), 1);
        assert_eq!(format_column_names(&by_name), "AGE");
        assert_eq!(
            format_column_names(&filter_column_metas(&cols, "")),
            "USUBJID AGE SEX"
        );
        assert_eq!(
            format_column_structure_tsv(&by_name),
            "列名\t类型\t长度\t格式\nAGE\t数值\t8\tBEST12."
        );
    }
}
