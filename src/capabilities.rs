//! 能力注册表：fuyao 公开端点 → 铂书数据域 + 实现状态。
//!
//! 单一真源是 [fuyao 接口文档](https://fuyao.aicubes.cn/llms-full.txt)（2026-12 快照）。
//! 每条记录对应一个 GET 端点；`Status` 说明当前能否取数：
//! - `Implemented`：已映射参数与行提取，可执行；
//! - `Pending`：公开端点，参数与字段映射待接入（阶段 1+），调用返回 `fuyao.capability_pending`；
//! - `NotPublic`：官方文档标注「仅供同花顺 AI 客户端 / 暂未开放外部接入」，调用返回
//!   `fuyao.capability_not_public`，不发起请求。
//!
//! 新增端点只改本表；执行分支在 `domain.rs` 的 `execute` 中按能力 id 分派。

/// 能力归属的数据域；前六项与铂书内核六域一致，其余为 fuyao 自有分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityDomain {
    Daily,
    CorporateAction,
    Tick,
    Fundamental,
    Fx,
    Macro,
    Market,
    Index,
    SpecialData,
    Meta,
    Fund,
    Futures,
    Options,
    News,
    HkIpo,
    Dump,
}

impl CapabilityDomain {
    pub fn label(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::CorporateAction => "corporate_action",
            Self::Tick => "tick",
            Self::Fundamental => "fundamental",
            Self::Fx => "fx",
            Self::Macro => "macro",
            Self::Market => "market",
            Self::Index => "index",
            Self::SpecialData => "special_data",
            Self::Meta => "meta",
            Self::Fund => "fund",
            Self::Futures => "futures",
            Self::Options => "options",
            Self::News => "news",
            Self::HkIpo => "hk_ipo",
            Self::Dump => "dump",
        }
    }

    /// 铂书内核六域：只有这些域可被 `/data.html` 绑定并进回测。
    pub fn is_kernel_domain(self) -> bool {
        matches!(
            self,
            Self::Daily
                | Self::CorporateAction
                | Self::Tick
                | Self::Fundamental
                | Self::Fx
                | Self::Macro
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Implemented,
    Pending,
    NotPublic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capability {
    pub id: &'static str,
    pub endpoint: &'static str,
    pub domain: CapabilityDomain,
    pub status: Status,
}

impl Capability {
    pub fn is_public(&self) -> bool {
        self.status != Status::NotPublic
    }
}

/// 已实现的 A 股日线；`daily` 域的默认能力。
pub const A_SHARE_PRICES_HISTORICAL: &str = "a-share/prices/historical";
/// 已实现的除复权事件流；`corporate_action` 域的默认能力。
pub const A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS: &str =
    "a-share/corporate-actions/adjustment-factors";

const fn cap(
    id: &'static str,
    endpoint: &'static str,
    domain: CapabilityDomain,
    status: Status,
) -> Capability {
    Capability {
        id,
        endpoint,
        domain,
        status,
    }
}

use CapabilityDomain as D;
use Status::Implemented as I;
use Status::NotPublic as N;
use Status::Pending as P;

/// 全量能力表：公开端点在前，客户端专属在后（id 以 `@` 标记，不会与公开端点重名）。
pub const CAPABILITIES: &[Capability] = &[
    // ── A 股价格 / 除复权（daily, corporate_action）──
    cap(A_SHARE_PRICES_HISTORICAL, "/api/a-share/prices/historical", D::Daily, I),
    cap("a-share/prices/historical-batch", "/api/a-share/prices/historical-batch", D::Daily, P),
    cap("a-share/prices/snapshot", "/api/a-share/prices/snapshot", D::Daily, P),
    cap(
        A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS,
        "/api/a-share/corporate-actions/adjustment-factors",
        D::CorporateAction,
        I,
    ),
    // ── A 股财务 / 估值（fundamental）──
    cap("a-share/financials/indicators", "/api/a-share/financials/indicators", D::Fundamental, P),
    cap(
        "a-share/financials/income-statements",
        "/api/a-share/financials/income-statements",
        D::Fundamental,
        P,
    ),
    cap(
        "a-share/financials/income-statements-batch",
        "/api/a-share/financials/income-statements-batch",
        D::Fundamental,
        P,
    ),
    cap(
        "a-share/financials/balance-sheets",
        "/api/a-share/financials/balance-sheets",
        D::Fundamental,
        P,
    ),
    cap(
        "a-share/financials/balance-sheets-batch",
        "/api/a-share/financials/balance-sheets-batch",
        D::Fundamental,
        P,
    ),
    cap(
        "a-share/financials/cash-flow-statements",
        "/api/a-share/financials/cash-flow-statements",
        D::Fundamental,
        P,
    ),
    cap(
        "a-share/financials/cash-flow-statements-batch",
        "/api/a-share/financials/cash-flow-statements-batch",
        D::Fundamental,
        P,
    ),
    cap("a-share/valuations/snapshot", "/api/a-share/valuations/snapshot", D::Fundamental, P),
    // ── A 股高频（tick）──
    cap("a-share/high-frequency/historical", "/api/a-share/high-frequency/historical", D::Tick, P),
    cap("a-share/high-frequency/intraday", "/api/a-share/high-frequency/intraday", D::Tick, P),
    // ── A 股日历 / 竞价（market）──
    cap("a-share/calendar/trading-days", "/api/a-share/calendar/trading-days", D::Market, P),
    cap("a-share/auction/snapshot", "/api/a-share/auction/snapshot", D::Market, P),
    cap(
        "a-share/auction/short-term-benchmark",
        "/api/a-share/auction/short-term-benchmark",
        D::Market,
        P,
    ),
    // ── 特色数据（special_data）──
    cap("a-share/ipo/calendar-list", "/api/a-share/ipo/calendar-list", D::SpecialData, P),
    cap(
        "a-share/special-data/abnormal-monitor-list",
        "/api/a-share/special-data/abnormal-monitor-list",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/anomaly-analysis-list",
        "/api/a-share/special-data/anomaly-analysis-list",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/anomaly-analysis-stock",
        "/api/a-share/special-data/anomaly-analysis-stock",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/auction-opportunity-dates",
        "/api/a-share/special-data/auction-opportunity-dates",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/auction-stock-opportunities",
        "/api/a-share/special-data/auction-stock-opportunities",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/dragon-tiger-department-classic-record",
        "/api/a-share/special-data/dragon-tiger-department-classic-record",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/dragon-tiger-department-history",
        "/api/a-share/special-data/dragon-tiger-department-history",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/dragon-tiger-list",
        "/api/a-share/special-data/dragon-tiger-list",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/dragon-tiger-stock-institution",
        "/api/a-share/special-data/dragon-tiger-stock-institution",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/hot-stock-list",
        "/api/a-share/special-data/hot-stock-list",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/hot-stock-list-history",
        "/api/a-share/special-data/hot-stock-list-history",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/hot-stock-rank-trend",
        "/api/a-share/special-data/hot-stock-rank-trend",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/limit-break-pool",
        "/api/a-share/special-data/limit-break-pool",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/limit-down-pool",
        "/api/a-share/special-data/limit-down-pool",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/limit-up-ladder",
        "/api/a-share/special-data/limit-up-ladder",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/limit-up-pool",
        "/api/a-share/special-data/limit-up-pool",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/limit-up-statistics",
        "/api/a-share/special-data/limit-up-statistics",
        D::SpecialData,
        P,
    ),
    cap(
        "a-share/special-data/skyrocket-list",
        "/api/a-share/special-data/skyrocket-list",
        D::SpecialData,
        P,
    ),
    // ── 指数（index）──
    cap(
        "a-share-index/catalog/ths-index-list",
        "/api/a-share-index/catalog/ths-index-list",
        D::Index,
        P,
    ),
    cap(
        "a-share-index/constituents/ths-index-list-by-stock",
        "/api/a-share-index/constituents/ths-index-list-by-stock",
        D::Index,
        P,
    ),
    cap(
        "a-share-index/constituents/ths-stock-list",
        "/api/a-share-index/constituents/ths-stock-list",
        D::Index,
        P,
    ),
    cap(
        "a-share-index/prices/historical",
        "/api/a-share-index/prices/historical",
        D::Index,
        P,
    ),
    cap(
        "a-share-index/prices/historical-batch",
        "/api/a-share-index/prices/historical-batch",
        D::Index,
        P,
    ),
    cap("a-share-index/prices/snapshot", "/api/a-share-index/prices/snapshot", D::Index, P),
    // ── 基金（fund）──
    cap("fund/backtest/indicators", "/api/fund/backtest/indicators", D::Fund, P),
    cap("fund/backtest/result", "/api/fund/backtest/result", D::Fund, P),
    cap("fund/companies/detail", "/api/fund/companies/detail", D::Fund, P),
    cap("fund/corporate-actions/dividends", "/api/fund/corporate-actions/dividends", D::Fund, P),
    cap("fund/diagnostics/detail", "/api/fund/diagnostics/detail", D::Fund, P),
    cap("fund/financials/balance-sheets", "/api/fund/financials/balance-sheets", D::Fund, P),
    cap("fund/financials/income-statements", "/api/fund/financials/income-statements", D::Fund, P),
    cap("fund/financials/indicators", "/api/fund/financials/indicators", D::Fund, P),
    cap("fund/holders/detail", "/api/fund/holders/detail", D::Fund, P),
    cap("fund/holders/top", "/api/fund/holders/top", D::Fund, P),
    cap("fund/managers/detail", "/api/fund/managers/detail", D::Fund, P),
    cap("fund/managers/experience", "/api/fund/managers/experience", D::Fund, P),
    cap("fund/managers/investment-style", "/api/fund/managers/investment-style", D::Fund, P),
    cap("fund/managers/performance", "/api/fund/managers/performance", D::Fund, P),
    cap("fund/market/historical", "/api/fund/market/historical", D::Fund, P),
    cap("fund/market/historical-batch", "/api/fund/market/historical-batch", D::Fund, P),
    cap("fund/market/snapshot", "/api/fund/market/snapshot", D::Fund, P),
    cap("fund/news/article-list", "/api/fund/news/article-list", D::Fund, P),
    cap("fund/offerings/list", "/api/fund/offerings/list", D::Fund, P),
    cap("fund/performance/drawdowns", "/api/fund/performance/drawdowns", D::Fund, P),
    cap("fund/performance/indicators-historical", "/api/fund/performance/indicators-historical", D::Fund, P),
    cap("fund/performance/nav", "/api/fund/performance/nav", D::Fund, P),
    cap("fund/performance/nav-snapshot", "/api/fund/performance/nav-snapshot", D::Fund, P),
    cap("fund/performance/returns", "/api/fund/performance/returns", D::Fund, P),
    cap("fund/portfolio/asset-allocation", "/api/fund/portfolio/asset-allocation", D::Fund, P),
    cap("fund/portfolio/bond-history", "/api/fund/portfolio/bond-history", D::Fund, P),
    cap("fund/portfolio/bond-report-dates", "/api/fund/portfolio/bond-report-dates", D::Fund, P),
    cap("fund/portfolio/holdings", "/api/fund/portfolio/holdings", D::Fund, P),
    cap("fund/portfolio/industry-allocation", "/api/fund/portfolio/industry-allocation", D::Fund, P),
    cap("fund/portfolio/stock-history", "/api/fund/portfolio/stock-history", D::Fund, P),
    cap("fund/portfolio/stock-report-dates", "/api/fund/portfolio/stock-report-dates", D::Fund, P),
    cap("fund/profile/detail", "/api/fund/profile/detail", D::Fund, P),
    cap("fund/quota/list", "/api/fund/quota/list", D::Fund, P),
    cap("fund/quota/summary", "/api/fund/quota/summary", D::Fund, P),
    // ── 期货（futures）──
    cap("futures/basis/historical", "/api/futures/basis/historical", D::Futures, P),
    cap("futures/basis/main-continuous-latest", "/api/futures/basis/main-continuous-latest", D::Futures, P),
    cap("futures/calendar/session-timeline", "/api/futures/calendar/session-timeline", D::Futures, P),
    cap("futures/calendar/trading-schedule", "/api/futures/calendar/trading-schedule", D::Futures, P),
    cap("futures/contracts/commodity-index-list", "/api/futures/contracts/commodity-index-list", D::Futures, P),
    cap("futures/contracts/detail", "/api/futures/contracts/detail", D::Futures, P),
    cap("futures/contracts/list", "/api/futures/contracts/list", D::Futures, P),
    cap("futures/contracts/main-continuous-list", "/api/futures/contracts/main-continuous-list", D::Futures, P),
    cap("futures/contracts/main-list", "/api/futures/contracts/main-list", D::Futures, P),
    cap("futures/contracts/secondary-main-list", "/api/futures/contracts/secondary-main-list", D::Futures, P),
    cap("futures/positions/company-list", "/api/futures/positions/company-list", D::Futures, P),
    cap("futures/positions/company-variety-daily", "/api/futures/positions/company-variety-daily", D::Futures, P),
    cap("futures/positions/contract-daily", "/api/futures/positions/contract-daily", D::Futures, P),
    cap("futures/positions/contract-historical", "/api/futures/positions/contract-historical", D::Futures, P),
    cap("futures/positions/variety-daily", "/api/futures/positions/variety-daily", D::Futures, P),
    cap("futures/prices/daily", "/api/futures/prices/daily", D::Futures, P),
    cap("futures/prices/intraday", "/api/futures/prices/intraday", D::Futures, P),
    cap("futures/varieties/list", "/api/futures/varieties/list", D::Futures, P),
    cap("futures/variety-plates/list", "/api/futures/variety-plates/list", D::Futures, P),
    cap("futures/warehouse-receipts/historical", "/api/futures/warehouse-receipts/historical", D::Futures, P),
    // ── 期权（options）──
    cap("options/calendar/session-timeline", "/api/options/calendar/session-timeline", D::Options, P),
    cap("options/contracts/detail", "/api/options/contracts/detail", D::Options, P),
    cap("options/contracts/list", "/api/options/contracts/list", D::Options, P),
    cap("options/prices/daily", "/api/options/prices/daily", D::Options, P),
    cap("options/prices/intraday", "/api/options/prices/intraday", D::Options, P),
    cap("options/varieties/list", "/api/options/varieties/list", D::Options, P),
    // ── 元数据（meta）──
    cap("meta/tickers/list", "/api/meta/tickers/list", D::Meta, P),
    cap("meta/tickers/search", "/api/meta/tickers/search", D::Meta, P),
    // ── 资讯（news）──
    cap("news/article/detail", "/api/news/article/detail", D::News, P),
    cap("news/flash/list", "/api/news/flash/list", D::News, P),
    cap("news/flash/refresh", "/api/news/flash/refresh", D::News, P),
    cap("news/notice/list", "/api/news/notice/list", D::News, P),
    cap("news/notice/detail", "/api/news/notice/detail", D::News, P),
    cap("news/stock/timeline-list", "/api/news/stock/timeline-list", D::News, P),
    cap("news/topic/hot-list", "/api/news/topic/hot-list", D::News, P),
    cap("news/anomaly/analysis", "/api/news/anomaly/analysis", D::News, P),
    // ── 港股打新（hk_ipo）──
    cap("hk-share/ipo/application-list", "/api/hk-share/ipo/application-list", D::HkIpo, P),
    cap("hk-share/ipo/calendar-list", "/api/hk-share/ipo/calendar-list", D::HkIpo, P),
    cap("hk-share/ipo/issue-detail", "/api/hk-share/ipo/issue-detail", D::HkIpo, P),
    // ── 全市场导出（dump）──
    cap("dump/market-dumps", "/api/dump/market-dumps/", D::Dump, P),
    cap("dump/market-dumps/daily-k", "/api/dump/market-dumps/daily-k/download-url", D::Dump, P),
    cap("dump/market-dumps/daily-k-10d", "/api/dump/market-dumps/daily-k-10d/download-url", D::Dump, P),
    cap("dump/market-dumps/adjustment-factors", "/api/dump/market-dumps/adjustment-factors/download-url", D::Dump, P),
    // ── 客户端专属：官方标注「暂未开放外部接入」，只登记、不请求 ──
    cap("@a-share/capital-flow/snapshot", "/api/a-share/capital-flow/snapshot", D::Market, N),
    cap("@a-share/capital-flow/historical", "/api/a-share/capital-flow/historical", D::Market, N),
    cap("@a-share/capital-flow/intraday", "/api/a-share/capital-flow/intraday", D::Market, N),
    cap("@a-share-index/capital-flow/intraday", "/api/a-share-index/capital-flow/intraday", D::Index, N),
    cap("@news/events/search", "/api/news/events/search", D::News, N),
    cap("@fund/etf-flow/net-inflow-historical", "/api/fund/etf-flow/net-inflow-historical", D::Fund, N),
    cap("@futures/fundamentals/indicators-historical", "/api/futures/fundamentals/indicators-historical", D::Futures, N),
    cap("@a-share/special-data/chip-shape-dates", "/api/a-share/special-data/chip-shape-dates", D::SpecialData, N),
    cap("@a-share/special-data/chip-shape-stocks", "/api/a-share/special-data/chip-shape-stocks", D::SpecialData, N),
    cap("@a-share/special-data/turnover-prediction-snapshot", "/api/a-share/special-data/turnover-prediction-snapshot", D::SpecialData, N),
    cap("@a-share-index/baseinfo/new-concepts", "/api/a-share-index/baseinfo/new-concepts", D::Index, N),
];

/// 按能力 id 查表；客户端专属 id 以 `@` 开头，可精确命中。
pub fn find(id: &str) -> Option<&'static Capability> {
    CAPABILITIES.iter().find(|cap| cap.id == id)
}

/// 铂书六域 → 默认能力；域在表内但尚无映射时返回 `None`。
pub fn domain_default(domain: CapabilityDomain) -> Option<&'static Capability> {
    let id = match domain {
        D::Daily => A_SHARE_PRICES_HISTORICAL,
        D::CorporateAction => A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS,
        D::Tick => "a-share/high-frequency/intraday",
        D::Fundamental => "a-share/financials/indicators",
        D::Fx | D::Macro => return None,
        _ => return None,
    };
    find(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_and_endpoints_are_unique() {
        let mut ids = HashSet::new();
        let mut endpoints = HashSet::new();
        for cap in CAPABILITIES {
            assert!(ids.insert(cap.id), "能力 id 重复：{}", cap.id);
            assert!(
                endpoints.insert(cap.endpoint),
                "端点重复：{}（{} 与 {}）",
                cap.endpoint,
                cap.id,
                CAPABILITIES
                    .iter()
                    .find(|other| other.endpoint == cap.endpoint)
                    .map(|other| other.id)
                    .unwrap_or("?")
            );
        }
    }

    #[test]
    fn ids_are_paths_or_client_only() {
        for cap in CAPABILITIES {
            if cap.status == Status::NotPublic {
                assert!(cap.id.starts_with('@'), "客户端专属 id 应以 @ 开头：{}", cap.id);
            } else {
                assert!(!cap.id.starts_with('@'), "公开能力 id 不应以 @ 开头：{}", cap.id);
                assert!(
                    cap.endpoint.starts_with("/api/"),
                    "公开端点应以 /api/ 开头：{}",
                    cap.endpoint
                );
            }
        }
    }

    #[test]
    fn implemented_capabilities_are_public_and_single_symbol() {
        for cap in CAPABILITIES.iter().filter(|cap| cap.status == Status::Implemented) {
            assert!(cap.is_public(), "已实现能力不能是客户端专属：{}", cap.id);
        }
        let historical = find(A_SHARE_PRICES_HISTORICAL).expect("daily 默认能力必须登记");
        assert_eq!(historical.status, Status::Implemented);
        assert_eq!(historical.endpoint, "/api/a-share/prices/historical");
        let action = find(A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS).expect("除复权必须登记");
        assert_eq!(action.status, Status::Implemented);
    }

    #[test]
    fn kernel_domain_defaults_are_declared() {
        for domain in [D::Daily, D::CorporateAction, D::Tick, D::Fundamental] {
            assert!(domain.is_kernel_domain());
            let default = domain_default(domain);
            assert!(default.is_some(), "{} 域缺默认能力", domain.label());
            let default = default.expect("已断言存在");
            assert_eq!(default.domain, domain, "默认能力不属于该域：{}", default.id);
            assert!(
                matches!(default.status, Status::Implemented | Status::Pending),
                "默认能力不能是客户端专属：{}",
                default.id
            );
        }
        // fuyao 不提供外汇/宏观数据，这两个内核域没有默认能力。
        for domain in [D::Fx, D::Macro] {
            assert!(domain.is_kernel_domain());
            assert!(domain_default(domain).is_none(), "{} 不应有默认能力", domain.label());
        }
    }

    #[test]
    fn client_only_capabilities_are_not_public() {
        let count = CAPABILITIES.iter().filter(|cap| !cap.is_public()).count();
        assert_eq!(count, 11, "客户端专属能力数量变化时同步文档与 README");
    }
}
