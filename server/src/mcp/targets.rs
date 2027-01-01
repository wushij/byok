//! 统一的 AI 编程工具目标注册表（MCP 与 Skills 共用）。
//!
//! 所有路径解析函数都显式接收 `home: &Path`，便于单元测试使用临时目录完全隔离，
//! 避免污染用户真实配置。

use std::path::{Path, PathBuf};

use serde::Serialize;

/// 工具目标的静态元数据。
#[derive(Clone, Copy, Debug)]
pub struct ToolTarget {
    pub id: &'static str,
    pub label: &'static str,
    pub supports_mcp: bool,
    pub supports_skills: bool,
    pub mcp_hint: &'static str,
    pub skills_hint: &'static str,
    /// 不支持 SSE 的工具在同步前明确拦截（例如 Pi）。
    pub supports_sse: bool,
}

/// 向前端返回的工具状态快照（带本机探测结果）。
#[derive(Clone, Debug, Serialize)]
pub struct ToolTargetStatus {
    pub id: String,
    pub label: String,
    pub supports_mcp: bool,
    pub supports_skills: bool,
    pub supports_sse: bool,
    /// 工具会把 SSE 类型按 Streamable HTTP 写入（例如 Codex）。
    pub sse_as_http: bool,
    pub detected: bool,
    /// 该工具是否会读取标准共享目录 `~/.agents/skills`。
    pub reads_shared_skills: bool,
    pub mcp_path: Option<String>,
    pub skills_dir: Option<String>,
}

/// 与 `SOURCE_DESCRIPTORS` 及 CC Switch 工具矩阵保持一致的 ID 集合与默认展示顺序。
pub const TOOL_TARGETS: &[ToolTarget] = &[
    ToolTarget {
        id: "claude_code",
        label: "Claude Code",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.claude.json",
        skills_hint: "~/.claude/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "codex",
        label: "Codex",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.codex/config.toml",
        skills_hint: "~/.codex/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "gemini_cli",
        label: "Gemini CLI",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.gemini/settings.json",
        skills_hint: "~/.gemini/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "grok_build",
        label: "Grok Build",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.grok/config.toml · ~/.cursor/mcp.json",
        skills_hint: "~/.grok/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "opencode",
        label: "OpenCode",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.config/opencode/opencode.json",
        skills_hint: "~/.config/opencode/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "hermes",
        label: "Hermes",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.hermes/config.yaml",
        skills_hint: "~/.hermes/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "pi",
        label: "Pi",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.pi/agent/mcp.json",
        skills_hint: "~/.pi/agent/skills",
        supports_sse: false,
    },
    ToolTarget {
        id: "minimax_code",
        label: "MiniMax Code",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.minimax/mcp.json",
        skills_hint: "~/.minimax/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "kimi_code",
        label: "Kimi Code",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.kimi-code/mcp.json",
        skills_hint: "~/.kimi-code/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "deepseek_harness",
        label: "DeepSeek Harness",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.dsh/profiles/web/cordis.patch.yml",
        skills_hint: "~/.dsh/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "antigravity",
        label: "Antigravity",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.gemini/config/mcp_config.json",
        skills_hint: "~/.gemini/config/skills",
        supports_sse: false,
    },
    ToolTarget {
        id: "oh_my_pi",
        label: "Oh My Pi",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.omp/agent/mcp.json",
        skills_hint: "~/.omp/agent/skills",
        supports_sse: false,
    },
    ToolTarget {
        id: "github_copilot_cli",
        label: "GitHub Copilot CLI",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.copilot/mcp-config.json",
        skills_hint: "~/.copilot/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "workbuddy",
        label: "WorkBuddy",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.workbuddy/mcp.json",
        skills_hint: "~/.workbuddy/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "codebuddy_cli",
        label: "CodeBuddy CLI",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.codebuddy/mcp.json",
        skills_hint: "~/.codebuddy/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "zcode",
        label: "ZCode",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.zcode/cli/config.json",
        skills_hint: "~/.zcode/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "qoder_cli",
        label: "Qoder CLI",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.qoder/settings.json",
        skills_hint: "~/.qoder/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "step_code",
        label: "Step Code",
        supports_mcp: true,
        supports_skills: true,
        mcp_hint: "~/.stepcode/config.toml",
        skills_hint: "~/.stepcode/skills",
        supports_sse: true,
    },
    ToolTarget {
        id: "openclaw",
        label: "OpenClaw",
        supports_mcp: false,
        supports_skills: true,
        mcp_hint: "",
        skills_hint: "~/.openclaw/skills",
        supports_sse: false,
    },
];

