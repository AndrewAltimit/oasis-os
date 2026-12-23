//! Builtins that change how the shell itself runs: `source`, `read`,
//! `shift`, `exit`, `eval`, `command`, `export`, `time` and `watch`.

use oasis_types::error::{OasisError, Result};

use crate::builtins::builtin;
use crate::expander::resolve_path;
use crate::interpreter::{CommandOutput, CommandRegistry, Environment};
use crate::registry::is_var_name;

fn error(msg: impl Into<String>) -> OasisError {
    OasisError::Command(msg.into().into())
}

impl CommandRegistry {
    /// `source FILE [ARGS...]` / `. FILE`: run a script in this shell, so
    /// its variables, aliases, functions and `cd`s stay.
    #[inline(never)]
    pub(crate) fn execute_source(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        let [file, rest @ ..] = args else {
            return Err(error("usage: source <file> [args...]"));
        };
        let path = resolve_path(&env.cwd, file);
        let data = env.vfs.read(&path)?;
        let text = String::from_utf8_lossy(&data).into_owned();
        let depth = self.script_depth.get();
        if depth >= crate::types::MAX_SCRIPT_DEPTH {
            return Err(error(format!(
                "source {path}: maximum script nesting depth ({}) exceeded",
                crate::types::MAX_SCRIPT_DEPTH
            )));
        }
        self.script_depth.set(depth + 1);
        let result = if rest.is_empty() {
            self.execute_source_text(&text, env)
        } else {
            self.with_positional_args(&path, rest, || self.execute_source_text(&text, env))
        };
        self.script_depth.set(depth);
        result
    }

    /// `eval WORDS...`: run the words, joined, as a command line.
    pub(crate) fn execute_eval(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        self.execute_nested(&args.join(" "), env)
    }

    /// `read [-r] [VAR...]`: take one line of the piped or redirected
    /// input and split it at blanks, or the characters of `$IFS`, into the
    /// variables (the last gets the rest; default `REPLY`). Without `-r` a
    /// backslash makes the next character plain. Fails at the end of the
    /// input.
    pub(crate) fn execute_read(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        const USAGE: &str = "read [-r] [VAR...]";
        let spec = crate::cmd_helpers::FlagSpec::switches("r");
        let flags = crate::cmd_helpers::parse_flags(args, &spec, USAGE)?;
        let names = &flags.positional[..];
        if let Some(bad) = names.iter().find(|n| !is_var_name(n)) {
            return Err(error(format!("read: invalid variable name: {bad}")));
        }
        let Some(input) = env.stdin.as_mut() else {
            return Err(error(
                "read: no input (use 'cmd | while read VAR; do ...; done' or 'read VAR < file')",
            ));
        };
        let at_end = input.is_empty();
        let end = input.find('\n').unwrap_or(input.len());
        let line = input[..end].trim_end_matches('\r').to_string();
        input.drain(..(end + 1).min(input.len()));
        // Each character and whether a backslash made it plain.
        let mut chars: Vec<(char, bool)> = Vec::with_capacity(line.len());
        let mut rest = line.chars();
        while let Some(c) = rest.next() {
            if c == '\\' && !flags.has('r') {
                chars.extend(rest.next().map(|c| (c, true)));
            } else {
                chars.push((c, false));
            }
        }
        if names.is_empty() {
            self.assign_variable("REPLY", &chars.iter().map(|c| c.0).collect::<String>())?;
        }
        let ifs = self.get_variable("IFS").unwrap_or(" \t\n".to_string());
        for (name, field) in names.iter().zip(split_read(&chars, &ifs, names.len())) {
            self.assign_variable(name, &field)?;
        }
        Ok(CommandOutput::status(
            i32::from(at_end),
            CommandOutput::None,
        ))
    }

    /// `shift [N]`: drop the first N positional parameters.
    pub(crate) fn execute_shift(&self, args: &[&str]) -> Result<CommandOutput> {
        let n: usize = match args {
            [] => 1,
            [n] => n
                .parse()
                .map_err(|_| error(format!("shift: {n}: not a number")))?,
            _ => return Err(error("usage: shift [N]")),
        };
        let params = self.positional_params();
        if n > params.len() {
            return Ok(CommandOutput::status(1, CommandOutput::None));
        }
        self.set_positional(&params[n..]);
        Ok(CommandOutput::None)
    }

