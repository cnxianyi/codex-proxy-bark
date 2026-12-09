# Bark 账号与额度告警

在 iPhone 上接收 Codex Proxy RS 账号和额度告警。插件使用宿主的 `maintenance` 接口巡检账号，通过 Bark 的 `POST /push` 接口发送通知。适用于 Codex Proxy RS `>=3.63.0, <4.0.0`，清单 v2、进程协议 v7。

## 安装

1. 在宿主的「插件管理」中选择 GitHub 来源，填写 `cnxianyi/codex-proxy-bark`，选择与**宿主服务器**匹配的安装包。也可以从 [Releases](https://github.com/cnxianyi/codex-proxy-bark/releases) 下载 `.tar.gz` 和同名 `.sha256`，核对后上传。
2. 确认信任插件，进入实例配置。在敏感字段 `device_key` 中填写 Bark 设备 Key。例如，若 App 显示的推送地址是 `https://api.day.app/DEVICE_KEY/标题/内容`，只填 `DEVICE_KEY`。
3. 使用自建 Bark 时，将 `endpoint` 改为宿主能访问的完整推送地址，例如 `https://bark.example.org/push`。保存并启用实例，宿主会自动开始巡检。

| 设置 | 默认值 | 作用 |
| --- | --- | --- |
| `device_key` | 必填 | Bark 设备密钥，由宿主单独保存 |
| `endpoint` | `https://api.day.app/push` | 接收 JSON POST 的 Bark 接口 |
| `account_alerts` | `true` | 推送账号停用、凭据过期、无效、封禁以及恢复就绪 |
| `quota_alerts` | `true` | 监控已启用账号的各个额度窗口 |
| `threshold` | `90` | **已用**百分比阈值，范围 1–100，达到即告警 |

## 何时收到通知

首次巡检会推送已有异常和已越线的额度窗口。健康账号静默建立基线。宿主每轮结束后通常等待 30 秒，每轮最多检查 25 个账号，大账号池分轮覆盖。轮询间隔内出现又消失的状态可能不会被观测到。

同一账号在一次检查中触发的项目合并为一条通知，正文包含 Provider、账号名（为空时使用账号 ID）及触发原因。下方是一条同时触发两项告警的示例。

```text
openai · Team
账号凭据已过期
weekly 额度已用 93.0%（阈值 90%）
```

额度来自宿主已缓存的观测。缺失的读数、已结束的窗口、无重置时间且超过 24 小时的样本会被跳过。持续高于阈值时只提醒一次，观测到回落后再次越线，或在新周期观测到高用量，才会再次提醒。未知凭据状态不会触发恢复通知。

插件将已通知状态保存在实例私有状态中，重启后继续去重。Bark 返回 HTTP 成功且回执 `code=200` 后才写入状态。投递失败且异常仍存在时，后续巡检会重试。如果 Bark 已收件但回执丢失，或回执成功后写入状态失败，可能收到重复通知。

## 构建与验证

需要 Rust 1.99.1 和 Python 3。以下命令安装与 SDK 匹配的打包 CLI 并运行检查。

```sh
cargo install --locked --git https://github.com/zyycn/codex-proxy-rs.git \
  --rev c394aa48e9cee5b2246928eeb7748fe2a14486cb codex-proxy-plugin-cli

cargo fmt --check
cargo clippy --all-targets --all-features --locked -- -D warnings
cargo test --locked
bash scripts/package
(cd dist && shasum -a 256 -c *.sha256)
```

在当前平台构建后，可解包并运行进程级测试。测试启动模拟宿主和本机 HTTP 接收端，使用虚构的设备 Key。

```sh
mkdir -p target/smoke
tar -xzf "dist/cnxianyi.bark-alerts-0.1.0-$(rustc -vV | awk '/^host: / {print $2}').tar.gz" -C target/smoke
python3 tests/session.py target/smoke/bin/plugin
```

打包流程覆盖 Linux x86_64、Linux ARM64 和 macOS Apple Silicon。推送与清单版本一致的 `v*` 标签后，GitHub Actions 在对应平台构建、校验并测试安装包，随后将三个包及其摘要发布到 Release。

开发依据见 [作者的插件说明](https://github.com/zyycn/codex-proxy-rs/issues/278)、[cpr-plugin-dev 开发技能](https://github.com/zyycn/codex-proxy-rs/tree/v3.63.0/.agents/skills/cpr-plugin-dev) 和 [Bark 推送协议](https://github.com/Finb/bark-server/blob/master/docs/API_V2.md)。
