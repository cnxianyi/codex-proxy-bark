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
| `threshold` | `90` | 基础阈值，填 1–100 的整数，表示额度**已用**百分比 |
| `additional_thresholds` | 空 | 额外阈值，用逗号分隔，例如 `80,95`。清空后只保留基础阈值 |
| `five_hour_thresholds` | 空 | 5 小时额度的完整阈值列表，留空沿用共享阈值 |
| `weekly_thresholds` | 空 | 周额度的完整阈值列表，留空沿用共享阈值 |
| `body_template` | `{account_name}\n{content}` | 账号状态和额度通知共用的正文模板，支持换行 |

## 设置阈值和正文

要让 **5 小时额度和周额度各在 50%、80% 推送一次**，把「基础阈值」设为 `50`，「额外阈值」填 `80`，两个独立阈值字段留空。要增加 95% 这一档，把额外阈值改为 `80,95`。删除所有额外阈值后仍保留 50%。中英文逗号均可使用，重复的百分比只算一档。

如果周额度希望改用 70%、90%，只需在「周额度独立阈值」填 `70,90`。5 小时额度继续使用共享设置，其他时长或未标明时长的窗口也使用共享设置。

正文模板必须包含 `{account_name}` 和 `{content}`，还可以加入 `{provider}`。账号名为空时显示账号 ID。在表单中输入 `【{account_name}】\n{content}`，周额度达到 80% 时会收到这样的正文：

```text
【Team】
周额度已用 82.0%（达到 80%）
```

## 何时收到通知

首次巡检会推送已有异常和已越线的额度窗口。健康账号静默建立基线。宿主每轮结束后通常等待 30 秒，每轮最多检查 25 个账号，大账号池分轮覆盖。轮询间隔内出现又消失的状态可能不会被观测到。

- **每个账号、额度窗口和档位独立计数。** 设置 50%、80% 后，若 5 小时用量从 49% 跳到 81%，会依次收到两条。周额度独立发送。账号状态变化也单独发送，未知凭据状态不会触发恢复通知。
- **按各自的重置时间重新计数。** 同一周期内，即使用量回落再升高，同一档也只提醒一次。5 小时窗口重置后可以再次通知，周额度继续保留本周已发的档位。增加一档后，下次有效巡检发现用量已达到该档，就会补发。
- **额度读取宿主缓存。** 缺失、乱序、未来或已过期的数据会被跳过。若宿主缺少重置时间，插件以更新的有效读数为准：只有回落到某档以下才重新启用该档。这类样本的有效期最长为窗口时长或 24 小时，取较短者；时长也未知时按 24 小时处理。
- **重启后继续去重。** 每条通知在收到 Bark 的 HTTP 成功响应及 `code=200` 回执后单独保存。若第二档投递失败，后续巡检发现仍达线时只补发未确认的档位。如果 Bark 收件后回执丢失，或回执成功后宿主保存状态失败，可能收到重复通知。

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
version=$(python3 -c 'import json; print(json.load(open("plugin.json"))["version"])')
platform=$(rustc -vV | awk '/^host: / {print $2}')
tar -xzf "dist/cnxianyi.bark-alerts-$version-$platform.tar.gz" -C target/smoke
python3 tests/session.py target/smoke/bin/plugin
```

打包流程覆盖 Linux x86_64、Linux ARM64 和 macOS Apple Silicon。推送与清单版本一致的 `v*` 标签后，GitHub Actions 在对应平台构建、校验并测试安装包，随后将三个包及其摘要发布到 Release。

开发依据见 [作者的插件说明](https://github.com/zyycn/codex-proxy-rs/issues/278)、[cpr-plugin-dev 开发技能](https://github.com/zyycn/codex-proxy-rs/tree/v3.63.0/.agents/skills/cpr-plugin-dev) 和 [Bark 推送协议](https://github.com/Finb/bark-server/blob/master/docs/API_V2.md)。
