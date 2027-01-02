//! SOC / PT 不良事件汇总表：数据模型、聚合统计与 ODS TAGSETS.RTF 构建。

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

use crate::annotations::ColumnMeta;
use crate::rtf::model::HAlign;
use crate::rtf::writer::{
    FontPair, GeneratedRtfTable, MarginPreset, OdsRtfTableDoc, PaperSize, RtfTableColumn,
    RtfTableRowSpec, RtfTableStyle, content_width_twips, generate_ods_rtf_table,
};

/// 引擎拉取 SOC/PT 所需原始观测数据的请求。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocPtFetchRequest {
    pub denom_lib: String,
    pub denom_ds: String,
    pub denom_filter: Option<String>,
    pub denom_usubjid: String,
    pub denom_trt_num: String,
    pub denom_trt_label: String,

    pub event_lib: String,
    pub event_ds: String,
    pub event_filter: Option<String>,
    pub event_usubjid: String,
    pub event_soc: String,
    pub event_pt: String,
    /// 可选：使用事件表自身治疗组变量 `(trt_num_col, trt_label_col)`；
    /// 为 `None` 时按 `USUBJID` 匹配分母表。
    pub event_trt: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct DenomRecord {
    pub usubjid: String,
    pub trt_num: Option<f64>,
    pub trt_num_text: String,
    pub trt_label: String,
}

#[derive(Clone, Debug)]
pub struct EventRecord {
    pub usubjid: String,
    pub soc: String,
    pub pt: String,
    pub trt_num: Option<f64>,
    pub trt_num_text: String,
    pub trt_label: String,
}

#[derive(Clone, Debug, Default)]
pub struct SocPtRawData {
    pub denom: Vec<DenomRecord>,
    pub events: Vec<EventRecord>,
    pub denom_truncated: bool,
    pub event_truncated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableLang {
    #[default]
    Chinese,
    English,
}

impl TableLang {
    pub const ALL: [Self; 2] = [Self::Chinese, Self::English];

