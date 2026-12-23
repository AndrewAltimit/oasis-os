# Adding Terminal Commands

This guide explains how to add new commands to the OASIS_OS terminal interpreter.

---

## Command Architecture

Commands implement the `Command` trait defined in `crates/oasis-terminal/src/types.rs`. The `CommandRegistry` holds all registered commands and dispatches execution by name. Commands receive parsed arguments and a mutable `Environment` providing access to the VFS, platform services, and piped input.

---

## The Command Trait

```rust
pub trait Command {
    /// The command name (what the user types).
    fn name(&self) -> &str;

    /// One-line description for `help`.
    fn description(&self) -> &str;

    /// Usage string (e.g. "ls [path]").
    fn usage(&self) -> &str;

    /// Command category for grouping in `help` output.
    /// Default: "general". Common categories: core, file, system, dev,
    /// fun, security, text, audio, network, skin, ui, plugin, doc.
    fn category(&self) -> &str { "general" }

    /// Execute the command with the given arguments and environment.
    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput>;
}
```

Source: `crates/oasis-terminal/src/types.rs`

---

## CommandOutput Variants

Commands return a `CommandOutput` enum:

| Variant | Description |
|---------|-------------|
| `Text(String)` | Plain text output (most common) |
| `Table { headers, rows }` | Tabular data with header row and data rows |
| `None` | No visible output |
| `Clear` | Signal to clear the terminal buffer |
| `Signal(CommandSignal)` | A signal to the app layer (see below) |
| `Multi(Vec<CommandOutput>)` | Multiple outputs from chained commands |
| `Status { code, output }` | `output` plus an explicit exit status; build it with `CommandOutput::status(code, output)`. Use it to fail (non-zero `code`) while still printing (`diff` prints the differences and exits 1), or to answer a condition silently (`test` returns `status(1, None)` for false). The executor records the code for `&&` / `\|\|` / `$?` / `if` and unwraps it, so hosts never see it. Returning `Err` is still the normal way to fail with an error message (status 1). |

`CommandSignal` variants (intercepted by the app layer to trigger system-level actions):

| Signal | Description |
|--------|-------------|
| `ListenToggle { port }` | Start/stop remote terminal |
| `RemoteConnect { address, port, psk }` | Connect to remote host |
| `SkinSwap { name }` | Swap the active skin |
| `FtpToggle { port, password }` | Start/stop FTP server (optional password auth) |
| `BrowserSandbox { enable }` | Toggle browser sandbox mode |
| `McpToggle { start, port, token }` | Start/stop the optional MCP control server |
| `SdiInspect { name }` | Describe the host's SDI scene (`sdi list` / `sdi get`); hosts resolve it with `terminal_sdi::inspect_sdi` |

Use `Text` for most commands. If the command talks to the host through a
VFS request/status file, take the path (and, where one exists, the typed
request such as `MediaRequest`) from `oasis_types::ipc` instead of a string
literal. Convenience constructors like `CommandOutput::listen_toggle(port)` and `CommandOutput::skin_swap(name)` are provided for creating signal variants.

---

## The Environment Struct

```rust
pub struct Environment<'a> {
    pub cwd: String,                          // current working directory
    pub vfs: &'a mut dyn Vfs,                 // virtual file system
    pub power: Option<&'a dyn PowerService>,  // battery/CPU queries
    pub time: Option<&'a dyn TimeService>,    // clock/uptime queries
    pub usb: Option<&'a dyn UsbService>,      // USB status
    pub network: Option<&'a dyn NetworkService>, // WiFi status
    pub tls: Option<&'a dyn TlsProvider>,     // TLS for HTTPS
    pub stdin: Option<String>,                // piped input from previous command
    pub stderr: String,                       // accumulated error output
}
```

Commands read files and directories through `env.vfs`. Platform services (`power`, `time`, `usb`, `network`) are `Option` because not every backend provides them.

---

## Tutorial: Add a Custom Command

The result is a command `words`: `words notes.txt` prints the number of words,
lines and bytes of a file, and `echo a b c | words` counts its input.

### Step 1: Create the Command Struct

Create `crates/oasis-terminal/src/my_commands.rs`:

```rust
use oasis_types::error::{OasisError, Result};
use crate::types::{Command, CommandOutput, Environment};

struct WordsCmd;

impl Command for WordsCmd {
    fn name(&self) -> &str { "words" }
    fn description(&self) -> &str { "Count words in a file" }
    fn usage(&self) -> &str { "words <path>" }
    fn category(&self) -> &str { "text" }

    fn execute(&self, args: &[&str], env: &mut Environment<'_>) -> Result<CommandOutput> {
        // Handle piped input.
        if let Some(ref input) = env.stdin {
            let count = input.split_whitespace().count();
            return Ok(CommandOutput::Text(format!("{count} words")));
        }

        // Require a file path argument.
        let path = args
            .first()
            .copied()
            .ok_or_else(|| OasisError::Command("usage: words <path>".into()))?;

        // Resolve relative paths (and `.` / `..`) against cwd.
        let full_path = crate::resolve_path(&env.cwd, path);

        let data = env.vfs.read(&full_path)?;
        let text = String::from_utf8_lossy(&data);
        let words = text.split_whitespace().count();
        let lines = text.lines().count();
        let bytes = data.len();

        Ok(CommandOutput::Text(format!(
            "{lines} lines, {words} words, {bytes} bytes"
        )))
    }
}
```

