# Bark 账号与额度告警

[![CPR 兼容性检查](https://github.com/cnxianyi/codex-proxy-bark/actions/workflows/compatibility.yml/badge.svg?branch=main)](https://github.com/cnxianyi/codex-proxy-bark/actions/workflows/compatibility.yml)

通过 [Bark](https://github.com/Finb/Bark) 在 iPhone 上接收 [Codex Proxy RS](https://github.com/zyycn/codex-proxy-rs)（CPR）的账号异常、额度提醒和用量日报。插件读取 CPR 已有的状态和统计，账号调度、冻结与恢复仍由 CPR 负责。

[**下载正式版**](https://github.com/cnxianyi/codex-proxy-bark/releases/latest) · [安装与升级](#安装与升级) · [常用设置](#常用设置) · [通知规则](#通知规则) · [全部配置](#全部配置) · [构建与验证](#构建与验证) · [MIT](LICENSE)

**使用 Bark 公共服务时，只需填入设备 Key。** 默认开启账号状态和额度两类提醒。5 小时额度和周额度分别计算，任一项已用达到 90% 就会收到通知。账号池告警、集中报错和日报等功能可按需开启。

| 通知示例 | iPhone 上看到的内容（模拟数据） |
| --- | --- |
| 账号异常 | **Team**<br>账号访问令牌已过期 |
| 额度告警 | **Team**<br>周额度已用 92.0%（达到 90%） |
| 账号池告警 | **openai 账号池**<br>账号池可用数量不足，可用 1 / 6<br>凭据异常 2 个<br>错误保护 1 个<br>额度耗尽 2 个 |
| 集中报错 | **Team**<br>监控范围内 60 秒有 6 个请求报错，触发请求返回 HTTP 502 |

## 安装与升级

### 选择版本

| CPR 正式版 | 所需进程协议 | 插件安装标签 |
| --- | --- | --- |
| `>=3.70.0, <4.0.0` | RPC v9 | [v0.6.0](https://github.com/cnxianyi/codex-proxy-bark/releases/tag/v0.6.0) |
| 3.63.0 至 3.69.x | RPC v7 | [v0.5.0](https://github.com/cnxianyi/codex-proxy-bark/releases/tag/v0.5.0) |

[CPR v3.70.0](https://github.com/zyycn/codex-proxy-rs/releases/tag/v3.70.0) 只加载 RPC v9 插件。**从 v0.5.0 升级**时，先升级 CPR，再安装 v0.6.0，在原插件的版本列表中确认切换并检查启用状态。保留原实例即可沿用配置、设备 Key 和告警记录。

### 从 GitHub 安装

1. 在 CPR「插件管理」选择 **GitHub** 来源，仓库填 `cnxianyi/codex-proxy-bark`，标签按上表填写。标签留空会获取最新正式版，旧宿主请明确填写 `v0.5.0`。
2. 按**运行 CPR 的服务器或容器**选择安装包，核对发布者 `cnxianyi` 和插件 ID `cnxianyi.bark-alerts`，确认信任后安装。
3. 在实例配置的「Bark 设备 Key」中填写密钥。若 Bark 首页地址为 `https://api.day.app/DEVICE_KEY/标题/内容`，只填 `DEVICE_KEY`。自建 Bark 用户还需把推送接口改为 CPR 能访问的完整地址，例如 `https://bark.example.org/push`。
4. 保存并启用实例后，CPR 自动开始巡检。首次巡检就会推送已有的账号异常和已达到阈值的额度提醒。账号正常且未达阈值时，默认不会发送通知。

<details>
<summary>手动下载安装包与校验文件（v0.6.0）</summary>

在运行 CPR 的环境中执行 `uname -m` 查看架构。Linux 安装包使用 glibc。下载同一行的两个文件到空目录。

| 宿主平台 | 安装包 | 校验文件 |
| --- | --- | --- |
| Linux x86_64（Intel / AMD） | [x86_64-unknown-linux-gnu.tar.gz][linux-amd64] | [SHA-256][linux-amd64-sha] |
| Linux ARM64（aarch64） | [aarch64-unknown-linux-gnu.tar.gz][linux-arm64] | [SHA-256][linux-arm64-sha] |
| macOS Apple Silicon（arm64） | [aarch64-apple-darwin.tar.gz][macos-arm64] | [SHA-256][macos-arm64-sha] |

Linux 下执行 `sha256sum -c *.tar.gz.sha256`，macOS 下执行 `shasum -a 256 -c *.tar.gz.sha256`。校验通过后，直接在 CPR「插件管理 → 上传包」选择 `.tar.gz`，无需解压。GitHub 自动生成的 Source code 压缩包不能用于安装。

</details>

### 数据与隐私

CPR 将插件作为[与宿主同权限的进程](https://github.com/zyycn/codex-proxy-rs/blob/v3.70.0/docs/plugins.md#完整信任)运行。设备 Key 由 CPR 作为敏感字段单独保存，告警记录和待发通知保存在实例私有状态中。

[发往 Bark 的请求](src/bark.rs)包含设备 Key、分组、标题和正文。正文可能包含账号名或 ID、分组、规则名、HTTP 状态码、模型名、用量和费用。插件不会把请求正文、账号访问令牌或客户端密钥发给 Bark。请使用可信的推送服务，分享截图前遮住设备 Key 和账号信息。

## 常用设置

| 我想收到的提醒 | 在 CPR 插件配置中这样设置 |
| --- | --- |
| 5 小时和周额度各在 50%、80% 提醒一次 | 「基础阈值」填 `50`，「额外阈值」填 `80`，两个独立阈值留空 |
| 周额度改为 70%、90%，5 小时沿用上述设置 | 只需在「周额度独立阈值」填 `70,90` |
| 额度恢复或消耗过快 | 按需开启「5 小时额度恢复通知」「周额度恢复通知」「异常额度消耗预警」 |
| 可用账号过少或多个账号同时出问题 | 开启「账号池可用数量告警」或「批量账号异常告警」 |
| 60 秒内第 6 次请求报错 | 开启「报错监控」，在「事件观察」中启用「请求完成与用量」绑定 |
| 账号触发或解除错误保护 | 在 CPR「设置」中配置保护规则，再开启「错误保护通知」或「错误保护解除通知」 |
| 只收每日用量简报 | 仅开启「推送每日简报」，关闭其他告警。无需绑定请求事件 |
| 同一轮的告警合并发送 | 开启「合并通知与防轰炸」。若只需合并，将冷却时间设为 `0` |

### 每日简报

开启后，默认在北京时间每天 09:00 起的首次巡检中发送「Codex Proxy 日报」。以下示例使用模拟数据。

```text
2026-12-19（UTC+08:00）
请求 128 次，成功率 93.8%
成功 120 · 失败 5 · 未完成 2 · 取消 1
已统计 Token 8500 · 输入 8000 · 输出 500
已统计费用 1.25 USD
主要模型 model-b（116 次）

当前可用账号 3 / 5
凭据异常 1 个
额度耗尽 1 个
```

- **昨日用量**按请求开始时间统计上一个自然日，覆盖 CPR 全站，独立于请求事件的绑定范围。成功率按成功次数除以总请求数计算。没有请求时省略成功率，缺失的 Token 不计作零，费用按原币种分别显示。
- **当前可用账号**取自发送时的完整账号列表，统计时不按特定模型筛选。
- **错过发送时间**后再启用，当天仍会补发昨天的日报。读取不完整或发送失败时，当天后续巡检会重试。成功保存统计日期后，重启不会重发。停机多天只补昨天。

## 通知规则

<details>
<summary>账号和额度如何巡检？为什么没有重复提醒？</summary>

CPR 通常在每轮巡检结束后等待 30 秒。单账号状态、额度和错误保护每轮最多检查 25 个账号，大账号池分轮覆盖。两次巡检间出现又消失的状态可能漏报。

- 账号告警依据巡检时的状态。即使凭据仍为 `ready`，已到期的访问令牌也会触发提醒。后续确认凭据过期时不重复发送。令牌仍过期或凭据状态未知时，不通知恢复就绪。
- 每个账号、额度窗口和百分比档位独立计数。设置 50%、80% 后，若用量从 49% 跳到 81%，两个档位都会触发。中英文逗号均可分隔多档，重复值只算一档。
- 有重置时间时，同一周期内即使用量回落再升高，同一档也只提醒一次。5 小时额度重置后，周额度保留本周的通知记录。新增档位后，下次有效巡检会补发已达到的新档位。
- 插件读取 CPR 缓存的额度。缺失、乱序、未来或过期的读数会被跳过。重置时间未知时，只有新的有效读数降至某档以下，才会重新启用该档。这种读数的有效期为窗口时长与 24 小时中较短的一项，窗口时长也未知时按 24 小时处理。

</details>

<details>
<summary>额度何时算恢复？消耗过快的阈值如何计算？</summary>

5 小时和周额度可分别开启恢复通知。需有新读数确认额度从耗尽变为可用，或跨过重置时间后已用比例下降。只到达预计重置时间时，插件会继续等待新读数。通知会尽可能附上另一周期的剩余额度和当前账号状态。

异常消耗按每个账号、每个额度窗口的有效样本计算。默认在 10 分钟内增加超过 20 个百分点时提醒。例如已用比例从 32% 增至 52% 时尚未触发，继续增至 53% 时触发。持续超过阈值只提醒一次，降至阈值以内后可再次触发。

跨周期、确认套餐变更或重置时间未知时用量回落，都会重新建立基线。若 CPR 提供同期统计，通知会附上该账号的请求次数和请求量最多的上游模型。额度读数还可能包含其他客户端的用量。

</details>

<details>
<summary>账号池如何计算可用数？批量异常按什么计数？</summary>

按平台和已启用的分组分别统计，一个账号可属于多个分组。每轮读取完整目录，遇到缺页、重复账号或总数变化时跳过本次判断。首次巡检时，全员正常的小池和从未有过成员的空组保持静默，已有受限账号且符合告警条件的池会提醒。

- 默认可用数降到 5、3、1、0 时分别提醒。一次跨过多档只报最紧急的一档，恢复到某档以上后再次下降可以重发。**发现可用数归零时直接推送**，跳过合并和冷却。通知列出不可用原因，有有效重置时间时还会显示受限额度窗口最近的重置时间。
- 可用数综合账号状态、排班、额度暂停、整号限流和错误保护估算。部分模型或模型组受限时，账号仍可用于其他模型。填写上游模型 ID 后，还会检查账号与分组的模型白名单、黑名单及单模型限流。
- CPR 账号接口未列出 Antigravity 受限模型组的成员，插件无法确认指定模型是否在组内。实际请求还受 Key 权限、上游模型支持情况和实时并发等影响。
- 批量异常首次巡检只记录现状。之后默认在 5 分钟内第 4 个不同账号出现凭据过期、无效或封禁时提醒。同一账号在窗口内只计一次，正文最多列出 6 个账号。

</details>

<details>
<summary>集中报错和错误保护需要哪些绑定？</summary>

要实时观察请求，请启用「事件观察 → 请求完成与用量」（`request_completed`）。「上游 WebSocket 事件」可关闭。

**报错监控**按完成时间汇总绑定范围内所有账号的请求。`failed`、`rejected`、`incomplete` 计入报错，成功和取消跳过。重试多次只计一次最终结果。滚动 60 秒内第 6 个报错触发一次通知，回落至 5 个或以下后才可再次触发。正文显示触发通知的那次请求使用的账号，没有选定账号时显示「未分配账号」。宿主过载或插件停用期间可能漏掉事件。

**错误保护**需先在 CPR「设置」里启用并配置保护规则。插件收到报错时检查相关账号，也会通过巡检补查。普通上游限流和模型限流不会触发保护通知。一次命中多条规则会合并通知，探测延期不重复发送。

```text
Team
账号已触发错误保护，命中规则「连续拒绝」，等待探测成功后恢复
```

「错误保护解除通知」可单独启用。CPR 确认保护解除后，通知会列出原规则和当前状态。时长从插件首次发现保护时算起，缺少起始记录时省略时长。

</details>

<details>
<summary>如何自定义正文、合并通知和处理失败重试？</summary>

正文模板必须含 `{account_name}` 和 `{content}`，也可加入 `{provider}`。在表单里填 `【{account_name}】\n{content}`，账号名会加上括号，正文另起一行。账号名为空时显示账号 ID。日报用统计日期和时区代替账号名，平台显示「全站」。

开启合并后，普通通知先写入实例私有队列，巡检结束时统一推送。每个事件保留自己的正文，多条正文间留一空行。合并消息超长时按完整事件分包，失败的分包留到下轮，重启后继续补发。日报始终独立发送，账号池归零直接发送。

默认在合并推送成功后冷却 10 分钟。同一账号的不同额度窗口、百分比档位、保护触发与解除分别计时。不同账号池和剩余数量档位也分别计时。集中报错和批量异常各在整个实例内冷却。

逐条发送时，Bark 返回 HTTP 2xx 及 `code=200` 后才记录成功。已送达的额度档位会单独保存，后续只补发仍达到阈值且未确认的档位。报错通知会重试至送达，或提醒已满 60 秒且报错数回落。保护触发通知在保护仍生效时重试。如果回执丢失或 CPR 保存状态失败，可能收到重复通知。

</details>

## 全部配置

<details>
<summary>展开查看字段名、默认值和取值范围</summary>

| 字段 | 默认值 | 用途 |
| --- | --- | --- |
| `device_key` | 必填 | Bark 设备密钥，由 CPR 单独保存 |
| `endpoint` | `https://api.day.app/push` | 可替换为自建 Bark 的完整推送地址 |
| `body_template` | `{account_name}\n{content}` | 通知正文模板，最多 512 个字符，可选 `{provider}` |
| `account_alerts` | `true` | 提醒账号停用、令牌或凭据过期、凭据无效、封禁及恢复就绪 |
| `quota_alerts` | `true` | 监控已启用账号的额度 |
| `threshold` | `90` | 基础阈值，1–100 的整数，表示额度**已用**百分比 |
| `additional_thresholds` | 空 | 额外百分比档位，用逗号分隔，清空后保留基础阈值 |
| `five_hour_thresholds` | 空 | 5 小时额度独立阈值列表，留空沿用共享档位 |
| `weekly_thresholds` | 空 | 周额度独立阈值列表，留空沿用共享档位 |
| `five_hour_recovery_alerts` | `false` | 5 小时额度恢复提醒 |
| `weekly_recovery_alerts` | `false` | 周额度恢复提醒 |
| `consumption_alerts` | `false` | 对每个账号的各额度窗口监控消耗增幅 |
| `consumption_minutes`、`consumption_percent` | `10`、`20` | 观察 1–60 分钟，增幅超过阈值时提醒，阈值范围为 1–99 个百分点 |
| `daily_report` | `false` | 单独推送前一天全站用量和当前账号可用情况 |
| `daily_report_time` | `09:00` | 日报发送时间，24 小时制 `HH:MM` |
| `daily_report_utc_offset` | `+08:00` | 发送时间和统计日期共用固定 UTC 偏移，不自动切换夏令时 |
| `pool_alerts` | `false` | 按平台和已启用分组分别监控可用账号数 |
| `pool_thresholds` | `5,3,1` | 剩余账号数阈值，每档 1–10000，自动追加 0 |
| `pool_model` | 空 | 指定一个上游模型 ID，检查模型权限及单模型限流 |
| `batch_alerts` | `false` | 监控多个不同账号新出现的凭据异常或封禁 |
| `batch_minutes`、`batch_threshold` | `5`、`3` | 观察 1–60 分钟，异常账号数超过阈值时提醒，阈值范围 1–100 |
| `error_alerts` | `false` | 监控 60 秒内累计超过 5 个请求报错 |
| `protection_alerts` | `false` | CPR 按规则冻结账号时推送 |
| `protection_recovery_alerts` | `false` | 确认解除保护时推送 |
| `merge_notifications` | `false` | 合并普通通知，同类事件可设置冷却时间 |
| `cooldown_minutes` | `10` | 开启合并时生效，0–1440 分钟，0 表示只合并 |

</details>

## 构建与验证

插件使用清单 v2、`maintenance` v1 和 `observer` v2。构建与测试需要 Rust 1.99.1 和 Python 3。SDK 和打包 CLI 都固定在 CPR v3.70.0 的同一提交。切换 RPC 版本时须重新编译插件并使用匹配的 CLI 打包。

```sh
cargo install --locked --git https://github.com/zyycn/codex-proxy-rs.git \
  --rev e110812fe1b6726459ce709ec11e7cb4f59c9643 codex-proxy-plugin-cli

cargo fmt --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --locked
bash scripts/package
(cd dist && shasum -a 256 -c *.sha256)
```

在当前平台构建后，可解包并运行进程级测试。测试在本机模拟 RPC v9 宿主和 Bark 服务，使用虚构的设备 Key，检查握手、回调、通知和旧协议拒绝行为。

```sh
mkdir -p target/smoke
version=$(python3 -c 'import json; print(json.load(open("plugin.json"))["version"])')
platform=$(rustc -vV | awk '/^host: / {print $2}')
tar -xzf "dist/cnxianyi.bark-alerts-$version-$platform.tar.gz" -C target/smoke
python3 tests/session.py target/smoke/bin/plugin
```

### 跟踪 CPR 正式版

[CPR 兼容性检查](https://github.com/cnxianyi/codex-proxy-bark/actions/workflows/compatibility.yml) 计划于每天北京时间 11:23 和 23:23 查询 CPR 最新正式版。相同的 CPR 版本、提交和插件提交已有成功记录时，定时任务会跳过重复构建。点击 **Run workflow** 可强制重测。

检查在 Linux x86_64 临时目录中用目标 CPR 的 SDK 和 CLI 重新编译、打包，核对宿主版本范围、清单、RPC 和扩展能力，再运行模拟会话测试。失败时可在 Actions 日志中查看原因。该流程不改写仓库依赖，也不自动发布或升级已安装的插件。实际部署请按[版本表](#选择版本)选择安装包。

本地复现需要 Python 3.11 及以上版本和 `jq`。传入同一 CPR 正式版的标签和完整提交 SHA，例如

```sh
bash scripts/check-cpr v3.70.0 e110812fe1b6726459ce709ec11e7cb4f59c9643
```

### 发布插件

发布前同步更新 `plugin.json`、`Cargo.toml`、`Cargo.lock` 和 [发布说明](release/notes.md)。推送与插件版本一致的 `v*` 标签后，[GitHub Actions](.github/workflows/release.yml) 在三个目标平台构建、校验并测试安装包，通过后将安装包和 SHA-256 校验文件发布到 Release。

[CPR 插件使用说明](https://github.com/zyycn/codex-proxy-rs/blob/v3.70.0/docs/plugins.md) · [CPR 插件开发指南](https://github.com/zyycn/codex-proxy-rs/tree/v3.70.0/.agents/skills/cpr-plugin-dev) · [Bark 推送协议](https://github.com/Finb/bark-server/blob/master/docs/API_V2.md) · [CPR 社区插件索引与分享 #323](https://github.com/zyycn/codex-proxy-rs/issues/323)

[macos-arm64]: https://github.com/cnxianyi/codex-proxy-bark/releases/download/v0.6.0/cnxianyi.bark-alerts-0.6.0-aarch64-apple-darwin.tar.gz
[macos-arm64-sha]: https://github.com/cnxianyi/codex-proxy-bark/releases/download/v0.6.0/cnxianyi.bark-alerts-0.6.0-aarch64-apple-darwin.tar.gz.sha256
[linux-arm64]: https://github.com/cnxianyi/codex-proxy-bark/releases/download/v0.6.0/cnxianyi.bark-alerts-0.6.0-aarch64-unknown-linux-gnu.tar.gz
[linux-arm64-sha]: https://github.com/cnxianyi/codex-proxy-bark/releases/download/v0.6.0/cnxianyi.bark-alerts-0.6.0-aarch64-unknown-linux-gnu.tar.gz.sha256
[linux-amd64]: https://github.com/cnxianyi/codex-proxy-bark/releases/download/v0.6.0/cnxianyi.bark-alerts-0.6.0-x86_64-unknown-linux-gnu.tar.gz
[linux-amd64-sha]: https://github.com/cnxianyi/codex-proxy-bark/releases/download/v0.6.0/cnxianyi.bark-alerts-0.6.0-x86_64-unknown-linux-gnu.tar.gz.sha256
