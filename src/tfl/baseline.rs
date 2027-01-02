//! Baseline Summary（人口学与基线特征汇总表）：数据模型、连续/分类混合统计与横向三线 ODS TAGSETS.RTF 构建。

use std::collections::{BTreeMap, HashSet};

use crate::annotations::ColumnMeta;
use crate::rtf::model::HAlign;
use crate::rtf::writer::{
    FontPair, GeneratedRtfTable, MarginPreset, OdsRtfTableDoc, PaperSize, RtfTableColumn,
    RtfTableRowSpec, RtfTableStyle, content_width_twips, generate_ods_rtf_table,
};

use super::socpt::{DenomRecord, TableLang, ZeroDisplay};
use super::stats::{
    ContinuousStatLayout, ContinuousStats, ResolvedArm, continuous_row_labels,
    format_continuous_rows, match_record_arm, natural_cmp, resolve_denom_arms,
};

/// 可选：从不同于分母表的数据集读取基线变量。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineCustomSource {
    pub data_lib: String,
    pub data_ds: String,
    pub data_filter: Option<String>,
    pub data_usubjid: String,
    pub data_trt: Option<(String, String)>,
}

/// 引擎拉取 Baseline Summary 所需原始数据的请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineFetchRequest {
    pub denom_lib: String,
    pub denom_ds: String,
    pub denom_filter: Option<String>,
    pub denom_usubjid: String,
    pub denom_trt_num: String,
    pub denom_trt_label: String,
    /// 为 `None` 时直接从分母表一次读取所有变量；为 `Some` 时单独读取自定义数据源。
    pub data_source: Option<BaselineCustomSource>,
    pub vars: Vec<String>,
}