### Step 2: Create a Registration Function

Each command module exports a `register_*` function. Add to the same file:

```rust
pub fn register_my_commands(reg: &mut crate::CommandRegistry) {
    reg.register(Box::new(WordsCmd));
}
```

For small commands the `define_command!` / `register_commands!` macros
(`command_macro.rs`) can write the struct, the `Command` impl and the
registration function instead. The arguments are the struct's name, then the
command's name, description, usage and category; the body returns
`Result<CommandOutput>`. In another crate write `oasis_terminal::` for
`crate::`:

```rust
crate::define_command!(
    GreetCmd, "greet", "Say hello", "greet [name]", "fun",
    |args, _env| {
        let name = args.first().copied().unwrap_or("you");
        Ok(CommandOutput::Text(format!("Hello, {name}!")))
    }
);
crate::register_commands!(register_greet_commands, [GreetCmd]);
```

### Step 3: Wire It Into the Module System

Add your module to `crates/oasis-terminal/src/lib.rs` (command modules are
private; only their `register_*` function is part of the crate API):

```rust
mod my_commands;
pub use my_commands::register_my_commands;
```

Then call it from `crates/oasis-terminal/src/commands.rs` in `register_builtins()`:

```rust
pub fn register_builtins(reg: &mut CommandRegistry) {
    // ... existing registrations ...
    crate::register_my_commands(reg);
}
```

### Step 4: Try It

```bash
cargo run -p oasis-app       # without ffmpeg: --no-default-features --features javascript,video-decode
```

Press F1 for the terminal and type `echo one two | words`, then `help words`.

### Step 5: Document It

Add the command to the table of its category in
[terminal-commands.md](terminal-commands.md) and raise the counts in
`CLAUDE.md`. `cargo test -p oasis-apps --test command_catalogue` fails until
both match.

---

## Existing Command Modules

Commands are organized into modules by category:

| Module | Category | Examples |
|--------|----------|----------|
| `commands.rs` | - | `register_builtins` (registers every module below) |
| `core_commands.rs` | core | ls, cd, pwd, cat, mkdir, rm, cp, mv, find |
| `text_commands/` | text | grep, sort, head, tail, cut, tr, tee, diff |
| `file_commands.rs` | file | write, append, tree, du, stat, xxd, checksum |
| `system_commands.rs` | system | uptime, hostname, whoami, df, date, sleep |
| `dev_commands/` | dev | base64, json, uuid, seq, expr, test, `[` |
| `fun_commands.rs` | fun | cal, fortune, banner, matrix, yes |
| `security_commands.rs` | security | chmod, chown, passwd, audit |
| `doc_commands.rs` | doc | man, tutorial, motd |
| `audio_commands.rs` | audio | music (play/pause/next/vol/repeat/shuffle via `/var/audio/request`) |
| `network_commands.rs` | network | wifi, ping, http |
| `ui_commands.rs` | ui | wm, sdi, theme, notify, screenshot, open |
| `radio_commands.rs` | audio | radio |
| `platform_commands.rs` | system | power, clock, memory, usb |
| `remote_commands.rs` | network | listen, remote, hosts |
| `script/` | core | `if`/`while`/`until`/`for`/`case` parser + `run` (shell syntax, not commands) |
| `builtins.rs` / `jobs/` / `script/` | - | the 33 shell builtins (`BUILTINS` in `builtins.rs`: help, which, set, alias, run, function, read, export, jobs, ...) |

Additional commands (agent, browser, plugin, script, skin, transfer, update) are registered by `oasis-core`, `tv` by `oasis-apps` and `mcp-server` (feature `mcp`) by `oasis-app`; `oasis-terminal` must not depend on the UI / skin stack, so a command that needs `oasis-skin` (like `skin`, in `oasis-core/src/terminal/skin_commands.rs`) belongs there.

### Shell builtins

Commands that need the registry's own state (variables, aliases, history,
functions, jobs) are shell builtins rather than `Command` impls. They live
in one table, `BUILTINS` in `crates/oasis-terminal/src/builtins.rs`: a
`BuiltinSpec { name, category, usage, description, run }` per builtin. The
executor dispatches from it before the command map, and `help`, `which`
and tab completion read it, so adding a builtin is one table entry plus
its `CommandRegistry` method. Builtins always win: registering a command
with a builtin's name has no effect.

### Conventions

- Wrong usage returns `Err(OasisError::Command("usage: <usage line>"))`
  (`require_args` / `require_args_exact` in `cmd_helpers.rs` build it);
  any other failure is an `Err` too, never `Ok(Text("error: ..."))`. The
  executor turns an `Err` into exit status 1 (`$?`, `&&` / `||`, `!`,
  `if`, `while`); return `CommandOutput::status(code, output)` for a
  non-zero status that still prints something.