    /// Replace `$1`..`$n` and `$#`.
    pub(crate) fn set_positional<S: AsRef<str>>(&self, params: &[S]) {
        for i in params.len()..self.positional_params().len() {
            self.unset_variable(&(i + 1).to_string());
        }
        for (i, p) in params.iter().enumerate() {
            self.set_variable(&(i + 1).to_string(), p.as_ref());
        }
        self.set_variable("#", &params.len().to_string());
    }

    /// `exit [CODE]`: end the script or subshell.
    pub(crate) fn execute_exit(&self, args: &[&str]) -> Result<CommandOutput> {
        let code: i32 = match args.first() {
            Some(s) => crate::builtins::exit_status(s)
                .ok_or_else(|| error(format!("exit: {s}: not a number")))?,
            None => self.previous_status(),
        };
        if self.subshells.get() == 0 && self.script_depth.get() == 0 {
            return Err(error(
                "exit: only ends scripts and subshells; close the window to leave the terminal",
            ));
        }
        self.set_status(code);
        self.exit_flag.set(true);
        Ok(CommandOutput::status(code, CommandOutput::None))
    }

    /// `export NAME[=VALUE]...`: assign. There is one set of variables and
    /// commands see all of it, so exporting changes nothing else.
    pub(crate) fn execute_export(&self, args: &[&str]) -> Result<CommandOutput> {
        if args.is_empty() || args == ["-p"] {
            return self.execute_env();
        }
        for arg in args {
            match arg.split_once('=') {
                Some((name, value)) => self.assign_variable(name, value)?,
                None if is_var_name(arg) => {},
                None => return Err(error(format!("export: invalid variable name: {arg}"))),
            }
        }
        Ok(CommandOutput::None)
    }

    /// `command [-v|-V] NAME [ARGS...]`: run NAME ignoring functions, or
    /// say what it is.
    pub(crate) fn execute_command(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        match args {
            ["-V", names @ ..] if !names.is_empty() => self.execute_which(names),
            ["-v", names @ ..] if !names.is_empty() => {
                let known: Vec<&str> = names
                    .iter()
                    .copied()
                    .filter(|n| self.is_known(&n.to_ascii_lowercase()))
                    .collect();
                let code = i32::from(known.len() < names.len());
                let output = if known.is_empty() {
                    CommandOutput::None
                } else {
                    CommandOutput::Text(known.join("\n"))
                };
                Ok(CommandOutput::status(code, output))
            },
            [flag, ..] if flag.starts_with('-') => Err(error("usage: command [-v|-V] <name> ...")),
            [] => Ok(CommandOutput::None),
            _ => {
                let words: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
                self.run_words(&words, env)
            },
        }
    }

    /// Whether `name` (lower case) is something the shell can run.
    pub(crate) fn is_known(&self, name: &str) -> bool {
        self.has_help(name)
            || self.functions.borrow().contains_key(name)
            || self.aliases.borrow().contains_key(name)
    }

    /// Whether `name` (lower case) is a builtin or registered command.
    pub(crate) fn has_help(&self, name: &str) -> bool {
        builtin(name).is_some() || self.commands.contains_key(name)
    }

    /// `time COMMAND`: run it and report how long it took.
    #[inline(never)]
    pub(crate) fn execute_time(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        if args.is_empty() {
            return Err(error("usage: time <command> [args...]"));
        }
        let words: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let start = web_time::Instant::now();
        let output = self.run_words(&words, env)?;
        let secs = start.elapsed().as_secs_f64();
        let report = format!("real\t{}m{:.3}s", (secs / 60.0) as u64, secs % 60.0);
        // The report is about the command, not part of its output.
        let report = self.emit_error(report);
        Ok(crate::executor::merge_outputs(
            std::iter::once(output).chain(report).collect(),
        ))
    }

    /// `watch COMMAND`: the shell cannot redraw over time, so run it once
    /// under a heading that says so.
    #[inline(never)]
    pub(crate) fn execute_watch(
        &self,
        args: &[&str],
        env: &mut Environment<'_>,
    ) -> Result<CommandOutput> {
        if args.is_empty() {
            return Err(error("usage: watch <command> [args...]"));
        }
        let words: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let output = self.run_words(&words, env)?;
        let heading = CommandOutput::Text(format!("Once: {}\n", args.join(" ")));
        Ok(crate::executor::merge_outputs(vec![heading, output]))
    }

