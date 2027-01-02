//! Change from Baseline（较基线变化汇总表）：数据模型、聚合统计与横向三线 ODS TAGSETS.RTF 构建。

use std::collections::{BTreeMap, HashMap};

use crate::rtf::model::HAlign;
use crate::rtf::writer::{
    FontPair, GeneratedRtfTable, MarginPreset, OdsRtfTableDoc, PaperSize, RtfSuperHeaderCell,
    RtfTableColumn, RtfTableRowSpec, RtfTableStyle, content_width_twips, generate_ods_rtf_table,
};

use super::socpt::{DenomRecord, TableLang};
use super::stats::{
    ContinuousStatLayout, ContinuousStats, ResolvedArm, cmp_num_then_text, continuous_row_labels,
    format_continuous_rows, match_record_arm, opt_num_bits, resolve_denom_arms,
};

/// 引擎拉取 Change from Baseline 所需原始观测数据的请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChgBaseFetchRequest {
    pub denom_lib: String,
    pub denom_ds: String,
    pub denom_filter: Option<String>,
    pub denom_usubjid: String,
    pub denom_trt_num: String,
    pub denom_trt_label: String,

    pub data_lib: String,
    pub data_ds: String,
    pub data_filter: Option<String>,
    pub data_usubjid: String,
    pub param_col: String,
    pub param_order_col: Option<String>,
    pub visit_col: Option<String>,
    pub visit_order_col: Option<String>,
    pub aval_col: String,
    pub base_col: Option<String>,
    pub chg_col: Option<String>,
    pub pchg_col: Option<String>,
    pub ablfl_col: Option<String>,
    /// 可选：使用分析表自身治疗组变量 `(trt_num_col, trt_label_col)`；
    /// 为 `None` 时按 `USUBJID` 匹配分母表。
    pub data_trt: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct ChgBaseRecord {
    pub usubjid: String,
    pub param: String,
    pub param_num: Option<f64>,
    pub param_num_text: String,
    pub visit: String,
    pub visit_num: Option<f64>,
    pub visit_num_text: String,
    pub aval: Option<f64>,
    pub base: Option<f64>,
    pub chg: Option<f64>,
    pub pchg: Option<f64>,
    pub ablfl: String,
    pub trt_num: Option<f64>,
    pub trt_num_text: String,
    pub trt_label: String,
}

#[derive(Clone, Debug, Default)]
pub struct ChgBaseRawData {
    pub denom: Vec<DenomRecord>,
    pub records: Vec<ChgBaseRecord>,
    pub denom_truncated: bool,
    pub data_truncated: bool,
}

/// 较基线变化表布局模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChgBaseLayoutMode {
    #[default]
    SideBySide,
    Stacked,
}

impl ChgBaseLayoutMode {
    pub const ALL: [Self; 2] = [Self::SideBySide, Self::Stacked];

    pub fn index(self) -> usize {
        match self {
            Self::SideBySide => 0,
            Self::Stacked => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SideBySide => "并排双列",
            Self::Stacked => "纵向分行",
        }
    }
}

/// Change from Baseline 统计与排版参数。
#[derive(Clone, Debug)]
pub struct ChgBaseParams {
    pub lang: TableLang,
    pub layout_mode: ChgBaseLayoutMode,
    pub stat_layout: ContinuousStatLayout,
    pub num_decimals: usize,
    pub std_precision: bool,
    pub show_baseline_visit: bool,
    pub show_pchg: bool,
    pub dedup_subject_visit: bool,
    pub include_total: bool,
    pub restrict_to_denom_subjects: bool,

    pub paper: PaperSize,
    pub margins: MarginPreset,
    pub font_pair: FontPair,
    pub body_font_pt: f64,
    pub col0_pct: i32,
    pub prevent_orphan_group: bool,
    pub repeat_continued_group: bool,

    pub header_left: String,
    pub title_main: String,
    pub title_sub: String,
    pub footnote: String,
    pub footer_left: String,
    pub footer_right: String,
}

