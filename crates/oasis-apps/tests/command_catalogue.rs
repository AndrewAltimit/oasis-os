//! `docs/terminal-commands.md` lists every terminal command, and the counts
//! the documentation gives are the real ones.

use std::collections::BTreeSet;

use oasis_core::terminal::CommandRegistry;

const CATALOGUE: &str = include_str!("../../../docs/terminal-commands.md");
const CLAUDE_MD: &str = include_str!("../../../CLAUDE.md");

/// The desktop shell's commands (`shell_commands` in `oasis-app/src/shell.rs`)
/// without the optional `mcp-server`.
fn desktop_commands() -> CommandRegistry {
    let mut reg = CommandRegistry::new();
    oasis_core::terminal::register_builtins(&mut reg);
    oasis_core::script::register_script_commands(&mut reg);
    oasis_core::transfer::register_transfer_commands(&mut reg);
    oasis_core::update::register_update_commands(&mut reg);
    oasis_core::terminal::register_plugin_commands(&mut reg);
    oasis_core::terminal::register_agent_commands(&mut reg);
    oasis_apps::register_commands(&mut reg);
    oasis_core::terminal::register_browser_commands(&mut reg);
    reg
}

/// Names in the first column of the command tables (`| Command | Usage | .. |`).
fn catalogued() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut in_table = false;
    for line in CATALOGUE.lines() {
        if line.starts_with("| Command | Usage |") {
            in_table = true;
        } else if !line.starts_with('|') {
            in_table = false;
        } else if in_table && let Some(rest) = line.strip_prefix("| `") {
            let name = rest.split('`').next().unwrap_or_default();
            names.insert(name.to_string());
        }
    }
    names
}

#[test]
fn the_catalogue_lists_exactly_the_registered_commands() {
    let reg = desktop_commands();
    let mut expected: BTreeSet<String> = reg
        .list_commands()
        .iter()
        .map(|(name, _)| name.to_string())
        .collect();
    expected.insert("mcp-server".to_string());
    let listed = catalogued();
    let missing: Vec<_> = expected.difference(&listed).collect();
    let unknown: Vec<_> = listed.difference(&expected).collect();
    assert!(
        missing.is_empty() && unknown.is_empty(),
        "not in docs/terminal-commands.md: {missing:?}; not a command: {unknown:?}"
    );
}

#[test]
fn claude_md_gives_the_real_counts() {
    let mut terminal = CommandRegistry::new();
    oasis_core::terminal::register_builtins(&mut terminal);
    // `oasis-core`'s version adds `skin` to those of `oasis-terminal`.
    let terminal = terminal.list_commands().len() - 1;
    let desktop = desktop_commands().list_commands().len();
    for claim in [
        format!("{terminal} registered commands"),
        format!("{desktop} on the default desktop build"),
    ] {
        assert!(
            CLAUDE_MD.contains(&claim),
            "CLAUDE.md does not say {claim:?}"
        );
    }
}
