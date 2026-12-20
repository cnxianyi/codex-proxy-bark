use crate::{
    admin::{self, Account},
    bark::Config,
    daily,
    delivery::fingerprint,
    monitor::now_ms,
    state::Checkpoint,
};
use chrono::{DateTime, FixedOffset};
use gateway_plugin_sdk::{PluginFault, client::HostClient};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
struct Page<T> {
    items: Vec<T>,
    page: Metadata,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    page: usize,
    total_pages: usize,
    total: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Member {
    #[serde(flatten)]
    account: Account,
    error_reason: Option<String>,
    model_access: ModelAccess,
    groups: Vec<GroupRef>,
}

#[derive(Deserialize)]
struct GroupRef {
    id: String,
    enabled: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    id: String,
    name: String,
    enabled: bool,
    member_count: usize,
    model_access: ModelAccess,
}

#[derive(Deserialize)]
struct ModelAccess {
    mode: String,
    models: Vec<String>,
}

impl ModelAccess {
    fn allows(&self, model: &str) -> bool {
        model.is_empty()
            || match self.mode.as_str() {
                "all" => true,
                "allowlist" => self.models.iter().any(|id| id == model),
                "denylist" => self.models.iter().all(|id| id != model),
                _ => false,
            }
    }
}

// 只有页码、总数和不同 ID 的数量一致时，才用这轮数据生成告警或日报。
async fn list<T: DeserializeOwned>(
    host: &HostClient,
    path: &str,
    id: impl Fn(&T) -> &str,
) -> Result<BTreeMap<String, T>, PluginFault> {
    let mut result = BTreeMap::new();
    let mut number = 1;
    let mut total = None;
    loop {
        let response: Page<T> = admin::get(
            host,
            format!("/api/admin/{path}?page={number}&pageSize=100"),
        )
        .await?;
        let meta = response.page;
        if meta.page != number
            || total.is_some_and(|n| n != meta.total)
            || (response.items.is_empty() && meta.total != 0)
        {
            return Err(admin::invalid());
        }
        total = Some(meta.total);
        for item in response.items {
            let key = id(&item);
            if key.is_empty() || result.insert(key.to_owned(), item).is_some() {
                return Err(admin::invalid());
            }
        }
        if number >= meta.total_pages {
            if result.len() != meta.total {
                return Err(admin::invalid());
            }
            return Ok(result);
        }
        if result.len() >= meta.total {
            return Err(admin::invalid());
        }
        number += 1;
    }
}

#[derive(Default)]
struct Pool {
    total: usize,
    available: usize,
    blocked: BTreeMap<&'static str, usize>,
    reset: Option<DateTime<FixedOffset>>,
}

impl Pool {
    fn add(&mut self, member: &Member, model: &str, group_allows: bool, now: u64) {
        self.total += 1;
        let reason = if !group_allows || !member.model_access.allows(model) {
            Some("模型权限限制")
        } else {
            member.account.restriction(model)
        };
        let Some(reason) = reason else {
            self.available += 1;
            return;
        };
        *self.blocked.entry(reason).or_default() += 1;
        if matches!(reason, "额度耗尽" | "额度暂停") {
            for window in &member.account.quota.windows {
                if !window.stale
                    && window.account_wide
                    && (window.limit_reached
                        || window.used_percent.is_some_and(|used| used >= 100.0)
                        || member.account.quota.paused_windows.contains(&window.key))
                    && let Some(reset) = window
                        .reset_at
                        .as_deref()
                        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    && reset.timestamp_millis() > now as i64
                    && self.reset.is_none_or(|old| reset < old)
                {
                    self.reset = Some(reset);
                }
            }
        }
    }

    fn message(&self, model: &str) -> String {
        let mut lines = Vec::new();
        if !model.is_empty() {
            lines.push(format!("监控模型 {model}"));
        }
        let label = if self.available == 0 {
            "账号池已无可用账号"
        } else {
            "账号池可用数量不足"
        };
        lines.push(format!("{label}，可用 {} / {}", self.available, self.total));
        self.append_restrictions(&mut lines);
        lines.join("\n")
    }