- Parse options with `parse_flags` (`cmd_helpers.rs`, re-exported as
  `oasis_terminal::parse_flags`) rather than matching `args` by hand, so
  every command accepts combined short options (`-la`), attached or
  separate values (`-n5`, `-n 5`), `--` and options after operands, and
  rejects an unknown option with the usage line instead of treating it as
  a file name:

  ```rust
  use oasis_terminal::{FlagSpec, parse_flags};

  const USAGE: &str = "head [-n N] [file]";
  let spec = FlagSpec { switches: "q", valued: "n", long: &[("lines", 'n')] };
  let flags = parse_flags(args, &spec, USAGE)?;
  let n: usize = flags
      .value('n')
      .unwrap_or("10")
      .parse()
      .map_err(|_| OasisError::Command("invalid count".into()))?;
  let quiet = flags.has('q');
  let file = flags.positional.first().copied();
  ```

  `FlagSpec::switches("rf")` covers commands with value-less switches
  only. Commands whose arguments are free text (`echo`, `write`) take no
  options.
- An empty result prints nothing (`CommandOutput::None`), not a
  placeholder like `(no matches)`: output feeds pipes, redirects and
  `$(...)`. Colour codes are fine; they are stripped before text reaches a
  pipe, file or substitution.
- Conditions use the exit status only, never the printed text. A command
  that answers a yes/no question exits 0 for yes and 1 for no (`grep` with
  no match, `diff` on differing files); a pure predicate like `test`
  prints nothing: `CommandOutput::status(1, CommandOutput::None)`.
- `env.stdin` holds the previous pipeline stage's output (or a `< file`
  redirect) for this command only; read it, don't rely on it persisting.
- Commands run inside the host's frame: no blocking I/O, and loop bounds
  must come from the input, not from user-controlled counts without a cap.

---

## Testing Commands with Mock VFS

Use `MemoryVfs`, a file system in memory. These tests go at the end of
`my_commands.rs`; run them with `cargo test -p oasis-terminal words_`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use oasis_vfs::{MemoryVfs, Vfs};

    fn make_env(vfs: &mut MemoryVfs) -> Environment<'_> {
        Environment {
            cwd: "/".to_string(),
            vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        }
    }

    #[test]
    fn words_counts_words() {
        let mut vfs = MemoryVfs::new();
        vfs.write("/test.txt", b"hello world foo").unwrap();
        let mut env = make_env(&mut vfs);

        let cmd = WordsCmd;
        match cmd.execute(&["test.txt"], &mut env).unwrap() {
            CommandOutput::Text(s) => {
                assert!(s.contains("3 words"));
            }
            _ => panic!("expected text output"),
        }
    }

    #[test]
    fn words_reads_piped_input() {
        let mut vfs = MemoryVfs::new();
        let mut env = make_env(&mut vfs);
        env.stdin = Some("one two three four".to_string());

        let cmd = WordsCmd;
        match cmd.execute(&[], &mut env).unwrap() {
            CommandOutput::Text(s) => assert!(s.contains("4 words")),
            _ => panic!("expected text output"),
        }
    }

    #[test]
    fn words_reports_a_missing_file() {
        let mut vfs = MemoryVfs::new();
        let mut env = make_env(&mut vfs);

        let cmd = WordsCmd;
        assert!(cmd.execute(&["/nonexistent"], &mut env).is_err());
    }
}
```

---

## Shell Features Your Command Gets for Free

The interpreter handles these before your `execute()` is called:

- **Argument parsing** -- quoted strings, escape sequences; `""` is an
  empty argument
- **Variable expansion** -- `$HOME`, `$USER`, `$?` (last exit code); not
  inside `'...'` or after a backslash
- **Command substitution** -- `$(cmd)`, nested. Expansion values reach
  your `args` as words: unquoted ones are split on whitespace, quoted ones
  stay whole, and nothing in a value is parsed as quotes, `$` or operators,
  so a command never has to unescape its arguments
- **Glob and brace expansion** -- `*.txt`, `{a,b}` expanded against the VFS
  (globs wherever a metacharacter is unquoted, braces on plain words;
  `"*.txt"` stays literal)
- **Alias resolution** -- user-defined aliases (unquoted first word)
- **Piping and redirection** -- `cat file.txt | wc` sets `env.stdin`;
  `< file`, `>`, `>>`, `2>`, `2>&1`
- **Command lists** -- `cmd1 ; cmd2`, `cmd1 && cmd2`, `cmd1 || cmd2`,
  `! cmd`, `cmd &` (queued as a job); all act on exit status, as `if` and
  `while` do, so a predicate-like command (a "does it match / exist"
  check) must report its answer as a status
- **`xargs`** -- `ls | xargs mycmd` runs your command with stdin words as
  arguments; nothing extra is needed to support it
- **History** -- all commands are recorded for up-arrow recall
- **Limits** -- a line may run at most 100,000 simple commands (across
  loops, functions and scripts), expand to at most 256 KiB, and nest 32
  deep (`$(...)`, function calls, scripts and blocks together); variables set by `set` / `local` are
  capped at 64 KiB (4096 variables); at most 64 background jobs wait
