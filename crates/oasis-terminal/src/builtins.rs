//! Built-in shell commands implemented directly on [`CommandRegistry`].
//!
//! These are commands that need direct access to registry internals
//! (variables, aliases, history, functions, jobs) and so cannot be
//! implemented as standalone [`Command`](crate::Command) trait objects.
//!
//! [`BUILTINS`] is the single table the executor dispatches through and
//! that `help`, `which` and tab completion read, so a builtin is added in
//! exactly one place.

use std::collections::HashMap;

use oasis_types::error::{OasisError, Result};

use crate::interpreter::{CommandOutput, CommandRegistry, Environment};
use crate::registry::is_var_name;

/// Signature of a builtin's implementation.
pub(crate) type BuiltinFn =
    fn(&CommandRegistry, &[&str], &mut Environment<'_>) -> Result<CommandOutput>;

/// One shell builtin: its `help` metadata and its implementation.
pub(crate) struct BuiltinSpec {
    /// What the user types.
    pub(crate) name: &'static str,
    /// `help` listing category.
    pub(crate) category: &'static str,
    /// Usage line for `help <name>`.
    pub(crate) usage: &'static str,
    /// One-line description.
    pub(crate) description: &'static str,
    /// Implementation.
    pub(crate) run: BuiltinFn,
}

/// Every shell builtin, intercepted by the executor before the command
/// map (so a registered command with the same name could never run).
pub(crate) static BUILTINS: &[BuiltinSpec] = &[
    BuiltinSpec {
        name: "help",
        category: "general",
        usage: "help [command | category | word | syntax]",
        description: "List commands or describe one",
        run: |reg, args, _| reg.execute_help(args),
    },
    BuiltinSpec {
        name: "which",
        category: "general",
        usage: "which <name>...",
        description: "Say whether a name is a builtin, command, alias or function",
        run: |reg, args, _| reg.execute_which(args),
    },
    BuiltinSpec {
        name: "history",
        category: "general",
        usage: "history [N | clear]",
        description: "Show or clear the command history",
        run: |reg, args, _| reg.execute_history_cmd(args),
    },
    BuiltinSpec {
        name: "set",
        category: "config",
        usage: "set [VAR=value | VAR | -- args...]",
        description: "Set a shell variable, or show one / all",
        run: |reg, args, _| reg.execute_set(args),
    },
    BuiltinSpec {
        name: "unset",
        category: "config",
        usage: "unset [-fv] <name>...",
        description: "Remove shell variables",
        run: |reg, args, _| reg.execute_unset(args),
    },
    BuiltinSpec {
        name: "env",
        category: "config",
        usage: "env",
        description: "List all shell variables",
        run: |reg, _, _| reg.execute_env(),
    },
    BuiltinSpec {
        name: "alias",
        category: "config",
        usage: "alias [name=command | name]",
        description: "Define, show or list aliases",
        run: |reg, args, _| reg.execute_alias(args),
    },
    BuiltinSpec {
        name: "unalias",
        category: "config",
        usage: "unalias <name>...",
        description: "Remove aliases",
        run: |reg, args, _| reg.execute_unalias(args),
    },
    BuiltinSpec {
        name: "run",
        category: "scripting",
        usage: "run <script> [args...]",
        description: "Execute a script file (control flow, $1..$9)",
        run: |reg, args, env| reg.execute_run(args, env),
    },
    BuiltinSpec {
        name: "xargs",
        category: "scripting",
        usage: "xargs [-n N] [-I REPL] [command [args...]]",
        description: "Run a command with arguments read from stdin",
        run: |reg, args, env| reg.execute_xargs(args, env),
    },
    BuiltinSpec {
        name: "function",
        category: "scripting",
        usage: "function name() { body }",
        description: "Define a shell function, or list them",
        // Normally intercepted before expansion so the body is stored
        // literally; this path only runs when reached through an alias.
        run: |reg, args, _| reg.execute_function_def_raw(&args.join(" ")),
    },
    BuiltinSpec {
        name: "return",
        category: "scripting",
        usage: "return [code]",
        description: "Return from a shell function",
        run: |reg, args, _| reg.execute_return(args),
    },
    BuiltinSpec {
        name: "local",
        category: "scripting",
        usage: "local NAME[=VALUE]...",
        description: "Declare function-local variables",
        run: |reg, args, _| reg.execute_local(args),
    },
    BuiltinSpec {
        name: "break",
        category: "scripting",
        usage: "break",
        description: "Leave the enclosing loop",
        run: |reg, _, _| reg.execute_break(),
    },
    BuiltinSpec {
        name: "continue",
        category: "scripting",
        usage: "continue",
        description: "Skip to the next loop iteration",
        run: |reg, _, _| reg.execute_continue(),
    },
    BuiltinSpec {
        name: "type",
        category: "general",
        usage: "type <name>...",
        description: "Say what a name runs (same as which)",
        run: |reg, args, _| reg.execute_which(args),
    },
    BuiltinSpec {
        name: "command",
        category: "general",
        usage: "command [-v|-V] <name> [args...]",
        description: "Run a command, or say whether it exists (-v)",
        run: |reg, args, env| reg.execute_command(args, env),
    },
    BuiltinSpec {
        name: "time",
        category: "general",
        usage: "time <command> [args...]",
        description: "Run a command and report how long it took",
        run: |reg, args, env| reg.execute_time(args, env),
    },
    BuiltinSpec {
        name: "watch",
        category: "general",
        usage: "watch <command> [args...]",
        description: "Run a command once under a heading",
        run: |reg, args, env| reg.execute_watch(args, env),
    },
    BuiltinSpec {
        name: "export",
        category: "config",
        usage: "export [NAME[=VALUE]...]",
        description: "Set shell variables (all are visible to commands)",
        run: |reg, args, _| reg.execute_export(args),
    },
    BuiltinSpec {
        name: "source",
        category: "scripting",
        usage: "source <file> [args...]",
        description: "Run a script in this shell, keeping what it sets",
        run: |reg, args, env| reg.execute_source(args, env),
    },
    BuiltinSpec {
        name: ".",
        category: "scripting",
        usage: ". <file> [args...]",
        description: "Same as source",
        run: |reg, args, env| reg.execute_source(args, env),
    },
    BuiltinSpec {
        name: "eval",
        category: "scripting",
        usage: "eval <text>...",
        description: "Run text as a command line",
        run: |reg, args, env| reg.execute_eval(args, env),
    },
    BuiltinSpec {
        name: "read",
        category: "scripting",
        usage: "read [-r] [VAR...]",
        description: "Read a line of input into variables",
        run: |reg, args, env| reg.execute_read(args, env),
    },
    BuiltinSpec {
        name: "shift",
        category: "scripting",
        usage: "shift [N]",
        description: "Drop the first script arguments",
        run: |reg, args, _| reg.execute_shift(args),
    },
    BuiltinSpec {
        name: "exit",
        category: "scripting",
        usage: "exit [code]",
        description: "End the script or subshell",
        run: |reg, args, _| reg.execute_exit(args),
    },
    BuiltinSpec {
        name: ":",
        category: "scripting",
        usage: ":",
        description: "Do nothing, successfully",
        run: |_, _, _| Ok(CommandOutput::None),
    },
    BuiltinSpec {
        name: "true",
        category: "scripting",
        usage: "true",
        description: "Do nothing, successfully",
        run: |_, _, _| Ok(CommandOutput::None),
    },
    BuiltinSpec {
        name: "false",
        category: "scripting",
        usage: "false",
        description: "Do nothing, with exit status 1",
        run: |_, _, _| Ok(CommandOutput::status(1, CommandOutput::None)),
    },
    BuiltinSpec {
        name: "jobs",
        category: "jobs",
        usage: "jobs",
        description: "List background jobs",
        run: |reg, _, _| reg.execute_jobs(),
    },
    BuiltinSpec {
        name: "fg",
        category: "jobs",
        usage: "fg [%job]",
        description: "Run a job in the foreground",
        run: |reg, args, env| reg.execute_fg(args, env),
    },
    BuiltinSpec {
        name: "bg",
        category: "jobs",
        usage: "bg [%job]",
        description: "Resume a stopped job in the background",
        run: |reg, args, _| reg.execute_bg(args),
    },
    BuiltinSpec {
        name: "kill",
        category: "jobs",
        usage: "kill [-STOP|-CONT|-TERM] <%job|job-number>...",
        description: "Signal background jobs",
        run: |reg, args, _| reg.execute_kill(args),
    },
];

/// `text` as an exit status, which is 0 to 255 (`exit 256` is 0).
pub(crate) fn exit_status(text: &str) -> Option<i32> {
    text.parse::<i32>().ok().map(|code| code.rem_euclid(256))
}

/// Look up a builtin by (lower-case) name.
pub(crate) fn builtin(name: &str) -> Option<&'static BuiltinSpec> {
    BUILTINS.iter().find(|b| b.name == name)
}

