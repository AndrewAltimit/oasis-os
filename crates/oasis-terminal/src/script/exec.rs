//! The script executor: `run`, [`CommandRegistry::run_script_source`],
//! compound one-liners, and the tree walker behind them.

use oasis_types::error::{OasisError, Result};

use super::{ListOp, Node, Part, Stage, parse_script, split_statements};
use crate::cmd_helpers::error_text;
use crate::expander::{
    case_glob, expand_braces, expand_words, glob_match, resolve_path, split_case_alternatives,
};
use crate::interpreter::{CommandOutput, CommandRegistry, Environment};

/// Maximum iterations for a single `while` / `until` loop.
const MAX_LOOP_ITERATIONS: usize = 10_000;

/// Longest time a loop (with the loops inside it) may take.
const MAX_LOOP_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// Maximum text a single script / compound line collects before further
/// output is dropped (with one note).
const MAX_SCRIPT_OUTPUT: usize = 4 * 1024 * 1024;

/// Per-run execution state: collected outputs plus error formatting mode.
struct ExecCtx {
    outputs: Vec<CommandOutput>,
    /// Script-file mode reports errors as `error at line N: ...`; inline
    /// mode as `error: ...`.
    script: bool,
    /// Text bytes collected so far (see [`MAX_SCRIPT_OUTPUT`]).
    output_bytes: usize,
    /// The command-budget error has been reported.
    budget_reported: bool,
}

impl ExecCtx {
    fn new(script: bool) -> Self {
        Self {
            outputs: Vec::new(),
            script,
            output_bytes: 0,
            budget_reported: false,
        }
    }

    /// Collect one statement's output, up to [`MAX_SCRIPT_OUTPUT`].
    fn push(&mut self, output: CommandOutput) {
        if self.output_bytes > MAX_SCRIPT_OUTPUT {
            return;
        }
        self.output_bytes += crate::pipeline::output_to_text(&output).len();
        if self.output_bytes > MAX_SCRIPT_OUTPUT {
            self.outputs.push(CommandOutput::Text(format!(
                "warning: output truncated (over {} MiB)",
                MAX_SCRIPT_OUTPUT >> 20
            )));
            return;
        }
        self.outputs.push(output);
    }
}

/// Flatten command outputs into display lines (script-file mode).
fn outputs_to_lines(outputs: Vec<CommandOutput>, lines: &mut Vec<String>) {
    for output in outputs {
        match output {
            CommandOutput::Text(text) => lines.extend(text.lines().map(str::to_string)),
            CommandOutput::Table { headers, rows } => {
                lines.push(headers.join(" | "));
                lines.extend(rows.iter().map(|r| r.join(" | ")));
            },
            CommandOutput::Clear => lines.push("(clear)".to_string()),
            CommandOutput::None => {},
            CommandOutput::Multi(inner) => outputs_to_lines(inner, lines),
            CommandOutput::Status { output, .. } => outputs_to_lines(vec![*output], lines),
            CommandOutput::Signal(_) => {
                lines.push("(signal command skipped in script)".to_string());
            },
        }
    }
}

