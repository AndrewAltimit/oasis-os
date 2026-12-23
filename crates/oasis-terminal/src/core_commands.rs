//! Core filesystem and shell commands: ls, cd, pwd, cat, mkdir, rm, clear,
//! status, touch, cp, mv, find, basename, dirname.

use std::collections::BTreeSet;

use oasis_types::error::{OasisError, Result};
use oasis_vfs::{EntryKind, Vfs};

use crate::cmd_helpers::{FlagSpec, complain, error_text, parse_flags, read_inputs, require_args};
use crate::interpreter::{CommandOutput, Environment, resolve_path};

/// Maximum file size for `cp`/`mv` operations (100 MiB).
const COPY_MAX_SIZE: u64 = 100 * 1024 * 1024;

register_commands!(
    register_core_commands,
    [
        LsCmd,
        CdCmd,
        PwdCmd,
        CatCmd,
        MkdirCmd,
        RmCmd,
        ClearCmd,
        StatusCmd,
        TouchCmd,
        CpCmd,
        MvCmd,
        FindCmd,
        BasenameCmd,
        DirnameCmd,
    ]
);

// ---------------------------------------------------------------------------
// ls
// ---------------------------------------------------------------------------

const LS_USAGE: &str = "ls [-aAdhlrRS1] [path...]";

/// `text`, or no output at all when it is empty (so an empty listing adds
/// no blank line to a command list's output).
fn text_or_none(text: String) -> CommandOutput {
    if text.is_empty() {
        CommandOutput::None
    } else {
        CommandOutput::Text(text)
    }
}

/// Path of `name` in directory `dir`.
fn child(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

fn is_dir(vfs: &dyn Vfs, path: &str) -> bool {
    vfs.stat(path).is_ok_and(|m| m.kind == EntryKind::Directory)
}

/// How `ls` shows entries: names (directories as `name/`, in the skin's
/// bright-blue ANSI slot, SGR 94, which the shell UI resolves via its ANSI
/// palette and pipes / `$(...)` / redirects strip), or `kind size name`
/// rows.
struct Listing {
    all: bool,
    long: bool,
    human: bool,
    by_size: bool,
    reverse: bool,
    recursive: bool,
}

impl Listing {
    fn row(&self, name: &str, kind: EntryKind, size: u64) -> String {
        let shown = match kind {
            EntryKind::Directory if name.ends_with('/') => crate::pipeline::dir_colored(name),
            EntryKind::Directory => crate::pipeline::dir_colored(&format!("{name}/")),
            EntryKind::File => name.to_string(),
        };
        let size = if self.human {
            crate::file_commands::format_size(size)
        } else {
            size.to_string()
        };
        match (self.long, kind) {
            (false, _) => shown,
            (true, EntryKind::Directory) => format!("d  {:>8}  {shown}", "-"),
            (true, EntryKind::File) => format!("-  {size:>8}  {shown}"),
        }
    }

    /// List directory `dir` (shown as `name`) as a section of `out`; with
    /// `-R` its subdirectories follow.
    fn directory(
        &self,
        vfs: &dyn Vfs,
        dir: &str,
        name: &str,
        heading: bool,
        depth: usize,
        out: &mut Vec<String>,
    ) -> Result<()> {
        let mut entries = vfs.readdir(dir)?;
        entries.retain(|e| self.all || !e.name.starts_with('.'));
        if self.by_size {
            entries.sort_by_key(|e| std::cmp::Reverse(e.size));
        }
        if self.reverse {
            entries.reverse();
        }
        let mut lines: Vec<String> = Vec::new();
        if heading {
            lines.push(format!("{name}:"));
        }
        lines.extend(entries.iter().map(|e| self.row(&e.name, e.kind, e.size)));
        if !lines.is_empty() {
            out.push(lines.join("\n"));
        }
        if self.recursive && depth < MAX_TREE_DEPTH {
            for e in entries.iter().filter(|e| e.kind == EntryKind::Directory) {
                let path = child(dir, &e.name);
                if !vfs.is_symlink(&path) {
                    self.directory(vfs, &path, &child(name, &e.name), true, depth + 1, out)?;
                }
            }
        }
        Ok(())
    }
}

define_command!(
    LsCmd,
    "ls",
    "List directory contents",
    LS_USAGE,
    "filesystem",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("aAdhlrRS1"), LS_USAGE)?;
        let listing = Listing {
            all: flags.has('a') || flags.has('A'),
            long: flags.has('l'),
            human: flags.has('h'),
            by_size: flags.has('S'),
            reverse: flags.has('r'),
            recursive: flags.has('R'),
        };
        let here = ["."];
        let operands = match &flags.positional[..] {
            [] => &here[..],
            operands => operands,
        };
        // Files first, as one group; then a section per directory.
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        let mut failed = false;
        for &operand in operands {
            let path = resolve_path(&env.cwd, operand);
            match env.vfs.stat(&path) {
                Ok(meta) if meta.kind == EntryKind::Directory && !flags.has('d') => {
                    dirs.push((path, operand));
                },
                Ok(meta) => files.push(listing.row(operand, meta.kind, meta.size)),
                Err(e) if operands.len() == 1 => return Err(e),
                Err(e) => {
                    complain(env, "ls", &error_text(&e));
                    failed = true;
                },
            }
        }
        let mut sections = Vec::new();
        if !files.is_empty() {
            sections.push(files.join("\n"));
        }
        let heading = operands.len() > 1 || listing.recursive;
        for (path, name) in dirs {
            listing.directory(env.vfs, &path, name, heading, 0, &mut sections)?;
        }
        Ok(CommandOutput::status(
            i32::from(failed),
            text_or_none(sections.join("\n\n")),
        ))
    }
);