impl CommandRegistry {
    /// Built-in help with access to the registry.
    pub(crate) fn execute_help(&self, args: &[&str]) -> Result<CommandOutput> {
        // Parse optional --category / -c filter.
        let mut filter_cat: Option<&str> = None;
        let mut positional: Vec<&str> = Vec::new();
        let mut i = 0;
        while i < args.len() {
            match args[i] {
                "--category" | "-c" => {
                    if let Some(&cat) = args.get(i + 1) {
                        filter_cat = Some(cat);
                        i += 2;
                        continue;
                    }
                    return Err(OasisError::Command(
                        "usage: help [--category <cat>] [command]".into(),
                    ));
                },
                other => positional.push(other),
            }
            i += 1;
        }

        if let Some(&name) = positional.first() {
            let name_lower = name.to_ascii_lowercase();
            match self.commands.get(name_lower.as_str()) {
                Some(cmd) => {
                    let mut out = cmd.name().to_string();
                    out.push_str(&format!(" ({})\n", cmd.category()));
                    out.push_str(&format!("  {}\n", cmd.description()));
                    out.push_str(&format!("  Usage: {}", cmd.usage()));
                    Ok(CommandOutput::Text(out))
                },
                None => match builtin(&name_lower) {
                    Some(b) => Ok(CommandOutput::Text(format!(
                        "{} ({}, shell built-in)\n  {}\n  Usage: {}",
                        b.name, b.category, b.description, b.usage
                    ))),
                    None if name_lower == "syntax" => Ok(CommandOutput::Text(
                        crate::shell_builtins::SYNTAX_HELP.to_string(),
                    )),
                    None if positional.len() == 1
                        && filter_cat.is_none()
                        && self.is_category(&name_lower) =>
                    {
                        self.execute_help(&["--category", name])
                    },
                    None => self
                        .help_search(name)
                        .map(CommandOutput::Text)
                        .ok_or_else(|| self.unknown_command(name)),
                },
            }
        } else {
            // Group commands by category.
            let mut categories: HashMap<&str, Vec<(&str, &str)>> = HashMap::new();
            // Include intercepted commands.
            for b in BUILTINS {
                categories
                    .entry(b.category)
                    .or_default()
                    .push((b.name, b.description));
            }
            for cmd in self.commands.values() {
                categories
                    .entry(cmd.category())
                    .or_default()
                    .push((cmd.name(), cmd.description()));
            }

            let mut cats: Vec<&str> = categories.keys().copied().collect();
            cats.sort();

            // Apply category filter if specified.
            if let Some(fc) = filter_cat {
                let fc_lower = fc.to_ascii_lowercase();
                cats.retain(|c| c.to_ascii_lowercase().contains(&fc_lower));
                if cats.is_empty() {
                    return Err(OasisError::Command(
                        format!("no category matching '{fc}'").into(),
                    ));
                }
            }

            let total: usize = cats
                .iter()
                .filter_map(|c| categories.get(c))
                .map(|v| v.len())
                .sum();
            let mut out = format!("Commands ({total}):\n");
            for cat in &cats {
                let Some(cmds) = categories.get(cat) else {
                    continue;
                };
                let mut cmds = cmds.clone();
                cmds.sort_by_key(|(name, _)| *name);
                out.push_str(&format!("\n  [{cat}]\n"));
                for (name, desc) in &cmds {
                    if desc.is_empty() {
                        out.push_str(&format!("    {name}\n"));
                    } else {
                        out.push_str(&format!("    {name:12} {desc}\n"));
                    }
                }
            }
            out.push_str(
                "\n'help <command>' for details, 'help <category>' or 'help <word>' to search, \
                 'help syntax' for the shell language.",
            );
            Ok(CommandOutput::Text(out))
        }
    }

