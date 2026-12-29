//! 能力注册表：fuyao 公开端点 → 铂书数据域 + 参数/行映射。
//!
//! 单一真源是 `capabilities.json`（由 fuyao 接口文档 2026-12 快照整理）。
//! 每条记录对应一个 GET 端点；`Status` 说明当前能否取数：
//! - `Implemented`：参数与行映射已落地，可执行；
//! - `Pending`：非数据域端点（meta 检索 / dump 下载），调用返回 `fuyao.capability_pending`；
//! - `NotPublic`：官方标注「仅供同花顺 AI 客户端 / 暂未开放外部接入」，调用返回
//!   `fuyao.capability_not_public`，不发起请求。

use std::sync::OnceLock;

use serde::Deserialize;

/// 能力归属的数据域；前六项与铂书内核六域一致，后八项为 B117 扩展域。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityDomain {
    Daily,
    CorporateAction,
    Tick,
    Fundamental,
    Fx,
    Macro,
    Index,
    Market,
    SpecialData,
    News,
    Fund,
    Futures,
    Options,
    HkIpo,
    Meta,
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
            Self::Index => "index",
            Self::Market => "market",
            Self::SpecialData => "special_data",
            Self::News => "news",
            Self::Fund => "fund",
            Self::Futures => "futures",
            Self::Options => "options",
            Self::HkIpo => "hk_ipo",
            Self::Meta => "meta",
            Self::Dump => "dump",
        }
    }

    /// 铂书内核可绑定的 14 域（六域 + B117 八域）；`meta`/`dump` 不是数据域。
    pub fn is_kernel_domain(self) -> bool {
        !matches!(self, Self::Meta | Self::Dump)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Implemented,
    Pending,
    NotPublic,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Param {
    pub name: String,
    pub source: String,
    /// 上游必填且插件无默认值：发请求前本地校验，缺参返回 `fuyao.missing_param`。
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Rows {
    /// `item` / `batch` / `list` / `nested` / `root` / `single`。
    pub kind: String,
    #[serde(default)]
    pub list_key: String,
    #[serde(default)]
    pub nested_key: Option<String>,
    /// 标的字段名；`request` 表示取请求里的标的。
    pub symbol: String,
    /// 时间字段名；`as_of` 表示用请求的知识时点（横截面数据）。
    pub time: String,
    /// 主数值字段名；`presence` 表示只表示“存在”，固定 1.0。
    pub value: String,
    #[serde(default)]
    pub fields: Vec<String>,
    /// 文本字段名（B651 起）：原样取上游字符串进行的 `text_fields`（标题/摘要/链接等）。
    #[serde(default)]
    pub text_fields: Vec<String>,
    /// 第二组行：同一响应里另一组数组记录，按各自的 `list_key` 展开成额外行。
    #[serde(default)]
    pub extra_groups: Vec<RowGroup>,
    /// 行组标签：写入 `text_fields["group"]`，用于区分同一能力里不同来源的行。
    #[serde(default)]
    pub label: Option<String>,
}

/// 额外分组的行映射：与主 `Rows` 同构，但没有 `kind`（固定按 `list_key` 取数组）。
#[derive(Debug, Clone, Deserialize)]
pub struct RowGroup {
    pub list_key: String,
    /// 标的字段名；`request` 表示取请求里的标的。
    pub symbol: String,
    /// 时间字段名；`as_of` 表示用请求的知识时点。
    pub time: String,
    /// 主数值字段名；`presence` 表示只表示“存在”，固定 1.0。
    pub value: String,
    #[serde(default)]
    pub fields: Vec<String>,
    #[serde(default)]
    pub text_fields: Vec<String>,
    /// 行组标签：写入 `text_fields["group"]`。
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Capability {
    pub id: String,
    pub endpoint: String,
    pub domain: CapabilityDomain,
    pub status: Status,
    #[serde(default)]
    pub params: Vec<Param>,
    #[serde(default)]
    pub rows: Option<Rows>,
    /// 批量标的端点允许的最大标的数；缺省按 10。
    #[serde(default)]
    pub max_symbols: Option<usize>,
    /// 仅当前快照（无日期参数）：`as_of` 不是今天（北京自然日）时返回空行 + notice，
    /// 避免把“今天”的快照标成历史 `as_of`（PIT 泄漏）。
    #[serde(default)]
    pub current_only: bool,
}

impl Capability {
    pub fn is_public(&self) -> bool {
        self.status != Status::NotPublic
    }
}

static CAPABILITIES: OnceLock<Vec<Capability>> = OnceLock::new();

/// 全量能力表；解析失败属结构性依赖错误，启动即 panic。
pub fn all() -> &'static [Capability] {
    CAPABILITIES.get_or_init(|| {
        serde_json::from_str(include_str!("capabilities.json"))
            .expect("capabilities.json 不是合法能力表")
    })
}

/// 按能力 id 查表；客户端专属 id 以 `@` 开头，可精确命中。
pub fn find(id: &str) -> Option<&'static Capability> {
    all().iter().find(|cap| cap.id == id)
}

/// 域 → 默认能力；`fx`/`macro` 无 fuyao 数据，`meta`/`dump` 不是数据域。
pub fn domain_default(domain: CapabilityDomain) -> Option<&'static Capability> {
    let id = match domain {
        CapabilityDomain::Daily => "a-share/prices/historical",
        CapabilityDomain::CorporateAction => "a-share/corporate-actions/adjustment-factors",
        CapabilityDomain::Fundamental => "a-share/financials/income-statements",
        CapabilityDomain::Index => "a-share-index/prices/historical",
        CapabilityDomain::Market => "a-share/calendar/trading-days",
        CapabilityDomain::SpecialData => "a-share/special-data/limit-up-pool",
        CapabilityDomain::News => "news/flash/list",
        CapabilityDomain::Fund => "fund/profile/detail",
        CapabilityDomain::Futures => "futures/prices/daily",
        CapabilityDomain::Options => "options/prices/daily",
        CapabilityDomain::HkIpo => "hk-share/ipo/calendar-list",
        CapabilityDomain::Fx
        | CapabilityDomain::Macro
        | CapabilityDomain::Tick
        | CapabilityDomain::Meta
        | CapabilityDomain::Dump => return None,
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
        for cap in all() {
            assert!(ids.insert(cap.id.as_str()), "能力 id 重复：{}", cap.id);
            assert!(
                endpoints.insert(cap.endpoint.as_str()),
                "端点重复：{}",
                cap.endpoint
            );
        }
    }

    #[test]
    fn implemented_capabilities_have_rows() {
        for cap in all().iter().filter(|cap| cap.status == Status::Implemented) {
            assert!(cap.is_public(), "已实现能力不能是客户端专属：{}", cap.id);
            assert!(cap.rows.is_some(), "已实现能力缺行映射：{}", cap.id);
            assert!(!cap.endpoint.is_empty(), "能力缺端点：{}", cap.id);
        }
        for cap in all().iter().filter(|cap| cap.status != Status::Implemented) {
            assert!(cap.rows.is_none(), "未实现能力不应有行映射：{}", cap.id);
        }
    }

    #[test]
    fn client_only_capabilities_are_not_public() {
        for cap in all().iter().filter(|cap| !cap.is_public()) {
            assert!(
                cap.id.starts_with('@'),
                "客户端专属 id 应以 @ 开头：{}",
                cap.id
            );
            assert!(
                cap.endpoint.starts_with("/api/"),
                "端点应以 /api/ 开头：{}",
                cap.endpoint
            );
        }
        let count = all().iter().filter(|cap| !cap.is_public()).count();
        assert_eq!(count, 13, "客户端专属能力数量变化时同步文档与 README");
    }

    #[test]
    fn param_sources_and_row_kinds_are_known() {
        const SOURCES: &[&str] = &[
            "symbol",
            "symbol_optional",
            "symbols",
            "symbols_optional",
            "as_of_ms",
            "as_of_day_ms",
            "as_of_date",
            "as_of_compact",
            "window_start_ms",
            "window_end_ms",
            "window_start_date",
            "window_end_date",
            "window_start_compact",
            "window_end_compact",
            "adjust",
        ];
        for cap in all() {
            for param in &cap.params {
                let known = SOURCES.contains(&param.source.as_str())
                    || param.source.starts_with("const:")
                    || param.source.starts_with("config.");
                assert!(
                    known,
                    "{} 的参数 {} 来源未知：{}",
                    cap.id, param.name, param.source
                );
            }
            if let Some(rows) = &cap.rows {
                assert!(
                    matches!(
                        rows.kind.as_str(),
                        "item"
                            | "batch"
                            | "list"
                            | "nested"
                            | "deep"
                            | "root"
                            | "single"
                            | "ladder_boards"
                    ),
                    "{} 的行类型未知：{}",
                    cap.id,
                    rows.kind
                );
                assert!(!rows.symbol.is_empty(), "{} 缺标的映射", cap.id);
                assert!(!rows.time.is_empty(), "{} 缺时间映射", cap.id);
                assert!(!rows.value.is_empty(), "{} 缺主值映射", cap.id);
                for group in &rows.extra_groups {
                    assert!(!group.list_key.is_empty(), "{} 第二组缺 list_key", cap.id);
                    assert!(!group.symbol.is_empty(), "{} 第二组缺标的映射", cap.id);
                    assert!(!group.time.is_empty(), "{} 第二组缺时间映射", cap.id);
                    assert!(!group.value.is_empty(), "{} 第二组缺主值映射", cap.id);
                }
            }
        }
    }

    #[test]
    fn current_only_capabilities_have_no_date_scope() {
        for cap in all() {
            if !cap.current_only {
                continue;
            }
            assert!(
                cap.rows.is_some(),
                "{} 标了 current_only 但缺行映射",
                cap.id
            );
            for param in &cap.params {
                let scoped = param.source.starts_with("window_")
                    || matches!(param.source.as_str(), "as_of_date" | "as_of_compact");
                assert!(
                    !scoped,
                    "{} 标了 current_only 但参数 {} 带日期范围（{}）",
                    cap.id, param.name, param.source
                );
            }
        }
    }

    #[test]
    fn required_params_use_config_source() {
        for cap in all() {
            for param in &cap.params {
                if param.required {
                    assert!(
                        param.source.starts_with("config.") && param.source.contains('|'),
                        "{} 的必填参数 {} 来源应为 config.<name>|...",
                        cap.id,
                        param.name
                    );
                }
            }
        }
    }

    #[test]
    fn kernel_domain_defaults_are_declared() {
        for domain in [
            CapabilityDomain::Daily,
            CapabilityDomain::CorporateAction,
            CapabilityDomain::Fundamental,
            CapabilityDomain::Index,
            CapabilityDomain::Market,
            CapabilityDomain::SpecialData,
            CapabilityDomain::News,
            CapabilityDomain::Fund,
            CapabilityDomain::Futures,
            CapabilityDomain::Options,
            CapabilityDomain::HkIpo,
        ] {
            assert!(domain.is_kernel_domain());
            let default =
                domain_default(domain).unwrap_or_else(|| panic!("{} 域缺默认能力", domain.label()));
            assert_eq!(default.domain, domain, "默认能力不属于该域：{}", default.id);
            assert!(matches!(
                default.status,
                Status::Implemented | Status::Pending
            ));
        }
        for domain in [
            CapabilityDomain::Fx,
            CapabilityDomain::Macro,
            CapabilityDomain::Tick,
        ] {
            assert!(domain.is_kernel_domain());
            assert!(
                domain_default(domain).is_none(),
                "{} 不应有默认能力",
                domain.label()
            );
        }
        for domain in [CapabilityDomain::Meta, CapabilityDomain::Dump] {
            assert!(!domain.is_kernel_domain());
            assert!(domain_default(domain).is_none());
        }
    }
}