/// 同时保留原始数值与格式化文本，支持 UI 切换连续/分类而不重查 SAS。
#[derive(Clone, Debug, Default)]
pub struct BaselineCell {
    pub num: Option<f64>,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct BaselineRecord {
    pub usubjid: String,
    pub trt_num: Option<f64>,
    pub trt_num_text: String,
    pub trt_label: String,
    pub values: Vec<BaselineCell>,
}

#[derive(Clone, Debug, Default)]
pub struct BaselineRawData {
    pub denom: Vec<DenomRecord>,
    pub var_names: Vec<String>,
    pub records: Vec<BaselineRecord>,
    pub denom_truncated: bool,
    pub data_truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BaselineVarType {
    #[default]
    Continuous,
    Categorical,
}

impl BaselineVarType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Continuous => "连续",
            Self::Categorical => "分类",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Continuous => Self::Categorical,
            Self::Categorical => Self::Continuous,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BaselineVarConfig {
    pub col_name: String,
    pub label: String,
    pub var_type: BaselineVarType,
}

/// 根据列元数据推断基线变量默认类型。
pub fn infer_var_type(col: &ColumnMeta) -> BaselineVarType {
    if col.is_char {
        return BaselineVarType::Categorical;
    }
    let up = col.name.to_ascii_uppercase();
    if up.ends_with("FL") || up.contains("GR") {
        return BaselineVarType::Categorical;
    }
    if let Some(stem) = up.strip_suffix('N')
        && matches!(
            stem,
            "SEX"
                | "RACE"
                | "ETHNIC"
                | "ECOG"
                | "ECOGBL"
                | "REGION1"
                | "REGION"
                | "COUNTRY"
                | "TRT01A"
                | "TRT01P"
                | "TRTA"
                | "TRTP"
                | "ARM"
                | "ACTARM"
                | "AGEGR1"
                | "AGEGR"
                | "BMIGR1"
                | "BMIGR"
        )
    {
        return BaselineVarType::Categorical;
    }
    BaselineVarType::Continuous
}

/// 按临床常见基线特征顺序自动推荐变量。
pub fn auto_detect_baseline_vars(cols: &[ColumnMeta]) -> Vec<BaselineVarConfig> {
    const GROUPS: &[&[&str]] = &[
        &["AGE"],
        &["AGEGR1"],
        &["SEX"],
        &["RACE"],
        &["ETHNIC"],
        &["HEIGHTBL", "HEIGHT"],
        &["WEIGHTBL", "WEIGHT"],
        &["BMIBL", "BMI"],
        &["BSABL", "BSA"],
        &["ECOGBL", "ECOG"],
        &["REGION1", "COUNTRY"],
    ];

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for group in GROUPS {
        for &cand in *group {
            if let Some(col) = cols.iter().find(|c| c.name.eq_ignore_ascii_case(cand)) {
                let key = col.name.to_ascii_uppercase();
                if seen.insert(key) {
                    out.push(BaselineVarConfig {
                        col_name: col.name.clone(),
                        label: col.name.clone(),
                        var_type: infer_var_type(col),
                    });
                }
                break;
            }
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BaselineCatDenomMode {
    #[default]
    ArmTotalN,
    NonMissingN,
}

impl BaselineCatDenomMode {
    pub const ALL: [Self; 2] = [Self::ArmTotalN, Self::NonMissingN];

    pub fn index(self) -> usize {
        match self {
            Self::ArmTotalN => 0,
            Self::NonMissingN => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ArmTotalN => "组总 N",
            Self::NonMissingN => "非缺失 n",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BaselineCatSort {
    #[default]
    Alphabetical,
    TotalDesc,
}

impl BaselineCatSort {
    pub const ALL: [Self; 2] = [Self::Alphabetical, Self::TotalDesc];

    pub fn index(self) -> usize {
        match self {
            Self::Alphabetical => 0,
            Self::TotalDesc => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Alphabetical => "自然/字母序",
            Self::TotalDesc => "合计降序",
        }
    }
}

/// Baseline Summary 统计与排版参数。
#[derive(Clone, Debug)]
pub struct BaselineParams {
    pub lang: TableLang,
    pub vars: Vec<BaselineVarConfig>,
    pub stat_layout: ContinuousStatLayout,
    pub num_decimals: usize,
    pub std_precision: bool,
    pub cat_denom_mode: BaselineCatDenomMode,
    pub cat_sort: BaselineCatSort,
    pub pct_decimals: usize,
    pub include_pct_sign: bool,
    pub zero_display: ZeroDisplay,
    pub include_total: bool,
    pub include_missing: bool,
    pub show_cat_n_row: bool,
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

impl Default for BaselineParams {
    fn default() -> Self {
        Self {
            lang: TableLang::Chinese,
            vars: Vec::new(),
            stat_layout: ContinuousStatLayout::Compact4,
            num_decimals: 1,
            std_precision: false,
            cat_denom_mode: BaselineCatDenomMode::ArmTotalN,
            cat_sort: BaselineCatSort::Alphabetical,
            pct_decimals: 1,
            include_pct_sign: true,
            zero_display: ZeroDisplay::ZeroOnly,
            include_total: true,
            include_missing: true,
            show_cat_n_row: false,
            restrict_to_denom_subjects: true,

            paper: PaperSize::A4Landscape,
            margins: MarginPreset::Compact,
            font_pair: FontPair::TimesSimSun,
            body_font_pt: 8.5,
            col0_pct: 36,
            prevent_orphan_group: true,
            repeat_continued_group: true,

            header_left: String::new(),
            title_main: "表 14.1.1 人口学与基线特征汇总".into(),
            title_sub: "全分析集".into(),
            footnote: "注：连续变量汇总样本量、均值 (标准差)、中位数 (Q1, Q3) 及极值；分类变量汇总例数 (%)。".into(),
            footer_left: "saside 快速出表".into(),
            footer_right: String::new(),
        }
    }
}

impl BaselineParams {
    pub fn apply_lang_defaults(&mut self, next: TableLang) {
        if self.lang == next {
            return;
        }
        let zh_title = "表 14.1.1 人口学与基线特征汇总";
        let en_title = "Table 14.1.1 Summary of Demographics and Baseline Characteristics";
        let zh_sub = "全分析集";
        let en_sub = "Full Analysis Set";
        let zh_fn = "注：连续变量汇总样本量、均值 (标准差)、中位数 (Q1, Q3) 及极值；分类变量汇总例数 (%)。";
        let en_fn = "Note: Continuous variables summarize n, Mean (SD), Median (Q1, Q3), and Min, Max; categorical variables summarize n (%).";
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
                    self.footer_left = zh_fl.into();
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct BaselineCatRow {
    pub category: String,
    pub is_missing: bool,
    pub counts: Vec<usize>,
    pub total_count: usize,
}

#[derive(Clone, Debug)]
pub enum BaselineVarSummary {
    Continuous {
        label: String,
        stats: Vec<ContinuousStats>,
        missing_counts: Vec<usize>,
    },
    Categorical {
        label: String,
        non_missing_n: Vec<usize>,
        rows: Vec<BaselineCatRow>,
    },
}

#[derive(Clone, Debug)]
pub struct BaselineTableSummary {
    pub arms: Vec<ResolvedArm>,
    pub total_n: usize,
    pub variables: Vec<BaselineVarSummary>,
    pub excluded_records: usize,
    pub denom_truncated: bool,
    pub data_truncated: bool,
}

fn is_missing_text(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t == "."
        || t.eq_ignore_ascii_case("missing")
        || t == "缺失"
}

fn missing_label(lang: TableLang) -> &'static str {
    match lang {
        TableLang::Chinese => "缺失",
        TableLang::English => "Missing",
    }
}

fn format_cat_cell(count: usize, denom: usize, params: &BaselineParams, force_count_only: bool) -> String {
    if force_count_only {
        return count.to_string();
    }
    let dec = params.pct_decimals.min(2);
    let pct_sign = if params.include_pct_sign { "%" } else { "" };
    if count == 0 {
        return match params.zero_display {
            ZeroDisplay::ZeroOnly => "0".to_string(),
            ZeroDisplay::ZeroWithPct => {
                let z = format!("{:.dec$}", 0.0);
                format!("0 ({z}{pct_sign})")
            }
        };
    }
    let pct = if denom > 0 {
        count as f64 / denom as f64 * 100.0
    } else {
        0.0
    };
    format!("{count} ({pct:.dec$}{pct_sign})")
}

/// 聚合分母表与基线变量数据，生成连续/分类混合汇总统计结构。
pub fn aggregate_baseline(
    raw: &BaselineRawData,
    params: &BaselineParams,
) -> Result<BaselineTableSummary, String> {
    if params.vars.is_empty() {
        return Err("请至少添加一个需要汇总的基线变量".into());
    }
    let resolved = resolve_denom_arms(&raw.denom, params.include_total, params.lang)?;
    let real_arms = resolved.real_arm_count;
    let total_arm_idx = resolved.total_arm_idx;

    // 按 (arm_idx, usubjid) 受试者级去重，保留首次出现的记录。
    let mut seen_arm_subj: HashSet<(usize, String)> = HashSet::new();
    let mut seen_total_subj: HashSet<String> = HashSet::new();
    let mut arm_records: Vec<Vec<&BaselineRecord>> = vec![Vec::new(); real_arms];
    let mut total_records: Vec<&BaselineRecord> = Vec::new();
    let mut excluded_records = 0usize;

    for rec in &raw.records {
        let subj = rec.usubjid.trim();
        let Some(arm_idx) = match_record_arm(
            &resolved,
            subj,
            rec.trt_num,
            &rec.trt_num_text,
            &rec.trt_label,
            params.restrict_to_denom_subjects,
        ) else {
            excluded_records += 1;
            continue;
        };
        if seen_arm_subj.insert((arm_idx, subj.to_string())) {
            arm_records[arm_idx].push(rec);
        }
        if total_arm_idx.is_some() && seen_total_subj.insert(subj.to_string()) {
            total_records.push(rec);
        }
    }

    let mut variables = Vec::with_capacity(params.vars.len());
    let miss_lbl = missing_label(params.lang);

    for vcfg in &params.vars {
        let col_ix = raw
            .var_names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(&vcfg.col_name));
        let display_label = if vcfg.label.trim().is_empty() {
            vcfg.col_name.clone()
        } else {
            vcfg.label.clone()
        };

        match vcfg.var_type {
            BaselineVarType::Continuous => {
                let mut stats_vec = Vec::with_capacity(resolved.arms.len());
                let mut missing_counts = Vec::with_capacity(resolved.arms.len());
                for (ai, arm) in resolved.arms.iter().enumerate() {
                    let recs: &[&BaselineRecord] = if arm.is_total {
                        &total_records
                    } else {
                        &arm_records[ai]
                    };
                    let mut vals = Vec::new();
                    if let Some(ci) = col_ix {
                        for r in recs {
                            if let Some(cell) = r.values.get(ci) {
                                let num = cell
                                    .num
                                    .filter(|v| v.is_finite())
                                    .or_else(|| {
                                        let t = cell.text.trim();
                                        if is_missing_text(t) {
                                            None
                                        } else {
                                            t.parse::<f64>().ok().filter(|v| v.is_finite())
                                        }
                                    });
                                if let Some(v) = num {
                                    vals.push(v);
                                }
                            }
                        }
                    }
                    let st = ContinuousStats::compute(&vals);
                    missing_counts.push(arm.n_denom.saturating_sub(st.n));
                    stats_vec.push(st);
                }
                variables.push(BaselineVarSummary::Continuous {
                    label: display_label,
                    stats: stats_vec,
                    missing_counts,
                });
            }
            BaselineVarType::Categorical => {
                let arm_count = resolved.arms.len();
                let mut cat_counts: BTreeMap<String, Vec<usize>> = BTreeMap::new();
                let mut non_missing_n = vec![0usize; arm_count];
                let mut missing_vec = vec![0usize; arm_count];

                for (ai, arm) in resolved.arms.iter().enumerate() {
                    let recs: &[&BaselineRecord] = if arm.is_total {
                        &total_records
                    } else {
                        &arm_records[ai]
                    };
                    if let Some(ci) = col_ix {
                        for r in recs {
                            let text = r
                                .values
                                .get(ci)
                                .map(|c| {
                                    let t = c.text.trim();
                                    if !t.is_empty() {
                                        t.to_string()
                                    } else if let Some(v) = c.num.filter(|v| v.is_finite()) {
                                        if v.fract() == 0.0 && v.abs() < 1e15 {
                                            format!("{:.0}", v)
                                        } else {
                                            format!("{v}")
                                        }
                                    } else {
                                        String::new()
                                    }
                                })
                                .unwrap_or_default();
                            if is_missing_text(&text) {
                                missing_vec[ai] += 1;
                            } else {
                                non_missing_n[ai] += 1;
                                cat_counts
                                    .entry(text)
                                    .or_insert_with(|| vec![0usize; arm_count])[ai] += 1;
                            }
                        }
                    }
                    // 分母中未在数据表出现的受试者计入缺失。
                    let unmatched = arm.n_denom.saturating_sub(recs.len());
                    missing_vec[ai] += unmatched;
                }

                let mut cat_rows: Vec<BaselineCatRow> = cat_counts
                    .into_iter()
                    .map(|(cat, counts)| {
                        let total_count = if let Some(t_idx) = total_arm_idx {
                            counts[t_idx]
                        } else {
                            counts.iter().sum()
                        };
                        BaselineCatRow {
                            category: cat,
                            is_missing: false,
                            counts,
                            total_count,
                        }
                    })
                    .collect();

                cat_rows.sort_by(|a, b| match params.cat_sort {
                    BaselineCatSort::Alphabetical => natural_cmp(&a.category, &b.category),
                    BaselineCatSort::TotalDesc => b
                        .total_count
                        .cmp(&a.total_count)
                        .then_with(|| natural_cmp(&a.category, &b.category)),
                });

                if params.include_missing && missing_vec.iter().any(|&c| c > 0) {
                    let total_miss = if let Some(t_idx) = total_arm_idx {
                        missing_vec[t_idx]
                    } else {
                        missing_vec.iter().sum()
                    };
                    cat_rows.push(BaselineCatRow {
                        category: miss_lbl.to_string(),
                        is_missing: true,
                        counts: missing_vec,
                        total_count: total_miss,
                    });
                }

                variables.push(BaselineVarSummary::Categorical {
                    label: display_label,
                    non_missing_n,
                    rows: cat_rows,
                });
            }
        }
    }

    Ok(BaselineTableSummary {
        arms: resolved.arms,
        total_n: resolved.total_n,
        variables,
        excluded_records,
        denom_truncated: raw.denom_truncated,
        data_truncated: raw.data_truncated,
    })
}

/// 聚合并使用自研 RTF 排版引擎生成横向三线 Baseline Summary 汇总表。
pub fn build_baseline_rtf(
    raw: &BaselineRawData,
    params: &BaselineParams,
) -> Result<(BaselineTableSummary, GeneratedRtfTable), String> {
    let summary = aggregate_baseline(raw, params)?;
    let total_w = content_width_twips(params.paper, params.margins);
    let arm_count = summary.arms.len();

    let min_stat_w = 1000;
    let max_col0 = (total_w - (arm_count as i32) * min_stat_w).max(2400);
    let desired_col0 = (total_w * params.col0_pct.clamp(24, 58) / 100).clamp(2400, max_col0);
    let rem_w = (total_w - desired_col0).max(arm_count as i32 * 480);
    let each_w = rem_w / (arm_count as i32);
    let col0_w = total_w - each_w * (arm_count as i32);

    let mut columns = Vec::with_capacity(1 + arm_count);
    columns.push(RtfTableColumn {
        header_lines: match params.lang {
            TableLang::Chinese => vec!["基线特征 / 统计量".into()],
            TableLang::English => vec!["Characteristic / Statistic".into()],
        },
        width_twips: col0_w,
        align: HAlign::Left,
    });
    for arm in &summary.arms {
        columns.push(RtfTableColumn {
            header_lines: vec![arm.label.clone(), format!("(N={})", arm.n_denom)],
            width_twips: each_w,
            align: HAlign::Center,
        });
    }

    let stat_labels = continuous_row_labels(params.stat_layout, params.lang);
    let miss_lbl = missing_label(params.lang);

    let mut rows = Vec::new();
    for var in &summary.variables {
        match var {
            BaselineVarSummary::Continuous {
                label,
                stats,
                missing_counts,
                ..
            } => {
                let mut hdr = vec![String::new(); 1 + arm_count];
                hdr[0] = label.clone();
                rows.push(RtfTableRowSpec {
                    cells: hdr,
                    bold: true,
                    col0_indent_twips: 0,
                    space_before_twips: 26,
                    is_group_header: true,
                    group_label: Some(label.clone()),
                });

                let fmt: Vec<Vec<String>> = stats
                    .iter()
                    .map(|s| format_continuous_rows(s, params.stat_layout, params.num_decimals, params.std_precision))
                    .collect();
                for (si, &slbl) in stat_labels.iter().enumerate() {
                    let mut cells = Vec::with_capacity(1 + arm_count);
                    cells.push(slbl.to_string());
                    for ai in 0..arm_count {
                        cells.push(fmt[ai][si].clone());
                    }
                    rows.push(RtfTableRowSpec {
                        cells,
                        bold: false,
                        col0_indent_twips: 220,
                        space_before_twips: 0,
                        is_group_header: false,
                        group_label: None,
                    });
                }
                if params.include_missing && missing_counts.iter().any(|&m| m > 0) {
                    let mut cells = Vec::with_capacity(1 + arm_count);
                    cells.push(miss_lbl.to_string());
                    for &mc in missing_counts {
                        cells.push(mc.to_string());
                    }
                    rows.push(RtfTableRowSpec {
                        cells,
                        bold: false,
                        col0_indent_twips: 220,
                        space_before_twips: 0,
                        is_group_header: false,
                        group_label: None,
                    });
                }
            }
            BaselineVarSummary::Categorical {
                label,
                non_missing_n,
                rows: cat_rows,
                ..
            } => {
                let header_title = format!("{label}, n (%)");
                let mut hdr = vec![String::new(); 1 + arm_count];
                hdr[0] = header_title.clone();
                rows.push(RtfTableRowSpec {
                    cells: hdr,
                    bold: true,
                    col0_indent_twips: 0,
                    space_before_twips: 26,
                    is_group_header: true,
                    group_label: Some(header_title),
                });

                if params.show_cat_n_row {
                    let mut cells = Vec::with_capacity(1 + arm_count);
                    cells.push("n".to_string());
                    for &nn in non_missing_n {
                        cells.push(nn.to_string());
                    }
                    rows.push(RtfTableRowSpec {
                        cells,
                        bold: false,
                        col0_indent_twips: 220,
                        space_before_twips: 0,
                        is_group_header: false,
                        group_label: None,
                    });
                }

                for cr in cat_rows {
                    let mut cells = Vec::with_capacity(1 + arm_count);
                    cells.push(cr.category.clone());
                    for (ai, arm) in summary.arms.iter().enumerate() {
                        let denom = match params.cat_denom_mode {
                            BaselineCatDenomMode::ArmTotalN => arm.n_denom,
                            BaselineCatDenomMode::NonMissingN => non_missing_n[ai],
                        };
                        let count_only = cr.is_missing
                            && params.cat_denom_mode == BaselineCatDenomMode::NonMissingN;
                        cells.push(format_cat_cell(cr.counts[ai], denom, params, count_only));
                    }
                    rows.push(RtfTableRowSpec {
                        cells,
                        bold: false,
                        col0_indent_twips: 220,
                        space_before_twips: 0,
                        is_group_header: false,
                        group_label: None,
                    });
                }
            }
        }
    }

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
        super_headers: Vec::new(),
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

    fn meta(name: &str, is_char: bool) -> ColumnMeta {
        ColumnMeta {
            name: name.into(),
            is_char,
            length: if is_char { 20 } else { 8 },
            format: String::new(),
        }
    }

    #[test]
    fn auto_detect_and_infer_var_types() {
        let cols = vec![
            meta("USUBJID", true),
            meta("TRT01AN", false),
            meta("SEXN", false),
            meta("BMIBL", false),
            meta("SEX", true),
            meta("AGE", false),
            meta("AGEGR1", true),
            meta("SAFFL", true),
        ];
        let detected = auto_detect_baseline_vars(&cols);
        let pairs: Vec<(&str, BaselineVarType)> = detected
            .iter()
            .map(|v| (v.col_name.as_str(), v.var_type))
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("AGE", BaselineVarType::Continuous),
                ("AGEGR1", BaselineVarType::Categorical),
                ("SEX", BaselineVarType::Categorical),
                ("BMIBL", BaselineVarType::Continuous),
            ]
        );
        assert_eq!(infer_var_type(&meta("SEXN", false)), BaselineVarType::Categorical);
        assert_eq!(infer_var_type(&meta("TRT01AN", false)), BaselineVarType::Categorical);
        assert_eq!(infer_var_type(&meta("AGE", false)), BaselineVarType::Continuous);
    }

    fn sample_baseline_raw() -> BaselineRawData {
        BaselineRawData {
            denom: vec![
                DenomRecord { usubjid: "S1".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
                DenomRecord { usubjid: "S2".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
                DenomRecord { usubjid: "S3".into(), trt_num: Some(2.0), trt_num_text: "2".into(), trt_label: "试验药".into() },
                DenomRecord { usubjid: "S4".into(), trt_num: Some(2.0), trt_num_text: "2".into(), trt_label: "试验药".into() },
            ],
            var_names: vec!["AGE".into(), "SEX".into(), "ECOGN".into()],
            records: vec![
                BaselineRecord { usubjid: "S1".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new(), values: vec![BaselineCell { num: Some(40.0), text: "40".into() }, BaselineCell { num: None, text: "M".into() }, BaselineCell { num: Some(0.0), text: "0".into() }] },
                BaselineRecord { usubjid: "S2".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new(), values: vec![BaselineCell { num: Some(50.0), text: "50".into() }, BaselineCell { num: None, text: ".".into() }, BaselineCell { num: Some(1.0), text: "1".into() }] },
                BaselineRecord { usubjid: "S3".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new(), values: vec![BaselineCell { num: Some(60.0), text: "60".into() }, BaselineCell { num: None, text: "F".into() }, BaselineCell { num: Some(0.0), text: "0".into() }] },
                BaselineRecord { usubjid: "S4".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new(), values: vec![BaselineCell { num: None, text: ".".into() }, BaselineCell { num: None, text: "F".into() }, BaselineCell { num: Some(1.0), text: "1".into() }] },
            ],
            denom_truncated: false,
            data_truncated: false,
        }
    }

    #[test]
    fn aggregate_baseline_handles_mixed_types_denom_modes_and_toggling() {
        let raw = sample_baseline_raw();
        let mut p = BaselineParams::default();
        p.vars = vec![
            BaselineVarConfig { col_name: "AGE".into(), label: "年龄 (岁)".into(), var_type: BaselineVarType::Continuous },
            BaselineVarConfig { col_name: "SEX".into(), label: "性别".into(), var_type: BaselineVarType::Categorical },
            BaselineVarConfig { col_name: "ECOGN".into(), label: "ECOG 评分".into(), var_type: BaselineVarType::Categorical },
        ];
        p.cat_denom_mode = BaselineCatDenomMode::NonMissingN;
        let (sum, gen_rtf) = build_baseline_rtf(&raw, &p).unwrap();
        assert_eq!(sum.variables.len(), 3);
        let BaselineVarSummary::Continuous { stats, missing_counts, .. } = &sum.variables[0] else {
            panic!("expected continuous AGE");
        };
        assert_eq!(stats[0].mean, Some(45.0));
        assert_eq!(missing_counts[1], 1); // S4 missing AGE

        let BaselineVarSummary::Categorical { non_missing_n, rows, .. } = &sum.variables[1] else {
            panic!("expected categorical SEX");
        };
        assert_eq!(non_missing_n, &[1, 2, 3]);
        assert!(rows.last().unwrap().is_missing);
        assert_eq!(rows.last().unwrap().counts, vec![1, 0, 1]);

        // Under NonMissingN, missing row shows bare count "1" without "%"
        let rtf_text = String::from_utf8_lossy(&gen_rtf.bytes);
        assert!(!rtf_text.contains("1 (100.0%)\\cell 0"), "missing row must not attach % in NonMissingN mode");
        assert_eq!(gen_rtf.actual_pages, gen_rtf.planned_pages);

        // Toggle ECOGN from Categorical to Continuous on the same cached BaselineRawData
        p.vars[2].var_type = BaselineVarType::Continuous;
        p.cat_denom_mode = BaselineCatDenomMode::ArmTotalN;
        let sum2 = aggregate_baseline(&raw, &p).unwrap();
        assert!(matches!(&sum2.variables[2], BaselineVarSummary::Continuous { .. }));
    }

    #[test]
    fn build_baseline_rtf_multipage_zero_overflow_zh_and_en() {
        let mut denom = Vec::new();
        let mut var_names = Vec::new();
        let mut vars = Vec::new();
        for i in 0..16 {
            let name = format!("VAR{i:02}");
            var_names.push(name.clone());
            vars.push(BaselineVarConfig {
                col_name: name.clone(),
                label: format!("基线特征指标 {i} (Baseline Characteristic {i})"),
                var_type: if i % 2 == 0 {
                    BaselineVarType::Continuous
                } else {
                    BaselineVarType::Categorical
                },
            });
        }
        let mut records = Vec::new();
        for si in 0..30 {
            let (n, l) = match si % 3 {
                0 => (1.0, "安慰剂"),
                1 => (2.0, "低剂量"),
                _ => (3.0, "高剂量"),
            };
            denom.push(DenomRecord {
                usubjid: format!("S{si:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
            let mut values = Vec::new();
            for vi in 0..16 {
                if vi % 2 == 0 {
                    let v = 30.0 + si as f64 + vi as f64 * 0.5;
                    values.push(BaselineCell { num: Some(v), text: format!("{v}") });
                } else {
                    let c = ["<65", "18-64", ">=65"][(si + vi) % 3];
                    values.push(BaselineCell { num: None, text: c.into() });
                }
            }
            records.push(BaselineRecord {
                usubjid: format!("S{si:03}"),
                trt_num: None,
                trt_num_text: String::new(),
                trt_label: String::new(),
                values,
            });
        }
        let raw = BaselineRawData { denom, var_names, records, denom_truncated: false, data_truncated: false };

        for lang in [TableLang::Chinese, TableLang::English] {
            let mut p = BaselineParams::default();
            p.vars = vars.clone();
            p.apply_lang_defaults(lang);
            let (sum, generated) = build_baseline_rtf(&raw, &p).unwrap();
            assert_eq!(sum.variables.len(), 16);
            assert!(generated.planned_pages >= 2, "lang={lang:?} pages={}", generated.planned_pages);
            assert_eq!(generated.actual_pages, generated.planned_pages, "lang={lang:?}");
            let check = analyze_rtf_pages(&generated.bytes).unwrap();
            assert_eq!(check.planned, generated.planned_pages);
            assert_eq!(check.actual, generated.planned_pages);
            let pdf = convert_to_pdf(&generated.bytes).unwrap();
            assert!(pdf.starts_with(b"%PDF-1.7"));
        }
    }
}
