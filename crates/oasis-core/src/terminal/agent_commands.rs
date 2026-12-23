//! Agent management terminal commands.
//!
//! These commands are registered alongside the standard builtins. They
//! provide agent management, MCP tool browsing, tamper monitoring, board
//! interaction, CI triggering, and system health display.

use crate::agent::health::SystemHealth;
use crate::agent::mcp::McpRegistry;
use crate::agent::status::AgentRegistry;
use crate::agent::tamper;
use crate::error::{OasisError, Result};
use crate::terminal::{Command, CommandOutput, Environment};

/// Leave `text` for the service that watches `path`. Its directory is there
/// when the service is; without it `missing` says what the host lacks.
fn request(env: &mut Environment<'_>, path: &str, text: &str, missing: &str) -> Result<()> {
    let dir = path.rsplit_once('/').map_or("/", |(dir, _)| dir);
    if !env.vfs.exists(dir) {
        return Err(OasisError::Command(
            format!("{missing} runs on this host ({dir} does not exist)").into(),
        ));
    }
    env.vfs.write(path, text.as_bytes())
}

// ---------------------------------------------------------------------------
// agent -- list/query AI agent status
// ---------------------------------------------------------------------------

/// List or query AI agent status from `/etc/agents.toml`.
///
/// Subcommands: `agent list` (default), `agent status <name>`.
pub struct AgentCmd;
impl Command for AgentCmd {
    fn name(&self) -> &str {
        "agent"
    }
    fn description(&self) -> &str {
        "List or query AI agent status"
    }
    fn usage(&self) -> &str {
        "agent [list|status <name>]"
    }
    fn category(&self) -> &str {
        "agent"
    }
    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        let agents_path = "/etc/agents.toml";
        let registry = if env.vfs.exists(agents_path) {
            let data = env.vfs.read(agents_path)?;
            let toml_str = String::from_utf8_lossy(&data);
            AgentRegistry::from_toml(&toml_str)?
        } else {
            return Ok(CommandOutput::Text(
                "(no agents configured -- create /etc/agents.toml)".to_string(),
            ));
        };

        let subcmd = args.first().copied().unwrap_or("list");

