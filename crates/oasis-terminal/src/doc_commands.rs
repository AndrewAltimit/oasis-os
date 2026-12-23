//! Documentation and onboarding commands: man, tutorial, motd.

use oasis_types::error::OasisError;
#[cfg(test)]
use oasis_types::error::Result;

use crate::interpreter::CommandOutput;

// ---------------------------------------------------------------------------
// man
// ---------------------------------------------------------------------------

define_command!(
    ManCmd,
    "man",
    "Display manual page for a command",
    "man <command>",
    "general",
    |args, env| {
        let name = args
            .first()
            .copied()
            .ok_or_else(|| OasisError::Command("usage: man <command>".into()))?;

        let man_path = format!("/usr/share/man/{name}.txt");
        if env.vfs.exists(&man_path) {
            let data = env.vfs.read(&man_path)?;
            Ok(CommandOutput::Text(
                String::from_utf8_lossy(&data).into_owned(),
            ))
        } else {
            // Fall back to help-style output if no man page exists.
            Err(OasisError::Command(
                format!(
                    "No manual entry for '{name}'.\n\
                 Try 'help {name}' for brief usage."
                )
                .into(),
            ))
        }
    }
);

// ---------------------------------------------------------------------------
// tutorial
// ---------------------------------------------------------------------------

/// Lesson content for the interactive tutorial.
const LESSONS: &[(&str, &str)] = &[
    (
        "Welcome",
        "Welcome to the OASIS OS terminal!\n\n\
         This tutorial will guide you through the basics.\n\
         Type 'tutorial next' to advance, or 'tutorial <n>' to jump to a lesson.\n\n\
         Lessons:\n\
         1. Welcome (this page)\n\
         2. Navigation\n\
         3. Files\n\
         4. Pipes & Redirection\n\
         5. Variables & Aliases\n\
         6. Scripting\n\
         7. Tips & Tricks",
    ),
    (
        "Navigation",
        "NAVIGATION\n\n\
         pwd          - Show current directory\n\
         ls [-al] [path] - List directory contents (-a: dotfiles)\n\
         cd [path|-]  - Change directory (home / previous)\n\
         tree [path]  - Display directory tree\n\n\
         Try it: type 'ls /' to see the root directory.",
    ),
    (
        "Files",
        "FILE OPERATIONS\n\n\
         cat <file>...      - Display file contents\n\
         write <file> text  - Write text to a file\n\
         append <file> text - Append text to a file\n\
         mkdir [-p] <dir>   - Create a directory (and parents)\n\
         cp [-r] <src> <dst> - Copy files (-r: directories)\n\
         mv <src> <dst>     - Move/rename a file\n\
         rm [-rf] <path>    - Delete a file or directory (-r: tree)\n\
         stat <path>        - Show file details\n\n\
         Try it: type 'write /tmp/hello.txt Hello World'",
    ),
    (
        "Pipes & Redirection",
        "PIPES & REDIRECTION\n\n\
         cmd1 | cmd2   - Pipe output of cmd1 into cmd2\n\
         cmd > file    - Redirect output to file (overwrite)\n\
         cmd >> file   - Redirect output to file (append)\n\
         cmd1 && cmd2  - Run cmd2 only if cmd1 succeeds\n\
         cmd1 || cmd2  - Run cmd2 only if cmd1 fails\n\
         cmd1 ; cmd2   - Run both commands\n\n\
         Try it: type 'echo hello world | wc -w'",
    ),
    (
        "Variables & Aliases",
        "VARIABLES & ALIASES\n\n\
         VAR=value        - Set a variable\n\
         echo $VAR        - Use a variable\n\
         unset VAR        - Remove a variable\n\
         env              - List all variables\n\
         alias ll=ls      - Create an alias\n\
         unalias ll       - Remove an alias\n\n\
         Built-in variables: $CWD, $USER, $SHELL, $HOME\n\n\
         $((2 + 3))       - Arithmetic\n\n\
         Try it: type 'NAME=OASIS; echo Hello $NAME'",
    ),
    (
        "Scripting",
        "SCRIPTING\n\n\
         Scripts are plain text files with one command per line.\n\
         Run them with: run <script-path>\n\n\
         Control flow:\n\
         if <condition>     for VAR in ITEMS\n\
         then               do\n\
           commands           commands\n\
         else               done\n\
           commands\n\
         fi                 while <condition>\n\
                            do\n\
                              commands\n\
                            done\n\n\
         A condition is true when its command exits 0\n\
         (see $?). 'test' / '[ ... ]' only set the status:\n\
         test -f /path   (file exists)\n\
         [ -d /path ]    (directory exists)\n\
         test a = b      (string equality)\n\
         ! cmd           (negate a status)\n\
         cmd &           (run cmd later, as a job)",
    ),
    (
        "Tips & Tricks",
        "TIPS & TRICKS\n\n\
         help             - List all commands by category\n\
         help <cmd>       - Show detailed help for a command\n\
         help <word>      - Find commands by what they do\n\
         help syntax      - The shell language on one page\n\
         which <cmd>      - Check if a command exists\n\
         history          - Show command history\n\
         !!               - Repeat last command\n\
         !n               - Repeat command number n\n\
         cal              - Show a calendar\n\
         fortune          - Get a random tip\n\
         banner <text>    - Large ASCII text\n\
         time <cmd>       - Measure execution time\n\n\
         That's the end of the tutorial. Happy hacking!",
    ),
];