    /// Whether some command's category is `name`.
    fn is_category(&self, name: &str) -> bool {
        BUILTINS.iter().any(|b| b.category == name)
            || self.commands.values().any(|c| c.category() == name)
    }

    /// Built-in `which` / `type`: what each name runs. Fails when any is
    /// unknown.
    pub(crate) fn execute_which(&self, args: &[&str]) -> Result<CommandOutput> {
        if args.is_empty() {
            return Err(OasisError::Command("usage: which <name>...".into()));
        }
        let mut lines = Vec::new();
        let mut missing = Vec::new();
        for arg in args {
            let name = arg.to_ascii_lowercase();
            if let Some(expansion) = self.aliases.borrow().get(&name) {
                lines.push(format!("{name}: aliased to '{expansion}'"));
            } else if builtin(&name).is_some() {
                lines.push(format!("{name}: shell built-in"));
            } else if let Some(cmd) = self.commands.get(name.as_str()) {
                lines.push(format!(
                    "{}: {} ({})",
                    cmd.name(),
                    cmd.description(),
                    cmd.category()
                ));
            } else if self.functions.borrow().contains_key(&name) {
                lines.push(format!("{name}: shell function"));
            } else {
                missing.push(format!("{arg}: not found"));
            }
        }
        if lines.is_empty() {
            return Err(OasisError::Command(missing.join("\n").into()));
        }
        let code = i32::from(!missing.is_empty());
        lines.extend(missing);
        Ok(CommandOutput::status(
            code,
            CommandOutput::Text(lines.join("\n")),
        ))
    }