    fn append_restrictions(&self, lines: &mut Vec<String>) {
        for (reason, count) in &self.blocked {
            lines.push(format!("{reason} {count} 个"));
        }
        if let Some(reset) = self.reset {
            lines.push(format!("最近额度重置 {}", reset.format("%m-%d %H:%M %:z")));
        }
    }
}

async fn check_pool(
    host: &HostClient,
    config: &Config,
    pool: &Pool,
    levels: &[usize],
    scope: (&str, &str),
    name: &str,
    provider: &str,
) -> Result<(), PluginFault> {
    let model = &config.options.pool_model;
    let key = fingerprint(format!("{}\n{}\n{model}", scope.0, scope.1));
    let mut saved = Checkpoint::<Option<usize>>::load(host, "pools", &key).await?;
    let old = saved.value;
    if pool.total == 0 && old.is_none() {
        return Ok(());
    }
    let level = levels
        .iter()
        .find(|&&limit| pool.available <= limit && old.is_none_or(|count| count > limit));
    if let Some(level) = level
        && (old.is_some() || pool.available < pool.total)
    {
        let body = config.template.render(name, &pool.message(model), provider);
        if pool.available == 0 {
            config.push(host, &body).await?;
        } else {
            config.notify(host, ("pool", &key, level), &body).await?;
        }
    }
    saved.save(&Some(pool.available)).await
}

async fn pools(
    host: &HostClient,
    config: &Config,
    members: &BTreeMap<String, Member>,
    now: u64,
) -> Result<(), PluginFault> {
    let groups = list(host, "account-groups", |g: &Group| &g.id).await?;
    let model = &config.options.pool_model;
    let levels = config.options.pool_levels().map_err(|_| admin::invalid())?;
    let mut providers = BTreeMap::<String, Pool>::new();
    let mut grouped = BTreeMap::<&str, Pool>::new();
    for member in members.values() {
        providers
            .entry(member.account.provider.clone())
            .or_default()
            .add(member, model, true, now);
        for group in member.groups.iter().filter(|group| group.enabled) {
            let settings = groups.get(&group.id).ok_or_else(admin::invalid)?;
            if settings.enabled {
                grouped.entry(&group.id).or_default().add(
                    member,
                    model,
                    settings.model_access.allows(model),
                    now,
                );
            }
        }
    }
    // 保留上轮平台，最后一个账号被移除时也能识别归零。
    let mut known = Checkpoint::<BTreeSet<String>>::load(host, "providers", "names").await?;
    let current = providers.keys().cloned().collect();
    for provider in &known.value {
        providers.entry(provider.clone()).or_default();
    }
    let mut first_error = None;
    for (provider, pool) in providers {
        if let Err(err) = check_pool(
            host,
            config,
            &pool,
            &levels,
            ("provider", &provider),
            &format!("{provider} 账号池"),
            &provider,
        )
        .await
        {
            first_error.get_or_insert(err);
        }
    }
    if first_error.is_none() {
        known.save(&current).await?;
    }
    for group in groups.values().filter(|group| group.enabled) {
        let pool = grouped.remove(group.id.as_str()).unwrap_or_default();
        // 成员关系可能在两次目录查询之间变更，下一轮用一致的快照重试。
        if pool.total != group.member_count {
            first_error.get_or_insert_with(admin::invalid);
            continue;
        }
        if let Err(err) = check_pool(
            host,
            config,
            &pool,
            &levels,
            ("group", &group.id),
            &format!("分组「{}」", group.name),
            "账号分组",
        )
        .await
        {
            first_error.get_or_insert(err);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Batch {
    active: BTreeSet<String>,
    recent: BTreeMap<String, u64>,
}

async fn batch(
    host: &HostClient,
    config: &Config,
    members: &BTreeMap<String, Member>,
    now: u64,
) -> Result<(), PluginFault> {
    let mut saved = Checkpoint::<Option<Batch>>::load(host, "batch", "credentials").await?;
    let mut names = BTreeMap::new();
    let mut active = BTreeSet::new();
    for (id, member) in members {
        let key = fingerprint(id);
        let name = if member.account.name.trim().is_empty() {
            id
        } else {
            &member.account.name
        };
        names.insert(key.clone(), name.as_str());
        if member.account.status == "error"
            && matches!(
                member.error_reason.as_deref(),
                Some(
                    "credential_expired"
                        | "access_token_expired"
                        | "credential_invalid"
                        | "account_banned"
                )
            )
        {
            active.insert(key);
        }
    }
    let mut recent = BTreeMap::new();
    if let Some(previous) = &saved.value {
        let options = &config.options;
        let threshold = usize::from(options.batch_threshold);
        recent.clone_from(&previous.recent);
        recent.retain(|_, time| {
            now.saturating_sub(*time) < u64::from(options.batch_minutes) * 60_000
        });
        let high = recent.len() > threshold;
        for key in active.difference(&previous.active) {
            recent.insert(key.clone(), now);
        }
        if !high && recent.len() > threshold {
            let sample = recent
                .keys()
                .filter_map(|id| names.get(id).copied())
                .take(6)
                .collect::<Vec<_>>();
            let text = format!(
                "{} 分钟内有 {} 个不同账号出现凭据异常或封禁",
                options.batch_minutes,
                recent.len()
            );
            let body = config.template.render(&sample.join("、"), &text, "账号池");
            config.notify(host, "batch-credentials", &body).await?;
        }
        // 仅需最近的阈值加一条记录即可确认是否仍在同一波告警中。
        if recent.len() > threshold + 1 {
            let mut sorted: Vec<_> = recent.into_iter().collect();
            sorted.sort_unstable_by_key(|(_, time)| std::cmp::Reverse(*time));
            recent = sorted.into_iter().take(threshold + 1).collect();
        }
    }
    saved.save(&Some(Batch { active, recent })).await
}

pub async fn scan(host: &HostClient, config: &Config) -> Result<(), PluginFault> {
    let report = daily::pending(host, config).await;
    if !config.options.pool_alerts && !config.options.batch_alerts && !matches!(report, Ok(Some(_)))
    {
        return report.map(|_| ());
    }
    let members = list(host, "accounts", |m: &Member| &m.account.id).await?;
    let now = now_ms()?;
    let mut result = Ok(());
    if config.options.pool_alerts {
        result = pools(host, config, &members, now).await;
    }
    if config.options.batch_alerts {
        result = result.and(batch(host, config, &members, now).await);
    }
    if let Some(report) = report? {
        let mut pool = Pool::default();
        for member in members.values() {
            pool.add(member, "", true, now);
        }
        let mut lines = vec![format!("当前可用账号 {} / {}", pool.available, pool.total)];
        pool.append_restrictions(&mut lines);
        result = result.and(report.send(host, config, &lines.join("\n")).await);
    }
    result
}
