//! Command execution pipeline for [`CommandRegistry`].
//!
//! Contains the main `execute()` entry point plus pipeline, redirection,
//! command substitution, and single-command dispatch.

use oasis_types::error::{OasisError, Result};

use crate::pipeline::{
    ChainOp, Scan, capture_text, parse_redirect, scan, split_chains, split_pipes, strip_comments,
};
use crate::types::{CommandOutput, Environment, MAX_EXEC_DEPTH};

use crate::cmd_helpers::error_text;
use crate::redirect::join_lines;
use crate::registry::CommandRegistry;
use crate::script::{is_compound, split_statements};

/// The error for exceeding [`MAX_EXEC_DEPTH`] (out of line: `execute`
/// recurses and its frame should stay small).
#[cold]
#[inline(never)]
fn nesting_error() -> OasisError {
    OasisError::Command(format!("maximum nesting depth ({MAX_EXEC_DEPTH}) exceeded").into())
}

/// Flatten the outputs of several commands into one.
///
/// `None` entries are dropped. A single output is returned as-is. Multiple
/// outputs have consecutive `Text` entries merged (newline-joined) and are
/// wrapped in [`CommandOutput::Multi`] so signals survive alongside text.
pub(crate) fn merge_outputs(outputs: Vec<CommandOutput>) -> CommandOutput {
    let mut merged: Vec<CommandOutput> = Vec::new();
    for output in outputs {
        if matches!(output, CommandOutput::None) {
            continue;
        }
        if let CommandOutput::Text(ref new_text) = output
            && let Some(CommandOutput::Text(prev)) = merged.last_mut()
        {
            prev.push('\n');
            prev.push_str(new_text);
            continue;
        }
        merged.push(output);
    }
    match merged.len() {
        0 => CommandOutput::None,
        1 => merged.pop().unwrap_or(CommandOutput::None),
        _ => CommandOutput::Multi(merged),
    }
}

/// A leading `NAME=value` word: name, raw value and whether it was `+=`.
type Assignment<'a> = (&'a str, &'a str, bool);

/// Split the leading `NAME=value` / `NAME+=value` words off a simple
/// command: their raw text and the command after them (empty when the line
/// is only assignments). `NAME` must be written plainly (an ASCII letter or
/// `_`, then letters, digits, `_`); a value runs to the next unquoted
/// blank (`X="a b"`, `X=$(echo a b)`).
fn split_assignments(cmd: &str) -> (Vec<Assignment<'_>>, &str) {
    let mut out = Vec::new();
    if !cmd.contains('=') {
        return (out, cmd);
    }
    let Scan { top, .. } = scan(cmd);
    let b = cmd.as_bytes();
    let mut i = 0;
    loop {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
            i += 1;
        }
        let name = &cmd[start..i];
        let append = b.get(i) == Some(&b'+');
        i += usize::from(append);
        if name.is_empty() || b[start].is_ascii_digit() || b.get(i) != Some(&b'=') {
            return (out, &cmd[start..]);
        }
        i += 1;
        let value_start = i;
        while i < b.len() && !(top[i] && b[i].is_ascii_whitespace()) {
            i += 1;
        }
        out.push((name, &cmd[value_start..i], append));
    }
}

/// Whether `cmd` is `NAME() { ... }`.
fn is_function_definition(cmd: &str) -> bool {
    let Some((name, rest)) = cmd.split_once('(') else {
        return false;
    };
    let name = name.trim_end();
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && rest
            .trim_start()
            .strip_prefix(')')
            .is_some_and(|r| r.trim_start().starts_with('{'))
}

/// Split a leading `!` (pipeline negation) off `cmd`.
fn strip_bang(cmd: &str) -> (bool, &str) {
    match cmd.strip_prefix('!') {
        Some(rest) if rest.starts_with(char::is_whitespace) => (true, rest.trim_start()),
        _ => (false, cmd),
    }
}