// ---------------------------------------------------------------------------
// cd
// ---------------------------------------------------------------------------

// `cd` with no argument (`$HOME`) and `cd -` (`$OLDPWD`) need shell
// variables, which commands cannot see: the executor rewrites those forms
// before dispatch and records `OLDPWD` afterwards
// (`CommandRegistry::run_cd`). This command sees a plain path.
define_command!(
    CdCmd,
    "cd",
    "Change working directory",
    "cd [path|-]",
    "filesystem",
    |args, env| {
        let target = match args {
            [] => "/".to_string(),
            [path] => resolve_path(&env.cwd, path),
            _ => return Err(OasisError::Command("cd: too many arguments".into())),
        };
        let meta = env.vfs.stat(&target)?;
        if meta.kind != EntryKind::Directory {
            return Err(OasisError::Command(
                format!("not a directory: {target}").into(),
            ));
        }
        env.cwd = target;
        Ok(CommandOutput::None)
    }
);

// ---------------------------------------------------------------------------
// pwd
// ---------------------------------------------------------------------------

define_command!(
    PwdCmd,
    "pwd",
    "Print working directory",
    "pwd",
    "filesystem",
    |_args, env| { Ok(CommandOutput::Text(env.cwd.clone())) }
);

// ---------------------------------------------------------------------------
// cat
// ---------------------------------------------------------------------------

const CAT_USAGE: &str = "cat [-n] [file...]";

define_command!(
    CatCmd,
    "cat",
    "Display file contents",
    CAT_USAGE,
    "filesystem",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("n"), CAT_USAGE)?;
        // `echo x | cat`, `cat < f`, `cat <<< word`: pass stdin through.
        if flags.positional.is_empty() && env.stdin.is_none() {
            return Err(OasisError::Command(format!("usage: {CAT_USAGE}").into()));
        }
        let mut inputs = read_inputs("cat", &flags.positional, env)?;
        let mut text = String::new();
        for (_, part) in std::mem::take(&mut inputs.texts) {
            // Each file starts on its own line.
            if text.is_empty() {
                text = part;
                continue;
            }
            if !text.ends_with('\n') && !part.is_empty() {
                text.push('\n');
            }
            text.push_str(&part);
        }
        if flags.has('n') {
            let lines: Vec<String> = text
                .lines()
                .enumerate()
                .map(|(i, line)| format!("{:>6}  {line}", i + 1))
                .collect();
            text = lines.join("\n");
        }
        Ok(inputs.finish(0, CommandOutput::Text(text)))
    }
);

// ---------------------------------------------------------------------------
// mkdir
// ---------------------------------------------------------------------------

define_command!(
    MkdirCmd,
    "mkdir",
    "Create a directory",
    MKDIR_USAGE,
    "filesystem",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("p"), MKDIR_USAGE)?;
        require_args(&flags.positional, 1, MKDIR_USAGE)?;
        for arg in &flags.positional {
            let path = resolve_path(&env.cwd, arg);
            if flags.has('p') {
                mkdir_parents(env.vfs, &path)?;
            } else {
                env.vfs.mkdir(&path)?;
            }
        }
        Ok(CommandOutput::None)
    }
);