/// Puts back what a subshell changed.
type LeaveSubshell = Box<dyn FnOnce(&CommandRegistry, &mut Environment<'_>)>;

impl CommandRegistry {
    /// Built-in `run` implementation that executes scripts through the registry.
    pub(crate) fn execute_run(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let path = args
            .first()
            .copied()
            .ok_or_else(|| OasisError::Command("usage: run <path>".into()))?;

        let full_path = resolve_path(&env.cwd, path);

        let script_depth = self.script_depth.get();
        if script_depth >= crate::types::MAX_SCRIPT_DEPTH {
            return Err(OasisError::Command(
                format!(
                    "run {full_path}: maximum script nesting depth ({}) exceeded",
                    crate::types::MAX_SCRIPT_DEPTH
                )
                .into(),
            ));
        }

        if !env.vfs.exists(&full_path) {
            return Err(OasisError::Command(
                format!("script not found: {full_path}").into(),
            ));
        }

        let data = env.vfs.read(&full_path)?;
        let source = String::from_utf8_lossy(&data);
        let source = crate::heredoc::inline_heredocs(&source)?;
        let count = split_statements(&source).len();
        if count == 0 {
            return Ok(CommandOutput::Text("(empty script)".to_string()));
        }
        self.script_depth.set(script_depth + 1);
        // `$1..$n` are the arguments after the script path (as advertised
        // by `run <script> [args...]`; they used to be dropped).
        let lines = self.with_positional_args(&full_path, &args[1..], || {
            self.run_script_source(&source, env)
        });
        self.script_depth.set(script_depth);
        let lines = lines?;
        if lines.is_empty() {
            Ok(CommandOutput::Text(format!(
                "Script {full_path}: {count} commands executed."
            )))
        } else {
            Ok(CommandOutput::Text(lines.join("\n")))
        }
    }

    /// Run shell script source and return its output as display lines.
    ///
    /// Supports the full control-flow syntax. A syntax error aborts the
    /// whole script (`Err`); a failing command is reported as
    /// `error at line N: ...` and execution continues. Signals (skin swap,
    /// network, ...) are skipped with a note.
    pub fn run_script_source(
        &self,
        source: &str,
        env: &mut Environment<'_>,
    ) -> Result<Vec<String>> {
        let source = crate::heredoc::inline_heredocs(source)?;
        let nodes = parse_script(split_statements(&source))?;
        let mut ctx = ExecCtx::new(true);
        self.begin_top_level();
        let depth = self.exec_depth.get();
        self.exec_depth.set(depth + 1);
        self.subshells.set(self.subshells.get() + 1);
        self.run_nodes(&nodes, env, &mut ctx);
        self.subshells.set(self.subshells.get() - 1);
        self.exec_depth.set(depth);
        self.clear_loop_flags();
        self.return_flag.set(false);
        self.exit_flag.set(false);

        let mut lines = Vec::new();
        outputs_to_lines(ctx.outputs, &mut lines);
        Ok(lines)
    }

    /// Run script text in the current shell (`source`): unlike
    /// [`run_script_source`](Self::run_script_source) its output keeps its
    /// structure and signals reach the host.
    pub(crate) fn execute_source_text(
        &self,
        source: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let source = crate::heredoc::inline_heredocs(source)?;
        let nodes = parse_script(split_statements(&source))?;
        let mut ctx = ExecCtx::new(true);
        self.set_status(0);
        self.run_nodes(&nodes, env, &mut ctx);
        self.return_flag.set(false);
        Ok(crate::executor::merge_outputs(ctx.outputs))
    }

    /// Execute an interactive line containing compound commands.
    ///
    /// Syntax errors are returned as `Err`; runtime errors of individual
    /// commands are reported inline (`error: ...`) and execution continues,
    /// matching the chain executor's behaviour for multi-command lines.
    pub(crate) fn execute_compound(
        &self,
        line: &str,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let line = crate::heredoc::inline_heredocs(line)?;
        let nodes = parse_script(split_statements(&line))?;
        let mut ctx = ExecCtx::new(false);
        self.run_nodes(&nodes, env, &mut ctx);
        Ok(crate::executor::merge_outputs(ctx.outputs))
    }

    fn clear_loop_flags(&self) {
        self.break_flag.set(false);
        self.continue_flag.set(false);
    }

    fn run_nodes(&self, nodes: &[Node], env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        for node in nodes {
            if self.unwinding() || self.break_flag.get() || self.continue_flag.get() {
                return;
            }
            if self.over_budget() {
                // Report the exhausted budget once, then unwind.
                if !ctx.budget_reported {
                    ctx.budget_reported = true;
                    let e = self.charge_command().err();
                    if let Some(e) = e {
                        self.report_error(&e, 0, ctx);
                    }
                }
                return;
            }
            self.run_node(node, env, ctx);
        }
    }

    /// Record a failed statement: exit status 1 and an inline error line
    /// (`error at line N: ...` in script files, `error: ...` inline).
    fn report_error(&self, e: &OasisError, line: usize, ctx: &mut ExecCtx) {
        self.last_exit_code.set(1);
        self.set_variable("?", "1");
        let msg = if ctx.script && line > 0 {
            format!("error at line {line}: {}", error_text(e))
        } else {
            format!("error: {}", error_text(e))
        };
        if let Some(out) = self.emit_error(msg) {
            ctx.push(out);
        }
    }

    /// Whether `return` or `exit` is unwinding to its function or script.
    pub(crate) fn unwinding(&self) -> bool {
        self.return_flag.get() || self.exit_flag.get()
    }

    /// The output showing error `msg`: `None` when an enclosing `2>` or
    /// pipe collects the errors (see [`with_error_sink`]).
    ///
    /// [`with_error_sink`]: Self::with_error_sink
    pub(crate) fn emit_error(&self, msg: String) -> Option<CommandOutput> {
        match &mut *self.error_sink.borrow_mut() {
            Some(sink) => {
                if !sink.is_empty() {
                    sink.push('\n');
                }
                sink.push_str(&msg);
                None
            },
            None => Some(CommandOutput::Text(msg)),
        }
    }

    /// Run `f` with the errors its commands report collected (instead of
    /// shown among their output) and return them, one per line.
    #[inline(never)]
    pub(crate) fn with_error_sink<R>(&self, f: impl FnOnce() -> R) -> (R, String) {
        let outer = self.error_sink.replace(Some(String::new()));
        let result = f();
        let errors = self.error_sink.replace(outer).unwrap_or_default();
        (result, errors)
    }

    fn run_node(&self, node: &Node, env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        if let Node::Simple { text, line } = node {
            match self.execute_chain(text, env) {
                Ok(CommandOutput::None) => {},
                Ok(output) => ctx.push(output),
                Err(e) => self.report_error(&e, *line, ctx),
            }
            return;
        }
        // A block recurses on the host stack like a nested `execute`, so it
        // counts against the same nesting limit.
        let depth = self.exec_depth.get();
        if depth >= crate::types::MAX_EXEC_DEPTH {
            let e = OasisError::Command(
                format!(
                    "maximum nesting depth ({}) exceeded",
                    crate::types::MAX_EXEC_DEPTH
                )
                .into(),
            );
            return self.report_error(&e, 0, ctx);
        }
        self.exec_depth.set(depth + 1);
        self.run_block(node, env, ctx);
        self.exec_depth.set(depth);
    }

    /// Run an `if` / loop / `case` node (see [`run_node`](Self::run_node)).
    fn run_block(&self, node: &Node, env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        match node {
            Node::Simple { .. } => {},
            Node::If {
                branches,
                else_body,
            } => {
                for (cond, body) in branches {
                    if self.eval_condition(cond, env, ctx) {
                        self.run_nodes(body, env, ctx);
                        return;
                    }
                }
                match else_body {
                    Some(body) => self.run_nodes(body, env, ctx),
                    // No branch ran: the `if` itself succeeds.
                    None => self.set_status(0),
                }
            },
            Node::Loop { .. } | Node::For { .. } => self.run_loop(node, env, ctx),
            Node::Case { word, arms } => {
                let value = match self.expand_case_word(word, env) {
                    Ok(value) => value,
                    Err(e) => return self.report_error(&e, 0, ctx),
                };
                // No matching arm (or an empty one) exits 0.
                self.set_status(0);
                for (pattern, body) in arms {
                    match self.case_arm_matches(&value, pattern, env) {
                        Ok(true) => {
                            self.run_nodes(body, env, ctx);
                            break;
                        },
                        Ok(false) => {},
                        Err(e) => return self.report_error(&e, 0, ctx),
                    }
                }
            },
            Node::Group(nodes) => self.run_nodes(nodes, env, ctx),
            Node::Subshell(nodes) => self.run_subshell(nodes, env, ctx),
            Node::List(parts) => self.run_list(parts, env, ctx),
        }
    }

    /// `while`, `until` and `for`. The outermost loop also bounds the time
    /// of everything in it: the shell runs on the host's UI thread.
    #[inline(never)]
    fn run_loop(&self, node: &Node, env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        let outermost = self.loop_start.get().is_none();
        if outermost {
            self.loop_start.set(Some(web_time::Instant::now()));
        }
        self.run_loop_inner(node, env, ctx);
        if outermost {
            if self.loops_overran() {
                ctx.push(CommandOutput::Text(format!(
                    "warning: loop terminated after {} seconds (limit reached)",
                    MAX_LOOP_TIME.as_secs()
                )));
            }
            self.loop_start.set(None);
        }
    }

    /// Whether the outermost running loop has used up its time.
    fn loops_overran(&self) -> bool {
        self.loop_start
            .get()
            .is_some_and(|start| start.elapsed() > MAX_LOOP_TIME)
    }

    #[inline(always)]
    fn run_loop_inner(&self, node: &Node, env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        match node {
            Node::Loop { cond, until, body } => {
                let mut iterations = 0;
                // A loop whose body never runs exits 0, not with the
                // status of its final (failed) condition.
                let mut body_status = 0;
                loop {
                    if self.over_budget() || self.loops_overran() {
                        break;
                    }
                    if iterations >= MAX_LOOP_ITERATIONS {
                        ctx.push(CommandOutput::Text(format!(
                            "warning: loop terminated after {MAX_LOOP_ITERATIONS} \
                             iterations (limit reached)"
                        )));
                        break;
                    }
                    iterations += 1;
                    if self.eval_condition(cond, env, ctx) == *until {
                        break;
                    }
                    let stop = self.run_loop_body(body, env, ctx);
                    body_status = self.last_exit_code.get();
                    if stop {
                        break;
                    }
                }
                if !self.unwinding() {
                    self.set_status(body_status);
                }
            },
            Node::For { var, words, body } => {
                let words = match self.expand_words(words, env) {
                    Ok(words) => words,
                    Err(e) => return self.report_error(&e, 0, ctx),
                };
                // Zero iterations exit 0; otherwise the last body command's.
                self.set_status(0);
                for word in words {
                    if let Err(e) = self.assign_variable(var, &word) {
                        return self.report_error(&e, 0, ctx);
                    }
                    if self.over_budget()
                        || self.loops_overran()
                        || self.run_loop_body(body, env, ctx)
                    {
                        break;
                    }
                }
            },
            _ => {},
        }
    }

    /// Whether `value` matches one of the `|` alternatives of a `case` arm
    /// pattern. Each alternative is expanded like a word (quotes removed,
    /// `$VAR` / `$(...)` substituted, no globbing); its quoted parts match
    /// literally, unquoted `*` / `?` / `[...]` as globs.
    fn case_arm_matches(
        &self,
        value: &str,
        pattern: &str,
        env: &mut Environment<'_>,
    ) -> Result<bool> {
        for alt in split_case_alternatives(pattern) {
            let words = self.expand_words_of(alt, env)?;
            if glob_match(&case_glob(&words), value) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `( LIST )`: what it changes in the shell ends with it.
    fn run_subshell(&self, nodes: &[Node], env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        self.in_subshell(env, |env| self.run_nodes(nodes, env, ctx));
    }

    /// Run `f` as `( ... )` and `$( ... )` run: the variables, functions,
    /// aliases and working directory it changes are restored, and an
    /// `exit`, `return` or `break` in it ends there. Its status stays.
    pub(crate) fn in_subshell<R>(
        &self,
        env: &mut Environment<'_>,
        f: impl FnOnce(&mut Environment<'_>) -> R,
    ) -> R {
        let restore = self.enter_subshell(env);
        let result = f(env);
        restore(self, env);
        result
    }

    /// Start a subshell; what is returned ends it. (Apart, and boxed: the
    /// frame of [`in_subshell`](Self::in_subshell) recurses through
    /// `$(...)`, on a small stack on the PSP.)
    #[inline(never)]
    fn enter_subshell(&self, env: &Environment<'_>) -> LeaveSubshell {
        let cwd = env.cwd.clone();
        let variables = self.variables.borrow().clone();
        let aliases = self.aliases.borrow().clone();
        let functions = self.functions.borrow().clone();
        let scopes = self.local_scopes.borrow().clone();
        self.subshells.set(self.subshells.get() + 1);
        Box::new(move |reg, env| {
            reg.subshells.set(reg.subshells.get() - 1);
            reg.exit_flag.set(false);
            reg.return_flag.set(false);
            reg.clear_loop_flags();
            *reg.variables.borrow_mut() = variables;
            *reg.aliases.borrow_mut() = aliases;
            *reg.functions.borrow_mut() = functions;
            *reg.local_scopes.borrow_mut() = scopes;
            env.cwd = cwd;
            reg.set_status(reg.last_exit_code.get());
        })
    }

    /// Run the pipelines of a [`Node::List`], honouring `&&` / `||`.
    #[inline(never)]
    fn run_list(&self, parts: &[Part], env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        let mut start = 0;
        while start < parts.len() {
            let stages = parts[start + 1..]
                .iter()
                .take_while(|p| p.op == ListOp::Pipe)
                .count()
                + 1;
            let run = match parts[start].op {
                ListOp::And => self.last_exit_code.get() == 0,
                ListOp::Or => self.last_exit_code.get() != 0,
                ListOp::Start | ListOp::Pipe => true,
            };
            if run {
                self.run_stages(&parts[start..start + stages], env, ctx);
                if self.unwinding() || self.break_flag.get() || self.continue_flag.get() {
                    return;
                }
            }
            start += stages;
        }
    }

    /// Run one pipeline: each stage reads the previous one's output.
    #[inline(never)]
    fn run_stages(&self, stages: &[Part], env: &mut Environment<'_>, ctx: &mut ExecCtx) {
        let last = stages.len() - 1;
        // What the first stage leaves of the stdin around the pipeline.
        let mut outer = None;
        for (n, part) in stages.iter().enumerate() {
            let is_last = n == last;
            match &part.stage {
                Stage::Compound { node, redirections } if last == 0 && redirections.is_empty() => {
                    self.run_node(node, env, ctx);
                    outer = env.stdin.take();
                },
                stage => {
                    let run = |env: &mut Environment<'_>| match stage {
                        Stage::Text(text) => self.execute_chain(text, env),
                        Stage::Compound { node, redirections } => {
                            self.run_captured(node, redirections, ctx.script, env)
                        },
                    };
                    // Errors of the stages before the last are shown, not
                    // piped.
                    let (result, errors) = if is_last {
                        (run(env), String::new())
                    } else {
                        self.with_error_sink(|| self.in_subshell(env, run))
                    };
                    let rest = env.stdin.take();
                    if n == 0 {
                        outer = rest;
                    }
                    if !errors.is_empty()
                        && let Some(out) = self.emit_error(errors)
                    {
                        ctx.push(out);
                    }
                    let output = match result {
                        Ok(output) => output,
                        Err(e) => {
                            self.report_error(&e, part.line, ctx);
                            CommandOutput::None
                        },
                    };
                    if is_last {
                        if !matches!(output, CommandOutput::None) {
                            ctx.push(output);
                        }
                    } else {
                        env.stdin = Some(crate::pipeline::capture_text(&output));
                    }
                },
            }
        }
        env.stdin = outer;
        if stages[0].negate {
            self.set_status(i32::from(self.last_exit_code.get() == 0));
        }
    }

    /// Run a compound command collecting its output, with the redirections
    /// written after it applied.
    #[inline(never)]
    fn run_captured(
        &self,
        node: &Node,
        redirections: &str,
        script: bool,
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let run = |env: &mut Environment<'_>| {
            let mut inner = ExecCtx::new(script);
            self.run_node(node, env, &mut inner);
            Ok(crate::executor::merge_outputs(inner.outputs))
        };
        if redirections.is_empty() {
            return run(env);
        }
        let (rest, parsed) = crate::pipeline::parse_redirect(redirections);
        if !rest.trim().is_empty() {
            return Err(OasisError::Command(
                format!(
                    "syntax error: unexpected '{}' after a compound command",
                    rest.trim()
                )
                .into(),
            ));
        }
        self.run_with_redirections(&parsed, env, run)
    }

    /// Run one loop iteration. Returns `true` when the loop must stop
    /// (`break` or `return`).
    fn run_loop_body(&self, body: &[Node], env: &mut Environment<'_>, ctx: &mut ExecCtx) -> bool {
        self.run_nodes(body, env, ctx);
        self.continue_flag.set(false);
        if self.break_flag.get() {
            self.break_flag.set(false);
            return true;
        }
        self.unwinding()
    }

    /// Expand a word list the way the shell expands command arguments:
    /// `$(...)`, variables, quote removal, braces and globs.
    fn expand_words(&self, words: &str, env: &mut Environment<'_>) -> Result<Vec<String>> {
        let words = self.expand_words_of(&expand_braces(words), env)?;
        Ok(expand_words(words, env.vfs, &env.cwd))
    }

    /// Evaluate a condition list for `if` / `elif` / `while` / `until`.
    ///
    /// The statements run like any others (their output is shown); the
    /// exit status of the last one decides: 0 is true. `! cmd` negates,
    /// `a && b` / `a || b` combine, as everywhere else.
    fn eval_condition(&self, cond: &[Node], env: &mut Environment<'_>, ctx: &mut ExecCtx) -> bool {
        self.run_nodes(cond, env, ctx);
        self.last_exit_code.get() == 0
    }
}