impl CommandRegistry {
    /// Parse and execute a command line.
    ///
    /// Supports quoting, variable expansion, command substitution
    /// (`$(...)`), aliases, `#` comments, command chaining (`;`, `&&`,
    /// `||`), pipeline negation (`! cmd`), pipes (`|`), input redirection
    /// (`<`, `<<<`, `<<EOF` here-documents), and output redirection (`>`, `>>`). Command names are
    /// case-insensitive.
    ///
    /// Every command finishes with an exit status (0 = success; see
    /// [`CommandOutput::Status`]) that `&&`, `||`, `!`, `if`, `while`,
    /// `until` and `$?` act on. A command returning `Err` has status 1.
    ///
    /// Lines containing compound commands (`if`, `while`, `until`, `for`,
    /// `case`) run through the script engine. A command list ended by an
    /// unquoted `&` is queued as a background job instead of running (see
    /// [`CommandRegistry::poll_jobs`]), anywhere: `a & b`, inside loops and
    /// scripts.
    ///
    /// Only top-level calls (not function bodies, `$(...)`, scripts or
    /// jobs) are recorded in the history.
    pub fn execute(&self, line: &str, env: &mut Environment<'_>) -> Result<CommandOutput> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Ok(CommandOutput::None);
        }

        let depth = self.exec_depth.get();
        // `!!`, `!n`, ... only on typed lines, as in other shells.
        let line = if depth == 0 {
            self.expand_history(trimmed)?
        } else {
            trimmed.to_string()
        };

        if depth == 0 {
            // Push to history (after history expansion, before execution).
            self.push_history(&line);
            self.begin_top_level();
        } else if depth >= MAX_EXEC_DEPTH {
            return Err(nesting_error());
        }

        // Before anything splits the text: the bodies are not commands.
        let line = crate::heredoc::inline_heredocs(&line)?;
        let line = strip_comments(&line);
        if line.trim().is_empty() {
            return Ok(CommandOutput::None);
        }

        // Update $CWD before variable expansion.
        self.set_variable("CWD", &env.cwd);

        // Several lines (a function body, a pasted block) are a script too.
        let multiline = line.trim().contains('\n') && split_statements(&line).len() > 1;
        let compound = multiline || is_compound(&line);
        // A compound line ending in `&` is one job (`for ...; done &`);
        // plain lists background per `&` in the chain executor.
        if compound
            && !multiline
            && let Some(cmd) = crate::pipeline::strip_background(&line)
        {
            return self.queue_job(&self.freeze_parameters(cmd, &env.cwd));
        }

