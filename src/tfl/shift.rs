//! Shift Table（偏移表）：数据模型、基线/基线后交叉统计与二层跨列表头 ODS TAGSETS.RTF 构建。

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::rtf::model::HAlign;
use crate::rtf::writer::{
    FontPair, GeneratedRtfTable, MarginPreset, OdsRtfTableDoc, PaperSize, RtfSuperHeaderCell,
    RtfTableColumn, RtfTableRowSpec, RtfTableStyle, content_width_twips, generate_ods_rtf_table,
};

use super::socpt::{DenomRecord, TableLang, ZeroDisplay};

/// 引擎拉取 Shift Table 所需原始观测数据的请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShiftFetchRequest {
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
    pub baseline_col: String,
    pub post_col: String,
    pub visit_col: Option<String>,
    pub visit_order_col: Option<String>,
    /// 可选：使用检查表自身治疗组变量 `(trt_num_col, trt_label_col)`；
    /// 为 `None` 时按 `USUBJID` 匹配分母表。
    pub data_trt: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct ShiftRecord {
    pub usubjid: String,
    pub param: String,
    pub param_num: Option<f64>,
    pub param_num_text: String,
    pub baseline: String,
    pub post: String,
    pub visit: String,
    pub visit_num: Option<f64>,
    pub visit_num_text: String,
    pub trt_num: Option<f64>,
    pub trt_num_text: String,
    pub trt_label: String,
}

#[derive(Clone, Debug, Default)]
pub struct ShiftRawData {
    pub denom: Vec<DenomRecord>,
    pub records: Vec<ShiftRecord>,
    pub denom_truncated: bool,
    pub data_truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShiftSummaryMode {
    #[default]
    WorstPostBaseline,
    LastPostBaseline,
    ByVisit,
}

impl ShiftSummaryMode {
    pub const ALL: [Self; 3] = [Self::WorstPostBaseline, Self::LastPostBaseline, Self::ByVisit];