const MKDIR_USAGE: &str = "mkdir [-p] <path>...";

/// `mkdir -p`: create `path` and any missing ancestors; an existing
/// directory is fine, an existing file is an error.
fn mkdir_parents(vfs: &mut dyn oasis_vfs::Vfs, path: &str) -> Result<()> {
    let mut prefix = String::new();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        prefix.push('/');
        prefix.push_str(part);
        match vfs.stat(&prefix) {
            Ok(meta) if meta.kind == EntryKind::Directory => {},
            Ok(_) => {
                return Err(OasisError::Command(
                    format!("mkdir: not a directory: {prefix}").into(),
                ));
            },
            Err(_) => vfs.mkdir(&prefix)?,
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// rm
// ---------------------------------------------------------------------------

define_command!(
    RmCmd,
    "rm",
    "Remove files or directories",
    RM_USAGE,
    "filesystem",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("rRf"), RM_USAGE)?;
        let (recursive, force) = (flags.has('r') || flags.has('R'), flags.has('f'));
        if !force {
            require_args(&flags.positional, 1, RM_USAGE)?;
        }
        let cwd = env.cwd.clone();
        transfer_each("rm", &flags.positional, env, |vfs, operand| {
            // `rm -rf "$UNSET"` must not mean the working directory.
            if operand.is_empty() && force {
                return Ok(None);
            }
            let path = &operand_path("rm", &cwd, operand)?;
            if is_dot_operand(operand) {
                return Err(OasisError::Command(
                    format!("rm: refusing to remove '.' or '..': {operand}").into(),
                ));
            }
            if path == "/" {
                return Err(OasisError::Command("rm: refusing to remove '/'".into()));
            }
            let meta = match vfs.stat(path) {
                Ok(meta) => meta,
                Err(_) if force => return Ok(None),
                Err(e) => return Err(e),
            };
            if meta.kind != EntryKind::Directory || vfs.is_symlink(path) {
                vfs.remove(path)?;
            } else if recursive {
                remove_tree(vfs, path, 0)?;
            } else if vfs.readdir(path)?.is_empty() {
                vfs.remove(path)?;
            } else {
                return Err(OasisError::Command(
                    format!("rm: {path}: directory not empty (use -r)").into(),
                ));
            }
            Ok(None)
        })
    }
);

const RM_USAGE: &str = "rm [-rf] <path>...";

/// Directory depth the recursive commands descend before giving up.
const MAX_TREE_DEPTH: usize = 64;