        match subcmd {
            "list" => {
                if registry.is_empty() {
                    return Ok(CommandOutput::Text("(no agents defined)".to_string()));
                }
                let mut lines = Vec::new();
                lines.push("Configured Agents:".to_string());
                for a in registry.agents() {
                    lines.push(format!(
                        "  {} ({}) via {} -- {}",
                        a.name, a.kind, a.transport, a.availability
                    ));
                }
                Ok(CommandOutput::Text(lines.join("\n")))
            },
            "status" => {
                let name = args.get(1).copied().unwrap_or("");
                if name.is_empty() {
                    return Err(OasisError::Command("usage: agent status <name>".into()));
                }
                match registry.find(name) {
                    Some(a) => Ok(CommandOutput::Text(format!(
                        "{} ({})\n  Transport: {}\n  Address:   {}\n  Status:    {}",
                        a.name, a.kind, a.transport, a.address, a.availability
                    ))),
                    None => Err(OasisError::Command(format!("unknown agent: {name}").into())),
                }
            },
            _ => Err(OasisError::Command(
                format!("unknown subcommand: {subcmd}\nusage: agent [list|status <name>]").into(),
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// mcp -- browse and invoke MCP tools
// ---------------------------------------------------------------------------

/// Browse and invoke MCP (Model Context Protocol) tools.
///
/// Reads the MCP registry from `/etc/mcp.toml`. Subcommands:
/// `mcp list`, `mcp <server> <tool> [args...]`.
pub struct McpCmd;
impl Command for McpCmd {
    fn name(&self) -> &str {
        "mcp"
    }
    fn description(&self) -> &str {
        "Browse and invoke MCP tools"
    }
    fn usage(&self) -> &str {
        "mcp [list|<server> <tool> [args...]]"
    }
    fn category(&self) -> &str {
        "agent"
    }
    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        let mcp_path = "/etc/mcp.toml";
        let registry = if env.vfs.exists(mcp_path) {
            let data = env.vfs.read(mcp_path)?;
            let toml_str = String::from_utf8_lossy(&data);
            McpRegistry::from_toml(&toml_str)?
        } else {
            return Ok(CommandOutput::Text(
                "(no MCP servers configured -- create /etc/mcp.toml)".to_string(),
            ));
        };

        let subcmd = args.first().copied().unwrap_or("list");

        match subcmd {
            "list" => {
                if registry.server_count() == 0 {
                    return Ok(CommandOutput::Text("(no MCP servers defined)".to_string()));
                }
                let mut lines = Vec::new();
                lines.push(format!(
                    "MCP Servers: {} ({} tools)",
                    registry.server_count(),
                    registry.tool_count()
                ));
                for server in registry.servers() {
                    lines.push(format!(
                        "\n  {} ({} @ {})",
                        server.name, server.transport, server.address
                    ));
                    for tool in &server.tools {
                        lines.push(format!("    - {} : {}", tool.name, tool.description));
                    }
                }
                Ok(CommandOutput::Text(lines.join("\n")))
            },
            server_name => {
                let tool_name = args.get(1).copied().unwrap_or("");
                if tool_name.is_empty() {
                    // Show tools for this server.
                    match registry.find_server(server_name) {
                        Some(server) => {
                            let mut lines = Vec::new();
                            lines.push(format!(
                                "{} ({} @ {})",
                                server.name, server.transport, server.address
                            ));
                            if server.tools.is_empty() {
                                lines.push("  (no tools registered)".to_string());
                            } else {
                                for tool in &server.tools {
                                    lines.push(format!("  - {} : {}", tool.name, tool.description));
                                }
                            }
                            Ok(CommandOutput::Text(lines.join("\n")))
                        },
                        None => Err(OasisError::Command(
                            format!("unknown MCP server: {server_name}").into(),
                        )),
                    }
                } else {
                    // Display tool info only: there is no MCP client transport
                    // here and nothing is queued (the output used to claim it
                    // was "queued for execution").
                    match registry.find_tool(server_name, tool_name) {
                        Some(tool) => {
                            let tool_args = if args.len() > 2 {
                                args[2..].join(" ")
                            } else {
                                "(none)".to_string()
                            };
                            Ok(CommandOutput::Text(format!(
                                "MCP invoke: {server_name}.{}\n  Description: {}\n  Arguments: {tool_args}\n  (not executed: no MCP client transport is available)",
                                tool.name, tool.description
                            )))
                        },
                        None => Err(OasisError::Command(
                            format!("unknown tool: {server_name}.{tool_name}").into(),
                        )),
                    }
                }
            },
        }
    }
}

// ---------------------------------------------------------------------------
// tamper -- display tamper system status
// ---------------------------------------------------------------------------

/// Show or control the tamper detection system.
///
/// Reads state from `/sys/tamper/state` and writes requests to
/// `/sys/tamper/gate`. Subcommands: `tamper status` (default),
/// `tamper arm`, `tamper disarm`.
pub struct TamperCmd;
impl Command for TamperCmd {
    fn name(&self) -> &str {
        "tamper"
    }
    fn description(&self) -> &str {
        "Show tamper detection status"
    }
    fn usage(&self) -> &str {
        "tamper [status|arm|disarm]"
    }
    fn category(&self) -> &str {
        "agent"
    }
    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        let subcmd = args.first().copied().unwrap_or("status");

        match subcmd {
            "status" => {
                let status = tamper::read_tamper_status(env.vfs);
                let mut lines = Vec::new();
                lines.push("Tamper System".to_string());
                lines.push(format!(
                    "  State: {} {}",
                    status.state,
                    status.state.indicator()
                ));
                if !status.raw.is_empty() {
                    lines.push(format!("  Raw:   {}", status.raw.trim()));
                }
                Ok(CommandOutput::Text(lines.join("\n")))
            },
            "arm" => {
                // Write arm request to gate FIFO.
                request(
                    env,
                    tamper::TAMPER_GATE_FIFO,
                    "ARM",
                    "tamper: no tamper gate",
                )?;
                Ok(CommandOutput::Text(
                    "Arm request sent to tamper-gate.".to_string(),
                ))
            },
            "disarm" => {
                // Disarm requires a challenge response; for now, send the command.
                request(
                    env,
                    tamper::TAMPER_GATE_FIFO,
                    "DISARM",
                    "tamper: no tamper gate",
                )?;
                Ok(CommandOutput::Text(
                    "Disarm request sent to tamper-gate.".to_string(),
                ))
            },
            _ => Err(OasisError::Command(
                format!("unknown subcommand: {subcmd}\nusage: tamper [status|arm|disarm]").into(),
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// board -- GitHub Projects board interaction
// ---------------------------------------------------------------------------

/// Query and interact with the GitHub Projects board.
///
/// Reads cached board data from `/var/board/ready.txt` and writes
/// claim/release requests to `/var/board/claim` and `/var/board/release`.
pub struct BoardCmd;
impl Command for BoardCmd {
    fn name(&self) -> &str {
        "board"
    }
    fn description(&self) -> &str {
        "Query GitHub Projects board"
    }
    fn usage(&self) -> &str {
        "board [query|claim <n>|release <n>]"
    }
    fn category(&self) -> &str {
        "agent"
    }
    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        let subcmd = args.first().copied().unwrap_or("query");

        match subcmd {
            "query" => {
                // Read board cache from VFS if available.
                let board_path = "/var/board/ready.txt";
                if env.vfs.exists(board_path) {
                    let data = env.vfs.read(board_path)?;
                    let text = String::from_utf8_lossy(&data).into_owned();
                    if text.trim().is_empty() {
                        Ok(CommandOutput::Text(
                            "Board: no ready work items.".to_string(),
                        ))
                    } else {
                        Ok(CommandOutput::Text(format!("Ready Work:\n{text}")))
                    }
                } else {
                    Ok(CommandOutput::Text(
                        "(board data not available -- run board-manager sync)".to_string(),
                    ))
                }
            },
            "claim" => {
                let issue = args
                    .get(1)
                    .copied()
                    .unwrap_or("")
                    .parse::<u32>()
                    .map_err(|_| OasisError::Command("usage: board claim <issue_number>".into()))?;
                // Write claim request to VFS.
                let claim_path = "/var/board/claim";
                request(
                    env,
                    claim_path,
                    &issue.to_string(),
                    "board: no board manager",
                )?;
                Ok(CommandOutput::Text(format!(
                    "Claim request written for issue #{issue}."
                )))
            },
            "release" => {
                let issue = args
                    .get(1)
                    .copied()
                    .unwrap_or("")
                    .parse::<u32>()
                    .map_err(|_| {
                        OasisError::Command("usage: board release <issue_number>".into())
                    })?;
                let release_path = "/var/board/release";
                request(
                    env,
                    release_path,
                    &issue.to_string(),
                    "board: no board manager",
                )?;
                Ok(CommandOutput::Text(format!(
                    "Release request written for issue #{issue}."
                )))
            },
            _ => Err(OasisError::Command(
                format!("unknown subcommand: {subcmd}\nusage: board [query|claim <n>|release <n>]")
                    .into(),
            )),
        }
    }
}

// ---------------------------------------------------------------------------
// ci -- trigger CI stages
// ---------------------------------------------------------------------------

/// Trigger CI pipeline stages.
///
/// Writes the requested stage name to `/var/ci/request` for the app
/// layer to execute. Usage: `ci run <stage>`.
pub struct CiCmd;
impl Command for CiCmd {
    fn name(&self) -> &str {
        "ci"
    }
    fn description(&self) -> &str {
        "Trigger CI pipeline stages"
    }
    fn usage(&self) -> &str {
        "ci run <stage>"
    }
    fn category(&self) -> &str {
        "agent"
    }
    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        if args.first().copied() != Some("run") {
            return Err(OasisError::Command("usage: ci run <stage>".into()));
        }
        let stage = args.get(1).copied().unwrap_or("");
        if stage.is_empty() {
            return Err(OasisError::Command("usage: ci run <stage>".into()));
        }

        // Write CI request to VFS for the app layer to pick up.
        let ci_path = "/var/ci/request";
        request(env, ci_path, stage, "ci: no CI runner")?;
        Ok(CommandOutput::Text(format!(
            "CI stage '{stage}' queued for execution."
        )))
    }
}

// ---------------------------------------------------------------------------
// health -- system health metrics
// ---------------------------------------------------------------------------

/// Display system health metrics (CPU temperature, memory, network).
///
/// Collects live metrics via [`SystemHealth::collect()`] and formats
/// them for terminal display.
pub struct HealthCmd;
impl Command for HealthCmd {
    fn name(&self) -> &str {
        "health"
    }
    fn description(&self) -> &str {
        "Show system health metrics"
    }
    fn usage(&self) -> &str {
        "health"
    }
    fn category(&self) -> &str {
        "agent"
    }
    fn execute(&self, _args: &[&str], _env: &mut Environment<'_>) -> Result<CommandOutput> {
        let health = SystemHealth::collect();
        Ok(CommandOutput::Text(health.format()))
    }
}

/// Register all agent-management commands into a registry.
///
/// Call this in addition to `register_builtins()`.
pub fn register_agent_commands(reg: &mut crate::terminal::CommandRegistry) {
    reg.register(Box::new(AgentCmd));
    reg.register(Box::new(McpCmd));
    reg.register(Box::new(TamperCmd));
    reg.register(Box::new(BoardCmd));
    reg.register(Box::new(CiCmd));
    reg.register(Box::new(HealthCmd));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{CommandRegistry, Environment};
    use crate::vfs::{MemoryVfs, Vfs};

    fn setup_agent_env() -> (CommandRegistry, MemoryVfs) {
        let mut reg = CommandRegistry::new();
        crate::terminal::register_builtins(&mut reg);
        register_agent_commands(&mut reg);

        let mut vfs = MemoryVfs::new();
        // Set up agent config.
        vfs.mkdir("/etc").unwrap();
        vfs.write(
            "/etc/agents.toml",
            br#"
[[agent]]
name = "Claude Code"
kind = "claude"
transport = "cli"
address = "/usr/local/bin/claude"

[[agent]]
name = "Gemini CLI"
kind = "gemini"
transport = "mcp"
address = "localhost:8001"
"#,
        )
        .unwrap();

        // Set up MCP config.
        vfs.write(
            "/etc/mcp.toml",
            br#"
[[server]]
name = "code-quality"
transport = "stdio"
address = "/usr/local/bin/mcp-code-quality"
tools = [
    { name = "lint", description = "Run code linting" },
    { name = "run_tests", description = "Run pytest tests" },
]
"#,
        )
        .unwrap();

        (reg, vfs)
    }

    fn exec(reg: &CommandRegistry, vfs: &mut MemoryVfs, line: &str) -> Result<CommandOutput> {
        let mut env = Environment {
            cwd: "/".to_string(),
            vfs,
            power: None,
            time: None,
            usb: None,

            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        reg.execute(line, &mut env)
    }

    // --- agent command ---

    #[test]
    fn agent_list() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "agent list").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Claude Code"));
        assert!(s.contains("Gemini CLI"));
    }

    #[test]
    fn agent_list_default() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "agent").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Claude Code"));
    }

    #[test]
    fn agent_status_by_name() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "agent status claude").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Claude Code"));
        assert!(s.contains("CLI"));
    }