    /// Built-in `function` command: define a shell function.
    ///
    /// Syntax: `function name() { body }` or `function name { body }`
    /// Body commands are separated by `;` or run as a chain.
    ///
    /// Takes the raw string *after* the `function` keyword, before
    /// variable expansion, to preserve `$1`, `$2`, etc. literally.
    pub(crate) fn execute_function_def_raw(&self, raw: &str) -> Result<CommandOutput> {
        if raw.is_empty() {
            // List all defined functions.
            let funcs = self.list_functions();
            if funcs.is_empty() {
                return Ok(CommandOutput::Text("No functions defined.".to_string()));
            }
            let mut lines = Vec::new();
            for (name, body) in &funcs {
                lines.push(format!("function {name}() {{ {body} }}"));
            }
            lines.sort();
            return Ok(CommandOutput::Text(lines.join("\n")));
        }

        // Extract function name (strip optional `()` suffix).
        // Check which delimiter comes first to avoid misparsing `(`
        // that appears inside the function body.
        let paren_pos = raw.find('(');
        let brace_pos = raw.find('{');
        let (name, rest) = match (paren_pos, brace_pos) {
            (Some(p), Some(b)) if p < b => {
                let name = raw[..p].trim();
                let after = raw[p..].trim();
                let rest = after.strip_prefix("()").unwrap_or(after);
                (name, rest.trim())
            },
            (_, Some(b)) => {
                let name = raw[..b].trim();
                let rest = &raw[b..];
                (name, rest.trim())
            },
            (Some(p), None) => {
                let name = raw[..p].trim();
                let after = raw[p..].trim();
                let rest = after.strip_prefix("()").unwrap_or(after);
                (name, rest.trim())
            },
            (None, None) => {
                return Err(OasisError::Command(
                    "usage: function name() { body }".into(),
                ));
            },
        };

        if name.is_empty() {
            return Err(OasisError::Command("function name cannot be empty".into()));
        }

        // Extract body between { and }.
        let rest = rest
            .strip_prefix('{')
            .ok_or_else(|| OasisError::Command("expected '{' after function name".into()))?;
        let body = rest
            .strip_suffix('}')
            .ok_or_else(|| OasisError::Command("expected '}' at end of function".into()))?;
        let body = body.trim();

        if body.is_empty() {
            return Err(OasisError::Command("function body cannot be empty".into()));
        }

        self.define_function(&name.to_ascii_lowercase(), body);
        Ok(CommandOutput::None)
    }

