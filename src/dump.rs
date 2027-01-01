//! 全市场数据导出（dump）Parquet 解析：把下载的 Parquet 字节转成铂书规范行。
//!
//! 支持两类小文件：`daily-k-10d`（近 10 交易日日 K，约 1MB，5.6 万行）与
//! `adjustment-factors`（复权因子，约 0.3MB，5.8 万行）。`daily-k`（10 年全量约 184MB）
//! 不在插件内下载，由调用方用 `download-url` 的链接自行处理。

use std::collections::{BTreeMap, HashSet};

use arrow_array::{Array, Float64Array, Int64Array, RecordBatch, StringArray};
use bytes::Bytes;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

use crate::domain::{format_ms, parse_as_of, Row};

/// 下载字节上限：近 10 日与复权因子均 <2MB，超过视为异常文件。
pub const MAX_DUMP_BYTES: usize = 20 * 1024 * 1024;
/// 返回行数默认上限（调用方可用 `params.limit` 覆盖）。
pub const DEFAULT_DUMP_LIMIT: usize = 1000;
/// 返回行数最大上限。
pub const MAX_DUMP_LIMIT: usize = 100_000;

/// 解析 Parquet 字节为规范行（未排序、未分页）；`filter` 非空时只保留其中的 thscode。
pub fn parse_dump(
    kind: &str,
    bytes: Vec<u8>,
    filter: &HashSet<String>,
    as_of_ms: i64,
) -> Result<Vec<Row>, String> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(Bytes::from(bytes))
        .map_err(|e| format!("Parquet 解析失败：{e}"))?;
    let reader = builder
        .build()
        .map_err(|e| format!("Parquet 读取器构建失败：{e}"))?;
    let mut rows = Vec::new();
    for batch in reader {
        let batch = batch.map_err(|e| format!("Parquet 读取失败：{e}"))?;
        match kind {
            "daily-k-10d" => collect_daily_k(&batch, filter, as_of_ms, &mut rows)?,
            "adjustment-factors" => {
                collect_adjustment_factors(&batch, filter, as_of_ms, &mut rows)?
            }
            other => return Err(format!("未知 dump 类型：{other}")),
        }
    }
    Ok(rows)
}

fn str_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a StringArray, String> {
    batch
        .column_by_name(name)
        .and_then(|col| col.as_any().downcast_ref::<StringArray>())
        .ok_or_else(|| format!("Parquet 缺字符串列 {name}"))
}

fn optional_str_col<'a>(batch: &'a RecordBatch, name: &str) -> Option<&'a StringArray> {
    batch
        .column_by_name(name)
        .and_then(|col| col.as_any().downcast_ref::<StringArray>())
}

fn f64_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a Float64Array, String> {
    batch
        .column_by_name(name)
        .and_then(|col| col.as_any().downcast_ref::<Float64Array>())
        .ok_or_else(|| format!("Parquet 缺数值列 {name}"))
}

fn i64_col<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a Int64Array, String> {
    batch
        .column_by_name(name)
        .and_then(|col| col.as_any().downcast_ref::<Int64Array>())
        .ok_or_else(|| format!("Parquet 缺整数列 {name}"))
}

fn collect_daily_k(
    batch: &RecordBatch,
    filter: &HashSet<String>,
    as_of_ms: i64,
    rows: &mut Vec<Row>,
) -> Result<(), String> {
    let code = str_col(batch, "thscode")?;
    let date_ms = i64_col(batch, "date_ms")?;
    let open = f64_col(batch, "open_price")?;
    let high = f64_col(batch, "high_price")?;
    let low = f64_col(batch, "low_price")?;
    let close = f64_col(batch, "close_price")?;
    let volume = f64_col(batch, "volume")?;
    let turnover = f64_col(batch, "turnover")?;
    let currency = optional_str_col(batch, "currency");
    let interval = optional_str_col(batch, "interval");
    let adjusted = optional_str_col(batch, "adjusted");
    for i in 0..batch.num_rows() {
        if code.is_null(i) || date_ms.is_null(i) || close.is_null(i) {
            continue;
        }
        let symbol = code.value(i).to_string();
        if !filter.is_empty() && !filter.contains(&symbol) {
            continue;
        }
        let event_time = format_ms(date_ms.value(i));
        if event_time.is_empty() {
            continue;
        }
        if parse_as_of(&event_time).unwrap_or(i64::MAX) > as_of_ms {
            continue;
        }
        let mut fields = BTreeMap::new();
        for (name, arr) in [
            ("open_price", open),
            ("high_price", high),
            ("low_price", low),
            ("volume", volume),
            ("turnover", turnover),
        ] {
            if !arr.is_null(i) {
                fields.insert(name.to_string(), arr.value(i));
            }
        }
        let mut texts = BTreeMap::new();
        for (name, arr) in [
            ("currency", currency),
            ("interval", interval),
            ("adjusted", adjusted),
        ] {
            if let Some(arr) = arr {
                if !arr.is_null(i) {
                    texts.insert(name.to_string(), arr.value(i).to_string());
                }
            }
        }
        rows.push(Row {
            symbol,
            value: close.value(i),
            event_time,
            fields: (!fields.is_empty()).then_some(fields),
            text_fields: (!texts.is_empty()).then_some(texts),
        });
    }
    Ok(())
}

fn collect_adjustment_factors(
    batch: &RecordBatch,
    filter: &HashSet<String>,
    as_of_ms: i64,
    rows: &mut Vec<Row>,
) -> Result<(), String> {
    let code = str_col(batch, "thscode")?;
    let ticker = optional_str_col(batch, "ticker");
    let ex_date = i64_col(batch, "ex_date_ms")?;
    let dividend = f64_col(batch, "dividend_per_share")?;
    let bonus = f64_col(batch, "per_share_bonus")?;
    let allot_ratio = f64_col(batch, "allotment_ratio")?;
    let allot_price = f64_col(batch, "allotment_price")?;
    let currency = optional_str_col(batch, "currency");
    for i in 0..batch.num_rows() {
        if code.is_null(i) || ex_date.is_null(i) || dividend.is_null(i) {
            continue;
        }
        let symbol = code.value(i).to_string();
        if !filter.is_empty() && !filter.contains(&symbol) {
            continue;
        }
        let event_time = format_ms(ex_date.value(i));
        if event_time.is_empty() {
            continue;
        }
        if parse_as_of(&event_time).unwrap_or(i64::MAX) > as_of_ms {
            continue;
        }
        let mut fields = BTreeMap::new();
        for (name, arr) in [
            ("per_share_bonus", bonus),
            ("allotment_ratio", allot_ratio),
            ("allotment_price", allot_price),
        ] {
            if !arr.is_null(i) {
                fields.insert(name.to_string(), arr.value(i));
            }
        }
        let mut texts = BTreeMap::new();
        for (name, arr) in [("ticker", ticker), ("currency", currency)] {
            if let Some(arr) = arr {
                if !arr.is_null(i) {
                    texts.insert(name.to_string(), arr.value(i).to_string());
                }
            }
        }
        rows.push(Row {
            symbol,
            value: dividend.value(i),
            event_time,
            fields: (!fields.is_empty()).then_some(fields),
            text_fields: (!texts.is_empty()).then_some(texts),
        });
    }
    Ok(())
}
