<div align="center">

# BYOK

**让 Grok Build（原 Cursor）、Codex 和 Claude Desktop 改用你自己的模型 API。装在 Windows 电脑上，不用换工具，调用记录、缓存命中、分时估算花费与健康诊断一眼尽收眼底。**

[![Release](https://img.shields.io/badge/release-latest-2563eb)](https://github.com/wushij/byok/releases)
[![GitHub](https://img.shields.io/badge/GitHub-wushij%2Fbyok-24292f?logo=github)](https://github.com/wushij/byok)
[![Gitee](https://img.shields.io/badge/Gitee-wusj17%2Fbyok-c71d23?logo=gitee)](https://gitee.com/wusj17/byok)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0ea5e9)](https://github.com/wushij/byok/releases)
[![License](https://img.shields.io/badge/license-MIT-10b981)](./LICENSE)

[GitHub 下载](https://github.com/wushij/byok/releases) · [Gitee 镜像下载](https://gitee.com/wusj17/byok/releases) · [用户指南](./docs/user-guide.md) · [故障排查](./docs/troubleshooting.md)

简体中文 · [English](./README-EN.md) · [Русский](./README-RU.md)

<p><sub>基于 <a href="https://github.com/leookun/cursor-byok">cursor-byok</a> 持续维护与重构升级 · 本地配置与历史记录（<code>%USERPROFILE%\.byok</code>）自动保留、无缝升级</sub></p>

</div>

![概览主界面 — 全量核心指标与 Token 用量分析](./images/overview-metrics.png)

## 为什么用它

- **不换工作流**：继续使用 Grok Build、Codex 与 Claude Desktop 的原有界面和交互习惯，只把模型推理路由到你自备的服务。
- **全新极简界面与高效导航**：采用高对比度亮白极简设计（支持 **默认亮色 / 午夜靛蓝 / 默认暗色** 一键切换）与底部居中悬浮毛玻璃 Dock 栏；内置 `Ctrl / ⌘ + K` **全局命令面板**，模糊检索直达页面、接入模块、系统动作、模型和最近调用。
- **全周期概览与多维度洞察**：提供 `1 小时 / 今天 / 7 天 / 30 天 / 全部 / 自定义` 多区间聚合，覆盖缓存命中率圆环、成功/异常调用、Token 消耗、分时段估算价值、**近 6 个月 / 近 1 年每日用量热力图**与各模型花费分布。
- **精细调用观测与真实成本核算**：调用列表提供 **8 栏实时汇总条**（含加权缓存命中率、平均输出速度与估算费用），逐笔显示思考强度、路由渠道、TTFB、生成耗时、Token 构成条与真实缓存命中占比；按不同协议口径精准扣减已含缓存输入，单次与全量费用一致对齐。
- **中国东八区（UTC+8）峰谷分时定价**：按模型名称统一定价（同名模型跨渠道共用一套价格书），中文界面用人民币、其它语言用美元独立维护；支持按 **东八区 UTC+8** 自定义高峰生效星期与多组 24 小时制时段（支持跨午夜如 `22:00–02:00` / `08:30–次日 00:30` 及 `24:00` 结束边界），跨边界小时桶按分钟精细拆算。
- **统一模型库、插件与外部接口**：支持 OpenAI Chat Completions / Responses、Anthropic Messages 与插件体系；自动识别模型家族图标与上下文窗口，支持发现后搜索多选、批量连通性探测、Grok Build Fast / Ultrafast 速度档位、视觉识图桥接，以及可按需开启的本地 OpenAI / Anthropic 兼容 **外部 API**。
- **开发者诊断与隐私优先**：开发者模式内置三端 Harness 健康诊断（续轮 KV 缓存命中率、推理回放一致性、长度截断与断流告警、高工具数检测）并支持一键复制 Markdown 诊断报告；支持中/英/俄三语、托盘驻留与签名自动更新。

---

## 界面预览与功能导览

### 1. 概览大盘：核心指标与 Token 用量分析

支持切换「全部」回看全历史累积用量，顶部四张核心卡片实时汇总 **缓存命中率、LLM 调用、Token 消耗与价值估算**；下方提供按日/按时可下钻缩放的 `Token 用量` 构成图表与每日热力趋势。

![概览页 — 核心指标与 Token 用量](./images/overview-metrics.png)

### 2. 调用记录追踪与全局命令面板（`Ctrl + K`）

调用页顶部 8 栏汇总条对当前筛选结果实时计算 **调用数、成功率、平均首字、平均耗时、平均速度（t/s）、Token、缓存命中率与估算费用**；明细表完整呈现思考强度徽章、流式状态、Token 四段构成条与真实缓存命中率。按下 `Ctrl / ⌘ + K` 或点击 Dock 搜索图标可唤起全局命令面板，快速跳转页面与检索记录。

![调用记录 — 8 栏汇总、构成条与缓存命中率](./images/calls-analytics.png)

![全局命令面板 — 快捷跳转与模糊搜索](./images/command-palette.png)

### 3. 三端接入管理

顶部标签栏集中管理 `Grok Build`、`Codex` 与 `Claude` 接入状态、本地 CA 就绪检查、模型来源（官方 / 本地 / 混合）与可用边界；所有客户端共用同一份「模型库」，统一配置协议、上下文容量并支持一键批量测速。

![客户端接入 — 三端接管状态与链路](./images/harness-takeover.png)

### 4. 中国东八区（UTC+8）峰谷分时定价与系统设置

模型定价支持 **全时段固定单价** 与 **高峰 / 低谷分别计价**，编辑器内建 **中国标准时间 · 东八区 (UTC+8)** 高峰星期选择、常用作息预设（工作日默认 / 每天错峰 `08:30–次日 00:30`）与自定义跨午夜时段行。系统设置页按「常规 / 代理与接口 / 记录与定价 / 高级与诊断 / 关于与更新」组织，支持设置搜索、三语切换、三主题预览、开机启动与视觉识图配置。

![模型定价 — 中国东八区 UTC+8 峰谷时段配置](./images/pricing-schedule.png)

![系统设置 — 外观主题、语言与常规配置](./images/settings-appearance.png)

---

## 支持的客户端

| 客户端 | 接管方式 | 说明 |
|---|---|---|
| Grok Build | 官方 / 本地 / 混合模型来源 + 本机代理与本地 CA | 只用自配模型选本地，官方模型同时可用选混合；本地模式不在模型库的模型会被明确拒绝，不会静默走官方。长会话的上下文压缩（自动与手动摘要）仅对由本机模型回答的请求由本应用网关执行；官方模式以及混合模式下选官方模型的请求，仍直接透传并由 Grok Build 自己管理上下文 |
| Codex（ChatGPT 客户端） | 本地 / 混合模式 + 本机网关 + “应用到 Codex” | 保留工具、终端、审批、沙箱与任务循环，只替换推理；混合模式需登录 ChatGPT，官方模型与自配模型同时可选；支持 Responses / Chat Completions / Anthropic；只改 `config.toml` 受管字段，撤销即恢复 |
| Claude Desktop | 本机 Anthropic 网关 + `%LOCALAPPDATA%\Claude-3p\configLibrary` 下的 profile | 组织策略托管时只读，只给手工配置引导 |

各网关默认关闭，只监听 `127.0.0.1`。受管配置、端口修改等细节见 [用户指南](./docs/user-guide.md) 与 [Codex 接入](./docs/codex-go-live.md)。

> **Grok Build 兼容说明**：支持最新版 Grok Build（原 Cursor），已实测兼容当前最新正式版 `3.32.25`（通过本机代理接管，常规更新通用适用；客户端升级后建议重新检查一次接管状态）。

### 能力边界

| 客户端 | 本机接管可用 | 仍需官方账号或云端 |
| --- | --- | --- |
| Grok Build | Agent / Chat / Plan、本机子代理与工具、Rules / Skills / MCP、Checkpoint | Cloud Agents、Projects、Bugbot、Automations、Tab 补全、CLI / IDE 插件、Remote Control、xAI SSO、Grok Bot / Connectors / Plugins、xAI 预付余额与计费 |
| Codex | 本地 Agent / TUI / exec、Plan、工具、审批、沙箱、多会话、MCP / Skills / Plugins / Hooks、图片输入 | ChatGPT Work、Codex Cloud、Remote Control、官方托管搜索 / 图像 / 语音 |
| Claude | Claude Desktop 会话、本机工具、MCP / Skills / Hooks、Checkpoint、模型库路由 | Cloud session、Teleport、Ultrareview、云端定时任务、Remote Control、供应商侧 WebSearch / WebFetch、云账号能力 |

接管只改变本机可控制的模型请求；登录、套餐、额度和厂商云端功能仍由对应客户端管理，不会绕过。

## 快速开始

**系统要求**：Windows x64；一个可用的模型服务（OpenAI Chat Completions / Responses 或 Anthropic 兼容接口）。

1. 从 [GitHub Releases](https://github.com/wushij/byok/releases) 或 [Gitee Releases（国内镜像）](https://gitee.com/wusj17/byok/releases) 下载名称含 `x64-setup.exe` 的安装包并安装。
2. 在「模型库」页点击 **添加模型**，填写地址、API Key 与模型 ID（也可先拉取兼容列表后多选导入），选择协议，点 **测试** 确认可用。
3. **配置定价（可选）**：进入「系统设置 → 记录与定价 → 模型定价」，按模型配置固定单价或 **东八区（UTC+8）高峰 / 低谷分时单价**。
4. **接入客户端**：点击底部 Dock 的 **接入** 切换顶部模块：
   - **Grok Build**：按提示初始化并信任本地证书，再选择模型来源。**进出官方模式会结束正在运行的 Grok Build，先保存工作并手动重新打开**；本地与混合模式之间切换不需要重启。
   - **Codex**：选择模型、启用网关并保存，点「应用到 Codex」，然后重新打开客户端或新建会话；详见 [Codex 接入](./docs/codex-go-live.md)。
   - **Claude**：选择默认模型、启用网关并保存，再应用 Claude Desktop 接管；**Desktop 需先完全退出（含托盘），应用后再启动**。

地址填写、升级、备份与恢复的完整步骤见 [用户指南](./docs/user-guide.md)。

## 数据、隐私与安全

- API Key、设置与调用记录保存在本机数据库 `%USERPROFILE%\.byok`；自配模型请求发往你配置的服务商，官方模型与账号相关请求仍发往对应官方服务。Grok Build 官方模式不写 Grok Build 接管配置，也不记录其官方模型调用。
- 本地 CA 私钥只在本机，用于 Grok Build 本地代理。备份按敏感文件保管，不要把 API Key、CA 私钥或整个数据库发给别人或上传到 Issue。

## 合规

- Claude 订阅账号接入（[说明](./docs/claude-account.md)）用订阅 OAuth 作为模型来源，可能违反 Anthropic 的条款并导致限流或封号；优先使用 Anthropic API Key。本应用不伪装客户端，也无法保证平台不处罚。
- 本项目与 Grok Build、OpenAI、Anthropic 等厂商无隶属关系。接入会改写客户端本地配置，请自行确认并遵守目标客户端与模型服务商的条款。

## 常见问题

- **Windows 提示“未知发布者”或 SmartScreen 拦截？** 更新包使用本产品自己的 Tauri 更新签名，不等同于 Windows 代码签名。选择「更多信息 → 仍要运行」即可；正式分发版本以 Releases 页为准。
- **怎么回滚？** 切回官方模式后 Grok Build 不再经过本地网关；Codex 侧撤销“应用到 Codex”恢复原配置；Claude 侧撤销 Desktop 接管，移除本应用写入的 profile。详见 [用户指南](./docs/user-guide.md)。
- **和 cursor-byok 是什么关系？** 本项目基于上游 [leookun/cursor-byok](https://github.com/leookun/cursor-byok) 持续演进与重构升级；作者个人仓 `upstream-fork` 已删除，当前由新仓库同步维护：
  - GitHub 主仓库：https://github.com/wushij/byok
  - Gitee 国内镜像：https://gitee.com/wusj17/byok

## 构建、反馈与许可

开发环境、构建与验证见 [开发说明](./docs/development.md)（常用命令在根目录 `Makefile`）；第三方组件与许可见 [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)。遇到问题先看 [故障排查](./docs/troubleshooting.md)，再前往 [GitHub Issues](https://github.com/wushij/byok/issues) 或 [Gitee Issues](https://gitee.com/wusj17/byok/issues) 反馈，附上版本与出错步骤（勿附 Key、CA 私钥或数据库）。

基于 [leookun/cursor-byok](https://github.com/leookun/cursor-byok)（同步维护于 [wushij/byok](https://github.com/wushij/byok) / [Gitee](https://gitee.com/wusj17/byok)），沿用 [MIT 许可证](./LICENSE)。