    /// `set` with arguments that are not assignments: `set -- a b` replaces
    /// the positional parameters.
    pub(crate) fn execute_set_options(&self, args: &[&str]) -> Option<Result<CommandOutput>> {
        match args {
            ["--", params @ ..] => {
                self.set_positional(params);
                Some(Ok(CommandOutput::None))
            },
            [flag, ..] if flag.starts_with(['-', '+']) => {
                Some(Err(error(format!("set: option '{flag}' is not supported"))))
            },
            _ => None,
        }
    }

    /// `help TOPIC` for a topic that is no command: a category, or a word
    /// to look for in the descriptions.
    pub(crate) fn help_search(&self, topic: &str) -> Option<String> {
        let topic = topic.to_lowercase();
        let mut found: Vec<(&str, &str)> = crate::builtins::BUILTINS
            .iter()
            .map(|b| (b.name, b.description))
            .chain(self.commands.values().map(|c| (c.name(), c.description())))
            .filter(|(name, desc)| name.contains(&topic) || desc.to_lowercase().contains(&topic))
            .collect();
        if topic.len() < 2 || found.is_empty() {
            return None;
        }
        found.sort_unstable();
        let mut out = format!("No command '{topic}'. Commands that mention it:\n");
        for (name, desc) in found {
            out.push_str(&format!("  {name:12} {desc}\n"));
        }
        Some(out.trim_end().to_string())
    }
}

/// Split the characters `read` got into `count` fields at the characters of
/// `ifs`: runs of blanks among them count as one separator, any other
/// separates by itself. The last field is the rest of the line.
fn split_read(chars: &[(char, bool)], ifs: &str, count: usize) -> Vec<String> {
    let blank = |&(c, plain): &(char, bool)| !plain && c.is_whitespace() && ifs.contains(c);
    let separator = |&(c, plain): &(char, bool)| !plain && ifs.contains(c);
    let end = chars.iter().rposition(|c| !blank(c)).map_or(0, |i| i + 1);
    let skip_blanks = |mut at: usize| {
        while at < end && blank(&chars[at]) {
            at += 1;
        }
        at
    };
    // The separator at `at` and the blanks around it.
    let skip_separator = |at: usize| {
        let at = skip_blanks(at);
        if at < end && separator(&chars[at]) {
            skip_blanks(at + 1)
        } else {
            at
        }
    };
    let mut at = skip_blanks(0);
    (1..=count)
        .map(|n| {
            let stop = (at..end).find(|&i| separator(&chars[i])).unwrap_or(end);
            // The rest of the line, unless only one separator ends it.
            let to = if n == count && skip_separator(stop) < end {
                end
            } else {
                stop
            };
            let field = chars[at..to].iter().map(|c| c.0).collect();
            at = skip_separator(to);
            field
        })
        .collect()
}

/// What the shell understands besides commands, for `help syntax`.
pub(crate) const SYNTAX_HELP: &str = "\
Shell syntax

  a; b    a && b    a || b    ! a      lists; b if a succeeds / fails; negate
  a | b                                a's output is b's input
  > f   >> f   < f   2> f   2>&1       redirect output, input, errors
  <<EOF ... EOF     <<< word           text as input
  'text'   \"$X text\"   \\c             literal; expands $; one literal character
  X=1   X+=2   export X=1   $X  ${X}   variables ($? status, $1 $@ $# arguments)
  ${X:-w} ${X:=w} ${X:+w} ${X:?w}      if unset: use, assign; if set: use; fail
  ${#X} ${X#p} ${X%p} ${X/p/w} ${X:1:3} ${X^^}   length, strip, replace, slice, case
  $(cmd)   $((X * 2 + 1))              output of a command, arithmetic
  *.txt  a?  [a-c]*  {a,b}  {1..5}     file patterns, alternatives, ranges
  if a; then b; elif c; then d; else e; fi
  for x in 1 2 3; do ...; done         while a; do ...; done    until a; do ...; done
  case $x in a|b) ...;; *) ...;; esac  [[ $x == a* && -f $y ]]
  cmd | while read line; do ...; done
  f() { echo $1; }   ( cd /tmp; ls )   { a; b; } > f
  cmd &    jobs  fg  kill %1           background jobs
  !!  !$  !text                        previous line, its last word, last 'text...'";
