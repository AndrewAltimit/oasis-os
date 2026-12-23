# Terminal Commands

Every built-in terminal command, grouped by the module that defines it. Most
live in the `oasis-terminal` crate; the agent, plugin, browser, skin, script,
transfer and update commands sit in `oasis-core` because they need more of
the system, and `tv` in `oasis-apps`.

The list is written by hand; a test
(`crates/oasis-apps/tests/command_catalogue.rs`) fails when a command is
missing or gone. In the terminal, `man <command>` and `<command> --help`
print the text from the code itself.

For instructions on adding a new command see
[`docs/adding-commands.md`](adding-commands.md).

## Shell features

The terminal in `oasis-terminal/src/` supports:

- quoting: `'...'` is literal, `"..."` allows `$VAR` and `$(...)`, a
  backslash escapes the next character (`\$HOME`, `\>`); `""` is an empty
  argument
- variable expansion (`$VAR`, `${VAR}`, `$?`, `$#`, `$RANDOM`, `$0`..`$9` --
  one digit, so `$1x` is `${1}x` --, `$@` / `$*`, and `"$@"` as one word per
  argument) and the operators
  - `${V:-word}` `${V:=word}` `${V:+word}` `${V:?word}` (without the `:` only
    an unset variable counts, not an empty one)
  - `${#V}` length, `${V:offset:length}` slice
  - `${V#glob}` `${V##glob}` `${V%glob}` `${V%%glob}` strip the shortest /
    longest match from the start / end
  - `${V/glob/word}` `${V//glob/word}` replace the first / every match (`/#`
    and `/%` anchor it), `${V^}` `${V^^}` `${V,}` `${V,,}` change case

  any other `${...}` form is a `bad substitution` error. The `}` closing a
  `${...}` is found past quoted or escaped braces in the word
  (`${X:-"}"}`), and inside double quotes the word is double-quoted text
  (`"${X:-it's}"`)
- arithmetic: `$((X * 2 + 1))` on 64-bit integers with C's operators, `**`,
  `?:`, `,` and assignments (`$((N++))`); `(( X > 3 ))` as a command succeeds
  when the result is not 0. Overflow and division by zero are errors, and a
  leading `0` does not mean octal
- conditions: `[[ $x == a* && -f $y ]]` with glob (`==`, `!=`), regular
  expression (`=~`), `<`, `>`, `!`, `&&`, `||`, parentheses and every `test`
  operator; variables in it are not split
- variable assignments: `NAME=value` sets a shell variable (`A=1 B="x y"`;
  the value gets expansion and quote removal but no field splitting or
  globbing, so `C=$B` keeps the spaces). Before a command
  (`P=temp myfunc`) the assignments hold only while that command runs.
  `NAME+=value` appends. `set NAME=value` still works; `export` assigns too
  (there is one set of variables and every command sees it)
- tilde expansion: an unquoted `~` starting a word (`~`, `~/notes`) is
  `$HOME`
- command substitution (`$(cmd)`, nested, and `` `cmd` ``). Errors inside
  are shown, not substituted; `cd`s inside do not reach the shell