/// Remove `dir` and everything under it, deepest first.
fn remove_tree(vfs: &mut dyn oasis_vfs::Vfs, dir: &str, depth: usize) -> Result<()> {
    if depth >= MAX_TREE_DEPTH {
        return Err(OasisError::Command(
            format!("rm: {dir}: nested deeper than {MAX_TREE_DEPTH}").into(),
        ));
    }
    for entry in vfs.readdir(dir)? {
        let child = format!("{}/{}", dir.trim_end_matches('/'), entry.name);
        // A link to a directory lists as a directory: remove the link,
        // never the files of its target (as GNU `rm -r` does).
        if entry.kind == EntryKind::Directory && !vfs.is_symlink(&child) {
            remove_tree(vfs, &child, depth + 1)?;
        } else {
            vfs.remove(&child)?;
        }
    }
    vfs.remove(dir)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// clear
// ---------------------------------------------------------------------------

define_command!(
    ClearCmd,
    "clear",
    "Clear terminal output",
    "clear",
    "general",
    |_args, _env| { Ok(CommandOutput::Clear) }
);

// ---------------------------------------------------------------------------
// status
// ---------------------------------------------------------------------------

define_command!(
    StatusCmd,
    "status",
    "Show system status",
    "status",
    "general",
    |_args, env| {
        let mut lines = Vec::new();
        lines.push(concat!("OASIS_OS v", env!("CARGO_PKG_VERSION")).to_string());
        lines.push(format!("cwd: {}", env.cwd));
        match env.vfs.readdir("/") {
            Ok(entries) => lines.push(format!("root entries: {}", entries.len())),
            Err(_) => lines.push("root entries: (error reading)".to_string()),
        }
        Ok(CommandOutput::Text(lines.join("\n")))
    }
);

// ---------------------------------------------------------------------------
// touch
// ---------------------------------------------------------------------------

define_command!(
    TouchCmd,
    "touch",
    "Create an empty file",
    "touch <file>...",
    "filesystem",
    |args, env| {
        require_args(args, 1, "touch <file>...")?;
        for arg in args {
            let path = operand_path("touch", &env.cwd, arg)?;
            if !env.vfs.exists(&path) {
                env.vfs.write(&path, &[])?;
            }
        }
        Ok(CommandOutput::None)
    }
);

// ---------------------------------------------------------------------------
// cp / mv
// ---------------------------------------------------------------------------

const CP_USAGE: &str = "cp [-rnv] <src>... <dst>";
const MV_USAGE: &str = "mv [-nv] <src>... <dst>";

/// The path operand `arg` of `command` names. An empty one names nothing
/// (it is not the working directory).
fn operand_path(command: &str, cwd: &str, arg: &str) -> Result<String> {
    if arg.is_empty() {
        return Err(OasisError::Command(
            format!("{command}: '': no such path").into(),
        ));
    }
    Ok(resolve_path(cwd, arg))
}

/// Whether the last component of `operand` is `.` or `..`.
fn is_dot_operand(operand: &str) -> bool {
    let last = operand.trim_end_matches('/').rsplit('/').next();
    matches!(last, Some("." | ".."))
}

/// Split `cp` / `mv` operands into sources and the destination's path.
/// Several sources need an existing directory to go into.
fn transfer_operands<'o, 'a>(
    command: &str,
    usage: &str,
    operands: &'o [&'a str],
    env: &Environment<'_>,
) -> Result<(&'o [&'a str], String)> {
    let [sources @ .., last] = operands else {
        return Err(OasisError::Command(format!("usage: {usage}").into()));
    };
    if sources.is_empty() {
        return Err(OasisError::Command(
            format!("{command}: missing destination after '{last}'\nusage: {usage}").into(),
        ));
    }
    let dst = operand_path(command, &env.cwd, last)?;
    if !is_dir(env.vfs, &dst) && (sources.len() > 1 || last.ends_with('/')) {
        return Err(OasisError::Command(
            format!("{command}: {last}: not a directory").into(),
        ));
    }
    Ok((sources, dst))
}

/// Where `src` goes: an existing directory receives it under its own base
/// name (`mv a.txt dir` -> `dir/a.txt`).
fn transfer_target(vfs: &dyn Vfs, src: &str, dst: &str) -> String {
    if dst == src || !is_dir(vfs, dst) {
        return dst.to_string();
    }
    child(dst, src.rsplit('/').next().unwrap_or(src))
}

/// Record that `src` goes to `dst`. Of several sources with the same name
/// only the first may: the next would overwrite it (`mv a/x b/x dir`).
fn note_target(command: &str, src: &str, dst: &str, written: &mut BTreeSet<String>) -> Result<()> {
    if written.insert(dst.to_string()) {
        return Ok(());
    }
    Err(OasisError::Command(
        format!("{command}: will not overwrite just-created '{dst}' with '{src}'").into(),
    ))
}

/// Reject copying or moving `src` onto itself or into its own subtree.
fn check_transfer(command: &str, src: &str, dst: &str) -> Result<()> {
    if dst == src {
        return Err(OasisError::Command(
            format!("{command}: '{src}' and '{dst}' are the same file").into(),
        ));
    }
    if src == "/" || dst.starts_with(&format!("{src}/")) {
        return Err(OasisError::Command(
            format!("{command}: cannot put '{src}' into itself ('{dst}')").into(),
        ));
    }
    Ok(())
}

/// Do `one` for every source, reporting failures of single files and going
/// on when there are several.
fn transfer_each(
    command: &str,
    sources: &[&str],
    env: &mut Environment<'_>,
    mut one: impl FnMut(&mut dyn Vfs, &str) -> Result<Option<String>>,
) -> Result<CommandOutput> {
    let mut lines = Vec::new();
    let mut failed = false;
    for src in sources {
        match one(env.vfs, src) {
            Ok(line) => lines.extend(line),
            Err(e) if sources.len() == 1 => return Err(e),
            Err(e) => {
                complain(env, command, &error_text(&e));
                failed = true;
            },
        }
    }
    Ok(CommandOutput::status(
        i32::from(failed),
        text_or_none(lines.join("\n")),
    ))
}