define_command!(
    TutorialCmd,
    "tutorial",
    "Interactive terminal tutorial",
    "tutorial [next|<lesson_number>|list]",
    "general",
    |args, env| {
        let progress_path = "/home/.tutorial_progress";

        // Read current progress.
        let current: usize = if env.vfs.exists(progress_path) {
            let data = env.vfs.read(progress_path)?;
            String::from_utf8_lossy(&data).trim().parse().unwrap_or(0)
        } else {
            0
        };

        let subcmd = args.first().copied().unwrap_or("show");

        match subcmd {
            "list" => {
                let mut out = String::from("Tutorial Lessons:\n");
                for (i, (title, _)) in LESSONS.iter().enumerate() {
                    let marker = if i < current {
                        "[x]"
                    } else if i == current {
                        "[>]"
                    } else {
                        "[ ]"
                    };
                    out.push_str(&format!("  {marker} {}. {title}\n", i + 1));
                }
                Ok(CommandOutput::Text(out))
            },
            "next" => {
                let next = current + 1;
                if next >= LESSONS.len() {
                    Ok(CommandOutput::Text(
                        "You've completed all lessons! Use 'tutorial 1' to restart.".to_string(),
                    ))
                } else {
                    // Save progress.
                    env.vfs.write(progress_path, next.to_string().as_bytes())?;
                    let (title, content) = LESSONS[next];
                    Ok(CommandOutput::Text(format!(
                        "--- Lesson {}: {} ---\n\n{}",
                        next + 1,
                        title,
                        content
                    )))
                }
            },
            "show" => {
                let (title, content) = LESSONS[current.min(LESSONS.len() - 1)];
                Ok(CommandOutput::Text(format!(
                    "--- Lesson {}: {} ---\n\n{}",
                    current + 1,
                    title,
                    content
                )))
            },
            n => {
                // Jump to specific lesson.
                if let Ok(num) = n.parse::<usize>() {
                    if num == 0 || num > LESSONS.len() {
                        return Err(OasisError::Command(
                            format!("Lesson number must be 1-{}", LESSONS.len()).into(),
                        ));
                    }
                    let idx = num - 1;
                    // Save progress.
                    env.vfs.write(progress_path, idx.to_string().as_bytes())?;
                    let (title, content) = LESSONS[idx];
                    Ok(CommandOutput::Text(format!(
                        "--- Lesson {num}: {title} ---\n\n{content}"
                    )))
                } else {
                    Err(OasisError::Command(
                        format!("unknown subcommand: {n}\nusage: tutorial [list|<number>|reset]")
                            .into(),
                    ))
                }
            },
        }
    }
);

// ---------------------------------------------------------------------------
// motd
// ---------------------------------------------------------------------------

define_command!(
    MotdCmd,
    "motd",
    "Display the message of the day",
    "motd",
    "general",
    |_args, env| {
        let motd_path = "/etc/motd";
        if env.vfs.exists(motd_path) {
            let data = env.vfs.read(motd_path)?;
            Ok(CommandOutput::Text(
                String::from_utf8_lossy(&data).into_owned(),
            ))
        } else {
            Ok(CommandOutput::Text(default_motd()))
        }
    }
);