pub fn find_target(id: &str) -> Option<&'static ToolTarget> {
    TOOL_TARGETS.iter().find(|t| t.id == id)
}

pub fn user_home_dir() -> Option<PathBuf> {
    dirs::home_dir()
}

pub fn dsh_home_dir(home: &Path) -> PathBuf {
    std::env::var_os("DSH_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".dsh"))
}

pub fn qoder_dir(home: &Path) -> PathBuf {
    let global = home.join(".qoder");
    let cn = home.join(".qoder-cn");
    if global.exists() || !cn.exists() {
        global
    } else {
        cn
    }
}

pub fn codebuddy_mcp_path(home: &Path) -> PathBuf {
    let config_dir = home.join(".codebuddy");
    let candidates = [
        config_dir.join(".mcp.json"),
        config_dir.join("mcp.json"),
        home.join(".codebuddy.json"),
    ];
    candidates
        .into_iter()
        .find(|p| p.exists())
        .unwrap_or_else(|| config_dir.join(".mcp.json"))
}

pub fn opencode_mcp_path(home: &Path) -> PathBuf {
    let dir = home.join(".config").join("opencode");
    for name in ["opencode.jsonc", "opencode.json"] {
        let p = dir.join(name);
        if p.exists() {
            return p;
        }
    }
    dir.join("opencode.json")
}

/// 解析目标工具的 MCP 主配置文件路径（仅用于单文件读写与展示）。
pub fn mcp_config_path(id: &str, home: &Path) -> Option<PathBuf> {
    Some(match id {
        "claude_code" => home.join(".claude.json"),
        "codex" => home.join(".codex").join("config.toml"),
        "gemini_cli" => home.join(".gemini").join("settings.json"),
        "grok_build" => home.join(".grok").join("config.toml"),
        "opencode" => opencode_mcp_path(home),
        "hermes" => home.join(".hermes").join("config.yaml"),
        "pi" => home.join(".pi").join("agent").join("mcp.json"),
        "minimax_code" => home.join(".minimax").join("mcp.json"),
        "kimi_code" => home.join(".kimi-code").join("mcp.json"),
        "deepseek_harness" => dsh_home_dir(home)
            .join("profiles")
            .join("web")
            .join("cordis.patch.yml"),
        "antigravity" => home.join(".gemini").join("config").join("mcp_config.json"),
        "oh_my_pi" => home.join(".omp").join("agent").join("mcp.json"),
        "github_copilot_cli" => home.join(".copilot").join("mcp-config.json"),
        "workbuddy" => home.join(".workbuddy").join("mcp.json"),
        "codebuddy_cli" => codebuddy_mcp_path(home),
        "zcode" => home.join(".zcode").join("cli").join("config.json"),
        "qoder_cli" => qoder_dir(home).join("settings.json"),
        "step_code" => home.join(".stepcode").join("config.toml"),
        _ => return None,
    })
}

/// Grok Build Desktop（Cursor 内核）共用的 MCP 配置文件。
pub fn grok_desktop_mcp_path(home: &Path) -> PathBuf {
    home.join(".cursor").join("mcp.json")
}

/// 解析 DeepSeek Harness 已存在的 profile 配置文件列表。
pub fn dsh_profile_paths(home: &Path) -> Vec<PathBuf> {
    let base = dsh_home_dir(home).join("profiles");
    let mut paths = Vec::new();
    for name in ["web", "desktop", "headless", "acp"] {
        let p = base.join(name).join("cordis.patch.yml");
        if p.exists() {
            paths.push(p);
        }
    }
    paths
}

/// 标准 Agent Skills 共享目录：`~/.agents/skills`。
pub fn shared_agents_skills_dir(home: &Path) -> PathBuf {
    home.join(".agents").join("skills")
}

/// 判定工具是否支持读取标准共享目录 `~/.agents/skills`。
/// （经本机 `host-skills.json` 验证 Grok Build 会直接加载该目录；Codex / ZCode 等亦遵循该规范。）
pub fn reads_shared_agents_skills(id: &str) -> bool {
    matches!(
        id,
        "codex"
            | "zcode"
            | "grok_build"
            | "opencode"
            | "claude_code"
            | "gemini_cli"
            | "github_copilot_cli"
            | "pi"
            | "oh_my_pi"
    )
}

/// 解析目标工具的用户级 Skills 目录。
pub fn skills_dir(id: &str, home: &Path) -> Option<PathBuf> {
    Some(match id {
        "claude_code" => home.join(".claude").join("skills"),
        "codex" => home.join(".codex").join("skills"),
        "gemini_cli" => home.join(".gemini").join("skills"),
        "grok_build" => home.join(".grok").join("skills"),
        "opencode" => home.join(".config").join("opencode").join("skills"),
        "hermes" => home.join(".hermes").join("skills"),
        "pi" => home.join(".pi").join("agent").join("skills"),
        "minimax_code" => home.join(".minimax").join("skills"),
        "kimi_code" => home.join(".kimi-code").join("skills"),
        "deepseek_harness" => dsh_home_dir(home).join("skills"),
        "antigravity" => home.join(".gemini").join("config").join("skills"),
        "oh_my_pi" => home.join(".omp").join("agent").join("skills"),
        "github_copilot_cli" => home.join(".copilot").join("skills"),
        "workbuddy" => home.join(".workbuddy").join("skills"),
        "codebuddy_cli" => home.join(".codebuddy").join("skills"),
        "zcode" => home.join(".zcode").join("skills"),
        "qoder_cli" => qoder_dir(home).join("skills"),
        "step_code" => home.join(".stepcode").join("skills"),
        "openclaw" => home.join(".openclaw").join("skills"),
        _ => return None,
    })
}

/// 探测本机是否已安装/初始化该工具（仅检查配置目录或配置文件存在性）。
pub fn is_target_detected(id: &str, home: &Path) -> bool {
    let dir_exists = |rel: &str| home.join(rel).exists();
    match id {
        "claude_code" => dir_exists(".claude") || dir_exists(".claude.json"),
        "codex" => dir_exists(".codex"),
        "gemini_cli" => dir_exists(".gemini/settings.json") || dir_exists(".gemini/skills"),
        "grok_build" => dir_exists(".grok") || dir_exists(".cursor/mcp.json"),
        "opencode" => dir_exists(".config/opencode"),
        "hermes" => dir_exists(".hermes"),
        "pi" => dir_exists(".pi/agent") || dir_exists(".pi"),
        "minimax_code" => dir_exists(".minimax"),
        "kimi_code" => dir_exists(".kimi-code") || dir_exists(".kimi"),
        "deepseek_harness" => dsh_home_dir(home).exists(),
        "antigravity" => dir_exists(".gemini/config") || dir_exists(".gemini/antigravity"),
        "oh_my_pi" => dir_exists(".omp/agent") || dir_exists(".omp"),
        "github_copilot_cli" => dir_exists(".copilot"),
        "workbuddy" => dir_exists(".workbuddy"),
        "codebuddy_cli" => dir_exists(".codebuddy") || dir_exists(".codebuddy.json"),
        "zcode" => dir_exists(".zcode"),
        "qoder_cli" => dir_exists(".qoder") || dir_exists(".qoder-cn"),
        "step_code" => dir_exists(".stepcode"),
        "openclaw" => dir_exists(".openclaw"),
        _ => false,
    }
}

pub fn list_tool_statuses(home: &Path, for_mcp: bool) -> Vec<ToolTargetStatus> {
    TOOL_TARGETS
        .iter()
        .filter(|t| {
            if for_mcp {
                t.supports_mcp
            } else {
                t.supports_skills
            }
        })
        .map(|t| ToolTargetStatus {
            id: t.id.into(),
            label: t.label.into(),
            supports_mcp: t.supports_mcp,
            supports_skills: t.supports_skills,
            supports_sse: t.supports_sse,
            sse_as_http: t.id == "codex",
            detected: is_target_detected(t.id, home),
            reads_shared_skills: t.supports_skills && reads_shared_agents_skills(t.id),
            mcp_path: mcp_config_path(t.id, home).map(|p| p.display().to_string()),
            skills_dir: skills_dir(t.id, home).map(|p| p.display().to_string()),
        })
        .collect()
}