    /// Built-in `xargs`: run `command args... ITEMS` with the items read
    /// from stdin (whitespace-separated; one per line with `-I`).
    ///
    /// `-n N` runs the command once per N items; `-I REPL` runs it once
    /// per input line with every `REPL` in the arguments replaced by the
    /// line. The command defaults to `echo`. Items are passed as words,
    /// never re-parsed as shell syntax. Exits 123 if any run failed.
    pub(crate) fn execute_xargs(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let usage = || OasisError::Command("usage: xargs [-n N] [-I REPL] [command...]".into());
        let (mut per_run, mut replace) = (usize::MAX, None);
        let mut rest = args;
        loop {
            match rest {
                ["-n", n, tail @ ..] => {
                    per_run = n.parse().ok().filter(|&n| n > 0).ok_or_else(usage)?;
                    rest = tail;
                },
                ["-I", r, tail @ ..] => {
                    replace = Some(*r);
                    rest = tail;
                },
                [flag, ..] if flag.starts_with('-') && *flag != "-" => return Err(usage()),
                _ => break,
            }
        }
        let command: Vec<&str> = if rest.is_empty() {
            vec!["echo"]
        } else {
            rest.to_vec()
        };

        let input = env.stdin.take().unwrap_or_default();
        let runs: Vec<Vec<String>> = match replace {
            Some(r) => input
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(|line| command.iter().map(|a| a.replace(r, line)).collect())
                .collect(),
            None => {
                let items: Vec<&str> = input.split_whitespace().collect();
                items
                    .chunks(per_run.min(items.len().max(1)))
                    .map(|chunk| {
                        let mut words: Vec<String> =
                            command.iter().map(|s| (*s).to_string()).collect();
                        words.extend(chunk.iter().map(|s| (*s).to_string()));
                        words
                    })
                    .collect()
            },
        };

        let mut outputs = Vec::new();
        let mut failed = false;
        for words in &runs {
            self.charge_command()?;
            self.last_exit_code.set(0);
            match self.run_words(words, env) {
                Ok(out) => {
                    failed |= self.last_exit_code.get() != 0;
                    outputs.push(out);
                },
                Err(e) => {
                    failed = true;
                    outputs.extend(self.emit_error(format!(
                        "xargs: {}: {}",
                        words[0],
                        crate::cmd_helpers::error_text(&e)
                    )));
                },
            }
            env.stdin = None;
        }
        let output = crate::executor::merge_outputs(outputs);
        Ok(CommandOutput::status(if failed { 123 } else { 0 }, output))
    }

    /// Built-in `return` command: set exit code from within a function.
    pub(crate) fn execute_return(&self, args: &[&str]) -> Result<CommandOutput> {
        if self.call_depth.get() == 0 && self.script_depth.get() == 0 {
            return Err(OasisError::Command(
                "return: can only be used inside a function or sourced script".into(),
            ));
        }
        let code: i32 = if let Some(s) = args.first() {
            exit_status(s).unwrap_or(1)
        } else {
            self.previous_status()
        };
        self.set_status(code);
        self.return_flag.set(true);
        Ok(CommandOutput::None)
    }

    /// The status of the previous command, which `return` and `exit`
    /// without a number pass on.
    pub(crate) fn previous_status(&self) -> i32 {
        self.get_variable("?")
            .and_then(|c| c.parse().ok())
            .unwrap_or(0)
    }

    /// Built-in `break` command — sets the break flag for the enclosing loop.
    pub(crate) fn execute_break(&self) -> Result<CommandOutput> {
        // Without a loop to leave there is nothing to do.
        self.break_flag.set(self.loop_start.get().is_some());
        Ok(CommandOutput::None)
    }

    /// Built-in `continue` command — sets the continue flag for the enclosing loop.
    pub(crate) fn execute_continue(&self) -> Result<CommandOutput> {
        // Without a loop to leave there is nothing to do.
        self.continue_flag.set(self.loop_start.get().is_some());
        Ok(CommandOutput::None)
    }