/// Default MOTD when no /etc/motd file exists.
fn default_motd() -> String {
    // (No `\` line continuations: they swallow the art's indentation.)
    [
        r"  ___   _   ___ ___ ___    ___  ___",
        r" / _ \ / \ / __|_ _/ __|  / _ \/ __|",
        r"| (_) / _ \\__ \| |\__ \ | (_) \__ \",
        r" \___/_/ \_|___/___|___/  \___/|___/",
        "",
        "Welcome to OASIS OS!",
        "Type 'help' for commands, 'tutorial' to get started.",
    ]
    .join("\n")
}

register_commands!(register_doc_commands, [ManCmd, TutorialCmd, MotdCmd]);

/// Populate default man pages in the VFS.
///
/// Call this during VFS initialization to pre-populate `/usr/share/man/`.
pub fn populate_man_pages(vfs: &mut dyn oasis_vfs::Vfs) {
    let _ = vfs.mkdir("/usr");
    let _ = vfs.mkdir("/usr/share");
    let _ = vfs.mkdir("/usr/share/man");

    // Core navigation commands.
    let pages: &[(&str, &str)] = &[
        (
            "ls",
            "NAME\n    ls - list directory contents\n\n\
             SYNOPSIS\n\
             \x20   ls [-aAdhlrRS1] [path...]\n\n\
             DESCRIPTION\n\
             \x20   List files and directories (the current directory by default).\n\n\
             OPTIONS\n\
             \x20   -a  Include names starting with '.'\n\
             \x20   -l  Kind and size of each entry\n\
             \x20   -h  With -l: sizes like 1.5K\n\
             \x20   -d  Name directories instead of listing them\n\
             \x20   -R  List subdirectories too\n\
             \x20   -S  Largest first\n\
             \x20   -r  Reverse the order\n\n\
             EXAMPLES\n\
             \x20   ls /home\n\
             \x20   ls -la\n\
             \x20   ls -d */\n",
        ),
        (
            "cd",
            "NAME\n    cd - change directory\n\n\
             SYNOPSIS\n    cd [path|-]\n\n\
             DESCRIPTION\n    Change the current working directory to <path>.\n\
             Use '..' to go up one level. Without a path, go to $HOME;\n\
             'cd -' returns to the previous directory ($OLDPWD).\n\n\
             EXAMPLES\n    cd /home\n    cd ..\n    cd ~/notes\n    cd -\n",
        ),
        (
            "cat",
            "NAME\n    cat - display file contents\n\n\
             SYNOPSIS\n\
             \x20   cat [-n] [file...]\n\n\
             DESCRIPTION\n\
             \x20   Print the files one after another. Without a file, or for '-',\n\
             \x20   print what is piped in.\n\n\
             OPTIONS\n\
             \x20   -n  Number the lines\n\n\
             EXAMPLES\n\
             \x20   cat /etc/motd\n\
             \x20   cat a.txt b.txt > both.txt\n",
        ),
        (
            "echo",
            "NAME\n    echo - display a line of text\n\n\
             SYNOPSIS\n\
             \x20   echo [-neE] [text...]\n\n\
             DESCRIPTION\n\
             \x20   Print the arguments separated by spaces.\n\
             \x20   Variables ($VAR) are replaced except in 'single quotes'.\n\n\
             OPTIONS\n\
             \x20   -e  Turn \\n, \\t and other escapes into characters\n\
             \x20   -n  Accepted (output carries no final newline anyway)\n\n\
             EXAMPLES\n\
             \x20   echo Hello World\n\
             \x20   echo \"Working in $CWD\"\n",
        ),
        (
            "grep",
            "NAME\n    grep - search text for a regular expression\n\n\
             SYNOPSIS\n\
             \x20   grep [options] <pattern> [file...]\n\n\
             DESCRIPTION\n\
             \x20   Print the lines that match. Searches what is piped in when\n\
             \x20   no file is given. Exits 1 when nothing matches.\n\
             \x20   In a pattern . is any character, * repeats, ^ and $ are the\n\
             \x20   ends of the line, [a-z] is a set and \\| separates choices.\n\n\
             OPTIONS\n\
             \x20   -i  Ignore case          -v  Lines that do not match\n\
             \x20   -n  Show line numbers    -c  Count the lines\n\
             \x20   -l  File names only      -o  Matching parts only\n\
             \x20   -w  Whole words          -x  Whole lines\n\
             \x20   -r  Search directories   -q  Exit status only\n\
             \x20   -E  Extended syntax: + ? | ( ) without backslashes\n\
             \x20   -F  Plain text, no special characters\n\
             \x20   -A N, -B N, -C N  Lines of context after, before, around\n\n\
             EXAMPLES\n\
             \x20   grep -i error /var/log/audit.log\n\
             \x20   grep -rn TODO .\n\
             \x20   ls | grep -E '\\.(png|bmp)$'\n",
        ),
        (
            "sed",
            "NAME\n    sed - edit text line by line\n\n\
             SYNOPSIS\n\
             \x20   sed [-nEi] <script> [file...]\n\n\
             DESCRIPTION\n\
             \x20   Apply the script to every line and print the result.\n\
             \x20   Commands: s/old/new/ (flags g, i, p, a number), d delete,\n\
             \x20   p print, q quit, = line number, y/abc/xyz/, a, i, c TEXT.\n\
             \x20   Before a command: a line number, $ (last), /regex/ or a range\n\
             \x20   a,b; ! negates. In new, & is the match and \\1 the first \\(..\\).\n\n\
             OPTIONS\n\
             \x20   -n  Print only what p prints\n\
             \x20   -E  Extended regular expressions\n\
             \x20   -i  Change the files themselves\n\n\
             EXAMPLES\n\
             \x20   sed 's/cat/dog/g' notes.txt\n\
             \x20   sed -n '2,5p' notes.txt\n\
             \x20   sed '/^#/d' settings.conf\n",
        ),
        (
            "find",
            "NAME\n    find - find files\n\n\
             SYNOPSIS\n\
             \x20   find [path...] [conditions]\n\
             \x20   find [path] <text>\n\n\
             DESCRIPTION\n\
             \x20   Print every file and directory below the paths for which all\n\
             \x20   conditions hold. The second form looks for names holding text.\n\n\
             OPTIONS\n\
             \x20   -name GLOB, -iname GLOB  Name (-iname: ignoring case)\n\
             \x20   -type f, -type d         Files or directories only\n\
             \x20   -empty                   Empty files and directories\n\
             \x20   -maxdepth N, -mindepth N How deep to look\n\
             \x20   ! before a condition     Negates it\n\n\
             EXAMPLES\n\
             \x20   find . -name '*.txt'\n\
             \x20   find /home -type d\n\
             \x20   find . -empty | xargs rm\n",
        ),
        (
            "help",
            "NAME\n    help - display command help\n\n\
             SYNOPSIS\n    help [command | category | word | syntax]\n\n\
             DESCRIPTION\n    Without arguments, list all commands by category.\n\
             With a command name, show detailed usage; with a category,\n\
             list its commands; with any other word, list the commands\n\
             that mention it. 'help syntax' sums up the shell language.\n\n\
             EXAMPLES\n    help\n    help grep\n    help syntax\n",
        ),
        (
            "run",
            "NAME\n    run - execute a script file\n\n\
             SYNOPSIS\n    run <path> [args...]\n\n\
             DESCRIPTION\n    Execute commands from a script file.\n\
             Lines starting with '#' are comments.\n\
             $1, $2, ... are its arguments ($@ all, $# how many).\n\
             'source' runs a script in the current shell instead of\n\
             reporting its errors by line. See 'help syntax'.\n\n\
             EXAMPLES\n    run /home/setup.sh\n",
        ),
        (
            "tutorial",
            "NAME\n    tutorial - interactive terminal tutorial\n\n\
             SYNOPSIS\n    tutorial [next|<number>|list]\n\n\
             DESCRIPTION\n    Walk through lessons on using the terminal.\n\
             Progress is saved between sessions.\n\n\
             EXAMPLES\n    tutorial        (show current lesson)\n\
             tutorial next   (advance to next lesson)\n\
             tutorial list   (show all lessons)\n\
             tutorial 3      (jump to lesson 3)\n",
        ),
    ];

    for (name, content) in pages {
        let path = format!("/usr/share/man/{name}.txt");
        let _ = vfs.write(&path, content.as_bytes());
    }
}

