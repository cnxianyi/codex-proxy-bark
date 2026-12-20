//! 读取同一份 CPR 用量快照的总计和请求量最高的模型

use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::services::usage::{
        QueryUsageStatistics, UsageGrouping, UsageMetric, UsageReadFilter, UsageReadItem,
        UsageRecordFilter, UsageStatisticsMetrics,
    },
    client::{HostClient, UsageReader},
};

pub struct Summary {
    pub requests: u64,
    pub metrics: UsageStatisticsMetrics,
    pub top: Option<(u64, String)>,
}

pub async fn read(
    host: &HostClient,
    account: Option<&str>,
    start_ms: i64,
    end_ms: i64,
) -> Result<Summary, PluginFault> {
    let filter = UsageReadFilter {
        records: UsageRecordFilter {
            start_ms,
            end_ms,
            account_ref: account.map(str::to_owned),
            provider: None,
            model: None,
            client_key_ref: None,
        },
        routing_group_ref: None,
    };
    let mut reader = host
        .query_usage_statistics(QueryUsageStatistics {
            filter,
            group_by: UsageGrouping::Model,
            batch_size: None,
        })
        .await?;
    let result = summarize(&mut reader).await;
    if result.is_err() {
        let _ = reader.close().await;
    }
    result
}

async fn summarize(reader: &mut UsageReader) -> Result<Summary, PluginFault> {
    let invalid = || PluginFault::new(ErrorCode::Fault, "宿主用量统计不完整");
    let mut total = None;
    let mut top = None;
    let mut groups = 0;
    while let Some(batch) = reader.next_batch().await? {
        for item in batch.items {
            let UsageReadItem::Statistics(row) = item else {
                return Err(invalid());
            };
            let count = row
                .metrics
                .values
                .get(&UsageMetric::RequestCount)
                .ok_or_else(invalid)?
                .get();
            if let Some(group) = row.group {
                groups += 1;
                if let Some(model) = group.model
                    && count > 0
                    && top.as_ref().is_none_or(|(n, _)| count > *n)
                {
                    top = Some((count, model));
                }
            } else if total.replace((count, row.metrics)).is_some() {
                return Err(invalid());
            }
        }
        // 分组与总计不能相加，也不使用尚未读完的分批结果
        if batch.complete {
            if batch
                .observation
                .total_groups
                .is_some_and(|n| n.get() != groups)
            {
                return Err(invalid());
            }
            let (requests, metrics) = total.ok_or_else(invalid)?;
            return Ok(Summary {
                requests,
                metrics,
                top,
            });
        }
    }
    Err(invalid())
}