    /// Built-in `local` command — declares a local variable in the current function scope.
    ///
    /// Syntax: `local NAME=VALUE` or `local NAME`
    pub(crate) fn execute_local(&self, args: &[&str]) -> Result<CommandOutput> {
        let scopes = self.local_scopes.borrow();
        if scopes.is_empty() {
            return Err(OasisError::Command(
                "local: can only be used inside a function".into(),
            ));
        }
        drop(scopes);

        for arg in args {
            let (name, value) = if let Some((n, v)) = arg.split_once('=') {
                (n, Some(v))
            } else {
                (*arg, None)
            };
            // Save the current value (or None if unset) in the top scope.
            let old = self.get_variable(name);
            let mut scopes_mut = self.local_scopes.borrow_mut();
            let Some(top) = scopes_mut.last_mut() else {
                return Err(OasisError::Command(
                    "local: scope unexpectedly empty".into(),
                ));
            };
            top.entry(name.to_string()).or_insert(old);
            drop(scopes_mut);
            // Set the new value; `local X` alone starts X unset in the
            // function (it no longer sees the caller's X).
            match value {
                Some(v) => self.assign_variable(name, v)?,
                None if is_var_name(name) => self.unset_variable(name),
                None => {
                    return Err(OasisError::Command(
                        format!("local: invalid variable name: {name}").into(),
                    ));
                },
            }
        }
        Ok(CommandOutput::None)
    }

    /// Built-in `history` command.
    pub(crate) fn execute_history_cmd(&self, args: &[&str]) -> Result<CommandOutput> {
        if matches!(args.first(), Some(&"clear" | &"-c")) {
            self.history.borrow_mut().clear();
            return Ok(CommandOutput::Text("History cleared.".to_string()));
        }
        let last: usize = match args.first() {
            None => usize::MAX,
            Some(n) => n
                .parse()
                .map_err(|_| OasisError::Command("usage: history [N | clear]".into()))?,
        };
        let hist = self.history.borrow();
        if hist.is_empty() {
            return Ok(CommandOutput::Text("(no history)".to_string()));
        }
        let mut out = String::new();
        let skip = hist.len().saturating_sub(last);
        for (i, entry) in hist.iter().enumerate().skip(skip) {
            out.push_str(&format!("  {:4}  {entry}\n", i + 1));
        }
        Ok(CommandOutput::Text(out.trim_end().to_string()))
    }

    /// Built-in `set` command: `set VAR=value`.
    pub(crate) fn execute_set(&self, args: &[&str]) -> Result<CommandOutput> {
        if args.is_empty() {
            // Show all variables.
            return self.execute_env();
        }
        // `set A=1 B=2` assigns each; `set A=hello world` (the historical
        // unquoted form) assigns the joined words. Values are kept as
        // given: `set X="  a "` keeps its spaces.
        let is_assignment = |a: &&str| a.split_once('=').is_some_and(|(n, _)| is_var_name(n));
        if args.len() > 1 && args.iter().all(is_assignment) {
            for arg in args {
                if let Some((name, value)) = arg.split_once('=') {
                    self.assign_variable(name, value)?;
                }
            }
            return Ok(CommandOutput::None);
        }
        if let Some(result) = self.execute_set_options(args) {
            return result;
        }
        let assignment = args.join(" ");
        if let Some((name, value)) = assignment.split_once('=') {
            // `set X = 5` / `set X= 5`: the spaces around a separate `=`
            // word come from the join, not from a quoted value.
            let name = name.trim_end();
            let value = if args.len() > 1 {
                value.strip_prefix(' ').unwrap_or(value)
            } else {
                value
            };
            if name.is_empty() {
                return Err(OasisError::Command("usage: set VAR=value".into()));
            }
            self.assign_variable(name, value)?;
            Ok(CommandOutput::None)
        } else {
            // Just show the variable value.
            match self.get_variable(args[0]) {
                Some(val) => Ok(CommandOutput::Text(format!("{}={val}", args[0]))),
                None => Err(OasisError::Command(
                    format!("set: {}: not set", args[0]).into(),
                )),
            }
        }
    }