fn copy_file(vfs: &mut dyn Vfs, src: &str, dst: &str) -> Result<()> {
    let size = vfs.stat(src)?.size;
    if size > COPY_MAX_SIZE {
        return Err(OasisError::Command(
            format!("{src}: file too large ({size} bytes, max {COPY_MAX_SIZE})").into(),
        ));
    }
    let data = vfs.read(src)?;
    vfs.write(dst, &data)
}

/// Copy directory `src` to `dst`, merging into an existing directory.
fn copy_tree(vfs: &mut dyn Vfs, src: &str, dst: &str, depth: usize) -> Result<()> {
    if depth >= MAX_TREE_DEPTH {
        return Err(OasisError::Command(
            format!("cp: {src}: nested deeper than {MAX_TREE_DEPTH}").into(),
        ));
    }
    let entries = vfs.readdir(src)?;
    vfs.mkdir(dst)?;
    for entry in entries {
        let (from, to) = (child(src, &entry.name), child(dst, &entry.name));
        if entry.kind == EntryKind::Directory {
            copy_tree(vfs, &from, &to, depth + 1)?;
        } else {
            copy_file(vfs, &from, &to)?;
        }
    }
    Ok(())
}

define_command!(
    CpCmd,
    "cp",
    "Copy files (-r: directories)",
    CP_USAGE,
    "filesystem",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("rRafnpv"), CP_USAGE)?;
        let recursive = flags.has('r') || flags.has('R') || flags.has('a');
        let (sources, dst) = transfer_operands("cp", CP_USAGE, &flags.positional, env)?;
        let cwd = env.cwd.clone();
        let mut written = BTreeSet::new();
        transfer_each("cp", sources, env, |vfs, operand| {
            let src = &operand_path("cp", &cwd, operand)?;
            let from_dir = vfs.stat(src)?.kind == EntryKind::Directory;
            if from_dir && !recursive {
                return Err(OasisError::Command(
                    format!("cp: {src} is a directory (use -r)").into(),
                ));
            }
            // `cp -r . dir` copies what is in `.`, not a directory of the
            // name `.` happens to have.
            let dst = if is_dot_operand(operand) {
                dst.clone()
            } else {
                transfer_target(vfs, src, &dst)
            };
            check_transfer("cp", src, &dst)?;
            if !from_dir {
                note_target("cp", src, &dst, &mut written)?;
            }
            if flags.has('n') && vfs.exists(&dst) {
                return Ok(None);
            }
            if from_dir {
                copy_tree(vfs, src, &dst, 0)?;
            } else {
                copy_file(vfs, src, &dst)?;
            }
            Ok(flags.has('v').then(|| format!("{src} -> {dst}")))
        })
    }
);

define_command!(
    MvCmd,
    "mv",
    "Move/rename files or directories",
    MV_USAGE,
    "filesystem",
    |args, env| {
        let flags = parse_flags(args, &FlagSpec::switches("fnv"), MV_USAGE)?;
        let (sources, dst) = transfer_operands("mv", MV_USAGE, &flags.positional, env)?;
        let cwd = env.cwd.clone();
        let mut written = BTreeSet::new();
        transfer_each("mv", sources, env, |vfs, operand| {
            let src = &operand_path("mv", &cwd, operand)?;
            if is_dot_operand(operand) {
                return Err(OasisError::Command(
                    format!("mv: cannot move '{operand}'").into(),
                ));
            }
            // Fails (without side effects) when the source does not exist.
            vfs.stat(src)?;
            let dst = transfer_target(vfs, src, &dst);
            check_transfer("mv", src, &dst)?;
            note_target("mv", src, &dst, &mut written)?;
            if flags.has('n') && vfs.exists(&dst) {
                return Ok(None);
            }
            if is_dir(vfs, &dst) {
                return Err(OasisError::Command(
                    format!("mv: destination exists and is a directory: {dst}").into(),
                ));
            }
            // A rename moves files and whole directories without copying.
            vfs.rename(src, &dst)?;
            Ok(flags.has('v').then(|| format!("{src} -> {dst}")))
        })
    }
);

// ---------------------------------------------------------------------------
// find
// ---------------------------------------------------------------------------

const FIND_USAGE: &str = "find [path...] [-name <glob>] [-iname <glob>] [-type f|d] [-empty] \
                          [-maxdepth N] [-mindepth N] [!] | find [path] <text>";

/// One condition of a `find` command line.
enum Test {
    Name { glob: String, ignore_case: bool },
    Path(String),
    Kind(EntryKind),
    Empty,
}

