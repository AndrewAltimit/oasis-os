//! Text processing commands: head, tail, wc, tac, rev, nl, grep, sed, sort,
//! uniq, tee, tr, cut, diff, echo, printf.
//!
//! Each command family lives in its own submodule:
//!
//! - `lines` -- `head`, `tail`, `wc`, `tac`, `rev`, `nl`
//! - `filter` -- `sort`, `uniq`
//! - `grep`, `sed` -- on the crate's regular expressions
//! - `print` -- `echo`, `printf`
//! - `stream` -- `tee`, `tr`, `cut`
//! - `diff` -- `diff`
//!
//! Input files (or stdin) are read through `cmd_helpers::read_inputs`.

use crate::interpreter::CommandRegistry;

mod diff;
mod filter;
mod grep;
mod lines;
mod print;
mod sed;
mod stream;
#[cfg(test)]
mod tests;

/// Register the text processing commands (see the module docs).
pub fn register_text_commands(reg: &mut CommandRegistry) {
    lines::register(reg);
    filter::register(reg);
    grep::register(reg);
    sed::register(reg);
    print::register(reg);
    stream::register(reg);
    diff::register(reg);
}
