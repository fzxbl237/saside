//! 快速出表（TFL RTF 生成器）模块。
//!
//! 含 SOC / PT 不良事件汇总表（`socpt`）与 Shift Table 偏移表（`shift`），
//! 底层排版统一复用自研 `crate::rtf::writer`。

pub mod shift;
pub mod socpt;
pub mod view;

pub use view::TflBuilderView;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TflModule {
    #[default]
    SocPt,
    Shift,
}

impl TflModule {
    pub const ALL: [Self; 2] = [Self::SocPt, Self::Shift];

    pub fn index(self) -> usize {
        match self {
            Self::SocPt => 0,
            Self::Shift => 1,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SocPt => "SOC / PT",
            Self::Shift => "Shift 偏移表",
        }
    }
}