    #[test]
    fn agent_status_unknown() {
        let (reg, mut vfs) = setup_agent_env();
        assert!(exec(&reg, &mut vfs, "agent status nonexistent").is_err());
    }

    #[test]
    fn agent_no_config() {
        let mut reg = CommandRegistry::new();
        register_agent_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let __out = exec(&reg, &mut vfs, "agent").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("no agents configured"));
    }

    // --- mcp command ---

    #[test]
    fn mcp_list() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "mcp list").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("code-quality"));
        assert!(s.contains("lint"));
        assert!(s.contains("run_tests"));
    }

    #[test]
    fn mcp_server_tools() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "mcp code-quality").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("lint"));
        assert!(s.contains("run_tests"));
    }

    #[test]
    fn mcp_invoke_tool() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "mcp code-quality lint /src").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("MCP invoke"));
        assert!(s.contains("code-quality.lint"));
        assert!(s.contains("/src"));
        // Nothing is queued; the output must not claim otherwise.
        assert!(!s.contains("queued"), "{s}");
    }

    #[test]
    fn mcp_unknown_server() {
        let (reg, mut vfs) = setup_agent_env();
        assert!(exec(&reg, &mut vfs, "mcp nonexistent").is_err());
    }

    #[test]
    fn mcp_unknown_tool() {
        let (reg, mut vfs) = setup_agent_env();
        assert!(exec(&reg, &mut vfs, "mcp code-quality nonexistent").is_err());
    }

    #[test]
    fn mcp_no_config() {
        let mut reg = CommandRegistry::new();
        register_agent_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        let __out = exec(&reg, &mut vfs, "mcp").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("no MCP servers configured"));
    }

    // --- tamper command ---

    #[test]
    fn tamper_status_no_file() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "tamper status").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("UNKNOWN"));
        assert!(s.contains("[?]"));
    }

    #[test]
    fn tamper_status_armed() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/sys").unwrap();
        vfs.mkdir("/sys/tamper").unwrap();
        vfs.write("/sys/tamper/state", b"armed").unwrap();
        let __out = exec(&reg, &mut vfs, "tamper").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("ARMED"));
        assert!(s.contains("[ARMED]"));
    }

    #[test]
    fn tamper_arm() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/sys").unwrap();
        vfs.mkdir("/sys/tamper").unwrap();
        let __out = exec(&reg, &mut vfs, "tamper arm").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Arm request"));
    }

    #[test]
    fn tamper_disarm() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/sys").unwrap();
        vfs.mkdir("/sys/tamper").unwrap();
        let __out = exec(&reg, &mut vfs, "tamper disarm").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("Disarm request"));
    }

    /// Nothing listens on most hosts; that used to read "parent directory
    /// does not exist".
    #[test]
    fn requests_nobody_would_read_say_so() {
        let (reg, mut vfs) = setup_agent_env();
        for (line, want) in [
            ("tamper arm", "tamper: no tamper gate runs on this host"),
            ("tamper disarm", "tamper: no tamper gate runs on this host"),
            ("board claim 5", "board: no board manager runs on this host"),
            (
                "board release 5",
                "board: no board manager runs on this host",
            ),
            ("ci run test", "ci: no CI runner runs on this host"),
        ] {
            let e = exec(&reg, &mut vfs, line).unwrap_err().to_string();
            assert!(e.contains(want), "{line}: {e}");
        }
    }

    // --- board command ---

    #[test]
    fn board_query_no_data() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "board query").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("not available"));
    }

    #[test]
    fn board_query_with_data() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/var").unwrap();
        vfs.mkdir("/var/board").unwrap();
        vfs.write(
            "/var/board/ready.txt",
            b"#142 [Todo] Fix auth edge case\n#147 [Todo] Add rate limiting",
        )
        .unwrap();
        let __out = exec(&reg, &mut vfs, "board query").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("#142"));
        assert!(s.contains("#147"));
    }

    #[test]
    fn board_claim() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/var").unwrap();
        vfs.mkdir("/var/board").unwrap();
        let __out = exec(&reg, &mut vfs, "board claim 142").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("#142"));
        // Verify claim file was written.
        assert_eq!(vfs.read("/var/board/claim").unwrap(), b"142");
    }

    #[test]
    fn board_claim_bad_number() {
        let (reg, mut vfs) = setup_agent_env();
        assert!(exec(&reg, &mut vfs, "board claim abc").is_err());
    }

    #[test]
    fn board_release() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/var").unwrap();
        vfs.mkdir("/var/board").unwrap();
        let __out = exec(&reg, &mut vfs, "board release 142").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("#142"));
    }

    // --- ci command ---

    #[test]
    fn ci_run_stage() {
        let (reg, mut vfs) = setup_agent_env();
        vfs.mkdir("/var").unwrap();
        vfs.mkdir("/var/ci").unwrap();
        let __out = exec(&reg, &mut vfs, "ci run full").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("full"));
        assert_eq!(vfs.read("/var/ci/request").unwrap(), b"full");
    }

    #[test]
    fn ci_no_subcommand() {
        let (reg, mut vfs) = setup_agent_env();
        assert!(exec(&reg, &mut vfs, "ci").is_err());
    }

    #[test]
    fn ci_run_no_stage() {
        let (reg, mut vfs) = setup_agent_env();
        assert!(exec(&reg, &mut vfs, "ci run").is_err());
    }

    // --- health command ---

    #[test]
    fn health_shows_info() {
        let (reg, mut vfs) = setup_agent_env();
        let __out = exec(&reg, &mut vfs, "health").unwrap();
        let CommandOutput::Text(s) = __out else {
            panic!("expected CommandOutput::Text, got {__out:?}");
        };
        assert!(s.contains("System Health"));
    }
}
