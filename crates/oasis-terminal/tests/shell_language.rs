//! The shell language and text commands, as someone who knows bash would
//! use them: each case is a line and the output bash gives (this shell's
//! text streams carry no final newline).

#![allow(clippy::unwrap_used)]

use oasis_terminal::{CommandOutput, CommandRegistry, Environment, error_text, register_builtins};
use oasis_vfs::{MemoryVfs, Vfs};

struct Shell {
    reg: CommandRegistry,
    vfs: MemoryVfs,
    cwd: String,
}

fn text(output: &CommandOutput) -> String {
    match output {
        CommandOutput::Text(t) => t.clone(),
        CommandOutput::Multi(parts) => parts
            .iter()
            .filter(|p| !matches!(p, CommandOutput::None))
            .map(text)
            .collect::<Vec<_>>()
            .join("\n"),
        CommandOutput::None => String::new(),
        other => format!("{other:?}"),
    }
}

impl Shell {
    fn new() -> Self {
        let mut reg = CommandRegistry::new();
        register_builtins(&mut reg);
        let mut vfs = MemoryVfs::new();
        for dir in ["/w", "/w/sub", "/w/empty"] {
            vfs.mkdir(dir).unwrap();
        }
        for (path, data) in [
            ("/w/a.txt", "one\ntwo\n"),
            ("/w/b.txt", "three\n"),
            ("/w/sub/c.txt", "one more\n"),
            ("/w/sp ace.txt", "x\n"),
            ("/w/t", "b 2\na 10\nc 1\n"),
        ] {
            vfs.write(path, data.as_bytes()).unwrap();
        }
        Self {
            reg,
            vfs,
            cwd: "/w".to_string(),
        }
    }