    /// Built-in `unset` command: `-v` removes variables, `-f` functions;
    /// without either a name that is no variable may be a function.
    pub(crate) fn execute_unset(&self, args: &[&str]) -> Result<CommandOutput> {
        if args.is_empty() {
            return Err(OasisError::Command("usage: unset [-fv] <name>...".into()));
        }
        let (kind, names) = match args {
            ["-f", names @ ..] => ('f', names),
            ["-v", names @ ..] => ('v', names),
            names => (' ', names),
        };
        for name in names {
            if kind == 'f' || kind == ' ' && self.get_variable(name).is_none() {
                self.functions
                    .borrow_mut()
                    .remove(&name.to_ascii_lowercase());
            } else {
                self.unset_variable(name);
            }
        }
        Ok(CommandOutput::None)
    }

    /// Built-in `env` command: list all variables.
    pub(crate) fn execute_env(&self) -> Result<CommandOutput> {
        let vars = self.variables.borrow();
        let mut entries: Vec<(&str, &str)> =
            vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        entries.sort_by_key(|(k, _)| *k);
        let mut out = String::new();
        for (k, v) in &entries {
            out.push_str(&format!("{k}={v}\n"));
        }
        Ok(CommandOutput::Text(out.trim_end().to_string()))
    }

    /// Built-in `alias` command.
    pub(crate) fn execute_alias(&self, args: &[&str]) -> Result<CommandOutput> {
        if args.is_empty() {
            // List all aliases.
            let aliases = self.aliases.borrow();
            if aliases.is_empty() {
                return Ok(CommandOutput::Text("(no aliases defined)".to_string()));
            }
            let mut entries: Vec<(&str, &str)> = aliases
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            entries.sort_by_key(|(k, _)| *k);
            let mut out = String::new();
            for (k, v) in &entries {
                out.push_str(&format!("alias {k}='{v}'\n"));
            }
            return Ok(CommandOutput::Text(out.trim_end().to_string()));
        }
        let assignment = args.join(" ");
        if let Some((name, value)) = assignment.split_once('=') {
            let name = name.trim();
            // Strip one pair of enclosing quotes only: `alias g='echo "hi"'`
            // reaches here as `g=echo "hi"`, whose inner quotes must stay.
            let value = value.trim();
            let value = ['\'', '"']
                .iter()
                .find_map(|q| value.strip_prefix(*q)?.strip_suffix(*q))
                .unwrap_or(value);
            if name.is_empty() {
                return Err(OasisError::Command("usage: alias <name>=<command>".into()));
            }
            self.set_alias(name, value);
            Ok(CommandOutput::None)
        } else {
            // Show alias value.
            let aliases = self.aliases.borrow();
            match aliases.get(args[0]) {
                Some(val) => Ok(CommandOutput::Text(format!("alias {}='{val}'", args[0]))),
                None => Err(OasisError::Command(
                    format!("alias: {}: not found", args[0]).into(),
                )),
            }
        }
    }

    /// Built-in `unalias` command.
    pub(crate) fn execute_unalias(&self, args: &[&str]) -> Result<CommandOutput> {
        if args.is_empty() {
            return Err(OasisError::Command("usage: unalias <name>".into()));
        }
        for name in args {
            self.unset_alias(name);
        }
        Ok(CommandOutput::None)
    }

    /// Return a sorted list of (name, description) pairs.
    pub fn list_commands(&self) -> Vec<(&str, &str)> {
        let mut cmds: Vec<(&str, &str)> = self
            .commands
            .values()
            .map(|c| (c.name(), c.description()))
            .collect();
        cmds.sort_by_key(|(name, _)| *name);
        cmds
    }

    /// Return completions for a partial command name.
    #[cfg(test)]
    pub(crate) fn completions(&self, partial: &str) -> Vec<String> {
        let lower = partial.to_ascii_lowercase();
        let mut matches: Vec<String> = self
            .commands
            .keys()
            .filter(|name| name.starts_with(&lower))
            .cloned()
            .collect();
        // Also include user-defined functions.
        for name in self.functions.borrow().keys() {
            if name.starts_with(&lower) {
                matches.push(name.clone());
            }
        }
        matches
    }
}