        self.exec_depth.set(depth + 1);
        let result = if compound {
            self.execute_compound(&line, env)
        } else {
            self.execute_chain(&line, env)
        };
        self.exec_depth.set(depth);
        if depth == 0 {
            // A stray `break` / `continue` outside any loop must not leak
            // into the next command line.
            self.break_flag.set(false);
            self.continue_flag.set(false);
            self.exit_flag.set(false);
        }
        result
    }

    /// Execute a line without history or job handling, as a nested
    /// (non-top-level) call.
    pub(crate) fn execute_nested(
        &self,
        line: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let depth = self.exec_depth.get();
        self.exec_depth.set(depth + 1);
        let result = self.execute(line, env);
        self.exec_depth.set(depth);
        result
    }

    /// Record `code` as the exit status of the last command (`$?`).
    pub(crate) fn set_status(&self, code: i32) {
        self.last_exit_code.set(code);
        self.set_variable("?", &code.to_string());
    }

    /// Execute a `;` / `&` / `&&` / `||` list of pipelines (no compound
    /// commands, no history).
    pub(crate) fn execute_chain(
        &self,
        line: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let segments = split_chains(line)?;
        let single_command = segments.len() == 1 && !segments[0].background;
        let mut all_outputs: Vec<CommandOutput> = Vec::new();

        let mut i = 0;
        while i < segments.len() {
            let segment = &segments[i];
            if segment.background {
                // The whole and-or list up to the `&` becomes one job.
                let end = segments[i + 1..]
                    .iter()
                    .position(|s| !s.background || s.chain_op == ChainOp::Always)
                    .map_or(segments.len(), |n| i + 1 + n);
                let mut text = segment.command.clone();
                for s in &segments[i + 1..end] {
                    text.push_str(if s.chain_op == ChainOp::And {
                        " && "
                    } else {
                        " || "
                    });
                    text.push_str(&s.command);
                }
                i = end;
                match self.queue_job(&self.freeze_parameters(&text, &env.cwd)) {
                    Ok(out) => {
                        self.set_status(0);
                        all_outputs.push(out);
                    },
                    Err(e) => {
                        self.set_status(1);
                        if segments.len() == 1 {
                            return Err(e);
                        }
                        all_outputs.extend(self.emit_error(format!("error: {}", error_text(&e))));
                    },
                }
                continue;
            }
            i += 1;

            // Check chain condition.
            let should_run = match segment.chain_op {
                ChainOp::Always => true,
                ChainOp::And => self.last_exit_code.get() == 0,
                ChainOp::Or => self.last_exit_code.get() != 0,
            };
            if !should_run {
                continue;
            }

            // Each pipeline starts from success; commands that fail set
            // their status through `CommandOutput::Status` or `Err`. `$?`
            // keeps the previous status until this pipeline finishes.
            self.last_exit_code.set(0);
            let (negate, pipeline) = strip_bang(&segment.command);
            let result = match self.operator_alias(pipeline) {
                Some((name, line)) => {
                    self.alias_stack.borrow_mut().push(name);
                    let result = self.execute_nested(&line, env);
                    self.alias_stack.borrow_mut().pop();
                    result
                },
                None => self.execute_pipeline(pipeline, env),
            };
            // Errors of its `$(...)`s come before its own output.
            let mut pending = std::mem::take(&mut *self.pending_errors.borrow_mut());
            // What the command itself wrote to stderr, unless redirected.
            let stderr = std::mem::take(&mut env.stderr);
            if let Some(CommandOutput::Text(stderr)) = Some(stderr)
                .filter(|s| !s.is_empty())
                .and_then(|s| self.emit_error(s))
            {
                pending = join_lines(pending, &stderr);
            }
            let had_errors = !pending.is_empty();
            if had_errors {
                all_outputs.push(CommandOutput::Text(pending));
            }
            match result {
                Ok(output) => {
                    let code = self.last_exit_code.get();
                    self.set_status(if negate { i32::from(code == 0) } else { code });
                    match output {
                        CommandOutput::None => {},
                        other => all_outputs.push(other),
                    }
                    // `return`, `exit`, `break` and `continue` leave the
                    // rest of the list.
                    if self.unwinding() || self.break_flag.get() || self.continue_flag.get() {
                        break;
                    }
                },
                Err(e) => {
                    self.set_status(i32::from(!negate));
                    // For single commands, propagate errors directly.
                    if single_command && !negate && !had_errors {
                        return Err(e);
                    }
                    all_outputs.extend(self.emit_error(format!("error: {}", error_text(&e))));
                },
            }
        }

        Ok(merge_outputs(all_outputs))
    }

    /// Execute a pipeline: `cmd1 | cmd2 | cmd3`.
    fn execute_pipeline(
        &self,
        pipeline_str: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let pipe_segments = split_pipes(pipeline_str)?;

        if pipe_segments.len() == 1 {
            // No pipes -- just execute the single command with
            // redirection.
            return self.execute_with_redirect(&pipe_segments[0], env);
        }

        // Pipeline: chain stdout -> stdin.
        let mut stdin: Option<String> = env.stdin.take();
        // Errors of the stages before the last: shown, not piped.
        let mut errors: Vec<String> = Vec::new();
        let last = pipe_segments.len() - 1;
        // What the first stage leaves of the stdin around the pipeline.
        let mut outer = None;

        for (n, segment) in pipe_segments.iter().enumerate() {
            env.stdin = stdin.take();
            // A pipeline's status is its last command's (`false | echo hi`
            // succeeds), so each segment starts from success.
            self.last_exit_code.set(0);
            // All segments get redirection parsing so `>` / `>>` is
            // stripped instead of being passed as literal arguments.
            let result = if n == last {
                self.execute_with_redirect(segment, env)
            } else {
                let (result, shown) = self.with_error_sink(|| {
                    // Only the last stage runs in the shell itself, so
                    // that `cmd | read X` is of use.
                    self.in_subshell(env, |env| self.execute_with_redirect(segment, env))
                });
                let shown = join_lines(std::mem::take(&mut env.stderr), &shown);
                if !shown.is_empty() {
                    errors.push(shown);
                }
                result
            };
            // The piped text belongs to this stage only: it must not leak
            // into the commands after the pipeline (`a | b; wc`).
            let rest = env.stdin.take();
            if n == 0 {
                outer = rest;
            }
            let result = match result {
                Ok(output) => output,
                Err(e) if n == last && errors.is_empty() => {
                    env.stdin = outer;
                    return Err(e);
                },
                // A failing earlier stage feeds the next one nothing, as a
                // POSIX shell does (`cat missing | wc -l` prints 0 and
                // succeeds); its message is shown, not piped.
                Err(e) => {
                    errors.push(format!("error: {}", error_text(&e)));
                    CommandOutput::Text(String::new())
                },
            };

            stdin = match result {
                // The last stage may clear the screen or signal the host.
                CommandOutput::Clear | CommandOutput::Signal(_) if n == last => {
                    env.stdin = outer;
                    return Ok(result);
                },
                CommandOutput::Text(_) | CommandOutput::Table { .. } | CommandOutput::Multi(_) => {
                    Some(capture_text(&result))
                },
                // Nothing is still input: the next stage reads an empty one.
                _ if n < last => Some(String::new()),
                _ => None,
            };
        }
        env.stdin = outer;

        // Return the final output.
        let output = match stdin {
            Some(text) => CommandOutput::Text(text),
            None => CommandOutput::None,
        };
        if errors.is_empty() {
            return Ok(output);
        }
        let mut outputs: Vec<_> = self.emit_error(errors.join("\n")).into_iter().collect();
        outputs.push(output);
        Ok(merge_outputs(outputs))
    }

    /// Consume a [`CommandOutput::Status`] wrapper: record its exit code
    /// (so `&&` / `||` / `$?` / `if` see it) and return the inner output.
    /// Callers above the executor never see the wrapper.
    fn apply_status(&self, result: Result<CommandOutput>) -> Result<CommandOutput> {
        let mut output = result?;
        while let CommandOutput::Status {
            code,
            output: inner,
        } = output
        {
            self.last_exit_code.set(code);
            self.set_variable("?", &code.to_string());
            output = *inner;
        }
        Ok(output)
    }

    /// Execute a command, handling output redirection (`>`, `>>`,
    /// `2>`, `2>>`, `2>&1`).
    fn execute_with_redirect(
        &self,
        cmd_str: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let (cmd_part, redirections) = parse_redirect(cmd_str);
        if redirections.is_empty() {
            // The common case, kept lean: this frame recurses through
            // functions and `$(...)`.
            env.stderr.clear();
            return self.execute_single_cmd(cmd_part.trim(), env);
        }
        self.execute_redirected(&cmd_part, &redirections, env)
    }

    /// Execute a single command (after chaining, piping, and
    /// redirection).
    pub(crate) fn execute_single_cmd(
        &self,
        cmd_str: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let trimmed = cmd_str.trim();
        if trimmed.is_empty() {
            return Ok(CommandOutput::None);
        }
        self.charge_command()?;

        // Intercept `function` before variable expansion so the body
        // is stored literally (variables expand at call time).
        if trimmed.starts_with("function ")
            || trimmed.starts_with("function\t")
            || trimmed == "function"
        {
            // Guarded by starts_with("function") / == "function" above.
            let rest = trimmed.strip_prefix("function").unwrap_or("").trim();
            return self.execute_function_def_raw(rest);
        }
        if is_function_definition(trimmed) {
            return self.execute_function_def_raw(trimmed);
        }
        if let Some(truth) = self.eval_bracketed(trimmed, env) {
            self.last_exit_code.set(i32::from(!truth?));
            return Ok(CommandOutput::None);
        }

        let (assignments, command) = split_assignments(trimmed);
        if !assignments.is_empty() {
            return self.execute_with_assignments(&assignments, command, env);
        }
        let words = self.expand_args(trimmed, env)?;
        self.run_expanded(&words, env)
    }

    /// `[[ COND ]]` and `(( EXPR ))`: whether they hold (`None`: `cmd` is
    /// neither).
    #[inline(never)]
    fn eval_bracketed(&self, cmd: &str, env: &mut Environment<'_>) -> Option<Result<bool>> {
        if let Some(text) = cmd.strip_prefix("[[ ") {
            return Some(match text.strip_suffix("]]") {
                Some(text) if text.is_empty() || text.ends_with(char::is_whitespace) => {
                    self.eval_condition_text(text, env)
                },
                _ => Err(OasisError::Command("[[: missing ']]'".into())),
            });
        }
        let text = cmd.strip_prefix("((")?.strip_suffix("))")?;
        Some(self.arithmetic(text, env).map(|n| n != 0))
    }

    /// [`run_words`](Self::run_words) for a freshly expanded command: a
    /// `$(...)` in its words must not leave its status behind (`echo
    /// $(false)` succeeds), so the command starts from success.
    fn run_expanded(&self, words: &[String], env: &mut Environment<'_>) -> Result<CommandOutput> {
        if !words.is_empty() {
            self.last_exit_code.set(0);
        }
        self.run_words(words, env)
    }

    /// `NAME=value ...` before a command (or alone). The values are
    /// expanded without field splitting or globbing (`X=$Y` keeps the
    /// spaces of `$Y`). Alone they set shell variables; before a command
    /// they hold only while it runs, as POSIX prefix assignments do.
    #[inline(never)]
    fn execute_with_assignments(
        &self,
        assignments: &[Assignment<'_>],
        command: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let mut values = Vec::with_capacity(assignments.len());
        for &(name, raw, append) in assignments {
            let mut value = self.expand_case_word(raw, env)?;
            if append {
                value.insert_str(0, &self.get_variable(name).unwrap_or_default());
            }
            // Alone, each one sees those before it (`A=1 B=$A`).
            if command.is_empty() {
                self.assign_variable(name, &value)?;
            }
            values.push((name, value));
        }
        if command.is_empty() {
            return Ok(CommandOutput::None);
        }
        let saved: Vec<(&str, Option<String>)> = values
            .iter()
            .map(|(name, _)| (*name, self.get_variable(name)))
            .collect();
        // The command's words expand first, against the old values
        // (`X=1 echo $X` prints the previous `$X`, as in a POSIX shell);
        // the assignments then hold while it runs.
        let words = self.expand_args(command, env)?;
        let mut result = Ok(CommandOutput::None);
        for (name, value) in &values {
            if let Err(e) = self.assign_variable(name, value) {
                result = Err(e);
                break;
            }
        }
        if result.is_ok() {
            result = self.run_expanded(&words, env);
        }
        for (name, old) in saved.into_iter().rev() {
            match old {
                Some(v) => self.set_variable(name, &v),
                None => self.unset_variable(name),
            }
        }
        result
    }

    /// Dispatch an already-expanded command: shell builtins (they need
    /// registry access) win over registered commands, then registered
    /// commands, then user-defined functions. The first word is the
    /// (case-insensitive) command name. `xargs` uses this to run its
    /// command without re-parsing its arguments.
    pub(crate) fn run_words(
        &self,
        words: &[String],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let Some(first) = words.first() else {
            return Ok(CommandOutput::None);
        };
        let name_lower = first.to_ascii_lowercase();
        let args: Vec<&str> = words[1..].iter().map(String::as_str).collect();
        if args == ["--help"]
            && !matches!(
                name_lower.as_str(),
                "echo" | "printf" | "test" | "[" | "yes" | "banner"
            )
            && self.has_help(&name_lower)
        {
            return self.execute_help(&[&name_lower]);
        }

        if let Some(b) = crate::builtins::builtin(&name_lower) {
            return self.apply_status((b.run)(self, &args, env));
        }
        if let Some(cmd) = self.commands.get(name_lower.as_str()) {
            if name_lower == "cd" {
                return self.run_cd(cmd.as_ref(), &args, env);
            }
            let result = self.apply_status(cmd.execute(&args, env));
            // `man` without a page falls back to what `help` knows.
            if result.is_err()
                && name_lower == "man"
                && let [topic] = args[..]
                && (topic == "syntax" || self.has_help(&topic.to_ascii_lowercase()))
            {
                return self.execute_help(&[topic]);
            }
            return result;
        }
        if self.functions.borrow().contains_key(name_lower.as_str()) {
            return self.call_function(&name_lower, &args, env);
        }
        Err(self.unknown_command(first))
    }

    /// Run the `cd` command with the forms that need shell variables
    /// resolved: no argument is `$HOME` (`/` when unset), `-` is `$OLDPWD`
    /// (printing the new directory, as POSIX shells do). A successful
    /// change records the previous directory in `OLDPWD`.
    fn run_cd(
        &self,
        cmd: &dyn crate::interpreter::Command,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let var = |name: &str| self.get_variable(name).filter(|v| !v.is_empty());
        let (target, announce) = match args {
            [] => (var("HOME").unwrap_or_else(|| "/".to_string()), false),
            ["-"] => (
                var("OLDPWD").ok_or_else(|| OasisError::Command("cd: OLDPWD not set".into()))?,
                true,
            ),
            _ => (String::new(), false),
        };
        let previous = env.cwd.clone();
        let output = if target.is_empty() {
            cmd.execute(args, env)?
        } else {
            cmd.execute(&[target.as_str()], env)?
        };
        if env.cwd != previous {
            self.set_variable("OLDPWD", &previous);
        }
        if announce {
            return Ok(CommandOutput::Text(env.cwd.clone()));
        }
        self.apply_status(Ok(output))
    }
}