- expansion results are *words*, never shell syntax: an unquoted `$VAR` /
  `$(...)` is split into fields on whitespace, a quoted one stays one
  word, and quotes, `$`, `\`, `;` or `|` inside a value are plain
  characters (`echo $(echo '$HOME')` prints `$HOME`)
- brace expansion (`{a,b}`, nested, `{1..10}`, `{a..e..2}`, `{01..12}`);
  glob expansion (`*.txt`, `dir/*`, `*/*.c`; matches are written the way the
  pattern was, relative or absolute) wherever a `*` / `?` / `[` is unquoted, including
  inside an unquoted expansion (`P='*.txt'; echo $P` globs, `"$P"` does
  not); a quoted `"*"` is always literal. A `*` / `?` does not match a
  leading `.` (`rm *` spares dotfiles; `.*` matches them)
- aliases (`alias ll='ls -l $HOME'`, one level; the alias text is expanded
  with the rest of the line). An alias holding `|`, `;`, `&`, `<` or `>`
  (`alias ll='ls | sort'`) is substituted before the line is split, so its
  operators work; an alias does not expand again inside its own text
- pipes (`cmd1 | cmd2`; an empty stage is a syntax error). A stage may be a
  compound command or group (`cat f | while read line; do ...; done`). The
  last stage runs in the shell itself, so variables set in such a loop are
  still set after it (unlike bash); the others run in subshells. A
  pipeline's status is its last stage's; a stage before the last that
  fails shows its error and feeds the next stage empty input
  (`cat missing | wc -l` prints the error, then `0`, and succeeds)
- redirection (`< file`, `<<< word`, `> file`, `>> file`, `1>`, `2>`,
  `2>>`, `2>&1`, `>&2`, `&> file`, `&>> file`), applied left to right
  (`cmd 2>&1 > f` leaves stderr on the terminal, `cmd > f 2>&1` sends
  both to `f`); the target is the one word after the operator (`echo a > f b` writes `a b`), `/dev/null`
  discards, and
  operators inside quotes or `$( ... )` belong to the inner command.
  Text that reaches a pipe, a redirect or `$(...)` loses the shell's own
  colour codes (`for d in $(ls)` sees plain names); escape sequences in
  file contents pass through (`cat a.ans > b.ans` copies them)
- here-documents: `cmd <<EOF` feeds the lines up to `EOF` to `cmd`,
  expanding `$VAR` and `$(...)` in them; quoting the word (`<<'EOF'`) keeps
  them as written and `<<-EOF` strips leading tabs. They work on typed
  commands, in scripts and inside blocks and functions; one inside a
  double-quoted `"$(...)"` is not recognised
- commands over several lines: a typed line that leaves a here-document or
  a block (`for ... do`, `if ... then`, `name() {`) open continues at a
  `. ` prompt until it is complete; Ctrl+C gives the whole command up
- groups: `{ a; b; }` in this shell and `( a; b )` in a subshell, whose
  variables, aliases, functions and `cd`s end with it; both take pipes and
  redirections. `$(...)` is a subshell too
- command lists (`;`, `&&`, `||`, `&`) and pipeline negation (`! cmd`)
- `#` comments, on typed lines as in scripts (`echo hi # note`; `a#b` and
  `$#` are not comments)
- persistent command history (`history`, `!!`, `!N`, `!-N`, `!text` for the last line
  starting with `text`, `!$` for its last word, Up/Down, Ctrl+R)
- `cd` with no argument goes to `$HOME`, `cd -` to `$OLDPWD` (printing it)
- `cmd --help` prints a command's help, a mistyped name suggests the nearest
  command, and `help syntax` sums this section up in the terminal
- control flow in one-liners and scripts (see below)
- background jobs (`cmd &` anywhere, `jobs`, `fg`, `bg`, `kill %N`)

Startup files: `populate_profile()` seeds `/home/.profile` (restating the
default `USER`, `HOME` and `SHELL`), and the `startup` command manages
`/etc/startup.sh`. At boot the desktop shell calls
`oasis_core::script::run_boot_scripts`, which runs the profile and then the
startup script, each only if it exists, through the terminal's own registry
(so variables the profile sets persist into the session). Their output goes
to the terminal scrollback, and a failing script reports an `error:` line
without stopping the other one. Other hosts (WASM, UE5, PSP) don't call it yet.

### Shell builtins

Thirty-three builtins are dispatched by the executor from one table
(`BUILTINS` in `oasis-terminal/src/builtins.rs`) before the command map, so
a registered command can never shadow them; `help`, `help <name>`,
`which` and tab completion read the same table.

| Category | Builtins |
|---|---|
| general | `help [command \| category \| word \| syntax]`, `which <name>...`, `type <name>...`, `command [-v\|-V] <name> [args...]`, `history [N \| clear]`, `time <command>`, `watch <command>` (runs it once) |
| config | `set [VAR=value... \| -- args...]`, `export [NAME[=VALUE]]...`, `unset <VAR>...`, `env`, `alias [name=command]`, `unalias <name>...` |
| scripting | `run <script> [args...]`, `source <file> [args...]` / `. <file>`, `eval <text>`, `read [-r] [VAR...]`, `shift [N]`, `exit [code]` (scripts and subshells), `:`, `xargs [-n N] [-I REPL] [command...]`, `function name() { body }`, `return [code]`, `local NAME[=VALUE]...`, `break`, `continue`, `true`, `false` |
| jobs | `jobs`, `fg [%job]`, `bg [%job]`, `kill [-STOP\|-CONT\|-TERM] <%job\|N>...` |

`xargs` runs its command (default `echo`) with the whitespace-separated
words of its stdin appended as arguments: all at once, `N` at a time with
`-n N`, or once per input line with `-I REPL` replacing `REPL` in the
arguments (`ls | xargs -I F cp F /backup/F`). Items are passed as words,
never re-parsed; it reaches builtins and functions too, and exits 123 if
any run failed.

### Options

Commands that take options parse them with one helper
(`oasis_terminal::parse_flags`, see `docs/adding-commands.md`), so they
behave alike: short options combine (`-la`, `grep -in`), a value may be
attached or separate (`-n5`, `-n 5`), `--` ends the options (`grep -- -x f`)
and options may follow operands. An unknown option is an error that
prints the usage line instead of being taken as a file name.

### Several files

A command given several files goes on past one it cannot read: it names the
problem (`cat: no such path: /x`), handles the rest and exits 1.

### Exit status

Every command finishes with an exit status (0 = success), and that status
-- not what the command printed -- is what `&&`, `||`, `! cmd`, `$?` and the
`if` / `elif` / `while` / `until` conditions act on. An `Err` from a command
is status 1; a command can also print output *and* fail by returning
`CommandOutput::status(code, output)`. `test` / `[ ... ]` print nothing and
exit 0 (true), 1 (false) or 2 (malformed, with a message); `grep` exits 1 when nothing matched, `diff` when
the files differ, `false` always. Commands print no placeholder text for
an empty result (`grep`, `ls` of an empty directory, `find`, `diff` of equal files), so their
output pipes cleanly. The executor records the code and unwraps
the output, so hosts never receive a `CommandOutput::Status`.

### Line editing

The interactive terminal (fullscreen and windowed, desktop and WASM) is a
readline-style editor (`oasis-terminal/src/session.rs` wrapping
`line_edit/`).

| Key | Action |
|---|---|
| Left / Right (d-pad Left / Right) | Move the cursor |
| Home / Ctrl+A, End / Ctrl+E | Start / end of line |
| Ctrl+Left / Alt+B, Ctrl+Right / Alt+F | Word left / right |
| Ctrl+B / Ctrl+F | Character left / right |
| Backspace (Square), Delete / Ctrl+D | Delete before / under the cursor |
| Ctrl+W, Ctrl+Backspace, Alt+Backspace | Delete the word before the cursor |
| Ctrl+K / Ctrl+U | Kill to end / start of line |
| Ctrl+Y | Paste the last killed text |
| Ctrl+V, Ctrl+Shift+V, Shift+Insert | Paste the system clipboard at the cursor (at most 16 KiB; tabs become spaces). Several lines stay together, shown with `¶` between them, and run when you press Enter |
| Ctrl+Shift+C, Ctrl+Insert | Copy the line being typed, or on an empty line the output of the last command |
| Ctrl+T | Swap the two characters before the cursor |
| Up / Down (d-pad Up / Down), Ctrl+P / Ctrl+N | Previous / next history entry (Down past the newest restores the draft) |
| Ctrl+R | Reverse incremental history search; Ctrl+R again = older match, Backspace edits the query, Enter runs the match, Esc / Ctrl+G cancel |
| Tab | Complete command names (also after an unquoted `\|`, `;`, `&`), `$VARIABLES` and VFS paths; ambiguous matches extend to the common prefix, a second Tab lists the candidates. A path may be partly quoted (`cat "my f`) or escaped (`cat my\ f`): the completion keeps the quote (closing it on a full match) or backslash-escapes spaces and metacharacters |
| Ctrl+L | Clear the screen |
| Ctrl+C | Abandon the line (echoed with `^C`) |
| Enter (Cross) | Run the line |

None of these collide with the window manager's Alt+Tab, Super+Arrow and
Ctrl+Alt+Arrow/T shortcuts. The on-screen keyboard (Select / F2) is
unchanged.

History is shared with `history` / `!!` and persisted after every command
to `/home/user/.oasis_history` in the VFS (newest 500 entries). It is
reloaded at startup (one line per entry: a `\` is stored as `\\` and a
newline as `\n`, so multi-line entries survive); since the desktop VFS is
in-memory, it survives for
the session unless the host persists the VFS. Only lines typed at the
prompt are recorded, not commands run inside functions, `$(...)`,
scripts or jobs.

### Control flow

One-liners and `run` scripts share one parser (`oasis-terminal/src/script/`),
so everything below works both inline (`;`-separated) and across lines,
nested to any depth:

```sh
if test -f /tmp/a; then echo file; elif [ -d /tmp/a ]; then echo dir; else echo none; fi
if grep -i todo notes.txt; then echo "found some"; fi
while test $N -lt 3; do echo $N; set N=$(expr $N + 1); done
until test -f /tmp/ready; do sleep 1; done
for f in *.txt 'a b' $LIST; do echo $f; done
case $X in start|go) echo run;; stop) echo halt;; *) echo "?";; esac
```

- `;` and newlines separate statements; `;` inside quotes, `{ ... }`
  function bodies and `$( ... )` does not.
- Keywords may share a statement with the next command (`then echo x`,
  `do body`, `else if ...`).
- A condition is true when the exit status of its last command is 0
  (see [Exit status](#exit-status)); `! cmd` negates. Condition output is
  shown like any other output. An `if` that runs no branch, and a loop whose
  body never ran, exit 0.
- `&&`, `||`, pipes, redirects and `cmd &` work inside blocks; `for` word
  lists get variable, `$(...)`, quote, brace and glob expansion, and
  `for VAR; do` loops over the positional parameters (`"$@"`).
- A compound command takes a pipe, `>` / `>>` redirect and `&&` / `||`
  list after its closing keyword: `for ...; done | sort > out`,
  `fi >> log`, `esac && echo ok`.
- `case` matches its word (expanded, but not split or globbed) against
  each `|` alternative; patterns are expanded like words, so quoted parts
  (`"a*"`, `'a|b'`) match literally and `$PAT` / unquoted `*` `?` `[...]`
  are globs. A `case` with no matching arm and a `for` over no words
  exit 0.
- `break`, `continue` and `return` work in loops and functions (`return`
  without a number passes `$?` on; `unset -f NAME` removes a function); `while` /
  `until` stop after 10,000 iterations and any loop after 10 seconds, with
  a warning. Functions may be written `name() { ...; }`; `exit [code]` ends a
  script or subshell.
- `run <script> [args...]` sets `$1`..`$n` and `$#` for the script and
  restores the caller's afterwards; `source <file>` runs a file in the
  current shell.