struct Find {
    /// Conditions (all must hold) and whether each is negated.
    tests: Vec<(Test, bool)>,
    min_depth: usize,
    max_depth: usize,
    results: Vec<String>,
}

impl Find {
    fn matches(&self, vfs: &dyn Vfs, path: &str, shown: &str, kind: EntryKind, size: u64) -> bool {
        let name = match shown.trim_end_matches('/').rsplit('/').next() {
            Some(name) if !name.is_empty() => name,
            _ => shown,
        };
        self.tests.iter().all(|(test, negate)| {
            let holds = match test {
                Test::Name { glob, ignore_case } if *ignore_case => {
                    crate::expander::glob_match(&glob.to_lowercase(), &name.to_lowercase())
                },
                Test::Name { glob, .. } => crate::expander::glob_match(glob, name),
                Test::Path(glob) => crate::expander::glob_match(glob, shown),
                Test::Kind(k) => *k == kind,
                Test::Empty if kind == EntryKind::File => size == 0,
                Test::Empty => vfs.readdir(path).is_ok_and(|e| e.is_empty()),
            };
            holds != *negate
        })
    }

    /// Visit `path` (shown as `shown`) and what is below it.
    fn visit(
        &mut self,
        vfs: &dyn Vfs,
        path: &str,
        shown: &str,
        kind: EntryKind,
        size: u64,
        depth: usize,
    ) -> Result<()> {
        if depth >= self.min_depth && self.matches(vfs, path, shown, kind, size) {
            self.results.push(shown.to_string());
        }
        if kind != EntryKind::Directory
            || depth >= self.max_depth
            || depth > 0 && vfs.is_symlink(path)
        {
            return Ok(());
        }
        for entry in vfs.readdir(path)? {
            self.visit(
                vfs,
                &child(path, &entry.name),
                &child(shown, &entry.name),
                entry.kind,
                entry.size,
                depth + 1,
            )?;
        }
        Ok(())
    }
}

define_command!(
    FindCmd,
    "find",
    "Find files by name, type or depth",
    FIND_USAGE,
    "filesystem",
    |args, env| {
        let error = |msg: String| OasisError::Command(format!("find: {msg}").into());
        let split = args
            .iter()
            .position(|a| *a == "!" || a.starts_with('-') && a.len() > 1)
            .unwrap_or(args.len());
        let (paths, mut rest) = args.split_at(split);
        let mut find = Find {
            tests: Vec::new(),
            min_depth: 0,
            max_depth: MAX_TREE_DEPTH,
            results: Vec::new(),
        };
        let mut roots: Vec<String> = paths.iter().map(|p| (*p).to_string()).collect();
        // The short form `find [path] TEXT`: names containing TEXT, or
        // matching it when it is a pattern. A lone directory is listed.
        if rest.is_empty()
            && let [.., text] = paths
            && (paths.len() == 2
                || paths.len() == 1 && !env.vfs.exists(&resolve_path(&env.cwd, text)))
        {
            roots.pop();
            if roots.is_empty() {
                roots.push(env.cwd.clone());
            }
            let glob = if text.contains(['*', '?', '[']) {
                (*text).to_string()
            } else {
                format!("*{text}*")
            };
            find.min_depth = 1;
            find.tests.push((
                Test::Name {
                    glob,
                    ignore_case: false,
                },
                false,
            ));
        }
        if roots.is_empty() {
            roots.push(".".to_string());
        }
        let mut negate = false;
        while let [option, tail @ ..] = rest {
            rest = tail;
            match *option {
                "!" | "-not" => {
                    negate = !negate;
                    continue;
                },
                "-print" | "-a" | "-and" => continue,
                "-empty" => {
                    find.tests.push((Test::Empty, std::mem::take(&mut negate)));
                    continue;
                },
                "-name" | "-iname" | "-path" | "-type" | "-maxdepth" | "-mindepth" => {},
                "-exec" | "-delete" => {
                    return Err(error(format!(
                        "{option} is not supported; pipe the result: find ... | xargs <command>"
                    )));
                },
                other => {
                    return Err(error(format!(
                        "unknown condition '{other}'\nusage: {FIND_USAGE}"
                    )));
                },
            }
            let [value, tail @ ..] = rest else {
                return Err(error(format!("{option} needs a value")));
            };
            rest = tail;
            let test = match (*option, *value) {
                ("-name" | "-iname", glob) => Test::Name {
                    glob: glob.to_string(),
                    ignore_case: *option == "-iname",
                },
                ("-path", glob) => Test::Path(glob.to_string()),
                ("-type", "f") => Test::Kind(EntryKind::File),
                ("-type", "d") => Test::Kind(EntryKind::Directory),
                ("-type", other) => {
                    return Err(error(format!(
                        "-type {other}: use f (file) or d (directory)"
                    )));
                },
                (_, depth) => {
                    let depth: usize = depth
                        .parse()
                        .map_err(|_| error(format!("{option} {depth}: not a number")))?;
                    if *option == "-maxdepth" {
                        find.max_depth = depth.min(MAX_TREE_DEPTH);
                    } else {
                        find.min_depth = depth;
                    }
                    continue;
                },
            };
            find.tests.push((test, std::mem::take(&mut negate)));
        }
        let mut failed = false;
        for root in &roots {
            let path = resolve_path(&env.cwd, root);
            let vfs = &*env.vfs;
            let result = vfs
                .stat(&path)
                .and_then(|meta| find.visit(vfs, &path, root, meta.kind, meta.size, 0));
            match result {
                Ok(()) => {},
                Err(e) if roots.len() == 1 => return Err(e),
                Err(e) => {
                    complain(env, "find", &error_text(&e));
                    failed = true;
                },
            }
        }
        Ok(CommandOutput::status(
            i32::from(failed),
            text_or_none(find.results.join("\n")),
        ))
    }
);

