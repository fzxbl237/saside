//! 快速出表（TFL RTF 生成器）模块。
//!
//! 含 SOC / PT 不良事件汇总表（`socpt`）、Shift Table 偏移表（`shift`）、
//! Change from Baseline 较基线变化汇总表（`chg_base`）与 Baseline Summary
//! 人口学及基线特征汇总表（`baseline`），底层排版统一复用自研 `crate::rtf::writer`。

pub mod baseline;
pub mod chg_base;
pub mod shift;
pub mod socpt;
pub mod stats;
pub mod view;

pub use view::TflBuilderView;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TflModule {
    #[default]
    SocPt,
    Shift,
    ChangeFromBaseline,
    BaselineSummary,
}

impl TflModule {
    pub const ALL: [Self; 4] = [
        Self::SocPt,
        Self::Shift,
        Self::ChangeFromBaseline,
        Self::BaselineSummary,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::SocPt => 0,
            Self::Shift => 1,
            Self::ChangeFromBaseline => 2,
            Self::BaselineSummary => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SocPt => "SOC / PT",
            Self::Shift => "Shift",
            Self::ChangeFromBaseline => "基线变化",
            Self::BaselineSummary => "基线汇总",
        }
    }
}