impl Default for ChgBaseParams {
    fn default() -> Self {
        Self {
            lang: TableLang::Chinese,
            layout_mode: ChgBaseLayoutMode::SideBySide,
            stat_layout: ContinuousStatLayout::Compact4,
            num_decimals: 1,
            std_precision: false,
            show_baseline_visit: true,
            show_pchg: false,
            dedup_subject_visit: false,
            include_total: false,
            restrict_to_denom_subjects: true,

            paper: PaperSize::A4Landscape,
            margins: MarginPreset::Compact,
            font_pair: FontPair::TimesSimSun,
            body_font_pt: 8.0,
            col0_pct: 22,
            prevent_orphan_group: true,
            repeat_continued_group: true,

            header_left: String::new(),
            title_main: "表 14.3.5 实验室检查实测值及较基线变化汇总".into(),
            title_sub: "安全性分析集".into(),
            footnote: "注：基线定义为最后一次给药前非缺失观测值；较基线变化 = 基线后实测值 - 基线值。".into(),
            footer_left: "saside 快速出表".into(),
            footer_right: String::new(),
        }
    }
}

impl ChgBaseParams {
    pub fn apply_lang_defaults(&mut self, next: TableLang) {
        if self.lang == next {
            return;
        }
        let zh_title = "表 14.3.5 实验室检查实测值及较基线变化汇总";
        let en_title = "Table 14.3.5 Summary of Laboratory Parameters and Change from Baseline";
        let zh_sub = "安全性分析集";
        let en_sub = "Safety Population";
        let zh_fn = "注：基线定义为最后一次给药前非缺失观测值；较基线变化 = 基线后实测值 - 基线值。";
        let en_fn = "Note: Baseline is the last non-missing observation prior to first dose; Change from Baseline = Post-baseline value - Baseline value.";
        let zh_fl = "saside 快速出表";
        let en_fl = "Generated by saside";

        self.lang = next;
        match next {
            TableLang::Chinese => {
                if self.title_main == en_title {
                    self.title_main = zh_title.into();
                }
                if self.title_sub == en_sub {
                    self.title_sub = zh_sub.into();
                }
                if self.footnote == en_fn {
                    self.footnote = zh_fn.into();
                }
                if self.footer_left == en_fl {
                    self.footer_left = zh_fl.into();
                }
            }
            TableLang::English => {
                if self.title_main == zh_title {
                    self.title_main = en_title.into();
                }
                if self.title_sub == zh_sub {
                    self.title_sub = en_sub.into();
                }
                if self.footnote == zh_fn {
                    self.footnote = en_fn.into();
                }
                if self.footer_left == zh_fl {
                    self.footer_left = en_fl.into();
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct ChgBaseVisitSummary {
    pub label: String,
    pub is_baseline_visit: bool,
    pub aval: Vec<ContinuousStats>,
    pub chg: Vec<ContinuousStats>,
    pub pchg: Vec<ContinuousStats>,
}

#[derive(Clone, Debug)]
pub struct ChgBaseParamBlock {
    pub title: String,
    pub visits: Vec<ChgBaseVisitSummary>,
}

#[derive(Clone, Debug)]
pub struct ChgBaseTableSummary {
    pub arms: Vec<ResolvedArm>,
    pub total_n: usize,
    pub params: Vec<ChgBaseParamBlock>,
    pub excluded_records: usize,
    pub denom_truncated: bool,
    pub data_truncated: bool,
}

fn is_baseline_row(rec: &ChgBaseRecord) -> bool {
    let flag = rec.ablfl.trim();
    if flag.eq_ignore_ascii_case("Y") {
        return true;
    }
    if flag.is_empty() && rec.chg.is_none() {
        let v = rec.visit.trim();
        return v.eq_ignore_ascii_case("baseline") || v == "基线";
    }
    false
}

#[derive(Clone, Copy)]
struct MetricTuple {
    aval: Option<f64>,
    chg: Option<f64>,
    pchg: Option<f64>,
    is_base: bool,
}

struct VisitBucket {
    visit_num: Option<u64>,
    first_seen: usize,
    any_baseline_flag: bool,
    arm_values: Vec<Vec<MetricTuple>>,
    arm_dedup: Vec<HashMap<String, MetricTuple>>,
    total_values: Vec<MetricTuple>,
    total_dedup: HashMap<String, MetricTuple>,
}

impl VisitBucket {
    fn new(real_arms: usize, visit_num: Option<u64>, first_seen: usize) -> Self {
        Self {
            visit_num,
            first_seen,
            any_baseline_flag: false,
            arm_values: vec![Vec::new(); real_arms],
            arm_dedup: vec![HashMap::new(); real_arms],
            total_values: Vec::new(),
            total_dedup: HashMap::new(),
        }
    }

    fn push(&mut self, arm_idx: usize, subj: &str, m: MetricTuple, dedup: bool, track_total: bool) {
        if m.is_base {
            self.any_baseline_flag = true;
        }
        if dedup {
            self.arm_dedup[arm_idx].insert(subj.to_string(), m);
            if track_total {
                self.total_dedup.insert(subj.to_string(), m);
            }
        } else {
            self.arm_values[arm_idx].push(m);
            if track_total {
                self.total_values.push(m);
            }
        }
    }
}

struct ParamBucket {
    param_num: Option<u64>,
    visits: BTreeMap<String, VisitBucket>,
}

/// 聚合分母表与分析表，生成 Change from Baseline 汇总统计结构。
pub fn aggregate_chg_base(
    raw: &ChgBaseRawData,
    params: &ChgBaseParams,
) -> Result<ChgBaseTableSummary, String> {
    let resolved = resolve_denom_arms(&raw.denom, params.include_total, params.lang)?;
    let real_arms = resolved.real_arm_count;
    let track_total = resolved.total_arm_idx.is_some();

    let overall_lbl = match params.lang {
        TableLang::Chinese => "总体",
        TableLang::English => "Overall",
    };

    let mut param_map: BTreeMap<String, ParamBucket> = BTreeMap::new();
    let mut excluded_records = 0usize;

    for (idx, rec) in raw.records.iter().enumerate() {
        let param_name = rec.param.trim();
        let Some(arm_idx) = match_record_arm(
            &resolved,
            &rec.usubjid,
            rec.trt_num,
            &rec.trt_num_text,
            &rec.trt_label,
            params.restrict_to_denom_subjects,
        ) else {
            excluded_records += 1;
            continue;
        };
        if param_name.is_empty() {
            excluded_records += 1;
            continue;
        }

        let is_base = is_baseline_row(rec);
        if !params.show_baseline_visit && is_base {
            continue;
        }

        let aval = rec.aval.filter(|v| v.is_finite());
        let base = rec.base.filter(|v| v.is_finite());
        let chg = if is_base {
            None
        } else {
            rec.chg
                .filter(|v| v.is_finite())
                .or_else(|| aval.zip(base).map(|(a, b)| a - b))
        };
        let pchg = if is_base {
            None
        } else {
            rec.pchg.filter(|v| v.is_finite()).or_else(|| {
                aval.zip(base)
                    .filter(|(_, b)| b.abs() > 1e-12)
                    .map(|(a, b)| (a - b) / b * 100.0)
            })
        };

        if aval.is_none() && chg.is_none() && pchg.is_none() {
            continue;
        }

        let visit_name = {
            let v = rec.visit.trim();
            if v.is_empty() {
                overall_lbl.to_string()
            } else {
                v.to_string()
            }
        };
        let p_num = opt_num_bits(rec.param_num, &rec.param_num_text);
        let v_num = opt_num_bits(rec.visit_num, &rec.visit_num_text);

        let p_bucket = param_map.entry(param_name.to_string()).or_insert_with(|| ParamBucket {
            param_num: p_num,
            visits: BTreeMap::new(),
        });
        if p_bucket.param_num.is_none() && p_num.is_some() {
            p_bucket.param_num = p_num;
        }

        let v_bucket = p_bucket
            .visits
            .entry(visit_name)
            .or_insert_with(|| VisitBucket::new(real_arms, v_num, idx));
        if v_bucket.visit_num.is_none() && v_num.is_some() {
            v_bucket.visit_num = v_num;
        }

        v_bucket.push(
            arm_idx,
            rec.usubjid.trim(),
            MetricTuple { aval, chg, pchg, is_base },
            params.dedup_subject_visit,
            track_total,
        );
    }

    let mut param_entries: Vec<(String, ParamBucket)> = param_map.into_iter().collect();
    param_entries.sort_by(|(na, ba), (nb, bb)| cmp_num_then_text(ba.param_num, na, bb.param_num, nb));

    let mut out_params = Vec::with_capacity(param_entries.len());
    for (p_name, p_bucket) in param_entries {
        let mut v_entries: Vec<(String, VisitBucket)> = p_bucket.visits.into_iter().collect();
        v_entries.sort_by(|(va, ba), (vb, bb)| match (ba.visit_num, bb.visit_num) {
            (Some(a), Some(b)) => f64::from_bits(a)
                .total_cmp(&f64::from_bits(b))
                .then_with(|| ba.first_seen.cmp(&bb.first_seen)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => {
                let a_base = ba.any_baseline_flag
                    || va.eq_ignore_ascii_case("baseline")
                    || va == "基线";
                let b_base = bb.any_baseline_flag
                    || vb.eq_ignore_ascii_case("baseline")
                    || vb == "基线";
                b_base
                    .cmp(&a_base)
                    .then_with(|| ba.first_seen.cmp(&bb.first_seen))
            }
        });

        let mut visits = Vec::with_capacity(v_entries.len());
        for (v_label, vb) in v_entries {
            let mut aval_stats = Vec::with_capacity(resolved.arms.len());
            let mut chg_stats = Vec::with_capacity(resolved.arms.len());
            let mut pchg_stats = Vec::with_capacity(resolved.arms.len());

            for a in 0..real_arms {
                let vals: Vec<MetricTuple> = if params.dedup_subject_visit {
                    vb.arm_dedup[a].values().copied().collect()
                } else {
                    vb.arm_values[a].clone()
                };
                let av: Vec<f64> = vals.iter().filter_map(|m| m.aval).collect();
                let ch: Vec<f64> = vals.iter().filter_map(|m| m.chg).collect();
                let pc: Vec<f64> = vals.iter().filter_map(|m| m.pchg).collect();
                aval_stats.push(ContinuousStats::compute(&av));
                chg_stats.push(ContinuousStats::compute(&ch));
                pchg_stats.push(ContinuousStats::compute(&pc));
            }
            if track_total {
                let vals: Vec<MetricTuple> = if params.dedup_subject_visit {
                    vb.total_dedup.values().copied().collect()
                } else {
                    vb.total_values.clone()
                };
                let av: Vec<f64> = vals.iter().filter_map(|m| m.aval).collect();
                let ch: Vec<f64> = vals.iter().filter_map(|m| m.chg).collect();
                let pc: Vec<f64> = vals.iter().filter_map(|m| m.pchg).collect();
                aval_stats.push(ContinuousStats::compute(&av));
                chg_stats.push(ContinuousStats::compute(&ch));
                pchg_stats.push(ContinuousStats::compute(&pc));
            }

            let all_chg_empty = chg_stats.iter().all(|s| s.n == 0);
            let is_baseline_visit = all_chg_empty
                && (vb.any_baseline_flag
                    || v_label.eq_ignore_ascii_case("baseline")
                    || v_label == "基线");

            visits.push(ChgBaseVisitSummary {
                label: v_label,
                is_baseline_visit,
                aval: aval_stats,
                chg: chg_stats,
                pchg: pchg_stats,
            });
        }

        out_params.push(ChgBaseParamBlock {
            title: p_name,
            visits,
        });
    }

    Ok(ChgBaseTableSummary {
        arms: resolved.arms,
        total_n: resolved.total_n,
        params: out_params,
        excluded_records,
        denom_truncated: raw.denom_truncated,
        data_truncated: raw.data_truncated,
    })
}

/// 聚合并使用自研 RTF 排版引擎生成横向三线 Change from Baseline 汇总表。
pub fn build_chg_base_rtf(
    raw: &ChgBaseRawData,
    params: &ChgBaseParams,
) -> Result<(ChgBaseTableSummary, GeneratedRtfTable), String> {
    let summary = aggregate_chg_base(raw, params)?;
    let total_w = content_width_twips(params.paper, params.margins);
    let stat_labels = continuous_row_labels(params.stat_layout, params.lang);
    let n_stat_rows = stat_labels.len();
    let arm_count = summary.arms.len();

    let (lbl_val, lbl_chg, lbl_pchg) = match params.lang {
        TableLang::Chinese => ("实测值", "较基线变化", "%变化"),
        TableLang::English => ("Actual", "Change", "% Change"),
    };

    let (super_headers, columns, rows) = match params.layout_mode {
        ChgBaseLayoutMode::SideBySide => {
            let sub_per_arm = 2 + usize::from(params.show_pchg);
            let stat_cols = arm_count * sub_per_arm;
            let min_stat_w = 720;
            let col1_w = (total_w * 13 / 100).clamp(1180, 2200);
            let max_col0 = (total_w - col1_w - (stat_cols as i32) * min_stat_w).max(1600);
            let desired_col0 = (total_w * params.col0_pct.clamp(16, 40) / 100).clamp(1600, max_col0);
            let rem_w = (total_w - desired_col0 - col1_w).max(stat_cols as i32 * 480);
            let each_w = rem_w / (stat_cols as i32);
            let col0_w = total_w - col1_w - each_w * (stat_cols as i32);

            let mut columns = Vec::with_capacity(2 + stat_cols);
            columns.push(RtfTableColumn {
                header_lines: match params.lang {
                    TableLang::Chinese => vec!["参数 / 访视".into()],
                    TableLang::English => vec!["Parameter / Visit".into()],
                },
                width_twips: col0_w,
                align: HAlign::Left,
            });
            columns.push(RtfTableColumn {
                header_lines: match params.lang {
                    TableLang::Chinese => vec!["统计量".into()],
                    TableLang::English => vec!["Statistic".into()],
                },
                width_twips: col1_w,
                align: HAlign::Left,
            });

            let mut super_headers = Vec::with_capacity(1 + arm_count);
            super_headers.push(RtfSuperHeaderCell {
                span: 2,
                text: String::new(),
                align: HAlign::Left,
                bottom_rule: false,
            });

            for arm in &summary.arms {
                super_headers.push(RtfSuperHeaderCell {
                    span: sub_per_arm,
                    text: format!("{} (N={})", arm.label, arm.n_denom),
                    align: HAlign::Center,
                    bottom_rule: true,
                });
                columns.push(RtfTableColumn {
                    header_lines: vec![lbl_val.into()],
                    width_twips: each_w,
                    align: HAlign::Center,
                });
                columns.push(RtfTableColumn {
                    header_lines: vec![lbl_chg.into()],
                    width_twips: each_w,
                    align: HAlign::Center,
                });
                if params.show_pchg {
                    columns.push(RtfTableColumn {
                        header_lines: vec![lbl_pchg.into()],
                        width_twips: each_w,
                        align: HAlign::Center,
                    });
                }
            }

            let mut rows = Vec::new();
            if summary.params.is_empty() {
                let mut cells = vec![String::new(); 2 + stat_cols];
                cells[0] = match params.lang {
                    TableLang::Chinese => "无符合条件的连续变量记录".into(),
                    TableLang::English => "No eligible numeric records found".into(),
                };
                rows.push(RtfTableRowSpec {
                    cells,
                    bold: false,
                    col0_indent_twips: 0,
                    space_before_twips: 20,
                    is_group_header: false,
                    group_label: None,
                });
            } else {
                for pblock in &summary.params {
                    let mut hdr = vec![String::new(); 2 + stat_cols];
                    hdr[0] = pblock.title.clone();
                    rows.push(RtfTableRowSpec {
                        cells: hdr,
                        bold: true,
                        col0_indent_twips: 0,
                        space_before_twips: 28,
                        is_group_header: true,
                        group_label: Some(pblock.title.clone()),
                    });

                    for visit in &pblock.visits {
                        let aval_fmt: Vec<Vec<String>> = visit
                            .aval
                            .iter()
                            .map(|s| format_continuous_rows(s, params.stat_layout, params.num_decimals, params.std_precision))
                            .collect();
                        let chg_fmt: Vec<Vec<String>> = visit
                            .chg
                            .iter()
                            .map(|s| format_continuous_rows(s, params.stat_layout, params.num_decimals, params.std_precision))
                            .collect();
                        let pchg_fmt: Vec<Vec<String>> = if params.show_pchg {
                            visit
                                .pchg
                                .iter()
                                .map(|s| format_continuous_rows(s, params.stat_layout, params.num_decimals, params.std_precision))
                                .collect()
                        } else {
                            Vec::new()
                        };

                        for si in 0..n_stat_rows {
                            let mut cells = Vec::with_capacity(2 + stat_cols);
                            cells.push(if si == 0 { visit.label.clone() } else { String::new() });
                            cells.push(stat_labels[si].to_string());
                            for ai in 0..arm_count {
                                cells.push(aval_fmt[ai][si].clone());
                                if visit.is_baseline_visit {
                                    cells.push(String::new());
                                } else {
                                    cells.push(chg_fmt[ai][si].clone());
                                }
                                if params.show_pchg {
                                    if visit.is_baseline_visit {
                                        cells.push(String::new());
                                    } else {
                                        cells.push(pchg_fmt[ai][si].clone());
                                    }
                                }
                            }
                            rows.push(RtfTableRowSpec {
                                cells,
                                bold: false,
                                col0_indent_twips: 160,
                                space_before_twips: if si == 0 { 12 } else { 0 },
                                is_group_header: false,
                                group_label: None,
                            });
                        }
                    }
                }
            }

            (super_headers, columns, rows)
        }
        ChgBaseLayoutMode::Stacked => {
            let min_stat_w = 1000;
            let col1_w = (total_w * 19 / 100).clamp(1600, 3200);
            let max_col0 = (total_w - col1_w - (arm_count as i32) * min_stat_w).max(1800);
            let desired_col0 = (total_w * params.col0_pct.clamp(16, 42) / 100).clamp(1800, max_col0);
            let rem_w = (total_w - desired_col0 - col1_w).max(arm_count as i32 * 480);
            let each_w = rem_w / (arm_count as i32);
            let col0_w = total_w - col1_w - each_w * (arm_count as i32);

            let mut columns = Vec::with_capacity(2 + arm_count);
            columns.push(RtfTableColumn {
                header_lines: match params.lang {
                    TableLang::Chinese => vec!["参数 / 访视".into()],
                    TableLang::English => vec!["Parameter / Visit".into()],
                },
                width_twips: col0_w,
                align: HAlign::Left,
            });
            columns.push(RtfTableColumn {
                header_lines: match params.lang {
                    TableLang::Chinese => vec!["指标 / 统计量".into()],
                    TableLang::English => vec!["Metric / Statistic".into()],
                },
                width_twips: col1_w,
                align: HAlign::Left,
            });
            for arm in &summary.arms {
                columns.push(RtfTableColumn {
                    header_lines: vec![arm.label.clone(), format!("(N={})", arm.n_denom)],
                    width_twips: each_w,
                    align: HAlign::Center,
                });
            }

            let mut rows = Vec::new();
            if summary.params.is_empty() {
                let mut cells = vec![String::new(); 2 + arm_count];
                cells[0] = match params.lang {
                    TableLang::Chinese => "无符合条件的连续变量记录".into(),
                    TableLang::English => "No eligible numeric records found".into(),
                };
                rows.push(RtfTableRowSpec {
                    cells,
                    bold: false,
                    col0_indent_twips: 0,
                    space_before_twips: 20,
                    is_group_header: false,
                    group_label: None,
                });
            } else {
                for pblock in &summary.params {
                    let mut hdr = vec![String::new(); 2 + arm_count];
                    hdr[0] = pblock.title.clone();
                    rows.push(RtfTableRowSpec {
                        cells: hdr,
                        bold: true,
                        col0_indent_twips: 0,
                        space_before_twips: 28,
                        is_group_header: true,
                        group_label: Some(pblock.title.clone()),
                    });

                    for visit in &pblock.visits {
                        let mut push_subblock = |first_of_visit: bool, sub_title: &str, stats_slice: &[ContinuousStats]| {
                            let fmt: Vec<Vec<String>> = stats_slice
                                .iter()
                                .map(|s| format_continuous_rows(s, params.stat_layout, params.num_decimals, params.std_precision))
                                .collect();
                            for si in 0..n_stat_rows {
                                let mut cells = Vec::with_capacity(2 + arm_count);
                                cells.push(if first_of_visit && si == 0 {
                                    visit.label.clone()
                                } else {
                                    String::new()
                                });
                                cells.push(format!("{sub_title} · {}", stat_labels[si]));
                                for ai in 0..arm_count {
                                    cells.push(fmt[ai][si].clone());
                                }
                                rows.push(RtfTableRowSpec {
                                    cells,
                                    bold: false,
                                    col0_indent_twips: 160,
                                    space_before_twips: if si == 0 { 10 } else { 0 },
                                    is_group_header: false,
                                    group_label: None,
                                });
                            }
                        };

                        push_subblock(true, lbl_val, &visit.aval);
                        if !visit.is_baseline_visit {
                            push_subblock(false, lbl_chg, &visit.chg);
                            if params.show_pchg {
                                push_subblock(false, lbl_pchg, &visit.pchg);
                            }
                        }
                    }
                }
            }

            (Vec::new(), columns, rows)
        }
    };

    let (page_prefix, page_sep, page_suffix, continued_suffix) = match params.lang {
        TableLang::Chinese => ("第 ".to_string(), " 页，共 ".to_string(), " 页".to_string(), " (续)".to_string()),
        TableLang::English => ("Page ".to_string(), " of ".to_string(), String::new(), " (Continued)".to_string()),
    };
    let titles: Vec<String> = [params.title_main.trim(), params.title_sub.trim()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let footnotes: Vec<String> = params
        .footnote
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let style = RtfTableStyle {
        paper: params.paper,
        margins: params.margins,
        font_pair: params.font_pair,
        body_font_pt: params.body_font_pt,
        title_font_pt: (params.body_font_pt + 1.0).min(12.0),
        footnote_font_pt: (params.body_font_pt - 1.0).max(6.5),
        prevent_orphan_group: params.prevent_orphan_group,
        repeat_continued_group: params.repeat_continued_group,
        continued_suffix,
    };

    let rtf_doc = OdsRtfTableDoc {
        header_left: params.header_left.clone(),
        page_prefix,
        page_sep,
        page_suffix,
        titles,
        footnotes,
        footer_left: params.footer_left.clone(),
        footer_right: params.footer_right.clone(),
        super_headers,
        columns,
        rows,
        style,
    };

    let generated = generate_ods_rtf_table(&rtf_doc)?;
    Ok((summary, generated))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtf::{analyze_rtf_pages, convert_to_pdf};

    fn sample_chg_raw() -> ChgBaseRawData {
        ChgBaseRawData {
            denom: vec![
                DenomRecord { usubjid: "S1".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
                DenomRecord { usubjid: "S2".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
                DenomRecord { usubjid: "S3".into(), trt_num: Some(2.0), trt_num_text: "2".into(), trt_label: "试验药".into() },
                DenomRecord { usubjid: "S4".into(), trt_num: Some(2.0), trt_num_text: "2".into(), trt_label: "试验药".into() },
            ],
            records: vec![
                // Baseline rows (CHG should be suppressed even if provided)
                ChgBaseRecord { usubjid: "S1".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), visit: "Baseline".into(), visit_num: Some(0.0), visit_num_text: "0".into(), aval: Some(20.0), base: Some(20.0), chg: Some(0.0), pchg: Some(0.0), ablfl: "Y".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                ChgBaseRecord { usubjid: "S2".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), visit: "Baseline".into(), visit_num: Some(0.0), visit_num_text: "0".into(), aval: Some(30.0), base: Some(30.0), chg: None, pchg: None, ablfl: "Y".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                // Week 2: derive CHG and PCHG automatically from AVAL - BASE
                ChgBaseRecord { usubjid: "S1".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), aval: Some(25.0), base: Some(20.0), chg: None, pchg: None, ablfl: String::new(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                // Duplicate subject visit -> dedup keeps last (40.0)
                ChgBaseRecord { usubjid: "S1".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), aval: Some(40.0), base: Some(20.0), chg: None, pchg: None, ablfl: String::new(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                ChgBaseRecord { usubjid: "S3".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), aval: Some(50.0), base: Some(40.0), chg: Some(10.0), pchg: Some(25.0), ablfl: String::new(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                // Week 12 should come after Week 2
                ChgBaseRecord { usubjid: "S3".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), visit: "Week 12".into(), visit_num: Some(12.0), visit_num_text: "12".into(), aval: Some(60.0), base: Some(40.0), chg: None, pchg: None, ablfl: String::new(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
            ],
            denom_truncated: false,
            data_truncated: false,
        }
    }

    #[test]
    fn aggregate_chg_base_derives_chg_pchg_suppresses_baseline_and_dedups() {
        let raw = sample_chg_raw();
        let mut p = ChgBaseParams::default();
        p.dedup_subject_visit = true;
        p.include_total = true;
        let sum = aggregate_chg_base(&raw, &p).unwrap();

        assert_eq!(sum.params.len(), 1);
        let visits = &sum.params[0].visits;
        assert_eq!(
            visits.iter().map(|v| v.label.as_str()).collect::<Vec<_>>(),
            vec!["Baseline", "Week 2", "Week 12"]
        );
        assert!(visits[0].is_baseline_visit);
        assert!(visits[0].chg.iter().all(|s| s.n == 0));

        // Week 2, arm 0 (安慰剂): dedup keeps S1=40.0 (chg=20.0, pchg=100.0)
        assert_eq!(visits[1].aval[0].n, 1);
        assert_eq!(visits[1].aval[0].mean, Some(40.0));
        assert_eq!(visits[1].chg[0].mean, Some(20.0));
        assert_eq!(visits[1].pchg[0].mean, Some(100.0));

        // Week 2, arm 1 (试验药): S3 chg=10.0, pchg=25.0
        assert_eq!(visits[1].chg[1].mean, Some(10.0));
        assert_eq!(visits[1].pchg[1].mean, Some(25.0));

        // Hide baseline visit
        p.show_baseline_visit = false;
        let s2 = aggregate_chg_base(&raw, &p).unwrap();
        assert_eq!(s2.params[0].visits.len(), 2);
        assert_eq!(s2.params[0].visits[0].label, "Week 2");
    }

    #[test]
    fn build_chg_base_rtf_side_by_side_and_stacked_multipage_zero_overflow() {
        let mut denom = Vec::new();
        for i in 0..24 {
            let (n, l) = if i % 2 == 0 { (1.0, "安慰剂") } else { (2.0, "试验药") };
            denom.push(DenomRecord {
                usubjid: format!("S{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
        }
        let mut records = Vec::new();
        for pi in 0..4 {
            for vi in 0..4 {
                let (vname, ablfl) = if vi == 0 {
                    ("Baseline".to_string(), "Y".to_string())
                } else {
                    (format!("Week {}", vi * 4), String::new())
                };
                for i in 0..24 {
                    let base = 20.0 + (i % 5) as f64 * 2.0 + pi as f64;
                    let aval = base + (vi * 3) as f64 + (i % 3) as f64;
                    records.push(ChgBaseRecord {
                        usubjid: format!("S{i:03}"),
                        param: format!("指标 {pi} (Lab {pi})"),
                        param_num: Some((pi + 1) as f64),
                        param_num_text: format!("{}", pi + 1),
                        visit: vname.clone(),
                        visit_num: Some((vi * 4) as f64),
                        visit_num_text: format!("{}", vi * 4),
                        aval: Some(aval),
                        base: Some(base),
                        chg: None,
                        pchg: None,
                        ablfl: ablfl.clone(),
                        trt_num: None,
                        trt_num_text: String::new(),
                        trt_label: String::new(),
                    });
                }
            }
        }
        let raw = ChgBaseRawData { denom, records, denom_truncated: false, data_truncated: false };

        for mode in [ChgBaseLayoutMode::SideBySide, ChgBaseLayoutMode::Stacked] {
            for lang in [TableLang::Chinese, TableLang::English] {
                let mut p = ChgBaseParams::default();
                p.layout_mode = mode;
                p.show_pchg = true;
                p.apply_lang_defaults(lang);
                let (sum, generated) = build_chg_base_rtf(&raw, &p).unwrap();
                assert_eq!(sum.params.len(), 4);
                assert!(generated.planned_pages >= 2, "mode={mode:?} lang={lang:?} pages={}", generated.planned_pages);
                assert_eq!(generated.actual_pages, generated.planned_pages, "mode={mode:?} lang={lang:?}");
                let check = analyze_rtf_pages(&generated.bytes).unwrap();
                assert_eq!(check.planned, generated.planned_pages);
                assert_eq!(check.actual, generated.planned_pages);
                let pdf = convert_to_pdf(&generated.bytes).unwrap();
                assert!(pdf.starts_with(b"%PDF-1.7"));
            }
        }
    }
}