// ---------------------------------------------------------------------------
// basename / dirname
// ---------------------------------------------------------------------------

define_command!(
    BasenameCmd,
    "basename",
    "Print the last component of a path",
    "basename <path> [suffix]",
    "filesystem",
    |args, _env| {
        let (path, suffix) = match args {
            [path] => (*path, ""),
            [path, suffix] => (*path, *suffix),
            _ => {
                return Err(OasisError::Command(
                    "usage: basename <path> [suffix]".into(),
                ));
            },
        };
        let trimmed = path.trim_end_matches('/');
        let name = match trimmed.rsplit('/').next() {
            Some("") | None if !path.is_empty() => "/",
            name => name.unwrap_or(""),
        };
        let name = match name.strip_suffix(suffix) {
            Some(stem) if !stem.is_empty() => stem,
            _ => name,
        };
        Ok(CommandOutput::Text(name.to_string()))
    }
);

define_command!(
    DirnameCmd,
    "dirname",
    "Print a path without its last component",
    "dirname <path>...",
    "filesystem",
    |args, _env| {
        require_args(args, 1, "dirname <path>...")?;
        let lines: Vec<&str> = args
            .iter()
            .map(|path| {
                let trimmed = path.trim_end_matches('/');
                match trimmed.rfind('/') {
                    Some(i) if !trimmed[..i].trim_end_matches('/').is_empty() => {
                        trimmed[..i].trim_end_matches('/')
                    },
                    Some(_) => "/",
                    None if trimmed.is_empty() && !path.is_empty() => "/",
                    None => ".",
                }
            })
            .collect();
        Ok(CommandOutput::Text(lines.join("\n")))
    }
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{assert_clear, assert_text};
    use crate::{CommandOutput, CommandRegistry, Environment};
    use oasis_vfs::{MemoryVfs, Vfs};

    fn setup() -> (CommandRegistry, MemoryVfs) {
        let mut reg = CommandRegistry::new();
        register_core_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        vfs.mkdir("/home").unwrap();
        vfs.mkdir("/home/user").unwrap();
        vfs.write("/home/user/readme.txt", b"Hello OASIS").unwrap();
        (reg, vfs)
    }

    fn exec(
        reg: &CommandRegistry,
        vfs: &mut MemoryVfs,
        cwd: &mut String,
        line: &str,
    ) -> Result<CommandOutput> {
        let mut env = Environment {
            cwd: cwd.clone(),
            vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        let result = reg.execute(line, &mut env);
        *cwd = env.cwd;
        result
    }

    #[test]
    fn pwd_shows_cwd() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/home".to_string();
        assert_eq!(
            assert_text!(exec(&reg, &mut vfs, &mut cwd, "pwd").unwrap()),
            "/home"
        );
    }

    #[test]
    fn ls_root() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert!(assert_text!(exec(&reg, &mut vfs, &mut cwd, "ls").unwrap()).contains("home"));
    }

    #[test]
    fn ls_with_path() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert!(
            assert_text!(exec(&reg, &mut vfs, &mut cwd, "ls /home/user").unwrap())
                .contains("readme.txt")
        );
    }

    #[test]
    fn cd_and_pwd() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        exec(&reg, &mut vfs, &mut cwd, "cd /home/user").unwrap();
        assert_eq!(cwd, "/home/user");
    }

    #[test]
    fn cd_relative() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/home".to_string();
        exec(&reg, &mut vfs, &mut cwd, "cd user").unwrap();
        assert_eq!(cwd, "/home/user");
    }

    #[test]
    fn cd_dotdot() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/home/user".to_string();
        exec(&reg, &mut vfs, &mut cwd, "cd ..").unwrap();
        assert_eq!(cwd, "/home");
    }

    #[test]
    fn cat_file() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert_eq!(
            assert_text!(exec(&reg, &mut vfs, &mut cwd, "cat /home/user/readme.txt").unwrap()),
            "Hello OASIS"
        );
    }

    #[test]
    fn cat_no_args() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert!(exec(&reg, &mut vfs, &mut cwd, "cat").is_err());
    }

    #[test]
    fn mkdir_creates_dir() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        exec(&reg, &mut vfs, &mut cwd, "mkdir /tmp").unwrap();
        assert!(vfs.exists("/tmp"));
    }

    #[test]
    fn rm_removes_file() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        exec(&reg, &mut vfs, &mut cwd, "rm /home/user/readme.txt").unwrap();
        assert!(!vfs.exists("/home/user/readme.txt"));
    }

    #[test]
    fn clear_returns_clear() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert_clear!(exec(&reg, &mut vfs, &mut cwd, "clear").unwrap());
    }

    #[test]
    fn status_shows_info() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        let s = assert_text!(exec(&reg, &mut vfs, &mut cwd, "status").unwrap());
        assert!(s.contains("OASIS_OS"));
        assert!(s.contains("cwd: /"));
    }

    #[test]
    fn touch_creates_file() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        exec(&reg, &mut vfs, &mut cwd, "mkdir /tmp").unwrap();
        exec(&reg, &mut vfs, &mut cwd, "touch /tmp/new.txt").unwrap();
        assert!(vfs.exists("/tmp/new.txt"));
        assert_eq!(vfs.read("/tmp/new.txt").unwrap(), b"");
    }

    #[test]
    fn cp_copies_file() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        exec(
            &reg,
            &mut vfs,
            &mut cwd,
            "cp /home/user/readme.txt /home/user/copy.txt",
        )
        .unwrap();
        assert!(vfs.exists("/home/user/copy.txt"));
        assert_eq!(vfs.read("/home/user/copy.txt").unwrap(), b"Hello OASIS");
        // Original still exists.
        assert!(vfs.exists("/home/user/readme.txt"));
    }

    #[test]
    fn cp_no_args() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert!(exec(&reg, &mut vfs, &mut cwd, "cp").is_err());
    }

    #[test]
    fn mv_moves_file() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        exec(
            &reg,
            &mut vfs,
            &mut cwd,
            "mv /home/user/readme.txt /home/moved.txt",
        )
        .unwrap();
        assert!(!vfs.exists("/home/user/readme.txt"));
        assert!(vfs.exists("/home/moved.txt"));
        assert_eq!(vfs.read("/home/moved.txt").unwrap(), b"Hello OASIS");
    }

    #[test]
    fn mv_no_args() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert!(exec(&reg, &mut vfs, &mut cwd, "mv").is_err());
    }

    #[test]
    fn find_by_name() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        assert!(
            assert_text!(exec(&reg, &mut vfs, &mut cwd, "find / readme").unwrap())
                .contains("/home/user/readme.txt")
        );
    }

    #[test]
    fn find_no_matches() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/".to_string();
        // No placeholder text: `find` output feeds pipes and loops.
        let out = exec(&reg, &mut vfs, &mut cwd, "find / zzzzz").unwrap();
        assert!(matches!(out, CommandOutput::None), "{out:?}");
    }

    #[test]
    fn find_lists_everything_without_arguments() {
        let (reg, mut vfs) = setup();
        let mut cwd = "/home".to_string();
        assert_eq!(
            assert_text!(exec(&reg, &mut vfs, &mut cwd, "find").unwrap()),
            ".\n./user\n./user/readme.txt"
        );
    }
}