- `read VAR...` takes one line of the piped or redirected input and fails at
  its end, so `while read a b; do ...; done < file` walks a file. Words are
  separated by the characters of `$IFS` (`IFS=: read user rest`, `IFS= read
  -r line` for the line as it is); `$IFS` has no other use here. There is no
  reading from the keyboard.
- Resource limits keep a runaway line from freezing the host frame: at most
  100,000 simple commands per top-level line (across nested loops,
  functions, scripts and jobs; then `command limit exceeded`) and 30 seconds
  after which no further one starts, 400 million steps per regular expression, 256 KiB per
  expanded line, nesting 32 deep (`MAX_EXEC_DEPTH`: `$(...)`, function
  calls, scripts and `if` / loop / `case` blocks together; each level costs
  about 2.5 KiB of host stack optimized, 11 KiB in debug builds, so the
  limit fits a PSP EBOOT's 256 KiB main thread -- `tests/stack_depth.rs`
  checks it), blocks parsed 64 deep, function recursion 24, `run` nesting 8, 4 MiB of
  collected script output, 64 KiB per variable value (4096 variables) and
  4096 words per brace expansion (beyond that the word stays literal).
- Missing `fi` / `done` / `esac` or a stray keyword is a syntax error.
- `#` comments and `\` line continuations are supported in scripts. A line
  ending in `&&`, `||` or `|` also continues on the next one.

### Background jobs

The interpreter is synchronous and single-threaded (PSP, WASM), so a job
is *deferred* rather than concurrent (at most 64 waiting): `cmd &` queues
the command list before the `&` and prints `[N] cmd`; the host runs the
oldest runnable job on its next tick (one job per frame) and prints the
job's output followed by `[N]+  Done  cmd` (or `Exit <code>`).

`&` works anywhere a `;` does: `a & b` queues `a` and runs `b` now,
`x && y &` queues the whole `x && y`, and inside loops, functions and
`run` scripts each `cmd &` queues a job. Parameters (`$VAR`, `$1`, `$?`)
are substituted when the job is queued, so
`for i in 1 2; do echo $i & done` queues `echo 1` and `echo 2`; `$(...)`
runs when the job does. A compound line ending in `&`
(`for ...; done &`) is queued as one job.

| Builtin | Description |
|---|---|
| `jobs` | List queued / stopped jobs (`+` marks the most recent). |
| `fg [%N]` | Run a job now, in the foreground (default: most recent). |
| `bg [%N]` | Make a stopped job runnable again. |
| `kill [-STOP\|-CONT\|-TERM] %N...` | Park (`-STOP`), resume (`-CONT`) or drop (default) jobs. |

Job specs: `%N`, `%%` / `%+` / `%` (most recent), `%-` (previous). A bare
number (`kill 1`, `fg 2`) means `%N`: the shell has no process ids.

A job polled in the background behaves like a POSIX subshell for the
session state a user relies on: its exit status and `cd`s do not change
the interactive `$?`, working directory, `$OLDPWD` or `$CWD`
(`CommandRegistry::run_detached`; cron jobs run the same way). Other
variables it sets do persist, since there is no forked environment. `fg`
runs the job in the foreground shell itself.

### SGR color output

Command output may embed ANSI SGR **foreground color** escape sequences,
which the terminal renderer resolves against the active skin's 16-slot
`[palette]` (see `docs/skin-authoring.md`):

- `ESC[30m`..`ESC[37m` — normal colors, `ESC[90m`..`ESC[97m` — bright colors
- `ESC[39m` — reset foreground to the default output color
- `ESC[0m` / `ESC[m` — full reset

This is deliberately **not** a VT100 emulator: bold, underline, background
colors, 256-color/truecolor extensions, and cursor-movement sequences are
ignored (non-SGR escape sequences are stripped). Built-in emitters today:
`ls` and `tree` color directories bright blue (SGR 94), and the desktop
shell prints command errors in red (SGR 31).

## Core filesystem (`oasis-terminal/src/core_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `ls` | `ls [-aAdhlrRS1] [path...]` | List directories and files (`-a` dotfiles, `-l` kind and size, `-h` readable sizes, `-d` the directory itself, `-R` recursive, `-S` by size, `-r` reversed). |
| `cd` | `cd [path\|-]` | Change working directory (`$HOME` without an argument, `$OLDPWD` for `-`). |
| `pwd` | `pwd` | Print working directory. |
| `cat` | `cat [-n] [file...]` | Print files one after another, `-n` numbered (stdin with no file or for `-`). |
| `mkdir` | `mkdir [-p] <path>...` | Create directories (`-p`: with missing parents, no error if it exists). |
| `rm` | `rm [-rf] <path>...` | Remove files or empty directories (`-r`: whole trees, `-f`: ignore missing). Refuses `.` and `..`; an empty name (an unset `"$VAR"`) is no path. |
| `clear` | `clear` | Clear terminal output. |
| `status` | `status` | Show system status. |
| `touch` | `touch <file>` | Create an empty file. |
| `cp` | `cp [-rnv] <src>... <dst>` | Copy files, `-r` directories. Several sources need an existing directory as destination; `-n` keeps existing files, `-v` names each. Two sources of the same name do not overwrite each other; `cp -r . dir` copies the contents. |
| `mv` | `mv [-nv] <src>... <dst>` | Move or rename files and directories (same rules as `cp`). |
| `find` | `find [path...] [-name <glob>] [-iname <glob>] [-path <glob>] [-type f\|d] [-empty] [-maxdepth N] [-mindepth N] [!]` / `find [path] <text>` | List what is below the paths and meets every condition. The short form finds names matching a glob, or containing the text. |
| `basename` | `basename <path> [suffix]` | Last component of a path. |
| `dirname` | `dirname <path>...` | Path without its last component. |

## Text processing (`oasis-terminal/src/text_commands/`)

| Command | Usage | Description |
| --- | --- | --- |
| `echo` | `echo [-neE] [text...]` | Print text (`-e`: escapes such as `\n`). |
| `printf` | `printf <format> [args...]` | Print formatted text: `%s %b %c %d %u %x %X %o %f %e %g %%` with flags, width and precision; the format repeats while arguments are left. |
| `head` | `head [-n N\|-N] [-c N] [file...]` | First N lines (`-n -N`: all but the last N; `-c`: bytes). |
| `tail` | `tail [-n N\|-N\|-n +N] [-c N] [file...]` | Last N lines (`+N`: from line N). |
| `tac` | `tac [file...]` | Lines in reverse order. |
| `rev` | `rev [file...]` | Characters of each line reversed. |
| `nl` | `nl [file...]` | Number the lines that are not blank. |
| `wc` | `wc [-clmw] [file...]` | Count lines, words, bytes, `-m` characters (one count of one file prints bare); a total for several files. |
| `grep` | `grep [-EFHLRchilnoqrsvwx] [-e <pattern>] [-m N] [-A N] [-B N] [-C N] <pattern> [file...]` | Lines matching a regular expression, basic syntax (`\\|`, `\+`, `\(..\)`) or `-E` extended; `-F` plain text. `-r` searches directories, `-o` prints the matching parts, `-l` file names. Exits 1 when nothing matches. |
| `sed` | `sed [-nEi] [-e <script>] <script> [file...]` | Edit line by line: `s/re/new/[gipN]`, `y`, `d`, `p`, `q`, `=`, `a`, `i`, `c` with line, `$`, `/re/` and range addresses. No hold space or branches. |
| `sort` | `sort [-bfnru] [-t <sep>] [-k <field>[,<last>]] [file...]` | Sort lines (`-n` by number, `-f` ignoring case, `-u` without duplicates, `-k2n` by the second field). |
| `uniq` | `uniq [-cdiu] [file]` | Merge adjacent equal lines (`-c` count them, `-d` only repeated ones, `-u` only single ones). |
| `tee` | `tee [-a] <file>...` | Copy stdin to files and stdout. |
| `tr` | `tr [-cds] <set1> [set2]` | Translate, delete (`-d`) or squeeze (`-s`) characters; sets take ranges (`a-z`), classes (`[:upper:]`) and `\n` / `\t`; `-c` is every other character. |
| `cut` | `cut (-f <fields> [-d <delim>] [-s] \| -c <chars>) [file...]` | Fields or characters of each line: `1,3`, `2-4`, `-3`, `5-`. |
| `diff` | `diff [-uqi] <file1> <file2>` | Differences of two files (`-u` unified); nothing when they are equal. |

## File utilities (`oasis-terminal/src/file_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `write` | `write <file> <text...>` | Write text to a file. |
| `append` | `append <file> <text...>` | Append text to a file. |
| `tree` | `tree [path]` | Display directory tree. |
| `du` | `du [-hs] [path...]` | Show disk usage; `-s` only the total of each path. |
| `stat` | `stat <path>` | Show file metadata. |
| `xxd` | `xxd [-l N] <file>` | Hex dump a file. |
| `checksum` | `checksum <file>` | Compute simple checksum. |

## Developer tools (`oasis-terminal/src/dev_commands/`)

| Command | Usage | Description |
| --- | --- | --- |
| `base64` | `base64 [-d\|--decode] [text]` | Encode or decode base64. |
| `json` | `json <text>` / `json validate <text>` | Pretty-print or validate JSON. |
| `uuid` | `uuid` | Generate a pseudo-random UUID v4. |
| `seq` | `seq [-w] [-s <sep>] [first [step]] <last>` | Print a sequence of numbers (decimals allowed, at most 100,000). |
| `expr` | `expr <expression>` | Evaluate `+ - * / %`, comparisons and parentheses; whole numbers divide to whole numbers. Status 1 when the result is 0. |
| `test` | `test -e\|-f\|-d\|-s\|-r\|-w\|-x\|-L <path>` / `test -n\|-z <str>` / `test <a> =\|!=\|<\|>\|-eq\|-ne\|-lt\|-le\|-gt\|-ge\|-ef <b>` / `test <str>` | Evaluate a condition, combined with `!`, `-a`, `-o` and `( )`: no output, exit status 0 (true) or 1 (false); a malformed expression is status 2 with a message. |
| `[` | `[ <expression> ]` | `test` with a closing `]`. |

## System (`oasis-terminal/src/system_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `uptime` | `uptime` | Show system uptime. |
| `df` | `df` | Show VFS filesystem usage. |
| `whoami` | `whoami` | Print current user name. |
| `hostname` | `hostname` | Print system hostname. |
| `date` | `date [-u] [+<format>]` | Print the local date and time, with `-u` in UTC (`date +%Y-%m-%d`). |
| `sleep` | `sleep <seconds>` | Pause execution (simulated). |

## Platform services (`oasis-terminal/src/platform_commands.rs`)

These dispatch through the `oasis-platform` service traits; behaviour depends
on the active backend.

| Command | Usage | Description |
| --- | --- | --- |
| `power` | `power` | Show power and battery status. |
| `clock` | `clock` | Show current time and uptime. |
| `memory` | `memory` | Show memory usage. |
| `usb` | `usb` | Show USB status. |

## Networking (`oasis-terminal/src/network_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `wifi` | `wifi [status]` | Show WiFi status. |
| `ping` | `ping <hostname>` | Test network connectivity (DNS resolve). |
| `http` | `http <url>` | One-shot HTTP GET. |

## Security and permissions (`oasis-terminal/src/security_commands.rs`)

VFS metadata only — there is no real Unix permission model behind these.

| Command | Usage | Description |
| --- | --- | --- |
| `chmod` | `chmod <mode> <file>` | Set file permissions in VFS metadata. |
| `chown` | `chown <owner> <file>` | Set file owner in VFS metadata. |
| `passwd` | `passwd [user]` | Change user password (simulated). |
| `audit` | `audit [show\|clear]` | Show or clear the security audit log. |

## UI and window management (`oasis-terminal/src/ui_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `wm` | `wm [list\|close [--force] <id>\|focus <id>\|minimize <id>\|maximize <id>]` | Window manager control (the shell publishes `/var/wm/status` and applies every request line queued on `/var/wm/request`, so `wm close a; wm close b` closes both). `close` asks an app with unsaved changes first, like the titlebar button; `close --force` closes without asking. |
| `sdi` | `sdi [list\|get <name>]` | Inspect SDI scene objects: `list` prints every object (z-ordered, hidden ones marked); `get` prints all fields of one object (position, size, z, visibility, colors, text, texture, radius, gradient, stroke, shadow). Resolved by the host via `CommandSignal::SdiInspect`. |
| `theme` | `theme [show\|colors]` | Show the current theme (skin name, resolution, base colors), from `/var/theme/current`, which the shell keeps up to date. |
| `notify` | `notify [--level info\|success\|warning\|error] <message>` | Show a notification: queues `/var/notify/message`, which the shell shows as a toast. |
| `screenshot` | `screenshot [path]` | Save the next presented frame to a VFS path, relative to the working directory (default `/tmp/screenshot.bmp`; PNG when the path ends in `.png`, else BMP). Queues `/var/screenshot/request`; the shell prints the result. |
| `open` | `open <app> [file]` | Open (or raise) the window of any registered app by title, case-insensitive, including apps without a dashboard tile (`open system monitor`); a trailing file is opened in it (`open Photo Viewer /home/user/photos/a.png`; only apps that open files accept one; `open Browser page.html` and `open Browser <url>` show a page). The file may be relative to the working directory (`open Text Editor notes.txt`, `../a.md`): the last argument is a file when it contains `/` or `.` or names an existing entry in the cwd, otherwise it is part of the title. Queues `open <app>\t<file>` on `/var/wm/request`; the shell reports unknown apps in the terminal. |

## Skin management (`oasis-core/src/terminal/skin_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `skin` | `skin [list\|current\|lint <name>\|inspect <name>\|export <name> [file]\|variant <dark\|light\|high-contrast>\|<name>]` | List, show, lint, inspect, switch, export, or derive variants of skins. `current` names the active one; `inspect` prints a plain-text contact sheet (resolved base colors, a WCAG AA contrast report for the key text/background pairs, and a token dump of the derived bar / icon / start-menu / app-screen colors plus the ANSI palette rows); `export` writes the skin as a single re-loadable TOML document to the VFS; `variant` applies a Dark / Light / High-contrast derivation of the currently active skin. |

`skin inspect <name>` output has three sections — base colors, a WCAG AA contrast report, and a derived-token dump — for example:

```
Skin: classic  (480x272)

Base colors:
  background  #000000
  primary     #3E5FCC
  ...
  status_bar  #283C5A
  ...

WCAG contrast (AA):
  text on background        21.00:1  PASS (>= 4.5)
  dim_text on background     5.32:1  PASS (>= 3.0)
  prompt on background       ...
  error on background        ...

Tokens:
  bar    statusbar_bg #...  bottom_bg #...  clock #...  tab_active #...
  icon   body #...  outline #...  label #...  cursor #...
  menu   panel_bg #...  item_text #...  highlight #...  button_bg #...
  app    bg #...  text #...  title_bar_bg #...  selected_bg #...
  ansi   #... (8 normal slots)
  bright #... (8 bright slots)
```

Skin resolution matches `skin lint` (built-in name, directory path, or `skins/<name>/` subdir) with no silent fallback to `classic`, so inspecting a missing skin is an error.

## Audio (`oasis-terminal/src/audio_commands.rs`, `radio_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `music` | `music [status\|play [file]\|pause\|resume\|stop\|next\|prev\|vol [0-100]\|list\|repeat <off\|all\|one>\|shuffle]` | Control music playback: queues `MediaRequest` lines on `/var/audio/request` and prints `/var/audio/status` (see [`audio-engine.md`](audio-engine.md#music-ipc-varaudio)). `play <file>` plays a VFS file (relative to the cwd) and adds it to the playlist; `play` alone starts the current entry or resumes. `next` / `prev` while paused select the new track and stay paused; a finished track advances per repeat/shuffle. Serviced by the desktop shell and the WASM host; elsewhere `status` prints "(audio subsystem not initialized)". |
| `radio` | `radio [status\|stations\|play <name\|index>\|stop\|vol [0-100]\|fav <index>\|genre [name]\|info]` | Control internet radio. `stations` (or `list`) shows each station with its index and genre, `*` for favorites; `play` (or `tune`) takes the index or the whole name; `genre` lists the genres, `genre <name>` filters the app's list. |

## Documentation (`oasis-terminal/src/doc_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `man` | `man <command>` | Display manual page. |
| `tutorial` | `tutorial [next\|<lesson_number>\|list]` | Interactive tutorial. |
| `motd` | `motd` | Print the message of the day. |

## Remote terminal (`oasis-terminal/src/remote_commands.rs`)

These integrate with `oasis-net`. See [`docs/networking.md`](networking.md) for
the wire protocol and PSK auth.

| Command | Usage | Description |
| --- | --- | --- |
| `listen` | `listen [port\|stop]` | Start or stop the remote terminal listener. |
| `remote` | `remote <host\|addr:port>` | Connect to a remote host. |
| `hosts` | `hosts` | List saved remote hosts. |

## Fun (`oasis-terminal/src/fun_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `cal` | `cal [month] [year]` | Display a calendar. |
| `fortune` | `fortune` | Print a random fortune. |
| `banner` | `banner <text>` | Print text in large ASCII letters. |
| `matrix` | `matrix` | Matrix rain snapshot. |
| `yes` | `yes [text]` | Repeat a string (capped at 20 lines). |

## Scripting (`oasis-core/src/script/mod.rs`)

`run <script>` is a shell builtin (above).

| Command | Usage | Description |
| --- | --- | --- |
| `cron` | `cron [list\|add <name> <interval> <script>\|remove <name>]` | Run a script every `<interval>` (`30s`, `5m`, `2h`, `1d`; a bare number is seconds; 1 s to 30 d). Jobs are files under `/etc/cron` (`<interval> <script>`); the host runs due ones from its frame loop (the desktop shell about once a second, `oasis-ffi` on `oasis_tick`), output prefixed `[cron <name>]`. A job first runs one interval after the host first sees it, starts in `/`, and leaves the session's `$?`, cwd and `$OLDPWD` alone. Runs keep to that first schedule however coarsely the host ticks; a job overdue by several intervals (a long sleep) runs once and resumes at its next slot, with no burst of catch-up runs. Schedules are not persisted across restarts. |
| `startup` | `startup [show\|set <path>\|clear]` | Manage the boot script (`/etc/startup.sh`). |

## File transfer (`oasis-core/src/transfer/mod.rs`)

The FTP-like transfer server lives in `oasis-net` (`oasis_net::ftp`, feature
`vfs`); the commands live in `oasis-core`. See [networking.md](networking.md)
for the protocol.

| Command | Usage | Description |
| --- | --- | --- |
| `ftp` | `ftp [start [port] [--password <pass>]\|stop\|status]` | Manage the file transfer server. `start` / `stop` signal the host (`CommandSignal::FtpToggle`), which owns the server and prints the outcome. `status` reads the host's network state (`/system/state/net`, `NetState`): `FTP: listening on port N` or `FTP: inactive`; on a host that publishes no network state it says the status is not available. |
| `push` | `push <source> <dest>` | Copy a file to a transfer staging area (a file name or a directory). |
| `pull` | `pull <source> <dest>` | Copy a file from a transfer staging area. |

## Updates (`oasis-core/src/update/mod.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `update` | `update [check\|status\|log]` | Check for system updates. |

## MCP control server (`oasis-app/src/mcp_command.rs`, feature `mcp`)

Registered only by the desktop shell when it is built with the `mcp` feature;
see [mcp-server.md](mcp-server.md).

| Command | Usage | Description |
| --- | --- | --- |
| `mcp-server` | `mcp-server start [port] [--token TOKEN] \| mcp-server stop` | Start or stop the MCP control server for local agents. |

## Browser (`oasis-core/src/terminal/browser_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `browse` | `browse <url> \| browse bookmarks \| browse history \| browse home \| browse back \| browse forward \| browse reload \| browse reader \| browse sandbox <url>` | Open a page or manage browser state. A file name opens that file, a bare host name `https://` of it. Queues `/var/browser/request`; the shell opens or focuses the browser window and applies it. |
| `fetch` | `fetch <url>` / `fetch headers <url>` | Print a page (or its headers): a `vfs://` file, a page mirrored under `/sites`, or an HTTP(S) URL. A failure is a command error. In the browser build only the first two work. |
| `gemini` | `gemini <url>` | Open a Gemini URL in the browser. |
| `curl` | `curl [-iIf] [-o file] [-X method] [-H 'Name: value']... [-d data] <url>` | `fetch` with curl's common options: `-i` / `-I` headers too / only, `-o file` save (needed for binary data), `-f` fail on an error status, `-X method`, `-H 'Name: value'`, `-d data` (POST). Redirects are always followed. |
| `sandbox` | `sandbox on \| sandbox off` | Toggle browser sandbox mode. |

## TV Guide (`oasis-apps/src/tv_command.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `tv` | `tv [list\|now\|tune <ch>\|guide]` | Internet Archive TV Guide (`tune` needs an open TV Guide window). |

## Plugin (`oasis-core/src/terminal/plugin_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `plugin` | `plugin [list\|load <name>\|unload <name>]` | Manage plugins through the host's plugin manager (VFS IPC, `oasis_types::ipc`). `list` prints the host-published `/var/plugin/status` (`<name> (<version>) [registered\|active\|stopped] <description>` per plugin). `load` / `unload` append a `PluginRequest` line to `/var/plugin/request`; the desktop shell applies it the same frame and prints the outcome. `unload` shuts the plugin down and removes its commands, apps and SDI objects but keeps it known; `load` initializes a registered or unloaded plugin again. Plugins are statically linked, so `load` of an unknown name says there is no dynamic loader. On a host without a plugin manager (no status file) every subcommand says plugin management is not available. |

The example plugins add `hello [name]`, `note [list|read <name>|write <name>
<text>]` and `pclock [show|hide]` (shows / hides the clock-widget plugin's
on-screen clock through `/var/pclock/visible`; hidden by default).

## Agent and CI (`oasis-core/src/terminal/agent_commands.rs`)

| Command | Usage | Description |
| --- | --- | --- |
| `agent` | `agent [list\|status <name>]` | List or query AI agent status. |
| `mcp` | `mcp [list\|<server> <tool> [args...]]` | Browse and invoke MCP tools. |
| `tamper` | `tamper [status\|arm\|disarm]` | Show tamper-detection status. |
| `board` | `board [query\|claim <n>\|release <n>]` | Query the GitHub Projects board. |
| `ci` | `ci run <stage>` | Trigger a CI pipeline stage. |
| `health` | `health` | Show system health metrics. |

## Where the registrations live

- `oasis_terminal::register_builtins` registers every command module of
  `oasis-terminal` (`core_commands.rs` through `ui_commands.rs`). Shell
  builtins are not registered; the executor dispatches them.
- `oasis_core::terminal::register_builtins` adds `skin` on top of that and
  is what the desktop, WASM and UE5 hosts call.
- `register_browser_commands`, `register_agent_commands` and
  `register_plugin_commands` in `oasis-core/src/terminal/`, plus
  `register_script_commands`, `register_transfer_commands` and
  `register_update_commands`, add the higher-layer commands;
  `oasis_apps::register_commands` adds the app-specific ones (`tv`).
- The desktop shell (`oasis-app`) adds `mcp-server` when built with the
  `mcp` feature.
- Plugins register their own commands at load time (the example plugins in
  `oasis-core/src/plugin/examples.rs` add `hello`, `note` and `pclock`);
  they are not part of the built-in set.

Counted from the source: 80 commands in `oasis-terminal`, 19 in `oasis-core`,
1 in `oasis-apps` (`tv`) and 1 in `oasis-app` (101, or 100 without the `mcp`
feature), plus the 33 shell builtins. To recount, call
`CommandRegistry::list_commands()` after `oasis_terminal::register_builtins`
(80) and look for `fn name(&self)` / `define_command!` in `oasis-core/src`,
`oasis-apps/src` and `oasis-app/src` (skipping test modules and the example
plugins).

`man <command>` is the canonical interactive reference; this document is the
written-form mirror. If they diverge, the source `Command` impl is the
truth — update both.