    pub fn index(self) -> usize {
        match self {
            Self::Chinese => 0,
            Self::English => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Chinese => "中文",
            Self::English => "English",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatDisplayMode {
    #[default]
    NPct,
    NPctEventSpace,
    NPctEventBracket,
}

impl StatDisplayMode {
    pub const ALL: [Self; 3] = [Self::NPct, Self::NPctEventSpace, Self::NPctEventBracket];

    pub fn index(self) -> usize {
        match self {
            Self::NPct => 0,
            Self::NPctEventSpace => 1,
            Self::NPctEventBracket => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::NPct => "n (%)",
            Self::NPctEventSpace => "n (%) m",
            Self::NPctEventBracket => "n (%) [m]",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZeroDisplay {
    #[default]
    ZeroOnly,
    ZeroWithPct,
}

impl ZeroDisplay {
    pub const ALL: [Self; 2] = [Self::ZeroOnly, Self::ZeroWithPct];

    pub fn index(self) -> usize {
        match self {
            Self::ZeroOnly => 0,
            Self::ZeroWithPct => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ZeroOnly => "0",
            Self::ZeroWithPct => "0 (0.0%)",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SocPtSortOrder {
    #[default]
    TotalDescThenAlpha,
    FirstArmDescThenAlpha,
    Alphabetical,
}

impl SocPtSortOrder {
    pub const ALL: [Self; 3] = [
        Self::TotalDescThenAlpha,
        Self::FirstArmDescThenAlpha,
        Self::Alphabetical,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::TotalDescThenAlpha => 0,
            Self::FirstArmDescThenAlpha => 1,
            Self::Alphabetical => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TotalDescThenAlpha => "合计降序",
            Self::FirstArmDescThenAlpha => "首组降序",
            Self::Alphabetical => "字母序",
        }
    }
}

/// SOC/PT 汇总表统计与排版参数。
#[derive(Clone, Debug)]
pub struct SocPtParams {
    pub lang: TableLang,
    pub stat_mode: StatDisplayMode,
    pub pct_decimals: usize,
    pub include_pct_sign: bool,
    pub zero_display: ZeroDisplay,
    pub include_total: bool,
    pub include_overall_row: bool,
    pub bold_soc: bool,
    pub sort_order: SocPtSortOrder,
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

impl Default for SocPtParams {
    fn default() -> Self {
        Self {
            lang: TableLang::Chinese,
            stat_mode: StatDisplayMode::NPct,
            pct_decimals: 1,
            include_pct_sign: true,
            zero_display: ZeroDisplay::ZeroOnly,
            include_total: true,
            include_overall_row: true,
            bold_soc: true,
            sort_order: SocPtSortOrder::TotalDescThenAlpha,
            restrict_to_denom_subjects: true,

            paper: PaperSize::A4Landscape,
            margins: MarginPreset::Compact,
            font_pair: FontPair::TimesSimSun,
            body_font_pt: 8.5,
            col0_pct: 38,
            prevent_orphan_group: true,
            repeat_continued_group: true,

            header_left: String::new(),
            title_main: "表 14.3.1 按系统器官分类 (SOC) 和首选术语 (PT) 汇总的不良事件".into(),
            title_sub: "安全性分析集".into(),
            footnote: "注：同一受试者在同一 SOC 或 PT 下发生多次不良事件仅计 1 例。百分比基于各组受试者总数 (N) 计算。".into(),
            footer_left: "saside 快速出表".into(),
            footer_right: String::new(),
        }
    }
}

impl SocPtParams {
    /// 切换语言时仅替换默认模板文案，不覆盖用户自定义文本。
    pub fn apply_lang_defaults(&mut self, next: TableLang) {
        if self.lang == next {
            return;
        }
        let zh_title = "表 14.3.1 按系统器官分类 (SOC) 和首选术语 (PT) 汇总的不良事件";
        let en_title = "Table 14.3.1 Summary of Adverse Events by System Organ Class and Preferred Term";
        let zh_sub = "安全性分析集";
        let en_sub = "Safety Population";
        let zh_fn = "注：同一受试者在同一 SOC 或 PT 下发生多次不良事件仅计 1 例。百分比基于各组受试者总数 (N) 计算。";
        let en_fn = "Note: Subjects with multiple events within the same SOC or PT are counted once. Percentages are based on N in each column.";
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct ArmKey {
    num_bits: Option<u64>,
    num_text: String,
    label: String,
}

impl ArmKey {
    fn from_values(trt_num: Option<f64>, trt_num_text: &str, trt_label: &str) -> Self {
        let parsed_num = trt_num
            .filter(|v| v.is_finite())
            .or_else(|| trt_num_text.trim().parse::<f64>().ok().filter(|v| v.is_finite()));
        let canonical_num = parsed_num.map(|v| {
            let v = if v == 0.0 { 0.0 } else { v };
            v.to_bits()
        });
        Self {
            num_bits: canonical_num,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreatmentArm {
    pub sort_num_text: String,
    pub label: String,
    pub n_denom: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CellCount {
    pub subjects: usize,
    pub events: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PtRowSummary {
    pub name: String,
    pub arm_counts: Vec<CellCount>,
    pub total_count: CellCount,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocGroupSummary {
    pub name: String,
    pub arm_counts: Vec<CellCount>,
    pub total_count: CellCount,
    pub pts: Vec<PtRowSummary>,
}

#[derive(Clone, Debug)]
pub struct SocPtTableSummary {
    pub arms: Vec<TreatmentArm>,
    pub total_n: usize,
    pub overall_arm_counts: Vec<CellCount>,
    pub overall_total: CellCount,
    pub soc_groups: Vec<SocGroupSummary>,
    pub excluded_event_rows: usize,
    pub denom_truncated: bool,
    pub event_truncated: bool,
}

#[derive(Default)]
struct CountBucket {
    subjects: HashSet<String>,
    events: usize,
}

impl CountBucket {
    fn record(&mut self, usubjid: &str) {
        self.subjects.insert(usubjid.to_string());
        self.events += 1;
    }

    fn to_count(&self) -> CellCount {
        CellCount {
            subjects: self.subjects.len(),
            events: self.events,
        }
    }
}

struct ArmStats {
    buckets: Vec<CountBucket>,
    total: CountBucket,
}

impl ArmStats {
    fn new(arm_count: usize) -> Self {
        Self {
            buckets: (0..arm_count).map(|_| CountBucket::default()).collect(),
            total: CountBucket::default(),
        }
    }

    fn record(&mut self, arm_idx: usize, usubjid: &str) {
        self.buckets[arm_idx].record(usubjid);
        self.total.record(usubjid);
    }

    fn finalize(&self) -> (Vec<CellCount>, CellCount) {
        (
            self.buckets.iter().map(CountBucket::to_count).collect(),
            self.total.to_count(),
        )
    }
}

fn uncoded_label(lang: TableLang) -> &'static str {
    match lang {
        TableLang::Chinese => "未编码",
        TableLang::English => "Uncoded",
    }
}

fn compare_rows(
    sort: SocPtSortOrder,
    a_name: &str,
    a_arms: &[CellCount],
    a_total: CellCount,
    b_name: &str,
    b_arms: &[CellCount],
    b_total: CellCount,
) -> Ordering {
    let alpha = || a_name.to_lowercase().cmp(&b_name.to_lowercase()).then_with(|| a_name.cmp(b_name));
    match sort {
        SocPtSortOrder::TotalDescThenAlpha => b_total
            .subjects
            .cmp(&a_total.subjects)
            .then_with(|| b_total.events.cmp(&a_total.events))
            .then_with(alpha),
        SocPtSortOrder::FirstArmDescThenAlpha => {
            let a0 = a_arms.first().copied().unwrap_or_default();
            let b0 = b_arms.first().copied().unwrap_or_default();
            b0.subjects
                .cmp(&a0.subjects)
                .then_with(|| b_total.subjects.cmp(&a_total.subjects))
                .then_with(alpha)
        }
        SocPtSortOrder::Alphabetical => alpha(),
    }
}

/// 聚合分母表与事件表，生成 SOC/PT 统计结构。
pub fn aggregate_socpt(
    raw: &SocPtRawData,
    params: &SocPtParams,
) -> Result<SocPtTableSummary, String> {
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
        let lookup_key = (key.num_bits, key.num_text.clone(), key.label.clone());
        let arm_idx = *arm_lookup.entry(lookup_key).or_insert_with(|| {
            let idx = arm_subjects.len();
            arm_subjects.push((key, HashSet::new()));
            idx
        });
        arm_subjects[arm_idx].1.insert(subj.to_string());
        all_denom_subjects.insert(subj.to_string());
    }

    if arm_subjects.is_empty() || all_denom_subjects.is_empty() {
        return Err("分母表中未找到有效的受试者与治疗组记录，请检查表名、筛选条件和变量映射".into());
    }

    // 按 TRT01AN 数值顺序排序各治疗组。
    let mut order: Vec<usize> = (0..arm_subjects.len()).collect();
    order.sort_by(|&a, &b| arm_subjects[a].0.sort_cmp(&arm_subjects[b].0));

    let mut arms = Vec::with_capacity(order.len());
    let mut sorted_lookup: HashMap<(Option<u64>, String, String), usize> = HashMap::new();
    let mut subj_to_arm: HashMap<String, usize> = HashMap::new();

    for (new_idx, old_idx) in order.into_iter().enumerate() {
        let (key, subjs) = &arm_subjects[old_idx];
        sorted_lookup.insert((key.num_bits, key.num_text.clone(), key.label.clone()), new_idx);
        for s in subjs {
            // 若同一受试者出现在多组，保留排序靠前的首个组别（确定性）。
            subj_to_arm.entry(s.clone()).or_insert(new_idx);
        }
        arms.push(TreatmentArm {
            sort_num_text: key.num_text.clone(),
            label: key.label.clone(),
            n_denom: subjs.len(),
        });
    }

    let arm_count = arms.len();
    let total_n = all_denom_subjects.len();

    let mut overall = ArmStats::new(arm_count);
    let mut soc_stats: BTreeMap<String, ArmStats> = BTreeMap::new();
    let mut pt_stats: BTreeMap<String, BTreeMap<String, ArmStats>> = BTreeMap::new();
    let mut excluded_event_rows = 0usize;
    let uncoded = uncoded_label(params.lang);

    for ev in &raw.events {
        let subj = ev.usubjid.trim();
        if subj.is_empty() {
            excluded_event_rows += 1;
            continue;
        }
        let has_ev_trt = !ev.trt_label.trim().is_empty()
            || !ev.trt_num_text.trim().is_empty()
            || ev.trt_num.is_some();
        let arm_idx = if has_ev_trt {
            if params.restrict_to_denom_subjects && !all_denom_subjects.contains(subj) {
                excluded_event_rows += 1;
                continue;
            }
            let display_label = if !ev.trt_label.trim().is_empty() {
                ev.trt_label.trim().to_string()
            } else if !ev.trt_num_text.trim().is_empty() {
                ev.trt_num_text.trim().to_string()
            } else {
                ev.trt_num.map(|v| format!("{v}")).unwrap_or_default()
            };
            let key = ArmKey::from_values(ev.trt_num, ev.trt_num_text.trim(), &display_label);
            let lookup_key = (key.num_bits, key.num_text, key.label);
            match sorted_lookup.get(&lookup_key).copied() {
                Some(idx) => idx,
                None => {
                    excluded_event_rows += 1;
                    continue;
                }
            }
        } else {
            match subj_to_arm.get(subj).copied() {
                Some(idx) => idx,
                None => {
                    excluded_event_rows += 1;
                    continue;
                }
            }
        };

        let soc = if ev.soc.trim().is_empty() {
            uncoded.to_string()
        } else {
            ev.soc.trim().to_string()
        };
        let pt = if ev.pt.trim().is_empty() {
            uncoded.to_string()
        } else {
            ev.pt.trim().to_string()
        };

        overall.record(arm_idx, subj);
        soc_stats
            .entry(soc.clone())
            .or_insert_with(|| ArmStats::new(arm_count))
            .record(arm_idx, subj);
        pt_stats
            .entry(soc)
            .or_default()
            .entry(pt)
            .or_insert_with(|| ArmStats::new(arm_count))
            .record(arm_idx, subj);
    }

    let (overall_arm_counts, overall_total) = overall.finalize();
    let mut soc_groups = Vec::with_capacity(soc_stats.len());
    for (soc_name, s_stats) in soc_stats {
        let (arm_counts, total_count) = s_stats.finalize();
        let mut pts = Vec::new();
        if let Some(pt_map) = pt_stats.remove(&soc_name) {
            for (pt_name, p_stats) in pt_map {
                let (p_arms, p_total) = p_stats.finalize();
                pts.push(PtRowSummary {
                    name: pt_name,
                    arm_counts: p_arms,
                    total_count: p_total,
                });
            }
            pts.sort_by(|a, b| {
                compare_rows(
                    params.sort_order,
                    &a.name,
                    &a.arm_counts,
                    a.total_count,
                    &b.name,
                    &b.arm_counts,
                    b.total_count,
                )
            });
        }
        soc_groups.push(SocGroupSummary {
            name: soc_name,
            arm_counts,
            total_count,
            pts,
        });
    }

    soc_groups.sort_by(|a, b| {
        compare_rows(
            params.sort_order,
            &a.name,
            &a.arm_counts,
            a.total_count,
            &b.name,
            &b.arm_counts,
            b.total_count,
        )
    });

    Ok(SocPtTableSummary {
        arms,
        total_n,
        overall_arm_counts,
        overall_total,
        soc_groups,
        excluded_event_rows,
        denom_truncated: raw.denom_truncated,
        event_truncated: raw.event_truncated,
    })
}

fn format_cell(count: CellCount, n_denom: usize, params: &SocPtParams) -> String {
    let dec = params.pct_decimals.min(2);
    let pct_sign = if params.include_pct_sign { "%" } else { "" };
    if count.subjects == 0 {
        return match params.zero_display {
            ZeroDisplay::ZeroOnly => "0".to_string(),
            ZeroDisplay::ZeroWithPct => {
                let z_pct = format!("{:.dec$}", 0.0);
                match params.stat_mode {
                    StatDisplayMode::NPct => format!("0 ({z_pct}{pct_sign})"),
                    StatDisplayMode::NPctEventSpace => format!("0 ({z_pct}{pct_sign}) 0"),
                    StatDisplayMode::NPctEventBracket => format!("0 ({z_pct}{pct_sign}) [0]"),
                }
            }
        };
    }

    let pct = if n_denom > 0 {
        count.subjects as f64 / n_denom as f64 * 100.0
    } else {
        0.0
    };
    let pct_s = format!("{pct:.dec$}{pct_sign}");
    match params.stat_mode {
        StatDisplayMode::NPct => format!("{} ({pct_s})", count.subjects),
        StatDisplayMode::NPctEventSpace => format!("{} ({pct_s}) {}", count.subjects, count.events),
        StatDisplayMode::NPctEventBracket => format!("{} ({pct_s}) [{}]", count.subjects, count.events),
    }
}

/// 聚合并使用自研 RTF 排版引擎生成横向三线 SOC/PT RTF 文档。
pub fn build_socpt_rtf(
    raw: &SocPtRawData,
    params: &SocPtParams,
) -> Result<(SocPtTableSummary, GeneratedRtfTable), String> {
    let summary = aggregate_socpt(raw, params)?;
    let total_w = content_width_twips(params.paper, params.margins);
    let stat_cols = summary.arms.len() + usize::from(params.include_total);
    let min_stat_w = 1000;
    let max_col0 = (total_w - (stat_cols as i32) * min_stat_w).max(2400);
    let desired_col0 = (total_w * params.col0_pct.clamp(25, 60) / 100).clamp(2400, max_col0);
    let rem_w = (total_w - desired_col0).max(stat_cols as i32 * 480);
    let each_w = rem_w / (stat_cols as i32);
    let col0_w = total_w - each_w * (stat_cols as i32);

    let mut columns = Vec::with_capacity(1 + stat_cols);
    columns.push(RtfTableColumn {
        header_lines: match params.lang {
            TableLang::Chinese => vec!["系统器官分类 (SOC)".into(), "  首选术语 (PT)".into()],
            TableLang::English => vec!["System Organ Class".into(), "  Preferred Term".into()],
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
    if params.include_total {
        columns.push(RtfTableColumn {
            header_lines: vec![
                match params.lang {
                    TableLang::Chinese => "合计".into(),
                    TableLang::English => "Total".into(),
                },
                format!("(N={})", summary.total_n),
            ],
            width_twips: each_w,
            align: HAlign::Center,
        });
    }

    let make_row_cells = |label: String, arm_counts: &[CellCount], total: CellCount| -> Vec<String> {
        let mut cells = Vec::with_capacity(1 + stat_cols);
        cells.push(label);
        for (i, &c) in arm_counts.iter().enumerate() {
            cells.push(format_cell(c, summary.arms[i].n_denom, params));
        }
        if params.include_total {
            cells.push(format_cell(total, summary.total_n, params));
        }
        cells
    };

    let mut rows = Vec::new();
    if params.include_overall_row {
        let label = match params.lang {
            TableLang::Chinese => "至少发生一次不良事件的受试者".into(),
            TableLang::English => "Subjects with Any Adverse Event".into(),
        };
        rows.push(RtfTableRowSpec {
            cells: make_row_cells(label, &summary.overall_arm_counts, summary.overall_total),
            bold: true,
            col0_indent_twips: 0,
            space_before_twips: 20,
            is_group_header: false,
            group_label: None,
        });
    }

    if summary.soc_groups.is_empty() {
        let mut cells = vec![String::new(); 1 + stat_cols];
        cells[0] = match params.lang {
            TableLang::Chinese => "无不良事件记录".into(),
            TableLang::English => "No adverse events reported".into(),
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
        for soc in &summary.soc_groups {
            rows.push(RtfTableRowSpec {
                cells: make_row_cells(soc.name.clone(), &soc.arm_counts, soc.total_count),
                bold: params.bold_soc,
                col0_indent_twips: 0,
                space_before_twips: 25,
                is_group_header: true,
                group_label: Some(soc.name.clone()),
            });
            for pt in &soc.pts {
                rows.push(RtfTableRowSpec {
                    cells: make_row_cells(pt.name.clone(), &pt.arm_counts, pt.total_count),
                    bold: false,
                    col0_indent_twips: 220,
                    space_before_twips: 0,
                    is_group_header: false,
                    group_label: None,
                });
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

/// 按候选优先级（大小写无关）从元数据列中选择匹配变量名。
pub fn auto_pick_column(cols: &[ColumnMeta], candidates: &[&str]) -> Option<String> {
    for &cand in candidates {
        if let Some(found) = cols.iter().find(|c| c.name.eq_ignore_ascii_case(cand)) {
            return Some(found.name.clone());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtf::{analyze_rtf_pages, convert_to_pdf};

    fn sample_raw_multi_arm() -> SocPtRawData {
        SocPtRawData {
            denom: vec![
                DenomRecord { usubjid: "S01".into(), trt_num: Some(10.0), trt_num_text: "10".into(), trt_label: "高剂量".into() },
                DenomRecord { usubjid: "S02".into(), trt_num: Some(10.0), trt_num_text: "10".into(), trt_label: "高剂量".into() },
                DenomRecord { usubjid: "S02".into(), trt_num: Some(10.0), trt_num_text: "10".into(), trt_label: "高剂量".into() }, // 重复受试者去重
                DenomRecord { usubjid: "S03".into(), trt_num: Some(2.0), trt_num_text: "2".into(), trt_label: "低剂量".into() },
                DenomRecord { usubjid: "S04".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() },
                DenomRecord { usubjid: "S05".into(), trt_num: Some(1.0), trt_num_text: "1".into(), trt_label: "安慰剂".into() }, // 无 AE
            ],
            events: vec![
                EventRecord { usubjid: "S01".into(), soc: "胃肠系统疾病".into(), pt: "恶心".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                EventRecord { usubjid: "S01".into(), soc: "胃肠系统疾病".into(), pt: "恶心".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() }, // 同人同 PT 2 次事件
                EventRecord { usubjid: "S01".into(), soc: "胃肠系统疾病".into(), pt: "呕吐".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                EventRecord { usubjid: "S03".into(), soc: "神经系统疾病".into(), pt: "头痛".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() },
                EventRecord { usubjid: "S04".into(), soc: "".into(), pt: "  ".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() }, // 未编码
                EventRecord { usubjid: "OUTSIDER".into(), soc: "神经系统疾病".into(), pt: "头晕".into(), trt_num: None, trt_num_text: String::new(), trt_label: String::new() }, // 不在 ADSL，应排除
            ],
            denom_truncated: false,
            event_truncated: false,
        }
    }

    #[test]
    fn aggregate_sorts_arms_numerically_deduplicates_subjects_and_excludes_outsiders() {
        let raw = sample_raw_multi_arm();
        let params = SocPtParams::default();
        let summary = aggregate_socpt(&raw, &params).unwrap();

        // 1 < 2 < 10 数值排序，而不是字典序 1 < 10 < 2
        assert_eq!(
            summary.arms.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(),
            vec!["安慰剂", "低剂量", "高剂量"]
        );
        assert_eq!(
            summary.arms.iter().map(|a| a.n_denom).collect::<Vec<_>>(),
            vec![2, 1, 2]
        );
        assert_eq!(summary.total_n, 5);
        assert_eq!(summary.excluded_event_rows, 1);

        // Overall: S04 (arm 0), S03 (arm 1), S01 (arm 2)
        assert_eq!(summary.overall_total, CellCount { subjects: 3, events: 5 });
        assert_eq!(summary.overall_arm_counts[2], CellCount { subjects: 1, events: 3 });

        // 胃肠系统疾病: S01 在同 SOC 有 3 条事件、1 例受试者；恶心 2 条事件 1 例受试者
        let gi = summary.soc_groups.iter().find(|g| g.name == "胃肠系统疾病").unwrap();
        assert_eq!(gi.total_count, CellCount { subjects: 1, events: 3 });
        assert_eq!(gi.pts[0].name, "恶心");
        assert_eq!(gi.pts[0].total_count, CellCount { subjects: 1, events: 2 });

        // 空白 SOC/PT 归为“未编码”
        assert!(summary.soc_groups.iter().any(|g| g.name == "未编码" && g.pts[0].name == "未编码"));
    }

    #[test]
    fn aggregate_supports_all_sort_orders_and_empty_events() {
        let raw = sample_raw_multi_arm();
        let mut p = SocPtParams::default();
        p.sort_order = SocPtSortOrder::FirstArmDescThenAlpha;
        let s1 = aggregate_socpt(&raw, &p).unwrap();
        assert_eq!(s1.soc_groups[0].name, "未编码"); // 唯一出现在首组（安慰剂）

        p.sort_order = SocPtSortOrder::Alphabetical;
        let s2 = aggregate_socpt(&raw, &p).unwrap();
        let mut sorted_names: Vec<&str> = s2.soc_groups.iter().map(|g| g.name.as_str()).collect();
        sorted_names.sort_by_key(|s| s.to_lowercase());
        assert_eq!(
            s2.soc_groups.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(),
            sorted_names
        );

        let empty_raw = SocPtRawData {
            denom: raw.denom.clone(),
            events: Vec::new(),
            denom_truncated: false,
            event_truncated: false,
        };
        let (sum_empty, gen_empty) = build_socpt_rtf(&empty_raw, &p).unwrap();
        assert!(sum_empty.soc_groups.is_empty());
        assert_eq!(gen_empty.planned_pages, 1);
        assert_eq!(gen_empty.actual_pages, 1);
    }

    #[test]
    fn build_socpt_rtf_multipage_zero_overflow_zh_and_en() {
        let mut denom = Vec::new();
        for i in 0..30 {
            let (n, l) = match i % 3 {
                0 => (1.0, "安慰剂组 (Placebo)"),
                1 => (2.0, "试验组低剂量 (Low Dose)"),
                _ => (10.0, "试验组高剂量 (High Dose)"),
            };
            denom.push(DenomRecord {
                usubjid: format!("SUBJ-{i:03}"),
                trt_num: Some(n),
                trt_num_text: format!("{}", n as i32),
                trt_label: l.into(),
            });
        }
        let mut events = Vec::new();
        for soc_i in 0..6 {
            let soc = format!("系统器官分类 {soc_i} (System Organ Class {soc_i})");
            for pt_i in 0..10 {
                let pt = format!("不良事件首选术语 {soc_i}-{pt_i} (Preferred Term)");
                let subj_idx = (soc_i * 7 + pt_i * 3) % 30;
                events.push(EventRecord {
                    usubjid: format!("SUBJ-{subj_idx:03}"),
                    soc: soc.clone(),
                    pt,
                    trt_num: None,
                    trt_num_text: String::new(),
                    trt_label: String::new(),
                });
            }
        }
        let raw = SocPtRawData { denom, events, denom_truncated: false, event_truncated: false };

        for lang in [TableLang::Chinese, TableLang::English] {
            let mut params = SocPtParams::default();
            params.apply_lang_defaults(lang);
            params.stat_mode = StatDisplayMode::NPctEventBracket;
            let (summary, generated) = build_socpt_rtf(&raw, &params).unwrap();
            assert_eq!(summary.soc_groups.len(), 6);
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
