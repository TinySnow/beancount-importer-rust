//! 识别会改变金额或方向解释的旧版导出。调用者先确认使用的是允许切换的默认模板。
//!
//! 能安全导入的两种旧表要求列名和顺序完全符合约定。另一个支付宝旧订单表
//! 只用于识别并提示改用资金流水，缺失的付款时间和退款净额无法可靠补出。
use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_mapping::FieldMapping,
};

/// 不同旧表有各自的方向约定，识别结果会同时影响读行宽度和字段映射。
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Layout {
    /// 收入、支出各占一列，数据行可能省略末尾的资金渠道。
    AlipayFlow,
    /// 建行单列金额以正数表示收入，必须保留原始符号直到判定方向。
    CcbSigned,
    /// 可能带退款和未支付订单的旧表，只用于返回明确的拒绝原因。
    AlipayOrders,
}

impl Layout {
    /// 在绑定列之前判断表型。拒绝订单表时还要排除已有“交易时间”的普通交易明细。
    pub(super) fn detect(provider: Option<&str>, row: &[String]) -> Option<Self> {
        const FLOW: &[&str] = &[
            "流水号",
            "时间",
            "名称",
            "备注",
            "收入",
            "支出",
            "账户余额（元）",
            "资金渠道",
        ];
        const SIGNED: &[&str] = &[
            "序号",
            "摘要",
            "币别",
            "钞汇",
            "交易日期",
            "交易金额",
            "账户余额",
            "交易地点/附言",
            "对方账号与户名",
        ];
        const ORDERS: &[&str] = &["交易创建时间", "付款时间", "成功退款（元）", "资金状态"];
        match provider? {
            "alipay" if row == FLOW => Some(Self::AlipayFlow),
            "ccb" if row == SIGNED => Some(Self::CcbSigned),
            "alipay"
                if !row.iter().any(|s| s == "交易时间")
                    && ORDERS.iter().all(|k| row.iter().any(|v| v == k)) =>
            {
                Some(Self::AlipayOrders)
            }
            _ => None,
        }
    }

    /// 取出与旧表配套的内嵌映射。资金流水可能和交易明细重叠，只提醒用户核对，不自行去重。
    pub(super) fn mapping(self) -> ImporterResult<FieldMapping> {
        let yaml = match self {
            Self::AlipayFlow => {
                log::warn!("stage=header layout=alipay-flow 资金流水可能与交易明细重复，请核对流水号和账期");
                include_str!("alipay_flow.yml")
            }
            Self::CcbSigned => {
                log::info!("stage=header layout=ccb-signed");
                include_str!("ccb_signed.yml")
            }
            Self::AlipayOrders => return Err(ImporterError::Config(
                "支付宝订单表含成功退款和资金状态，无法保证付款时间、方向及净额，请使用资金流水或交易明细".into()
            ))
        };
        Ok(serde_yaml::from_str(yaml)?)
    }
}