/// Populate the default MOTD in the VFS.
pub fn populate_motd(vfs: &mut dyn oasis_vfs::Vfs) {
    let _ = vfs.mkdir("/etc");
    let motd = default_motd();
    let _ = vfs.write("/etc/motd", motd.as_bytes());
}

/// Populate a default shell profile in the VFS.
pub fn populate_profile(vfs: &mut dyn oasis_vfs::Vfs) {
    let _ = vfs.mkdir("/home");
    let profile = "\
# OASIS OS shell profile
# Run once at boot by hosts that call oasis_core::script::run_boot_scripts
# (the desktop shell does), before /etc/startup.sh. Edit the values
# below to change the shell defaults.
set USER=user
set HOME=/home
set SHELL=oasis
";
    let _ = vfs.write("/home/.profile", profile.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::assert_text;
    use crate::{CommandOutput, CommandRegistry, Environment};
    use oasis_vfs::{MemoryVfs, Vfs};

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

    fn setup() -> (CommandRegistry, MemoryVfs) {
        let mut reg = CommandRegistry::new();
        register_doc_commands(&mut reg);
        let mut vfs = MemoryVfs::new();
        populate_man_pages(&mut vfs);
        populate_motd(&mut vfs);
        populate_profile(&mut vfs);
        (reg, vfs)
    }

    #[test]
    fn man_shows_page() {
        let (reg, mut vfs) = setup();
        let s = assert_text!(exec(&reg, &mut vfs, "man ls").unwrap());
        assert!(s.contains("list directory"));
    }

    #[test]
    fn man_no_page() {
        let (reg, mut vfs) = setup();
        assert!(exec(&reg, &mut vfs, "man nonexistent").is_err());
    }

    #[test]
    fn man_no_args() {
        let (reg, mut vfs) = setup();
        assert!(exec(&reg, &mut vfs, "man").is_err());
    }

    #[test]
    fn tutorial_show_first() {
        let (reg, mut vfs) = setup();
        let s = assert_text!(exec(&reg, &mut vfs, "tutorial").unwrap());
        assert!(s.contains("Welcome"));
    }

    #[test]
    fn tutorial_list() {
        let (reg, mut vfs) = setup();
        let s = assert_text!(exec(&reg, &mut vfs, "tutorial list").unwrap());
        assert!(s.contains("Navigation"));
        assert!(s.contains("Files"));
    }

    #[test]
    fn tutorial_next() {
        let (reg, mut vfs) = setup();
        vfs.mkdir("/home").unwrap();
        let s = assert_text!(exec(&reg, &mut vfs, "tutorial next").unwrap());
        assert!(s.contains("Navigation"));
        // Progress should be saved.
        let data = vfs.read("/home/.tutorial_progress").unwrap();
        assert_eq!(String::from_utf8_lossy(&data).trim(), "1");
    }

    #[test]
    fn tutorial_jump() {
        let (reg, mut vfs) = setup();
        vfs.mkdir("/home").unwrap();
        let s = assert_text!(exec(&reg, &mut vfs, "tutorial 3").unwrap());
        assert!(s.contains("Files"));
        assert!(s.contains("cat"));
    }

    #[test]
    fn tutorial_invalid_number() {
        let (reg, mut vfs) = setup();
        assert!(exec(&reg, &mut vfs, "tutorial 99").is_err());
    }

    #[test]
    fn motd_default() {
        let (reg, mut vfs) = setup();
        let s = assert_text!(exec(&reg, &mut vfs, "motd").unwrap());
        assert!(s.contains("OASIS OS"));
        assert!(s.contains("help"));
    }

    #[test]
    fn motd_custom() {
        let (reg, mut vfs) = setup();
        vfs.write("/etc/motd", b"Custom MOTD here").unwrap();
        assert_eq!(
            assert_text!(exec(&reg, &mut vfs, "motd").unwrap()),
            "Custom MOTD here"
        );
    }

    #[test]
    fn populate_man_pages_creates_files() {
        let mut vfs = MemoryVfs::new();
        populate_man_pages(&mut vfs);
        assert!(vfs.exists("/usr/share/man/ls.txt"));
        assert!(vfs.exists("/usr/share/man/grep.txt"));
        assert!(vfs.exists("/usr/share/man/tutorial.txt"));
    }

    #[test]
    fn populate_profile_creates_file() {
        let mut vfs = MemoryVfs::new();
        populate_profile(&mut vfs);
        assert!(vfs.exists("/home/.profile"));
        let data = vfs.read("/home/.profile").unwrap();
        let text = String::from_utf8_lossy(&data);
        assert!(text.contains("USER=user"));
    }
}