    pub fn index(self) -> usize {
        match self {
            Self::WorstPostBaseline => 0,
            Self::LastPostBaseline => 1,
            Self::ByVisit => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::WorstPostBaseline => "基线后最差",
            Self::LastPostBaseline => "基线后末次",
            Self::ByVisit => "按访视",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShiftCategoryPreset {
    #[default]
    Auto,
    LowNormalHigh,
    NormalNcsCs,
    Ctcae0to4,
    Alphabetical,
}

impl ShiftCategoryPreset {
    pub const ALL: [Self; 5] = [
        Self::Auto,
        Self::LowNormalHigh,
        Self::NormalNcsCs,
        Self::Ctcae0to4,
        Self::Alphabetical,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::Auto => 0,
            Self::LowNormalHigh => 1,
            Self::NormalNcsCs => 2,
            Self::Ctcae0to4 => 3,
            Self::Alphabetical => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动识别",
            Self::LowNormalHigh => "低/正常/高",
            Self::NormalNcsCs => "正常/NCS/CS",
            Self::Ctcae0to4 => "CTCAE 0–4",
            Self::Alphabetical => "字母序",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShiftDenomMode {
    #[default]
    ArmTotalN,
    ParamArmN,
    BaselineRowTotal,
}

impl ShiftDenomMode {
    pub const ALL: [Self; 3] = [Self::ArmTotalN, Self::ParamArmN, Self::BaselineRowTotal];

    pub fn index(self) -> usize {
        match self {
            Self::ArmTotalN => 0,
            Self::ParamArmN => 1,
            Self::BaselineRowTotal => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ArmTotalN => "组总 N",
            Self::ParamArmN => "参数有效 N",
            Self::BaselineRowTotal => "基线行合计",
        }
    }
}

/// Shift Table 统计与排版参数。
#[derive(Clone, Debug)]
pub struct ShiftParams {
    pub lang: TableLang,
    pub summary_mode: ShiftSummaryMode,
    pub category_preset: ShiftCategoryPreset,
    pub denom_mode: ShiftDenomMode,
    pub pct_decimals: usize,
    pub include_pct_sign: bool,
    pub zero_display: ZeroDisplay,
    pub include_missing: bool,
    pub include_row_total: bool,
    pub include_col_total: bool,
    pub include_total_arm: bool,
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

impl Default for ShiftParams {
    fn default() -> Self {
        Self {
            lang: TableLang::Chinese,
            summary_mode: ShiftSummaryMode::WorstPostBaseline,
            category_preset: ShiftCategoryPreset::Auto,
            denom_mode: ShiftDenomMode::ArmTotalN,
            pct_decimals: 1,
            include_pct_sign: true,
            zero_display: ZeroDisplay::ZeroOnly,
            include_missing: true,
            include_row_total: true,
            include_col_total: true,
            include_total_arm: false,
            restrict_to_denom_subjects: true,

            paper: PaperSize::A4Landscape,
            margins: MarginPreset::Compact,
            font_pair: FontPair::TimesSimSun,
            body_font_pt: 8.5,
            col0_pct: 26,
            prevent_orphan_group: true,
            repeat_continued_group: true,

            header_left: String::new(),
            title_main: "表 14.3.4 实验室检查相对于基线的偏移表".into(),
            title_sub: "安全性分析集".into(),
            footnote: "注：行表示基线分类，列表示基线后分类。同一受试者在同一参数下仅计 1 例。".into(),
            footer_left: "saside 快速出表".into(),
            footer_right: String::new(),
        }
    }
}

impl ShiftParams {
    pub fn apply_lang_defaults(&mut self, next: TableLang) {
        if self.lang == next {
            return;
        }
        let zh_title = "表 14.3.4 实验室检查相对于基线的偏移表";
        let en_title = "Table 14.3.4 Shift Table of Laboratory Parameters from Baseline";
        let zh_sub = "安全性分析集";
        let en_sub = "Safety Population";
        let zh_fn = "注：行表示基线分类，列表示基线后分类。同一受试者在同一参数下仅计 1 例。";
        let en_fn = "Note: Rows represent baseline category and columns represent post-baseline category. Each subject is counted once per parameter.";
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

// ---------- 类别归一化、严重度排序与显示顺序 ----------

fn missing_label(lang: TableLang) -> &'static str {
    match lang {
        TableLang::Chinese => "缺失",
        TableLang::English => "Missing",
    }
}

fn is_missing_cat(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t == "."
        || t.eq_ignore_ascii_case("missing")
        || t == "缺失"
        || t.eq_ignore_ascii_case("na")
        || t.eq_ignore_ascii_case("n/a")
}

fn parse_ctcae_grade(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let num_part = if let Some(rest) = lower.strip_prefix("grade") {
        rest.trim()
    } else if let Some(rest) = lower.strip_prefix("gr") {
        rest.trim_start_matches('.').trim()
    } else if let Some(rest) = lower.strip_prefix('g') {
        rest.trim()
    } else if let Some(rest) = t.strip_suffix('级') {
        rest.trim()
    } else {
        lower.as_str()
    };
    if num_part.len() == 1 {
        let ch = num_part.as_bytes()[0];
        if (b'0'..=b'5').contains(&ch) {
            return Some((ch - b'0') as u32);
        }
    }
    None
}

fn is_low(t: &str) -> bool {
    let l = t.trim().to_ascii_lowercase();
    matches!(l.as_str(), "low" | "l" | "below" | "abnormally low")
        || matches!(t.trim(), "低" | "偏低")
}

fn is_normal(t: &str) -> bool {
    let l = t.trim().to_ascii_lowercase();
    matches!(l.as_str(), "normal" | "n" | "norm" | "within normal limits" | "wnl")
        || matches!(t.trim(), "正常")
}

fn is_high(t: &str) -> bool {
    let l = t.trim().to_ascii_lowercase();
    matches!(l.as_str(), "high" | "h" | "above" | "abnormally high")
        || matches!(t.trim(), "高" | "偏高")
}

fn is_ncs(t: &str) -> bool {
    let l = t.trim().to_ascii_lowercase();
    l == "ncs"
        || l == "abn ncs"
        || l == "abnormal ncs"
        || l.contains("not clinically significant")
        || t.trim() == "异常无临床意义"
}

fn is_cs(t: &str) -> bool {
    let l = t.trim().to_ascii_lowercase();
    l == "cs"
        || l == "abn cs"
        || l == "abnormal cs"
        || (l.contains("clinically significant") && !l.contains("not clinically significant"))
        || t.trim() == "异常有临床意义"
}

fn is_abnormal_plain(t: &str) -> bool {
    let l = t.trim().to_ascii_lowercase();
    matches!(l.as_str(), "abnormal" | "abn" | "a") || t.trim() == "异常"
}

fn preset_fixed_categories(preset: ShiftCategoryPreset, lang: TableLang) -> Vec<String> {
    match (preset, lang) {
        (ShiftCategoryPreset::LowNormalHigh, TableLang::Chinese) => {
            vec!["低".into(), "正常".into(), "高".into()]
        }
        (ShiftCategoryPreset::LowNormalHigh, TableLang::English) => {
            vec!["Low".into(), "Normal".into(), "High".into()]
        }
        (ShiftCategoryPreset::NormalNcsCs, TableLang::Chinese) => {
            vec!["正常".into(), "异常无临床意义".into(), "异常有临床意义".into()]
        }
        (ShiftCategoryPreset::NormalNcsCs, TableLang::English) => {
            vec!["Normal".into(), "Abnormal, NCS".into(), "Abnormal, CS".into()]
        }
        (ShiftCategoryPreset::Ctcae0to4, TableLang::Chinese) => {
            (0..=4).map(|g| format!("{g}级")).collect()
        }
        (ShiftCategoryPreset::Ctcae0to4, TableLang::English) => {
            (0..=4).map(|g| format!("Grade {g}")).collect()
        }
        _ => Vec::new(),
    }
}

fn canonicalize_category(raw: &str, preset: ShiftCategoryPreset, lang: TableLang) -> (String, bool) {
    let trimmed = raw.trim();
    if is_missing_cat(trimmed) {
        return (missing_label(lang).to_string(), true);
    }
    let out = match preset {
        ShiftCategoryPreset::LowNormalHigh => {
            if is_low(trimmed) {
                match lang { TableLang::Chinese => "低", TableLang::English => "Low" }.into()
            } else if is_normal(trimmed) {
                match lang { TableLang::Chinese => "正常", TableLang::English => "Normal" }.into()
            } else if is_high(trimmed) {
                match lang { TableLang::Chinese => "高", TableLang::English => "High" }.into()
            } else {
                trimmed.to_string()
            }
        }
        ShiftCategoryPreset::NormalNcsCs => {
            if is_normal(trimmed) {
                match lang { TableLang::Chinese => "正常", TableLang::English => "Normal" }.into()
            } else if is_ncs(trimmed) {
                match lang { TableLang::Chinese => "异常无临床意义", TableLang::English => "Abnormal, NCS" }.into()
            } else if is_cs(trimmed) {
                match lang { TableLang::Chinese => "异常有临床意义", TableLang::English => "Abnormal, CS" }.into()
            } else {
                trimmed.to_string()
            }
        }
        ShiftCategoryPreset::Ctcae0to4 => {
            if let Some(g) = parse_ctcae_grade(trimmed) {
                match lang {
                    TableLang::Chinese => format!("{g}级"),
                    TableLang::English => format!("Grade {g}"),
                }
            } else {
                trimmed.to_string()
            }
        }
        ShiftCategoryPreset::Auto | ShiftCategoryPreset::Alphabetical => trimmed.to_string(),
    };
    (out, false)
}

/// 严重度等级：数值越大越差，确保缺失值 (-1) 绝不会覆盖任何真实观测结果。
fn post_severity_rank(raw: &str) -> i32 {
    let t = raw.trim();
    if is_missing_cat(t) {
        return -1;
    }
    if let Some(g) = parse_ctcae_grade(t) {
        return 100 + g as i32;
    }
    if is_cs(t) {
        return 30;
    }
    if is_high(t) {
        return 25;
    }
    if is_ncs(t) || is_abnormal_plain(t) {
        return 22;
    }
    if is_low(t) {
        return 20;
    }
    if is_normal(t) {
        return 10;
    }
    15
}

fn category_display_order(cat: &str, preset: ShiftCategoryPreset) -> (i32, String) {
    if is_missing_cat(cat) {
        return (9999, cat.to_lowercase());
    }
    if preset == ShiftCategoryPreset::Alphabetical {
        return (500, cat.to_lowercase());
    }
    if let Some(g) = parse_ctcae_grade(cat) {
        return (100 + g as i32, cat.to_lowercase());
    }
    let rank = if is_low(cat) {
        0
    } else if is_normal(cat) {
        10
    } else if is_high(cat) {
        20
    } else if is_ncs(cat) {
        25
    } else if is_abnormal_plain(cat) {
        27
    } else if is_cs(cat) {
        30
    } else {
        500
    };
    (rank, cat.to_lowercase())
}

// ---------- 聚合结构与核心逻辑 ----------

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArmKey {
    num_bits: Option<u64>,
    num_text: String,
    label: String,
}

impl ArmKey {
    fn from_values(trt_num: Option<f64>, trt_num_text: &str, trt_label: &str) -> Self {
        let parsed = trt_num
            .filter(|v| v.is_finite())
            .or_else(|| trt_num_text.trim().parse::<f64>().ok().filter(|v| v.is_finite()));
        let num_bits = parsed.map(|v| (if v == 0.0 { 0.0 } else { v }).to_bits());
        Self {
            num_bits,
            num_text: trt_num_text.trim().to_string(),
            label: trt_label.trim().to_string(),
        }
    }

    fn sort_cmp(&self, other: &Self) -> Ordering {
        match (self.num_bits, other.num_bits) {
            (Some(a), Some(b)) => f64::from_bits(a)
                .total_cmp(&f64::from_bits(b))
                .then_with(|| self.label.to_ascii_lowercase().cmp(&other.label.to_ascii_lowercase())),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => self
                .num_text
                .to_ascii_lowercase()
                .cmp(&other.num_text.to_ascii_lowercase())
                .then_with(|| self.label.to_ascii_lowercase().cmp(&other.label.to_ascii_lowercase())),
        }
    }
}

fn opt_num_bits(num: Option<f64>, text: &str) -> Option<u64> {
    num.filter(|v| v.is_finite())
        .or_else(|| text.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
        .map(|v| (if v == 0.0 { 0.0 } else { v }).to_bits())
}

fn cmp_num_then_text(
    a_num: Option<u64>,
    a_name: &str,
    b_num: Option<u64>,
    b_name: &str,
) -> Ordering {
    match (a_num, b_num) {
        (Some(a), Some(b)) => f64::from_bits(a)
            .total_cmp(&f64::from_bits(b))
            .then_with(|| a_name.to_lowercase().cmp(&b_name.to_lowercase())),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a_name.to_lowercase().cmp(&b_name.to_lowercase()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShiftArm {
    pub label: String,
    pub n_denom: usize,
    pub is_total: bool,
}

#[derive(Clone, Debug)]
pub struct ShiftArmMatrix {
    pub arm_idx: usize,
    pub param_arm_n: usize,
    pub matrix: Vec<Vec<usize>>,
    pub row_totals: Vec<usize>,
    pub col_totals: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct ShiftBlockSummary {
    pub title: String,
    pub arms: Vec<ShiftArmMatrix>,
}

#[derive(Clone, Debug)]
pub struct ShiftTableSummary {
    pub arms: Vec<ShiftArm>,
    pub total_n: usize,
    pub categories: Vec<String>,
    pub blocks: Vec<ShiftBlockSummary>,
    pub excluded_records: usize,
    pub denom_truncated: bool,
    pub data_truncated: bool,
}

struct SelectedRec {
    severity: i32,
    visit_ord: Option<u64>,
    input_idx: usize,
    baseline: String,
    post: String,
    base_missing: bool,
    post_missing: bool,
}

fn should_replace(existing: &SelectedRec, cand: &SelectedRec, mode: ShiftSummaryMode) -> bool {
    let later = match (existing.visit_ord, cand.visit_ord) {
        (Some(a), Some(b)) => f64::from_bits(b).total_cmp(&f64::from_bits(a)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
    .then_with(|| cand.input_idx.cmp(&existing.input_idx));

    match mode {
        ShiftSummaryMode::WorstPostBaseline | ShiftSummaryMode::ByVisit => {
            match cand.severity.cmp(&existing.severity) {
                Ordering::Greater => true,
                Ordering::Less => false,
                Ordering::Equal => later == Ordering::Greater,
            }
        }
        ShiftSummaryMode::LastPostBaseline => {
            // 若候选为缺失而已有非缺失，避免被空记录冲掉。
            if cand.post_missing && !existing.post_missing {
                return false;
            }
            if !cand.post_missing && existing.post_missing {
                return true;
            }
            later == Ordering::Greater
        }
    }
}

/// 聚合分母表与检查表，生成 Shift Table 交叉矩阵统计。
pub fn aggregate_shift(
    raw: &ShiftRawData,
    params: &ShiftParams,
) -> Result<ShiftTableSummary, String> {
    let mut arm_subjects: Vec<(ArmKey, HashSet<String>)> = Vec::new();
    let mut arm_lookup: HashMap<(Option<u64>, String, String), usize> = HashMap::new();
    let mut all_denom_subjects: HashSet<String> = HashSet::new();

    for rec in &raw.denom {
        let subj = rec.usubjid.trim();
        if subj.is_empty() {
            continue;
        }
        let label = rec.trt_label.trim();
        let num_text = rec.trt_num_text.trim();
        if label.is_empty() && num_text.is_empty() && rec.trt_num.is_none() {
            continue;
        }
        let display_label = if !label.is_empty() {
            label.to_string()
        } else if !num_text.is_empty() {
            num_text.to_string()
        } else {
            rec.trt_num.map(|v| format!("{v}")).unwrap_or_default()
        };
        let key = ArmKey::from_values(rec.trt_num, num_text, &display_label);
        let lk = (key.num_bits, key.num_text.clone(), key.label.clone());
        let idx = *arm_lookup.entry(lk).or_insert_with(|| {
            let i = arm_subjects.len();
            arm_subjects.push((key, HashSet::new()));
            i
        });
        arm_subjects[idx].1.insert(subj.to_string());
        all_denom_subjects.insert(subj.to_string());
    }

    if arm_subjects.is_empty() || all_denom_subjects.is_empty() {
        return Err("分母表中未找到有效的受试者与治疗组记录，请检查表名、筛选条件和变量映射".into());
    }

    let mut order: Vec<usize> = (0..arm_subjects.len()).collect();
    order.sort_by(|&a, &b| arm_subjects[a].0.sort_cmp(&arm_subjects[b].0));

    let mut arms = Vec::with_capacity(order.len() + usize::from(params.include_total_arm));
    let mut sorted_lookup: HashMap<(Option<u64>, String, String), usize> = HashMap::new();
    let mut subj_to_arm: HashMap<String, usize> = HashMap::new();

    for (new_idx, old_idx) in order.into_iter().enumerate() {
        let (key, subjs) = &arm_subjects[old_idx];
        sorted_lookup.insert((key.num_bits, key.num_text.clone(), key.label.clone()), new_idx);
        for s in subjs {
            subj_to_arm.entry(s.clone()).or_insert(new_idx);
        }
        arms.push(ShiftArm {
            label: key.label.clone(),
            n_denom: subjs.len(),
            is_total: false,
        });
    }

    let real_arm_count = arms.len();
    let total_n = all_denom_subjects.len();
    let total_arm_idx = if params.include_total_arm {
        let idx = arms.len();
        arms.push(ShiftArm {
            label: match params.lang {
                TableLang::Chinese => "合计".into(),
                TableLang::English => "Total".into(),
            },
            n_denom: total_n,
            is_total: true,
        });
        Some(idx)
    } else {
        None
    };

    #[derive(Clone, Hash, PartialEq, Eq)]
    struct BlockKey {
        param_name: String,
        visit_name: String,
    }
    struct BlockMeta {
        param_num: Option<u64>,
        visit_num: Option<u64>,
        by_arm_subj: HashMap<(usize, String), SelectedRec>,
        total_subj: HashMap<String, SelectedRec>,
    }

    let mut blocks_map: HashMap<BlockKey, BlockMeta> = HashMap::new();
    let mut observed_cats: BTreeSet<String> = BTreeSet::new();
    let mut any_missing_obs = false;
    let mut excluded_records = 0usize;

    for (input_idx, rec) in raw.records.iter().enumerate() {
        let subj = rec.usubjid.trim();
        let param = rec.param.trim();
        if subj.is_empty() || param.is_empty() {
            excluded_records += 1;
            continue;
        }
        let has_rec_trt = !rec.trt_label.trim().is_empty()
            || !rec.trt_num_text.trim().is_empty()
            || rec.trt_num.is_some();
        let arm_idx = if has_rec_trt {
            if params.restrict_to_denom_subjects && !all_denom_subjects.contains(subj) {
                excluded_records += 1;
                continue;
            }
            let display_label = if !rec.trt_label.trim().is_empty() {
                rec.trt_label.trim().to_string()
            } else if !rec.trt_num_text.trim().is_empty() {
                rec.trt_num_text.trim().to_string()
            } else {
                rec.trt_num.map(|v| format!("{v}")).unwrap_or_default()
            };
            let key = ArmKey::from_values(rec.trt_num, rec.trt_num_text.trim(), &display_label);
            let lk = (key.num_bits, key.num_text, key.label);
            match sorted_lookup.get(&lk).copied() {
                Some(idx) => idx,
                None => {
                    excluded_records += 1;
                    continue;
                }
            }
        } else {
            match subj_to_arm.get(subj).copied() {
                Some(idx) => idx,
                None => {
                    excluded_records += 1;
                    continue;
                }
            }
        };

        let (base_cat, base_miss) = canonicalize_category(&rec.baseline, params.category_preset, params.lang);
        let (post_cat, post_miss) = canonicalize_category(&rec.post, params.category_preset, params.lang);
        if !params.include_missing && (base_miss || post_miss) {
            continue;
        }

        let visit_name = if params.summary_mode == ShiftSummaryMode::ByVisit {
            let v = rec.visit.trim();
            if v.is_empty() {
                match params.lang { TableLang::Chinese => "未指定访视", TableLang::English => "Unspecified Visit" }.to_string()
            } else {
                v.to_string()
            }
        } else {
            String::new()
        };

        let p_num = opt_num_bits(rec.param_num, &rec.param_num_text);
        let v_num = opt_num_bits(rec.visit_num, &rec.visit_num_text);
        let bk = BlockKey {
            param_name: param.to_string(),
            visit_name,
        };
        let meta = blocks_map.entry(bk).or_insert_with(|| BlockMeta {
            param_num: p_num,
            visit_num: v_num,
            by_arm_subj: HashMap::new(),
            total_subj: HashMap::new(),
        });
        if meta.param_num.is_none() && p_num.is_some() {
            meta.param_num = p_num;
        }
        if meta.visit_num.is_none() && v_num.is_some() {
            meta.visit_num = v_num;
        }

        let cand = SelectedRec {
            severity: post_severity_rank(&rec.post),
            visit_ord: v_num,
            input_idx,
            baseline: base_cat,
            post: post_cat,
            base_missing: base_miss,
            post_missing: post_miss,
        };
        let slot = (arm_idx, subj.to_string());
        match meta.by_arm_subj.get(&slot) {
            Some(existing) if !should_replace(existing, &cand, params.summary_mode) => {}
            _ => {
                meta.by_arm_subj.insert(
                    slot,
                    SelectedRec {
                        severity: cand.severity,
                        visit_ord: cand.visit_ord,
                        input_idx: cand.input_idx,
                        baseline: cand.baseline.clone(),
                        post: cand.post.clone(),
                        base_missing: cand.base_missing,
                        post_missing: cand.post_missing,
                    },
                );
            }
        }
        if total_arm_idx.is_some() {
            match meta.total_subj.get(subj) {
                Some(existing) if !should_replace(existing, &cand, params.summary_mode) => {}
                _ => {
                    meta.total_subj.insert(subj.to_string(), cand);
                }
            }
        }
    }

    // 根据最终入选记录收集类别，保证未入选的被覆盖缺失不会制造多余空列。
    for meta in blocks_map.values() {
        for sel in meta.by_arm_subj.values() {
            if sel.base_missing || sel.post_missing {
                any_missing_obs = true;
            }
            if !sel.base_missing {
                observed_cats.insert(sel.baseline.clone());
            }
            if !sel.post_missing {
                observed_cats.insert(sel.post.clone());
            }
        }
    }

    let mut cat_set: BTreeSet<String> = BTreeSet::new();
    for fixed in preset_fixed_categories(params.category_preset, params.lang) {
        cat_set.insert(fixed);
    }
    for obs in observed_cats {
        cat_set.insert(obs);
    }
    let mut categories: Vec<String> = cat_set.into_iter().collect();
    categories.sort_by(|a, b| {
        category_display_order(a, params.category_preset)
            .cmp(&category_display_order(b, params.category_preset))
    });
    if params.include_missing && any_missing_obs {
        let ml = missing_label(params.lang).to_string();
        if !categories.iter().any(|c| c == &ml) {
            categories.push(ml);
        }
    }
    if categories.is_empty() {
        categories = preset_fixed_categories(ShiftCategoryPreset::LowNormalHigh, params.lang);
    }

    let cat_index: HashMap<&str, usize> = categories
        .iter()
        .enumerate()
        .map(|(i, c)| (c.as_str(), i))
        .collect();
    let k = categories.len();

    let mut block_entries: Vec<(BlockKey, BlockMeta)> = blocks_map.into_iter().collect();
    block_entries.sort_by(|(ka, ma), (kb, mb)| {
        cmp_num_then_text(ma.param_num, &ka.param_name, mb.param_num, &kb.param_name).then_with(|| {
            cmp_num_then_text(ma.visit_num, &ka.visit_name, mb.visit_num, &kb.visit_name)
        })
    });

    let mut blocks = Vec::with_capacity(block_entries.len());
    for (bk, meta) in block_entries {
        let title = if bk.visit_name.is_empty() {
            bk.param_name
        } else {
            format!("{} — {}", bk.param_name, bk.visit_name)
        };
        let mut arm_matrices: Vec<ShiftArmMatrix> = Vec::with_capacity(arms.len());
        for a in 0..real_arm_count {
            let mut matrix = vec![vec![0usize; k]; k];
            let mut row_totals = vec![0usize; k];
            let mut col_totals = vec![0usize; k];
            let mut param_arm_n = 0usize;
            for ((ai, _), sel) in &meta.by_arm_subj {
                if *ai != a {
                    continue;
                }
                if let (Some(&bi), Some(&pi)) = (
                    cat_index.get(sel.baseline.as_str()),
                    cat_index.get(sel.post.as_str()),
                ) {
                    matrix[bi][pi] += 1;
                    row_totals[bi] += 1;
                    col_totals[pi] += 1;
                    param_arm_n += 1;
                }
            }
            arm_matrices.push(ShiftArmMatrix {
                arm_idx: a,
                param_arm_n,
                matrix,
                row_totals,
                col_totals,
            });
        }
        if let Some(t_idx) = total_arm_idx {
            let mut matrix = vec![vec![0usize; k]; k];
            let mut row_totals = vec![0usize; k];
            let mut col_totals = vec![0usize; k];
            let mut param_arm_n = 0usize;
            for sel in meta.total_subj.values() {
                if let (Some(&bi), Some(&pi)) = (
                    cat_index.get(sel.baseline.as_str()),
                    cat_index.get(sel.post.as_str()),
                ) {
                    matrix[bi][pi] += 1;
                    row_totals[bi] += 1;
                    col_totals[pi] += 1;
                    param_arm_n += 1;
                }
            }
            arm_matrices.push(ShiftArmMatrix {
                arm_idx: t_idx,
                param_arm_n,
                matrix,
                row_totals,
                col_totals,
            });
        }
        blocks.push(ShiftBlockSummary {
            title,
            arms: arm_matrices,
        });
    }

    Ok(ShiftTableSummary {
        arms,
        total_n,
        categories,
        blocks,
        excluded_records,
        denom_truncated: raw.denom_truncated,
        data_truncated: raw.data_truncated,
    })
}

fn format_shift_cell(count: usize, denom: usize, params: &ShiftParams) -> String {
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

/// 聚合并使用自研 RTF 排版引擎生成带二层跨列表头的横向三线 Shift Table。
pub fn build_shift_rtf(
    raw: &ShiftRawData,
    params: &ShiftParams,
) -> Result<(ShiftTableSummary, GeneratedRtfTable), String> {
    let summary = aggregate_shift(raw, params)?;
    let total_w = content_width_twips(params.paper, params.margins);
    let k = summary.categories.len();
    let post_cols = k + usize::from(params.include_row_total);

    let min_stat_w = 720;
    let col1_w = (total_w * 13 / 100).clamp(1100, 2200);
    let max_col0 = (total_w - col1_w - (post_cols as i32) * min_stat_w).max(1800);
    let desired_col0 = (total_w * params.col0_pct.clamp(18, 42) / 100).clamp(1800, max_col0);
    let rem_w = (total_w - desired_col0 - col1_w).max(post_cols as i32 * 480);
    let stat_w = rem_w / (post_cols as i32);
    let col0_w = total_w - col1_w - stat_w * (post_cols as i32);

    let mut columns = Vec::with_capacity(2 + post_cols);
    columns.push(RtfTableColumn {
        header_lines: match params.lang {
            TableLang::Chinese => vec!["参数 / 治疗组".into()],
            TableLang::English => vec!["Parameter / Treatment".into()],
        },
        width_twips: col0_w,
        align: HAlign::Left,
    });
    columns.push(RtfTableColumn {
        header_lines: match params.lang {
            TableLang::Chinese => vec!["基线状态".into()],
            TableLang::English => vec!["Baseline".into()],
        },
        width_twips: col1_w,
        align: HAlign::Left,
    });
    for cat in &summary.categories {
        columns.push(RtfTableColumn {
            header_lines: vec![cat.clone()],
            width_twips: stat_w,
            align: HAlign::Center,
        });
    }
    if params.include_row_total {
        columns.push(RtfTableColumn {
            header_lines: vec![match params.lang {
                TableLang::Chinese => "合计".into(),
                TableLang::English => "Total".into(),
            }],
            width_twips: stat_w,
            align: HAlign::Center,
        });
    }

    let super_title = match (params.summary_mode, params.lang) {
        (ShiftSummaryMode::WorstPostBaseline, TableLang::Chinese) => "基线后最差结果 n (%)",
        (ShiftSummaryMode::WorstPostBaseline, TableLang::English) => "Worst Post-Baseline n (%)",
        (ShiftSummaryMode::LastPostBaseline, TableLang::Chinese) => "基线后末次结果 n (%)",
        (ShiftSummaryMode::LastPostBaseline, TableLang::English) => "Last Post-Baseline n (%)",
        (ShiftSummaryMode::ByVisit, TableLang::Chinese) => "基线后访视结果 n (%)",
        (ShiftSummaryMode::ByVisit, TableLang::English) => "Post-Baseline Visit n (%)",
    };
    let super_headers = vec![
        RtfSuperHeaderCell {
            span: 2,
            text: String::new(),
            align: HAlign::Left,
            bottom_rule: false,
        },
        RtfSuperHeaderCell {
            span: post_cols,
            text: super_title.to_string(),
            align: HAlign::Center,
            bottom_rule: true,
        },
    ];

    let total_lbl = match params.lang {
        TableLang::Chinese => "合计",
        TableLang::English => "Total",
    };

    let mut rows = Vec::new();
    if summary.blocks.is_empty() {
        let mut cells = vec![String::new(); 2 + post_cols];
        cells[0] = match params.lang {
            TableLang::Chinese => "无符合条件的检查记录".into(),
            TableLang::English => "No eligible records found".into(),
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
        for block in &summary.blocks {
            let mut hdr_cells = vec![String::new(); 2 + post_cols];
            hdr_cells[0] = block.title.clone();
            rows.push(RtfTableRowSpec {
                cells: hdr_cells,
                bold: true,
                col0_indent_twips: 0,
                space_before_twips: 30,
                is_group_header: true,
                group_label: Some(block.title.clone()),
            });

            for am in &block.arms {
                let arm = &summary.arms[am.arm_idx];
                let arm_label = format!("{} (N={})", arm.label, arm.n_denom);
                let col_denom_base = match params.denom_mode {
                    ShiftDenomMode::ArmTotalN => arm.n_denom,
                    ShiftDenomMode::ParamArmN => am.param_arm_n,
                    ShiftDenomMode::BaselineRowTotal => am.param_arm_n,
                };

                for (bi, base_cat) in summary.categories.iter().enumerate() {
                    let denom = match params.denom_mode {
                        ShiftDenomMode::ArmTotalN => arm.n_denom,
                        ShiftDenomMode::ParamArmN => am.param_arm_n,
                        ShiftDenomMode::BaselineRowTotal => am.row_totals[bi],
                    };
                    let mut cells = Vec::with_capacity(2 + post_cols);
                    cells.push(if bi == 0 { arm_label.clone() } else { String::new() });
                    cells.push(base_cat.clone());
                    for pi in 0..k {
                        cells.push(format_shift_cell(am.matrix[bi][pi], denom, params));
                    }
                    if params.include_row_total {
                        let rt_denom = match params.denom_mode {
                            ShiftDenomMode::ArmTotalN => arm.n_denom,
                            ShiftDenomMode::ParamArmN => am.param_arm_n,
                            ShiftDenomMode::BaselineRowTotal => am.row_totals[bi],
                        };
                        cells.push(format_shift_cell(am.row_totals[bi], rt_denom, params));
                    }
                    rows.push(RtfTableRowSpec {
                        cells,
                        bold: false,
                        col0_indent_twips: 140,
                        space_before_twips: if bi == 0 { 12 } else { 0 },
                        is_group_header: false,
                        group_label: None,
                    });
                }

                if params.include_col_total {
                    let mut cells = Vec::with_capacity(2 + post_cols);
                    cells.push(String::new());
                    cells.push(total_lbl.to_string());
                    for pi in 0..k {
                        cells.push(format_shift_cell(am.col_totals[pi], col_denom_base, params));
                    }
                    if params.include_row_total {
                        cells.push(format_shift_cell(am.param_arm_n, col_denom_base, params));
                    }
                    rows.push(RtfTableRowSpec {
                        cells,
                        bold: true,
                        col0_indent_twips: 140,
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

    fn sample_shift_raw() -> ShiftRawData {
        ShiftRawData {
            denom: vec![
                DenomRecord { usubjid: "S1".into(), trt_num: Some(10.0), trt_num_text: "10".into(), trt_label: "高剂量".into() },
                DenomRecord { usubjid: "S2".into(), trt_num: Some(2.0), trt_num_text: "2".into(), trt_label: "低剂量".into() },
                DenomRecord { usubjid: "S3".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
                DenomRecord { usubjid: "S4".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
            ],
            records: vec![
                // S1: Visit 1 High, Visit 2 Normal, Visit 3 missing -> Worst=High, Last=Normal
                ShiftRecord { usubjid: "S1".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "NORMAL".into(), post: "HIGH".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                ShiftRecord { usubjid: "S1".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "NORMAL".into(), post: "NORMAL".into(), visit: "Week 4".into(), visit_num: Some(4.0), visit_num_text: "4".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                ShiftRecord { usubjid: "S1".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "NORMAL".into(), post: ".".into(), visit: "Week 8".into(), visit_num: Some(8.0), visit_num_text: "8".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                // S2: Low -> Low
                ShiftRecord { usubjid: "S2".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "LOW".into(), post: "LOW".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                // S3: Normal -> Low
                ShiftRecord { usubjid: "S3".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "NORMAL".into(), post: "LOW".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                // Outsider should be excluded
                ShiftRecord { usubjid: "OUT".into(), param: "ALT (U/L)".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "NORMAL".into(), post: "HIGH".into(), visit: "Week 2".into(), visit_num: Some(2.0), visit_num_text: "2".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
            ],
            denom_truncated: false,
            data_truncated: false,
        }
    }

    #[test]
    fn aggregate_shift_worst_last_by_visit_and_denom_modes() {
        let raw = sample_shift_raw();
        let mut p = ShiftParams::default();
        p.category_preset = ShiftCategoryPreset::LowNormalHigh;
        p.include_total_arm = true;

        // WorstPostBaseline: S1 keeps HIGH despite later NORMAL and missing "."
        let s_worst = aggregate_shift(&raw, &p).unwrap();
        assert_eq!(
            s_worst.arms.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(),
            vec!["安慰剂", "低剂量", "高剂量", "合计"]
        );
        assert_eq!(s_worst.excluded_records, 1);
        assert_eq!(s_worst.categories, vec!["低", "正常", "高"]);
        let b = &s_worst.blocks[0];
        // arm 2 (高剂量): Normal (1) -> High (2) = 1
        assert_eq!(b.arms[2].matrix[1][2], 1);
        assert_eq!(b.arms[2].matrix[1][1], 0);
        // arm 3 (合计): param_arm_n = 3 (S1, S2, S3)
        assert_eq!(b.arms[3].param_arm_n, 3);

        // LastPostBaseline: S1 keeps NORMAL (missing Week 8 does not overwrite Week 4)
        p.summary_mode = ShiftSummaryMode::LastPostBaseline;
        let s_last = aggregate_shift(&raw, &p).unwrap();
        assert_eq!(s_last.blocks[0].arms[2].matrix[1][1], 1);
        assert_eq!(s_last.blocks[0].arms[2].matrix[1][2], 0);

        // ByVisit: Week 2 and Week 4 and Week 8 blocks
        p.summary_mode = ShiftSummaryMode::ByVisit;
        let s_visit = aggregate_shift(&raw, &p).unwrap();
        assert_eq!(s_visit.blocks.len(), 3);
        assert!(s_visit.blocks[0].title.contains("Week 2"));
        assert!(s_visit.blocks[1].title.contains("Week 4"));
        assert!(s_visit.blocks[2].title.contains("Week 8"));

        // Verify BaselineRowTotal formatting (1 out of 1 -> 100.0%)
        p.summary_mode = ShiftSummaryMode::WorstPostBaseline;
        p.denom_mode = ShiftDenomMode::BaselineRowTotal;
        assert_eq!(format_shift_cell(1, 1, &p), "1 (100.0%)");
        p.denom_mode = ShiftDenomMode::ArmTotalN;
        assert_eq!(format_shift_cell(1, 2, &p), "1 (50.0%)");
    }

    #[test]
    fn aggregate_shift_ctcae_preset_canonicalizes_and_orders_grades() {
        let raw = ShiftRawData {
            denom: vec![
                DenomRecord { usubjid: "S1".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "A".into() },
                DenomRecord { usubjid: "S2".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "A".into() },
            ],
            records: vec![
                ShiftRecord { usubjid: "S1".into(), param: "ANC".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "0".into(), post: "Grade 2".into(), visit: String::new(), visit_num: None, visit_num_text: String::new(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                ShiftRecord { usubjid: "S2".into(), param: "ANC".into(), param_num: Some(1.0), param_num_text: "1".into(), baseline: "G1".into(), post: "3级".into(), visit: String::new(), visit_num: None, visit_num_text: String::new(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
            ],
            denom_truncated: false,
            data_truncated: false,
        };
        let mut p = ShiftParams::default();
        p.category_preset = ShiftCategoryPreset::Ctcae0to4;
        let sum = aggregate_shift(&raw, &p).unwrap();
        assert_eq!(sum.categories, vec!["0级", "1级", "2级", "3级", "4级"]);
        assert_eq!(sum.blocks[0].arms[0].matrix[0][2], 1);
        assert_eq!(sum.blocks[0].arms[0].matrix[1][3], 1);
    }

    #[test]
    fn build_shift_rtf_multipage_zero_overflow_zh_and_en() {
        let mut denom = Vec::new();
        for i in 0..30 {
            let (n, l) = match i % 3 {
                0 => (1.0, "安慰剂"),
                1 => (2.0, "低剂量"),
                _ => (10.0, "高剂量"),
            };
            denom.push(DenomRecord {
                usubjid: format!("S{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
        }
        let mut records = Vec::new();
        for pi in 0..6 {
            for i in 0..30 {
                let b = ["LOW", "NORMAL", "HIGH"][i % 3];
                let po = ["LOW", "NORMAL", "HIGH"][(i + pi) % 3];
                records.push(ShiftRecord {
                    usubjid: format!("S{i:03}"),
                    param: format!("指标 {pi} (Lab Param {pi})"),
                    param_num: Some((pi + 1) as f64),
                    param_num_text: format!("{}", pi + 1),
                    baseline: b.into(),
                    post: po.into(),
                    visit: "Week 4".into(),
                    visit_num: Some(4.0),
                    visit_num_text: "4".into(),
                    trt_num: None,
                    trt_num_text: String::new(),
                    trt_label: String::new(),
                });
            }
        }
        let raw = ShiftRawData { denom, records, denom_truncated: false, data_truncated: false };

        for lang in [TableLang::Chinese, TableLang::English] {
            let mut p = ShiftParams::default();
            p.category_preset = ShiftCategoryPreset::LowNormalHigh;
            p.apply_lang_defaults(lang);
            let (sum, generated) = build_shift_rtf(&raw, &p).unwrap();
            assert_eq!(sum.blocks.len(), 6);
            assert!(generated.planned_pages >= 2, "lang={lang:?} pages={}", generated.planned_pages);
            assert_eq!(generated.actual_pages, generated.planned_pages, "lang={lang:?}");
            let check = analyze_rtf_pages(&generated.bytes).unwrap();
            assert_eq!(check.planned, generated.planned_pages);
            assert_eq!(check.actual, generated.planned_pages);
            let text = String::from_utf8_lossy(&generated.bytes);
            if lang == TableLang::Chinese {
                assert!(text.contains(r"\u32493?"), "expected (续) continuation header");
            } else {
                assert!(text.contains("(Continued)"), "expected (Continued) continuation header");
            }
            let pdf = convert_to_pdf(&generated.bytes).unwrap();
            assert!(pdf.starts_with(b"%PDF-1.7"));
        }
    }
}