    fn run(&mut self, line: &str) -> String {
        let mut env = Environment {
            cwd: self.cwd.clone(),
            vfs: &mut self.vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        let result = self.reg.execute(line, &mut env);
        self.cwd = env.cwd;
        match result {
            Ok(output) => text(&output),
            Err(e) => format!("error: {}", error_text(&e)),
        }
    }
}

/// Run each line in a fresh shell.
fn check(cases: &[(&str, &str)]) {
    for (line, expected) in cases {
        assert_eq!(Shell::new().run(line), *expected, "{line}");
    }
}

#[test]
fn expansions() {
    check(&[
        ("echo $((1 + 2 * 3)) $((7 / 2)) $((2 ** 10))", "7 3 1024"),
        ("X=5; echo $((X++)) $X $((X > 5 ? 1 : 2))", "5 6 1"),
        ("echo $((1 << 3)) \"$((0x10))\"", "8 16"),
        ("echo `echo hi` \"`echo \"a  b\"`\"", "hi a  b"),
        (
            "echo {1..4} x{a,{b,c}}y {05..7} \"{a,b}\"",
            "1 2 3 4 xay xby xcy 05 06 07 {a,b}",
        ),
        (
            "F=dir/name.tar.gz; echo ${F##*/} ${F%/*} ${F%%.*} ${F#*.}",
            "name.tar.gz dir dir/name tar.gz",
        ),
        (
            "X=hello; echo ${#X} ${X:1:3} ${X/l/L} ${X//l/L} ${X^^}",
            "5 ell heLlo heLLo HELLO",
        ),
        (
            "echo ${NO:-default} ${NO:=set} $NO ${NO:+alt}",
            "default set set alt",
        ),
        ("A=1; A+=2; B=$A; echo $A$B", "1212"),
        ("echo *.txt", "a.txt b.txt sp ace.txt"),
        ("echo */*.txt nope*", "sub/c.txt nope*"),
        (
            "for f in *.txt; do echo \"<${f%.txt}>\"; done",
            "<a>\n<b>\n<sp ace>",
        ),
        ("echo \"$(echo \"a;b\" | cat)\" ; echo c", "a;b\nc"),
        ("echo \"a # b\" # comment", "a # b"),
    ]);
}

#[test]
fn compound_commands() {
    check(&[
        ("(cd sub; pwd; X=1); pwd", "/w/sub\n/w"),
        ("{ echo a; echo b; } | wc -l", "2"),
        ("f() { echo \"f:$1\"; return 3; }; f x; echo $?", "f:x\n3"),
        ("[[ abc == a* && -f a.txt ]] && echo yes", "yes"),
        ("[[ abc =~ ^a.c$ ]] && echo yes", "yes"),
        ("(( 3 > 4 )) || echo no", "no"),
        ("(exit 3); echo $?", "3"),
        ("seq 3 | while read n; do echo $((n * n)); done", "1\n4\n9"),
        (
            "while read a b; do echo \"$b:$a\"; done < t",
            "2:b\n10:a\n1:c",
        ),
        ("echo a && (false || echo c); ! false && echo d", "a\nc\nd"),
        ("for i in 1 2 3; do echo $i; done | tac", "3\n2\n1"),
        ("if [ -d sub -a ! -e nope ]; then echo ok; fi", "ok"),
        ("set -- a b c; shift; echo $# $1", "2 b"),
        ("eval 'echo x | rev'", "x"),
        ("X=1; (X=2); echo $X", "1"),
        ("for i in 1 2; do echo $i; done|tac", "2\n1"),
        (
            "until|x",
            "error: syntax error: until: missing 'do' (line 1)",
        ),
    ]);
}

#[test]
fn errors_name_the_problem() {
    check(&[
        ("cat nope", "error: no such path: /w/nope"),
        ("cat nope b.txt", "cat: no such path: /w/nope\nthree\n"),
        ("echo $(cat nope) x", "error: no such path: /w/nope\nx"),
        ("{ cat nope; echo after; } 2>/dev/null", "after"),
        (
            "grpe x",
            "error: unknown command: grpe (did you mean 'grep'?)",
        ),
        ("cat nope | wc -l", "error: no such path: /w/nope\n0"),
        ("expr 1 / 0", "error: expr: division by zero"),
        ("echo $((1/0))", "error: 1/0: division by zero"),
        (
            "ls -z",
            "error: ls: unknown option '-z'\nusage: ls [-aAdhlrRS1] [path...]",
        ),
    ]);
}

#[test]
fn sourcing_and_exit() {
    let mut sh = Shell::new();
    sh.run("printf 'V=$1\\nexit 4\\necho never\\n' > s.sh");
    assert_eq!(sh.run("source s.sh arg"), "");
    assert_eq!(sh.run("echo $? $V"), "4 arg");
    assert!(sh.run("exit").contains("close the window"));
}

#[test]
fn history_references() {
    let mut sh = Shell::new();
    for (line, expected) in [
        ("!!", "/w"),
        ("!ec", "one two"),
        ("!-2 x", "one two x"),
        ("echo 'a !! b' hi!", "a !! b hi!"),
        ("!zz", "error: !zz: event not found"),
    ] {
        sh.reg
            .set_history(vec!["echo one two".to_string(), "pwd".to_string()]);
        assert_eq!(sh.run(line), expected, "{line}");
    }
}

#[test]
fn copying_never_overwrites_a_source() {
    // `cp a b dir` once copied a over b, and `mv` lost b altogether.
    let mut sh = Shell::new();
    assert_eq!(
        sh.run("cp a.txt b.txt sub && cat sub/b.txt b.txt"),
        "three\nthree\n"
    );
    assert_eq!(
        sh.run("mv a.txt b.txt nowhere"),
        "error: mv: nowhere: not a directory"
    );
    assert_eq!(sh.run("mv a.txt b.txt empty && ls empty"), "a.txt\nb.txt");
    assert_eq!(
        sh.run("cp sub x"),
        "error: cp: /w/sub is a directory (use -r)"
    );
    assert_eq!(
        sh.run("cp -r sub new && find new -type f"),
        "new/a.txt\nnew/b.txt\nnew/c.txt"
    );
    assert!(sh.run("cp -r sub sub/inner").contains("into itself"));
    assert_eq!(
        sh.run("cp new/a.txt new/a.txt"),
        "error: cp: '/w/new/a.txt' and '/w/new/a.txt' are the same file"
    );
}

#[test]
fn file_commands() {
    check(&[
        ("cat a.txt b.txt", "one\ntwo\nthree\n"),
        ("cat -n b.txt", "     1  three"),
        ("ls *.txt", "a.txt\nb.txt\nsp ace.txt"),
        ("ls empty", ""),
        (
            "find . -name '*.txt' -type f",
            "./a.txt\n./b.txt\n./sp ace.txt\n./sub/c.txt",
        ),
        ("find . -maxdepth 1 -type d ! -name .", "./empty\n./sub"),
        ("find . -empty", "./empty"),
        ("[ -x sub -a -r a.txt -a ! -x a.txt ] && echo ok", "ok"),
        ("rm sub", "error: rm: /w/sub: directory not empty (use -r)"),
        (
            "rm nope b.txt; ls b.txt",
            "rm: no such path: /w/nope\nerror: no such path: /w/b.txt",
        ),
        (
            "basename /a/b.txt .txt; dirname /a/b.txt c /",
            "b\n/a\n.\n/",
        ),
    ]);
}

#[test]
fn text_commands() {
    check(&[
        ("grep -n 'a\\|c' t", "2:a 10\n3:c 1"),
        ("grep -E '^[ab] ' t", "b 2\na 10"),
        ("grep -o '[0-9]*' t", "2\n10\n1"),
        ("grep -rl one .", "./a.txt\n./sub/c.txt"),
        ("grep -A1 b t", "b 2\na 10"),
        ("grep -c o a.txt b.txt", "a.txt:2\nb.txt:0"),
        ("grep -w on a.txt; echo $?", "1"),
        ("grep -e -x t; grep -- -5 t; echo $?", "1"),
        ("grep '[' t", "error: grep: '[': unmatched ["),
        ("sort -k2n t", "c 1\nb 2\na 10"),
        ("printf 'a\\na\\nb\\n' | uniq -d", "a"),
        (
            "sed 's/\\([a-z]\\) \\([0-9]*\\)/\\2&/' t",
            "2b 2\n10a 10\n1c 1",
        ),
        ("sed -n '2,$p' t", "a 10\nc 1"),
        ("sed '/^a/d;s/ .*//' t", "b\nc"),
        ("sed -i 's/one/1/' a.txt; cat a.txt", "1\ntwo\n"),
        ("sed 's/x*/-/g' <<< abc", "-a-b-c-"),
        ("echo 'a  b' | tr -s ' ' '\\n' | tr a-z A-Z", "A\nB"),
        ("echo ab-12 | tr -cd '[:digit:]'", "12"),
        (
            "echo a:b:c | cut -d: -f2-; echo hello | cut -c1-3,5",
            "b:c\nhelo",
        ),
        ("seq 10 | tail -n +9; seq 10 | head -n -8", "9\n10\n1\n2"),
        (
            "wc -l < t; wc -l t a.txt",
            "3\n       3 t\n       2 a.txt\n       5 total",
        ),
        ("seq 5 > x; seq 5 | sed 3d > y; diff x y", "3d2\n< 3"),
        ("printf '%s-%03d|%-3s|%.2f\\n' a 7 b 2.5", "a-007|b  |2.50"),
        ("printf '%d\\n' 1 2", "1\n2"),
        ("echo -e 'a\\tb'; echo -n x; echo -x", "a\tb\nx\n-x"),
        ("cat a.txt | tee p q > /dev/null; cat q", "one\ntwo\n"),
    ]);
}

#[test]
fn seq_and_expr() {
    check(&[
        ("seq 1 3 10", "1\n4\n7\n10"),
        ("seq 5 1", ""),
        ("seq 3 -1 1", "3\n2\n1"),
        ("seq -s, 0 0.5 1", "0.0,0.5,1.0"),
        (
            "seq 9223372036854775806 9223372036854775807",
            "9223372036854775806\n9223372036854775807",
        ),
        (
            "seq 1000000",
            "error: seq: 1000000 numbers (at most 100000)",
        ),
        ("expr 7 / 2; expr 7.0 / 2; expr 3 \\> 2", "3\n3.5\n1"),
        (
            "expr 9223372036854775807 + 1",
            "error: expr: number too large",
        ),
    ]);
}

#[test]
fn help_finds_topics() {
    let mut sh = Shell::new();
    assert!(sh.run("ls --help").contains("Usage: ls"));
    assert!(sh.run("man cut").contains("Usage: cut"));
    assert!(sh.run("help text").contains("grep"));
    assert!(sh.run("help duplicate").contains("uniq"));
    assert!(sh.run("help syntax").contains("${X:-w}"));
    assert_eq!(sh.run("echo --help"), "--help");
    assert_eq!(sh.run("which ls nope; echo $?").lines().last(), Some("1"));
}

#[test]
fn du_takes_flags_and_several_paths() {
    let mut sh = Shell::new();
    let s = sh.run("du -sh sub a.txt");
    let lines: Vec<&str> = s.lines().map(str::trim).collect();
    assert_eq!(lines, ["9B  /w/sub (total)", "8B  /w/a.txt"]);
}

/// Line continuations in the source used to eat the art's indentation.
#[test]
fn the_default_motd_keeps_its_shape() {
    let mut sh = Shell::new();
    assert!(sh.run("motd").starts_with("  ___   _ "));
}

/// Paths that used to name the working directory, or a file just written.
#[test]
fn file_commands_do_not_lose_files() {
    let ls = "; echo $(ls -d *)";
    for line in ["rm -rf \"$UNSET\"", "rm -rf .", "cd sub; rm -rf ..; cd .."] {
        let out = Shell::new().run(&format!("{{ {line}; }} 2>/dev/null{ls}"));
        assert_eq!(out, "a.txt b.txt empty/ sp ace.txt sub/ t", "{line}");
    }
    check(&[
        (
            "rm -f ''; echo $?; rm ''; echo $?",
            "0\nerror: rm: '': no such path\n1",
        ),
        (
            "mv '' empty; cp -r '' /x 2>/dev/null; ls /",
            "error: mv: '': no such path\n\u{1b}[94;24mw/\u{1b}[39;24m",
        ),
        ("mv . /x", "error: mv: cannot move '.'"),
        (
            "echo in > sub/a.txt; mv a.txt sub/a.txt empty 2>/dev/null; echo $?; cat empty/a.txt sub/a.txt",
            "1\none\ntwo\nin",
        ),
        (
            "echo in > sub/a.txt; cp a.txt sub/a.txt empty 2>/dev/null; echo $?; cat empty/a.txt",
            "1\none\ntwo\n",
        ),
        // The contents of `.`, not a directory called `sub`.
        (
            "cd sub; cp -r . ../empty; echo ../empty/*",
            "../empty/c.txt",
        ),
        ("echo x > 't '; wc -l t", "3"),
    ]);
}

#[test]
fn sed_in_place_changes_only_what_it_is_told_to() {
    let mut sh = Shell::new();
    sh.vfs.write("/w/dos", b"a\r\nb\r\n").unwrap();
    sh.vfs.write("/w/blank", b"\nx\n").unwrap();
    sh.run("sed -i s/b/c/ dos; sed -i /x/d blank");
    assert_eq!(sh.vfs.read("/w/dos").unwrap(), b"a\r\nc\r\n");
    assert_eq!(sh.vfs.read("/w/blank").unwrap(), b"\n");
    assert_eq!(
        sh.run("sed -i s/o/0/ nope a.txt 2>/dev/null; echo $?; cat a.txt"),
        "1\n0ne\ntw0\n"
    );
}

#[test]
fn substitutions_are_subshells() {
    check(&[
        ("X=1; Y=$(X=2; echo $X); echo $X $Y", "1 2"),
        ("f() { X=$(return 1); echo after; }; f", "after"),
        ("for i in 1 2; do X=$(break); echo $i; done", "1\n2"),
        ("set -- a b; X=$(shift; echo $1); echo $1 $X", "a b"),
        ("f() { X=$(local Z=1); Z=5; }; f; echo $Z", "5"),
        (
            "X=$(cd sub; pwd); echo $X $CWD; cd -",
            "/w/sub /w\nerror: cd: OLDPWD not set",
        ),
    ]);
}

#[test]
fn leaving_loops_and_functions() {
    check(&[
        (
            "while true; do true && break && echo no; done; echo ok",
            "ok",
        ),
        (
            "for i in 1 2; do test $i = 1 && continue && echo no; echo $i; done",
            "2",
        ),
        ("break; echo after", "after"),
        ("f() { false; return; }; f; echo $?", "1"),
        (
            "f() { return 300; }; f; echo $?; (exit -1); echo $?",
            "44\n255",
        ),
        ("f() { set -- 1 2 3 4; }; f; echo \"[$3]\" $#", "[] 0"),
        (
            "f() { echo hi; }; unset -f f; f",
            "error: unknown command: f",
        ),
        (
            "f() { echo hi; }; f=1; unset f; f; unset f; f",
            "hi\nerror: unknown command: f",
        ),
    ]);
}

#[test]
fn read_splits_as_ifs_says() {
    check(&[
        (
            "echo '  a b  ' | while IFS= read -r l; do echo \"[$l]\"; done",
            "[  a b  ]",
        ),
        ("IFS=: read a b <<< x:y:z; echo \"$a $b\"", "x y:z"),
        ("IFS=, read a b c <<< '1,,3,'; echo \"$a|$b|$c\"", "1||3"),
        ("read a b <<< 'x\\ y  z '; echo \"$a|$b\"", "x y|z"),
        ("read a <<< 'a\\\\b'; echo \"$a\"", "a\\b"),
    ]);
}

#[test]
fn default_words_keep_their_quoting() {
    check(&[
        ("for w in ${NO:-\"a  b\" c}; do echo $w; done", "a b\nc"),
        ("printf '<%s>' x${NO:-'1  2' 3}y ${NO:+gone}", "<x1  2><3y>"),
        (
            "echo ${NO:-*.txt} ${NO:-'*.txt'}",
            "a.txt b.txt sp ace.txt *.txt",
        ),
    ]);
}

/// A job runs its text later: the values put into it must not become
/// commands, or other words.
#[test]
fn values_in_background_jobs_stay_values() {
    for (line, expected) in [
        ("X='`touch /w/bad`'; echo \"$X\" &", "`touch /w/bad`"),
        (
            "X=$(printf 'a\\ntouch /w/bad'); echo $X &",
            "a touch /w/bad",
        ),
        ("set -- 'a  b' c; printf '<%s>' \"$@\" &", "<a  b><c>"),
    ] {
        let mut sh = Shell::new();
        sh.run(line);
        let mut env = Environment {
            cwd: sh.cwd.clone(),
            vfs: &mut sh.vfs,
            power: None,
            time: None,
            usb: None,
            network: None,
            tls: None,
            stdin: None,
            stderr: String::new(),
        };
        let out = text(&sh.reg.poll_jobs(&mut env).unwrap());
        assert_eq!(out.lines().next(), Some(expected), "{line}");
        assert!(!sh.vfs.exists("/w/bad"), "{line}");
    }
}

/// Found by running generated lines here and in bash.
#[test]
fn differences_from_bash() {
    check(&[
        (
            "Y='a  b c'; echo \"${Y%% *}\" ${Y#* } ${Y/ /_}",
            "a b c a_ b c",
        ),
        ("f() { echo $#; }; f x \"$@\"; f \"$@\"; f \"\"", "1\n0\n1"),
        ("X=1; X=2 | cat; echo $X; echo 5 | read X; echo $X", "1\n5"),
        ("X=1; { X=2; echo a; } | cat; echo $X", "a\n1"),
        (
            "true | { read q; echo \"[$q]\"; } < t; false | cat; echo $?",
            "[b 2]\n0",
        ),
        ("echo $(case b in a) echo x;; b) echo y;; esac)", "y"),
        (
            "echo \"$(case b in (b) echo $(case c in c) echo z;; esac);; esac; echo w)\"",
            "z\nw",
        ),
        ("(case a in a) echo 1;; esac); echo 2", "1\n2"),
        ("echo $(echo case a in b) c", "case a in b c"),
        (
            "echo $([[ a == a ]] && echo y) \"$([[ a == b ]])\" z",
            "y  z",
        ),
        ("grep -q two nope a.txt 2>/dev/null; echo $?", "0"),
        ("cd sub > out; cd ..; echo out sub/*", "out sub/c.txt"),
        (
            "[ 1 -eq x ] 2>/dev/null; echo $?; [ 1 -eq 2 ]; echo $?",
            "2\n1",
        ),
        ("test a b c 2>/dev/null || echo no", "no"),
    ]);
}
