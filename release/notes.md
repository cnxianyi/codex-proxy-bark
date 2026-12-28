**适配 [Codex Proxy RS v3.70.0](https://github.com/zyycn/codex-proxy-rs/releases/tag/v3.70.0) 的 RPC v9。** 本版使用该正式版的 SDK 重新编译并用同一提交的 CLI 打包。支持 `>=3.70.0, <4.0.0` 且支持 RPC v9 的宿主。

- 修正 Antigravity 部分模型组限流时的账号可用性判断。账号池告警和日报仍会统计可用于其他模型的账号，恢复通知会提示仍有部分模型限流。宿主未提供受限组的成员名单，指定模型的可用数仍为估算值。
- 保留原有告警选项、日报、事件绑定和私有状态格式。发布流程新增安装包协议检查及 RPC v9 握手、HTTP 回调测试。

## 升级方法

1. 已升级到 CPR v3.70.0 的用户，在「插件管理」选择 GitHub 来源 `cnxianyi/codex-proxy-bark`，按宿主平台安装 v0.6.0。手动上传时请用同名 `.sha256` 核对 `.tar.gz`。
2. 在原插件的版本列表中确认切换，核对启用状态。无需卸载，v0.5.0 的设置、Bark 设备 Key 和告警记录可沿用。

仍使用 RPC v7 的 CPR 3.63.0 至 3.69.x 用户，请指定标签 [v0.5.0](https://github.com/cnxianyi/codex-proxy-bark/releases/tag/v0.5.0)。旧宿主无法加载 v0.6.0。
