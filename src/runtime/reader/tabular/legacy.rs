//! Known historical exports. A partial match cannot establish accounting semantics.
use crate::{
    error::{ImporterError, ImporterResult},
    model::mapping::field_mapping::FieldMapping,
};

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Layout {
    AlipayFlow,
    CcbSigned,
    AlipayOrders,
}

impl Layout {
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
