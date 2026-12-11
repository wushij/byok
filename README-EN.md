<div align="center">

# BYOK

**Make Grok Build (formerly Cursor), Codex and Claude Desktop use your own model API. Install it on Windows, keep your usual tools, and see every call, cache hit rate, time-of-day cost estimate, and health diagnostic at a glance.**

[![Release](https://img.shields.io/badge/release-latest-2563eb)](https://github.com/wushij/byok/releases)
[![GitHub](https://img.shields.io/badge/GitHub-wushij%2Fbyok-24292f?logo=github)](https://github.com/wushij/byok)
[![Gitee](https://img.shields.io/badge/Gitee-wusj17%2Fbyok-c71d23?logo=gitee)](https://gitee.com/wusj17/byok)
[![Platform](https://img.shields.io/badge/platform-Windows%20x64-0ea5e9)](https://github.com/wushij/byok/releases)
[![License](https://img.shields.io/badge/license-MIT-10b981)](./LICENSE)

[Download (GitHub)](https://github.com/wushij/byok/releases) · [Download (Gitee Mirror)](https://gitee.com/wusj17/byok/releases) · [User guide](./docs/user-guide.md) · [Troubleshooting](./docs/troubleshooting.md)

English · [简体中文](./README.md) · [Русский](./README-RU.md)

<p><sub>Continues from <a href="https://github.com/leookun/cursor-byok">cursor-byok</a> with UI &amp; feature upgrades · Local config, pricing &amp; call history (<code>%USERPROFILE%\.byok</code>) preserved automatically · Linked guides are Chinese-only</sub></p>

</div>

![BYOK Overview — Key Metrics & Token Usage](./images/overview-metrics.png)

## Why use it

- **Keep your workflow**: stay in Grok Build, Codex and Claude Desktop; only model inference is replaced with your configured providers (bring your own).
- **Minimalist light UI & Dock navigation**: clean rounded surfaces (**Default Light / Midnight / Default Dark** themes), centered frosted floating Dock, and a `Ctrl / ⌘ + K` **Command Palette** supporting instant IME-safe search across pages, clients, actions, models, and calls.
- **Full-history overview & visual breakdown**: switch between `1 hour / Today / 7 days / 30 days / All / Custom` ranges with cache-hit ring, call counts, token sparkline, cost estimation, **6-month / 1-year daily heatmap**, and per-model cost breakdown.
- **Accurate per-call metrics & cost alignment**: the Calls page includes an **8-column summary bar** (with token-weighted Cache Hit Rate, avg speed in `t/s`, and estimated cost) plus per-row reasoning effort pills, token composition meters, and protocol-aware uncached/cached input separation (Anthropic vs OpenAI Chat/Responses) so hit rates accurately reach up to 100% without double-billing cached tokens.
- **China UTC+8 Peak / Off-Peak pricing**: unified per-model pricing across providers with independent CNY and USD rate books; configure **UTC+8 (China Standard Time)** active weekdays, preset schedules, and up to 12 custom time windows including overnight ranges (`22:00–02:00`, `08:30–00:30 next day`, up to `24:00`) with minute-level split across hourly boundaries.
- **Model library, plugins & External API**: supports OpenAI Chat Completions / Responses, Anthropic Messages, and plugin providers; auto-tags model-family icons and context windows, supports multi-select discovery, one-click batch connectivity testing, Grok Build Fast / Ultrafast speed tiers, vision image-recognition bridging, and an optional local OpenAI / Anthropic-compatible **External API**.
- **Developer diagnostics & desktop polish**: developer mode includes Three-Client Harness Health Diagnostics (follow-up KV cache hit rate, reasoning replay consistency, truncation & drop alerts, high tool-count checks) with localized Markdown export, plus Chinese / English / Russian localization, system tray support, and signed updates.

---

## Interface Tour

### 1. Overview Dashboard: Key Metrics & Token Usage

Select **All** to review complete historical metrics (`Cache Hit Rate`, `LLM Calls`, `Token Usage`, `Estimated Value`) and inspect stacked `Token Usage` composition with drill-down zoom.

![Overview — Core Metrics & Token Usage](./images/overview-metrics.png)

### 2. Calls Analytics & Global Command Palette (`Ctrl + K`)

The 8-column Calls summary strip shows calls, success rate, avg TTFB, avg duration, avg output speed (`t/s`), total tokens, weighted cache hit rate, and estimated cost for the active filter. Press `Ctrl / ⌘ + K` or click Search in the floating Dock to jump to any page, client, action, or model.

![Calls — 8-Column Summary, Token Meter & Cache Hit Rate](./images/calls-analytics.png)

![Command Palette — Quick Navigation & Search](./images/command-palette.png)

### 3. Multi-Client Takeover

Switch between **Grok Build**, **Codex**, and **Claude** in top tabs to inspect local proxy/gateway status, local CA readiness, model source routing (`Official / Local / Mixed`), and capability boundaries, all backed by one shared model library.

![Client Takeover — Status & Proxy Flow](./images/harness-takeover.png)

### 4. China UTC+8 Peak / Off-Peak Schedule & Settings

Configure either fixed prices or time-of-day **Peak / Off-Peak** rates per model using **China Standard Time (UTC+8)** weekday toggles, presets, and overnight windows. Organize preferences across categorized tabs (`General / Proxy & API / Recording & Pricing / Advanced & Diagnostics / About & Updates`) with instant settings search, tri-lingual UI, and theme previews.

![Model Pricing — China UTC+8 Peak Schedule Editor](./images/pricing-schedule.png)

![Settings — Theme Previews, Language & General Controls](./images/settings-appearance.png)

---

## Supported clients

| Client | How it is taken over | Notes |
|---|---|---|
| Grok Build | Official / local / mixed model sources + local proxy and local CA | Use local to route everything to your models, mixed to keep official models available too; local mode refuses models not in your library instead of silently going official. Long-session context compression (automatic and manual summaries) is performed by this app's gateway only for requests answered by your local models; official mode and official-model requests in mixed mode still pass through directly and are managed by Grok Build |
| Codex (ChatGPT client) | Local / mixed mode + local gateway + "Apply to Codex" | Keeps tools, terminal, approvals, sandbox and task loop; only inference is replaced; mixed mode needs a ChatGPT sign-in and lists official and your own models together; over Responses / Chat Completions / Anthropic; rewrites only managed fields in `config.toml` and restores them on undo |
| Claude Desktop | Local Anthropic gateway + a profile under `%LOCALAPPDATA%\Claude-3p\configLibrary` | Read-only with manual guidance when managed by an organisation policy |

All gateways are off by default and listen on `127.0.0.1` only. Managed settings, port changes and other details are in the [user guide](./docs/user-guide.md) and [Codex setup](./docs/codex-go-live.md).

> **Grok Build Compatibility**: Supports the latest Grok Build (formerly Cursor), tested and verified on stable `3.32.25` (routed via the local proxy so routine updates generally remain compatible; re-check takeover status after client updates).

### Capability boundaries

| Client | Available through local takeover | Still requires the official account or cloud |
| --- | --- | --- |
| Grok Build | Agent / Chat / Plan, local subagents and tools, Rules / Skills / MCP, Checkpoint | Cloud Agents, Projects, Bugbot, Automations, Tab completion, CLI / IDE integrations, Remote Control, xAI SSO, Grok Bot / Connectors / Plugins, xAI prepaid balance and billing |
| Codex | Local Agent / TUI / exec, Plan, tools, approvals, sandbox, multiple sessions, MCP / Skills / Plugins / Hooks, image input | ChatGPT Work, Codex Cloud, Remote Control, hosted web search / image generation / voice |
| Claude | Claude Desktop sessions, local tools, MCP / Skills / Hooks, Checkpoint, model-library routing | Cloud session, Teleport, Ultrareview, cloud schedules, Remote Control, provider-side WebSearch / WebFetch, cloud-account features |

Takeover changes only model requests that can be controlled locally. Sign-in, plans, quota and vendor cloud features still belong to each client and are not bypassed.

## Getting started

**Requirements:** Windows x64, and a model service you can use (an OpenAI Chat Completions / Responses or Anthropic-compatible endpoint).

1. Download the installer whose name contains `x64-setup.exe` from [GitHub Releases](https://github.com/wushij/byok/releases) or [Gitee Releases](https://gitee.com/wusj17/byok/releases) and install it.
2. On the **Models** page, click **Add model** to enter the base URL, API key and model ID (or fetch compatible endpoints for multi-select), pick the protocol, and use **Test** to confirm it works.
3. **Configure pricing (optional)**: in **Settings → Recording & Pricing → Model pricing**, enter fixed or **UTC+8 Peak / Off-Peak** rates per model.
4. **Connect clients**: open **Connection** from the bottom Dock and choose a client tab:
   - **Grok Build**: install the local certificate when prompted, then pick the model source. **Entering or leaving official mode stops a running Grok Build: save your work and reopen it manually**; switching between local and mixed does not require a restart.
   - **Codex**: pick models, enable the gateway and save, click **Apply to Codex**, then reopen the client or start a new session; see [Codex setup](./docs/codex-go-live.md).
   - **Claude**: pick the default model, enable the gateway and save, then apply the Claude Desktop takeover; **quit Claude Desktop completely (including the tray) before applying, then start it again**.

Full steps for URLs, upgrades, backup and restore are in the [user guide](./docs/user-guide.md).

## Data, privacy and security

- API keys, settings and call records are stored in the local database at `%USERPROFILE%\.byok`; custom-model requests go to your configured providers, while official-model and account requests still go to the corresponding official services. Grok Build official mode writes no Grok Build takeover configuration and records no official Grok Build model calls.
- The local CA private key stays on this machine and is used for the Grok Build local proxy. Treat backups as sensitive; never share API keys, the CA private key or the full database, or upload them to an issue.

## Compliance

- Claude subscription accounts ([notes](./docs/claude-account.md)) use subscription OAuth as a model source. That may violate Anthropic's terms and lead to rate limits or a ban, so prefer an Anthropic API key. The app does not impersonate any client and cannot guarantee the platform will not penalise you.
- This project is not affiliated with Grok Build, OpenAI or Anthropic. Takeover modifies the client's local configuration, so please confirm and follow the terms of the target client and model provider.

## FAQ

- **Windows says "unknown publisher" or SmartScreen blocks the installer?** Updates are signed with this product's own Tauri update signature, which is not a Windows code signature. Choose **More info → Run anyway**; use the Releases page as the only distribution source.
- **How do I roll back?** Switch back to official mode and Grok Build stops going through the local gateway; for Codex, undo "Apply to Codex" to restore the previous configuration; for Claude, undo the Claude Desktop takeover to remove the profile written by this app. Details are in the [user guide](./docs/user-guide.md).
- **How does this relate to cursor-byok?** This project builds upon upstream [leookun/cursor-byok](https://github.com/leookun/cursor-byok) and continues development with UI/feature upgrades (the author's personal repository `upstream-fork` has been deleted). Current repositories:
  - GitHub: https://github.com/wushij/byok
  - Gitee mirror: https://gitee.com/wusj17/byok

## Build, support and license

See [development](./docs/development.md) for the toolchain, build and verification steps (common commands are in the root `Makefile`); third-party components and licenses are in [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md). Check [troubleshooting](./docs/troubleshooting.md) first, then open an issue on [GitHub Issues](https://github.com/wushij/byok/issues) or [Gitee Issues](https://gitee.com/wusj17/byok/issues) with the version and steps (no keys, CA private key or database).

Based on [leookun/cursor-byok](https://github.com/leookun/cursor-byok) (maintained at [wushij/byok](https://github.com/wushij/byok) / [Gitee](https://gitee.com/wusj17/byok)), under the [MIT license](./LICENSE).
