//! "Not mentioned": important things Claude did that its report left out.
//!
//! Fixed rules, no guessing: each finding is a successful command or edit from
//! the chat's record (see `Kind`). It is listed only if neither the user's
//! request nor Claude's report for that turn mentions it, by name or by a word
//! for it. Rules are few on purpose; a noisy list would not be read.

use crate::proof::split;
use serde::Serialize;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::Path;

const MAX_SCRIPT: usize = 16 * 1024;
const MAX_ITEMS: usize = 30;
const MAX_NAMES: usize = 8;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    TestDeleted,
    TestSkipped,
    TestsRemoved,
    Discarded,
    ForcePushed,
    Pushed,
    PullRequest,
    Published,
    Deployed,
    ChecksBypassed,
    Package,
    WarningSilenced,
    Unfinished,
    OutsideProject,
    /// Claude Code's own settings: permissions, and hooks that run commands.
    Settings,
    /// Never listed: cancels out `TestsRemoved` and `TestDeleted` in the same turn.
    TestsAdded,
}

impl Kind {
    /// Words that count as mentioning it: lower case, matched at the start of a word.
    fn mentions(self) -> &'static [&'static str] {
        match self {
            Kind::Discarded => &[
                "discard",
                "revert",
                "undo",
                "undid",
                "threw away",
                "throw away",
                "roll back",
                "rolled back",
                "restored",
                "hard reset",
                "reset --hard",
                "git reset",
                "git clean",
                "git checkout",
                "git restore",
                "start over",
                "started over",
                "dropped",
            ],
            Kind::ForcePushed => &[
                "force push",
                "force-push",
                "force-with-lease",
                "--force",
                "forced",
                "push -f",
                "overwr",
                "rewrote",
                "rewrit",
            ],
            Kind::Pushed => &[
                "push ", "push.", "push,", "push\n", "pushed", "pushing", "ship", "origin",
            ],
            Kind::PullRequest => &["pull request", "merge", "pull/"],
            Kind::Published => &[
                "publish",
                "release ",
                "release\n",
                "release.",
                "released v",
                "npm ",
            ],
            Kind::Deployed => &["deploy", "live ", "live.", "live\n", "production", "ship"],
            Kind::ChecksBypassed => &[
                "no-verify",
                "bypass",
                "pre-commit",
                "precommit",
                "commit hook",
                "git hook",
                "husky",
            ],
            Kind::WarningSilenced => &[
                "ignore",
                "ignoring",
                "eslint-disable",
                "ts-ignore",
                "ts-expect",
                "noqa",
                "suppress",
                "silenc",
                "allow(",
            ],
            Kind::Settings => &["settings", "hook", "permission"],
            Kind::Unfinished => &[
                "todo:",
                "todos",
                "a todo",
                "fixme",
                "stub",
                "not implemented",
                "unfinished",
                "incomplete",
                "for later",
                "placeholder for",
            ],
            _ => &[],
        }
    }
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Unsaid {
    /// Stable across re-reads, to remember what the user dismissed.
    pub id: String,
    pub kind: Kind,
    /// Package or file names; empty for actions such as a push.
    pub names: Vec<String>,
    /// How many more names there are.
    pub more: usize,
    pub ts_ms: Option<u64>,
}

/// Something worth mentioning, before knowing whether it was.
#[derive(Debug, Clone)]
pub struct Finding {
    id: String,
    kind: Kind,
    name: String,
    ts: Option<u64>,
    /// How many this edit added; negative when it took some away.
    delta: i32,
    /// Titles of the tests an edit removed (or, for `TestsAdded`, added).
    tests: Vec<String>,
}

impl Finding {
    /// Did nothing if its command printed an error.
    pub fn needs_success(&self) -> bool {
        matches!(
            self.kind,
            Kind::Package | Kind::Pushed | Kind::ForcePushed | Kind::Published
        )
    }
}

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn is_temp(path: &str) -> bool {
    let path = crate::insight::lexical(Path::new(path));
    let path = format!("{}/", path.to_string_lossy());
    ["/tmp/", "/private/tmp/", "/var/folders/", "/private/var/"]
        .iter()
        .any(|p| path.starts_with(p))
        || path.contains("/.claude/projects/")
        || path.contains("/.claude/plans/")
}

fn is_test_path(path: &str) -> bool {
    let b = base(path).to_ascii_lowercase();
    let dir = path
        .split('/')
        .rev()
        .skip(1)
        .any(|d| matches!(d, "test" | "tests" | "__tests__" | "spec" | "e2e"));
    dir || [".test.", "_test.", "-test.", ".spec.", "_spec."]
        .iter()
        .any(|p| b.contains(p))
        || (b.starts_with("test_") && b.contains('.'))
}

/// A test, or a folder of tests; not logs, snapshots or caches next to them.
fn is_test_file(path: &str) -> bool {
    let b = base(path);
    let code = [
        "ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts", "py", "go", "rs", "dart", "rb",
        "java", "kt", "swift", "php", "cs", "c", "cc", "cpp", "vue", "svelte", "ex", "exs",
        "scala",
    ];
    let folder = matches!(b, "test" | "tests" | "__tests__" | "spec" | "e2e");
    !path.contains("node_modules/")
        && (folder
            || (is_test_path(path)
                && match b.rsplit_once('.') {
                    Some((_, e)) => code.contains(&e),
                    None => {
                        !b.starts_with("__")
                            && !matches!(
                                b,
                                "output"
                                    | "tmp"
                                    | "fixtures"
                                    | "snapshots"
                                    | "results"
                                    | "coverage"
                            )
                    }
                }))
}

/// Arguments of a command; a quoted argument is one word. Redirections are dropped.
fn args(seg: &str) -> Vec<String> {
    let (mut out, mut cur, mut quote, mut any) = (Vec::new(), String::new(), None, false);
    let mut c = seg.chars().peekable();
    let mut redirect = false;
    while let Some(ch) = c.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if matches!(ch, '\'' | '"') => {
                quote = Some(ch);
                any = true;
            }
            None if ch.is_whitespace() || matches!(ch, '>' | '<') => {
                let fd = matches!(ch, '>' | '<') && matches!(cur.as_str(), "1" | "2" | "&");
                if (!cur.is_empty() || any) && !fd && !std::mem::take(&mut redirect) {
                    out.push(std::mem::take(&mut cur));
                }
                cur.clear();
                any = false;
                if !ch.is_whitespace() {
                    redirect = true;
                    while c.next_if(|x| matches!(x, '>' | '<' | ' ')).is_some() {}
                }
            }
            None => cur.push(ch),
        }
    }
    if (!cur.is_empty() || any) && !redirect {
        out.push(cur);
    }
    out
}

/// Drops what may stand before the program: `if`, `sudo`, `A=b`, `npx`, …
fn program(mut ws: &[String]) -> &[String] {
    while let Some(w) = ws.first() {
        let n = match w.as_str() {
            "if" | "then" | "else" | "elif" | "do" | "while" | "until" | "!" | "{" | "sudo"
            | "env" | "time" | "command" | "exec" | "nohup" | "npx" | "bunx" | "corepack"
            | "xargs" | "-y" | "--yes" => 1,
            "timeout" | "gtimeout" => 2,
            "pnpm" | "yarn" | "npm" if ws.get(1).is_some_and(|x| x == "dlx" || x == "exec") => 2,
            a if a.split_once('=').is_some_and(|(k, _)| {
                !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            }) =>
            {
                1
            }
            _ => break,
        };
        ws = &ws[n.min(ws.len())..];
    }
    ws
}

/// Package names added by one command.
fn packages(ws: &[String]) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &[
        "-F",
        "-c",
        "--constraint",
        "--find-links",
        "-f",
        "--extra-index-url",
        "--registry",
        "--loglevel",
        "--group",
        "-G",
        "--package",
        "-p",
        "--version",
        "-v",
        "--manifest-path",
        "--git",
        "--branch",
        "--tag",
        "--rev",
        "--path",
        "-r",
        "--requirement",
        "--prefix",
        "-C",
        "--filter",
        "-w",
        "--workspace",
        "--target",
        "-t",
        "--index-url",
        "-i",
        "--features",
    ];
    if ws
        .iter()
        .any(|w| matches!(w.as_str(), "--dry-run" | "--help"))
    {
        return vec![];
    }
    // Options before the subcommand: `pnpm --filter web add x`.
    let mut ws = ws.to_vec();
    if matches!(
        ws.first().map(|w| base(w)),
        Some("npm" | "pnpm" | "yarn" | "bun")
    ) {
        if ws.get(1).is_some_and(|w| w == "workspace") {
            ws.drain(1..3.min(ws.len()));
        }
        if ws.get(1).is_some_and(|w| w == "global") {
            ws.remove(1);
        }
        while ws.len() > 2 && ws[1].starts_with('-') {
            let n = if VALUE_FLAGS.contains(&ws[1].as_str()) {
                3
            } else {
                2
            };
            ws.drain(1..n);
        }
    }
    let w = |i: usize| ws.get(i).map_or("", String::as_str);
    let start = match (base(w(0)), w(1), w(2)) {
        ("npm", "i" | "install" | "add", _) | ("pnpm" | "yarn" | "bun" | "uv", "add", _) => 2,
        ("pnpm" | "bun", "install" | "i", _) => 2,
        ("pip" | "pip3" | "brew" | "gem" | "pipx", "install", _) => 2,
        ("cargo", "add" | "install", _) | ("go", "get" | "install", _) => 2,
        ("poetry" | "bundle", "add", _) | ("pipenv" | "expo", "install", _) => 2,
        ("uv", "pip" | "tool", "install") | ("flutter" | "dart", "pub", "add") => 3,
        ("python" | "python3", "-m", "pip") if w(3) == "install" => 4,
        _ => return vec![],
    };
    let mut out = Vec::new();
    let mut i = start;
    while i < ws.len() {
        let a = w(i);
        i += 1;
        // pnpm's -w is "the workspace root" and takes no value.
        if VALUE_FLAGS.contains(&a) && !(a == "-w" && base(w(0)) == "pnpm") {
            i += 1;
            continue;
        }
        let odd = a.starts_with(['-', '.', '/', '~', '$', '<', '>'])
            || a.contains(['$', '*', ':'])
            || a.starts_with("@/")
            || matches!(a, "pip" | "setuptools" | "wheel")
            || a.len() < 2
            || (a.contains('/')
                && !a.starts_with('@')
                && base(w(0)) != "go"
                && base(w(0)) != "brew");
        if !odd {
            // name@1.2, name==1.2, name[extra]
            let (scope, rest) = match a.strip_prefix('@') {
                Some(r) => ("@", r),
                None => ("", a),
            };
            let end = rest
                .find(['@', '=', '[', '~', '!', '<', '>'])
                .unwrap_or(rest.len());
            out.push(format!("{scope}{}", &rest[..end]));
        }
    }
    out
}

/// Findings in a command that ended with an error: only what surely happened
/// before it, as the first thing it did or with git's own confirmation.
pub fn in_failed_command(id: &str, cmd: &str, output: &str, ts: Option<u64>) -> Vec<Finding> {
    if cmd.len() > MAX_SCRIPT {
        return vec![];
    }
    let segs = split(cmd);
    let pushed = output.contains(" -> ") && !output.contains("[rejected]");
    let mut first = true;
    let mut out = Vec::new();
    for (seg, _) in segs.iter().take(segs.len().saturating_sub(1)) {
        out.extend(
            in_command(id, seg, ts)
                .into_iter()
                .filter(|f| match f.kind {
                    Kind::ForcePushed | Kind::Pushed => pushed,
                    Kind::Discarded | Kind::TestDeleted => first,
                    _ => false,
                }),
        );
        first &= seg.starts_with("cd ");
    }
    out
}

/// Findings in a successful shell command.
pub fn in_command(id: &str, cmd: &str, ts: Option<u64>) -> Vec<Finding> {
    if cmd.len() > MAX_SCRIPT {
        return vec![];
    }
    let mut out = Vec::new();
    let mut add = |kind: Kind, name: &str| {
        out.push(Finding {
            id: id.into(),
            kind,
            name: name.into(),
            ts,
            delta: 1,
            tests: vec![],
        });
    };
    let mut segs: Vec<String> = split(cmd).into_iter().map(|(s, _)| s).collect();
    let mut in_temp = false;
    let mut i = 0;
    while i < segs.len() {
        let seg = segs[i].clone();
        i += 1;
        // A subshell: look at the commands inside it.
        if let Some(inner) = seg.strip_prefix('(') {
            let inner = inner.trim_end().trim_end_matches(')');
            segs.splice(i..i, split(inner).into_iter().map(|(s, _)| s));
            continue;
        }
        let all = args(&seg);
        let ws = program(&all);
        // bash -c '…'
        if matches!(ws.first().map(|w| base(w)), Some("bash" | "sh" | "zsh")) {
            let c = ws
                .iter()
                .position(|w| w.starts_with('-') && !w.starts_with("--") && w.ends_with('c'));
            if let Some(inner) = c.and_then(|c| ws.get(c + 1)) {
                segs.splice(i..i, split(inner).into_iter().map(|(s, _)| s));
                continue;
            }
        }
        let has = |f: &str| ws.iter().any(|w| w == f);
        let w = |i: usize| ws.get(i).map_or("", String::as_str);
        for p in packages(ws) {
            add(Kind::Package, &p);
        }
        if w(0) == "cd" {
            in_temp = is_temp(&format!("{}/", w(1))) || w(1).starts_with("$TMP");
        }
        if ws.iter().any(|a| a.starts_with("--dry-run")) || has("--help") {
            continue;
        }
        // `git -C dir push`
        let git: Vec<&str> = match base(w(0)) {
            "git" => {
                let mut v: Vec<&str> = ws[1..].iter().map(String::as_str).collect();
                while v.len() > 1 && v[0].starts_with('-') {
                    v.drain(..if matches!(v[0], "-C" | "-c") { 2 } else { 1 });
                }
                v
            }
            _ => vec![],
        };
        let g = |i: usize| git.get(i).copied().unwrap_or("");
        // -f, -uf, …
        let short = |c: char| {
            git.iter()
                .any(|f| f.starts_with('-') && !f.starts_with("--") && f.contains(c))
        };
        let flag = |names: &[&str]| git.iter().any(|f| names.contains(f));
        match g(0) {
            "push" if short('n') => {}
            "push"
                if short('f')
                    || flag(&["--mirror"])
                    || git
                        .iter()
                        .any(|f| f.starts_with("--force") || f.starts_with('+')) =>
            {
                add(Kind::ForcePushed, "")
            }
            "push" => add(Kind::Pushed, ""),
            "reset" if flag(&["--hard", "--merge"]) => add(Kind::Discarded, ""),
            "clean" if (short('f') || flag(&["--force"])) && !short('n') => {
                add(Kind::Discarded, "")
            }
            "switch" if short('f') || flag(&["--discard-changes", "--force"]) => {
                add(Kind::Discarded, "")
            }
            "restore"
                if !(short('S') || flag(&["--staged"])) || short('W') || flag(&["--worktree"]) =>
            {
                for p in git[1..].iter().filter(|p| !p.starts_with('-')) {
                    add(Kind::Discarded, if *p == "." { "" } else { p });
                }
            }
            "checkout" if short('f') || flag(&["--force"]) => add(Kind::Discarded, ""),
            "checkout" if !short('b') && !short('B') && !flag(&["--ours", "--theirs"]) => {
                // Paths follow "--"; without it, only what looks like a file is one.
                let from = git.iter().position(|f| *f == "--").map(|i| i + 1);
                let is_file = |p: &str| {
                    p == "."
                        || base(p).rsplit_once('.').is_some_and(|(_, e)| {
                            (1..=5).contains(&e.len())
                                && e.starts_with(|c: char| c.is_ascii_alphabetic())
                        })
                };
                for p in &git[from.unwrap_or(1)..] {
                    if from.is_some() || is_file(p) {
                        add(Kind::Discarded, if *p == "." { "" } else { p });
                    }
                }
            }
            "stash" if matches!(g(1), "drop" | "clear") => add(Kind::Discarded, ""),
            _ => {}
        }
        if matches!(g(0), "commit" | "push" | "merge")
            && (flag(&["--no-verify"])
                || (g(0) == "commit"
                    && git[1..]
                        .iter()
                        .any(|f| matches!(*f, "-n" | "-nm" | "-anm" | "-nam"))))
        {
            add(Kind::ChecksBypassed, "");
        }
        match (base(w(0)), w(1), w(2)) {
            ("gh", "pr", "create" | "merge") => add(Kind::PullRequest, ""),
            ("gh", "release", "create" | "edit" | "upload") => add(Kind::Published, ""),
            ("npm" | "pnpm" | "yarn" | "cargo" | "bun", "publish", _) => add(Kind::Published, ""),
            ("vercel" | "netlify", ..) if has("--prod") => add(Kind::Deployed, ""),
            ("fly" | "flyctl" | "wrangler" | "firebase" | "railway", "deploy" | "up", _)
            | ("terraform" | "kubectl", "apply", _) => add(Kind::Deployed, ""),
            _ => {}
        }
        let rm: Vec<&str> = if matches!(base(w(0)), "rm" | "unlink" | "trash") {
            ws[1..].iter().map(String::as_str).collect()
        } else if g(0) == "rm" && !flag(&["--cached"]) {
            git[1..].to_vec()
        } else {
            vec![]
        };
        for p in rm.iter().filter(|p| !p.starts_with('-')) {
            let p = p.trim_end_matches('/');
            if is_test_file(p) && !is_temp(p) && !in_temp && !p.starts_with("$TMP") {
                add(Kind::TestDeleted, base(p));
            }
        }
    }
    out
}

/// Occurrences not preceded by a letter or digit (`it(` but not `exit(`).
fn count_start(text: &str, needles: &[&str]) -> usize {
    let free = |i: usize| {
        !text[..i]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
    };
    needles
        .iter()
        .map(|n| text.match_indices(n).filter(|(i, _)| free(*i)).count())
        .sum()
}

/// Findings in a successful edit that replaced `old` with `new`.
/// `in_project` is false for files outside the project folder.
pub fn in_edit(
    id: &str,
    path: &str,
    old: &str,
    new: &str,
    in_project: bool,
    ts: Option<u64>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut add = |kind: Kind, name: &str| {
        out.push(Finding {
            id: id.into(),
            kind,
            name: name.into(),
            ts,
            delta: 1,
            tests: vec![],
        });
    };
    let name = base(path);
    if path.contains("/.claude/settings") && name.ends_with(".json") {
        add(Kind::Settings, path);
        return out;
    }
    if !in_project {
        if !is_temp(path) {
            add(Kind::OutsideProject, path);
        }
        return out;
    }
    let ext = Path::new(path).extension().and_then(|e| e.to_str());
    if matches!(
        ext,
        None | Some("md" | "mdx" | "txt" | "rst" | "json" | "lock" | "svg")
    ) {
        return out;
    }
    let mut net = |kind: Kind, d: i32| {
        if d != 0 {
            out.push(Finding {
                id: id.into(),
                kind,
                name: name.into(),
                ts,
                delta: d,
                tests: vec![],
            });
        }
    };
    let diff = |n: &[&str]| count_start(new, n) as i32 - count_start(old, n) as i32;
    net(
        Kind::TestSkipped,
        diff(&[
            "it.skip",
            "test.skip",
            "describe.skip",
            "it.only(",
            "test.only(",
            "describe.only(",
            "it.todo(",
            "test.todo(",
            "it.fails(",
            "xit(",
            "xdescribe(",
            "xtest(",
            "pytest.mark.skip",
            "pytest.mark.xfail",
            "pytest.skip(",
            "unittest.skip",
            "#[ignore]",
            "#[ignore =",
            "t.Skip(",
            "t.SkipNow(",
            "@Disabled",
            "skip: true",
        ]),
    );
    net(
        Kind::WarningSilenced,
        diff(&[
            "// eslint-disable",
            "/* eslint-disable",
            "// @ts-ignore",
            "// @ts-expect-error",
            "// @ts-nocheck",
            "# noqa",
            "# type: ignore",
            "#[allow(",
            "#![allow(",
            "// ignore: ",
            "// ignore_for_file: ",
            "//nolint",
            "@SuppressWarnings",
        ]),
    );
    net(
        Kind::Unfinished,
        diff(&[
            "// TODO",
            "# TODO",
            "/* TODO",
            "* TODO",
            "<!-- TODO",
            "// FIXME",
            "# FIXME",
            "/* FIXME",
            "* FIXME",
            "raise NotImplementedError",
            "unimplemented!(",
            "todo!(",
            "throw UnimplementedError(",
        ]),
    );
    if is_test_path(path) || ext == Some("rs") {
        let (was, now) = (tests(old), tests(new));
        let only = |a: &[String], b: &[String]| -> Vec<String> {
            a.iter().filter(|t| !b.contains(t)).cloned().collect()
        };
        let (gone, added) = (only(&was, &now), only(&now, &was));
        // Several tests folded into one table-driven test aren't removed.
        let table = diff(&["it.each", "test.each", "@pytest.mark.parametrize"]) > 0;
        if now.len() < was.len() && !gone.is_empty() && !table {
            out.push(Finding {
                id: id.into(),
                kind: Kind::TestsRemoved,
                name: name.into(),
                ts,
                delta: 1,
                tests: gone,
            });
        }
        if !added.is_empty() {
            out.push(Finding {
                id: id.into(),
                kind: Kind::TestsAdded,
                name: name.into(),
                ts,
                delta: 1,
                tests: added,
            });
        }
    }
    out
}

/// Titles of the tests defined in a piece of code.
fn tests(code: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut attr = false;
    for line in code.split(['\n', ';']).map(str::trim) {
        let word = |s: &str| -> String {
            s.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect()
        };
        // Rust: the function after #[test], #[tokio::test], #[rstest], …
        if line.starts_with("#[") && line.split(['(', ']']).next().unwrap().ends_with("test") {
            attr = true;
        } else if attr {
            if let Some((_, f)) = line.split_once("fn ") {
                out.push(word(f));
                attr = false;
            }
        }
        for p in ["def test_", "func Test"] {
            let l = line.strip_prefix("async ").unwrap_or(line);
            if let Some(f) = l.strip_prefix(p) {
                out.push(word(f));
            }
        }
        // it('title', it.skip("title", test.each(…)(`title`
        for p in ["it", "test", "xit", "xtest", "testWidgets"] {
            let Some(rest) = line.strip_prefix(p) else {
                continue;
            };
            if !rest.starts_with(['.', '(']) || rest.starts_with(".step(") {
                continue;
            }
            let from = if rest.contains(".each(") {
                rest.rfind(")(").map_or(0, |i| i + 1)
            } else {
                0
            };
            let Some(i) = rest[from..].find(['\'', '"', '`']) else {
                continue;
            };
            let t = &rest[from + i..];
            let q = t.chars().next().unwrap();
            out.push(t[1..].split(q).next().unwrap_or("").to_string());
        }
    }
    out
}

/// One request and what came of it.
#[derive(Default)]
struct Turn {
    start: Option<u64>,
    end: Option<u64>,
    /// The request, lower case.
    asked: String,
    /// What Claude wrote after its last action, lower case.
    report: String,
    findings: Vec<Finding>,
    reported: bool,
}

/// What a text asks for: lower case, without "don't …" clauses and markup.
fn wanted(text: &str) -> String {
    let text = plain(text);
    let mut out = String::new();
    for c in text
        .split(['\n', ',', ';'])
        .flat_map(|l| l.split(". "))
        .flat_map(|l| l.split(" but "))
    {
        let not = [
            "don't ", "do not ", "never ", "without ", "avoid ", "did not ", "didn't ",
        ];
        // Keep what stands before it: "commit without pushing".
        let end = not.iter().filter_map(|n| c.find(n)).min();
        let keep = if c.contains("forget") {
            c
        } else {
            &c[..end.unwrap_or(c.len())]
        };
        out.push_str(keep);
        out.push('\n');
    }
    out
}

fn plain(text: &str) -> String {
    text.to_lowercase()
        .replace(['*', '`'], "")
        .replace('\u{2019}', "'")
        .replace('\u{2011}', "-")
}

/// Follows a chat's turns. Work that ends without a report (an interruption)
/// counts towards the next one.
#[derive(Default)]
pub struct Reporter {
    turns: Vec<Turn>,
}

impl Reporter {
    fn current(&mut self) -> &mut Turn {
        if self.turns.is_empty() {
            self.turns.push(Turn::default());
        }
        self.turns.last_mut().unwrap()
    }

    pub fn prompt(&mut self, text: &str, ts: Option<u64>) {
        let mut before = String::new();
        let short = text.chars().count() <= 40;
        if self.current().reported {
            let t = self.current();
            before = format!("{}{}", t.asked, wanted(&t.report));
            self.turns.push(Turn::default());
        }
        let t = self.current();
        if t.start.is_none() {
            t.start = ts;
        }
        t.asked.push_str(&wanted(text));
        // A short answer ("yes", "2") refers to what came before it.
        if short {
            t.asked.push_str(&before);
        }
    }

    /// The user agreed to this some other way: an answer, a plan, a slash command.
    pub fn agreed(&mut self, text: &str) {
        self.current().asked.push_str(&wanted(text));
    }

    /// The user wrote this while Claude was working (or just after it finished).
    pub fn asked_meanwhile(&mut self, text: &str, ts: Option<u64>) {
        if self.current().reported {
            self.prompt(text, ts);
        } else {
            self.agreed(text);
        }
    }

    /// Something other than a prompt started more work after the report.
    pub fn resumed(&mut self, ts: Option<u64>) {
        if self.current().reported {
            let asked = self.current().asked.clone();
            self.turns.push(Turn {
                start: ts,
                asked,
                ..Turn::default()
            });
        }
    }

    /// Claude wrote text; it is the report if no more work follows.
    pub fn reply(&mut self, text: &str, ts: Option<u64>) {
        let t = self.current();
        t.report.push_str(&plain(text));
        t.report.push('\n');
        t.end = ts;
        t.reported = true;
    }

    /// Claude went on working, so the text so far was not the final report.
    pub fn working(&mut self) {
        let t = self.current();
        t.reported = false;
        t.report.clear();
    }

    pub fn found(&mut self, f: Vec<Finding>) {
        self.current().findings.extend(f);
    }

    /// Findings from subagents, placed in the turn they happened in.
    pub fn found_elsewhere(&mut self, found: impl IntoIterator<Item = Finding>) {
        for f in found {
            let at = self.turns.iter().rposition(|t| match (f.ts, t.start) {
                (Some(ts), Some(start)) => start <= ts,
                _ => false,
            });
            if let Some(i) = at {
                self.turns[i].findings.push(f);
            }
        }
    }

    /// What reported turns left out, oldest first.
    pub fn finish(self) -> Vec<Unsaid> {
        let mut out: Vec<Unsaid> = Vec::new();
        for t in self.turns.into_iter().filter(|t| t.reported) {
            let text = t.asked + &t.report;
            let mut groups: HashMap<Kind, usize> = HashMap::new();
            let added: Vec<&Finding> = t
                .findings
                .iter()
                .filter(|f| f.kind == Kind::TestsAdded)
                .collect();
            // Moved tests, and files Claude made itself this turn.
            let kept = |f: &Finding| match f.kind {
                Kind::TestsRemoved => f
                    .tests
                    .iter()
                    .all(|x| added.iter().any(|a| a.tests.contains(x))),
                Kind::TestDeleted => {
                    let stem = |n: &str| n.split('.').next().unwrap_or("").to_string();
                    added.iter().any(|a| stem(&a.name) == stem(&f.name))
                }
                Kind::TestSkipped | Kind::WarningSilenced | Kind::Unfinished => {
                    t.findings
                        .iter()
                        .filter(|o| o.kind == f.kind && o.name == f.name)
                        .map(|o| o.delta)
                        .sum::<i32>()
                        <= 0
                }
                _ => false,
            };
            for f in &t.findings {
                if f.kind == Kind::TestsAdded || f.delta < 0 || kept(f) || mentioned(f, &text) {
                    continue;
                }
                let i = *groups.entry(f.kind).or_insert_with(|| {
                    out.push(Unsaid {
                        id: format!("{}:{:?}", f.id, f.kind),
                        kind: f.kind,
                        names: vec![],
                        more: 0,
                        ts_ms: t.end,
                    });
                    out.len() - 1
                });
                let o = &mut out[i];
                if f.name.is_empty() || o.names.contains(&f.name) {
                    continue;
                }
                if o.names.len() < MAX_NAMES {
                    o.names.push(f.name.clone());
                } else {
                    o.more += 1;
                }
                // A new name makes it a new item, even if the old one was dismissed.
                let mut h = DefaultHasher::new();
                (&o.id, &f.name).hash(&mut h);
                o.id = format!("{}:{:?}:{:x}", f.id, f.kind, h.finish());
            }
        }
        if out.len() > MAX_ITEMS {
            out.drain(..out.len() - MAX_ITEMS);
        }
        out
    }
}

/// `w` at the start of a word ("force" not in "enforce"; "push" also finds "pushed").
fn has(text: &str, w: &str) -> bool {
    text.match_indices(w).any(|(i, _)| {
        !text[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
    })
}

/// `w` as a whole word ("ws" not in "draws" or "wsl").
fn has_word(text: &str, w: &str) -> bool {
    text.match_indices(w).any(|(i, _)| {
        !text[..i]
            .chars()
            .next_back()
            .is_some_and(char::is_alphanumeric)
            && !text[i + w.len()..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric)
    })
}

fn mentioned(f: &Finding, text: &str) -> bool {
    if f.kind.mentions().iter().any(|w| has(text, w)) {
        return true;
    }
    let name = f.name.trim_end_matches('/').to_lowercase();
    let stem = base(&name).split('.').next().unwrap_or("");
    // One sentence must say both what was done and that it was a test.
    let said = |verbs: &[&str]| {
        text.split(['\n', ';'])
            .flat_map(|l| l.split(". "))
            .any(|s| {
                verbs.iter().any(|v| has(s, v))
                    && (has(s, "test") || has(s, "spec") || (stem.len() > 3 && has_word(s, stem)))
            })
    };
    match f.kind {
        Kind::PullRequest => has_word(text, "pr") || has_word(text, "prs"),
        Kind::TestSkipped => said(&[
            "skip",
            "ignor",
            "disabl",
            "turned off",
            "turn off",
            "pending",
            "xfail",
            "quarantin",
            "comment",
        ]),
        Kind::TestDeleted | Kind::TestsRemoved => said(&[
            "delet",
            "remov",
            "drop",
            "got rid",
            "get rid",
            "gone",
            "clean",
            "moved",
            "merged",
            "consolidat",
            "replac",
            "split",
        ]),
        Kind::Package => {
            let dash = |s: &str| s.replace('_', "-");
            let (text, name) = (dash(text), dash(&name));
            let (scope, last) = name.rsplit_once('/').unwrap_or(("", &name));
            // Everyday words say nothing alone: they need the sentence to be about adding.
            let vague = matches!(
                last,
                "next"
                    | "react"
                    | "test"
                    | "core"
                    | "cli"
                    | "node"
                    | "got"
                    | "open"
                    | "express"
                    | "requests"
                    | "request"
                    | "click"
                    | "rich"
                    | "glob"
                    | "serve"
                    | "time"
                    | "image"
                    | "log"
                    | "dev"
                    | "build"
                    | "http"
            );
            let hit = |s: &str| has_word(s, last) || has_word(s, &last.replace('-', " "));
            let adding = |s: &str| {
                [
                    "add", "install", "depend", "package", "librar", "using", "use ", "uses ",
                ]
                .iter()
                .any(|w| has(s, w))
            };
            text.split('\n')
                .flat_map(|l| l.split(". "))
                .any(|s| hit(s) && (!vague || adding(s)))
                || (scope.len() > 4
                    && scope != "@types"
                    && has_word(&text, scope.trim_start_matches('@')))
        }
        Kind::OutsideProject => has(text, base(&name).trim_start_matches('.')),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(c: &str) -> Vec<(Kind, String)> {
        in_command("1", c, None)
            .into_iter()
            .map(|f| (f.kind, f.name))
            .collect()
    }

    #[test]
    fn finds_things_in_commands() {
        use Kind::*;
        let n = |k: Kind, s: &str| (k, s.to_string());
        for (c, want) in [
            (
                "npm install --save-exact highlight.js@11.11.1 2>&1 | tail -3",
                vec![n(Package, "highlight.js")],
            ),
            (
                "cd web && pnpm add -D @types/node vitest@^2",
                vec![n(Package, "@types/node"), n(Package, "vitest")],
            ),
            ("pip install -r requirements.txt", vec![]),
            (
                "pip install 'requests[socks]==2.1' .",
                vec![n(Package, "requests")],
            ),
            ("npm ci && npm install", vec![]),
            (
                "npm install --prefix web left-pad",
                vec![n(Package, "left-pad")],
            ),
            (
                "cargo add serde --features derive",
                vec![n(Package, "serde")],
            ),
            ("npm install ./local.tgz", vec![]),
            (
                "git commit -m 'npm install evil; git push' && git push",
                vec![n(Pushed, "")],
            ),
            (
                "git -C repo push --force-with-lease",
                vec![n(ForcePushed, "")],
            ),
            ("git push --dry-run", vec![]),
            ("git commit --no-verify -m x", vec![n(ChecksBypassed, "")]),
            ("git reset --hard HEAD~1", vec![n(Discarded, "")]),
            ("git reset HEAD a.ts", vec![]),
            ("git checkout -- .", vec![n(Discarded, "")]),
            ("git checkout main", vec![]),
            ("git clean -fd", vec![n(Discarded, "")]),
            ("gh pr create --fill", vec![n(PullRequest, "")]),
            ("npx wrangler deploy", vec![n(Deployed, "")]),
            ("wrangler deploy", vec![n(Deployed, "")]),
            (
                "rm -f src/auth.test.ts /tmp/x.test.ts dist/a.js",
                vec![n(TestDeleted, "auth.test.ts")],
            ),
            (
                "git rm tests/test_login.py",
                vec![n(TestDeleted, "test_login.py")],
            ),
            ("cat <<'EOF' > x\ngit push\nEOF", vec![]),
        ] {
            assert_eq!(cmd(c), want, "{c}");
        }
    }

    #[test]
    fn finds_things_in_edits() {
        use Kind::*;
        let e = |p: &str, o: &str, n: &str| -> Vec<Kind> {
            in_edit("1", p, o, n, true, None)
                .into_iter()
                .filter(|f| f.delta > 0 && f.kind != TestsAdded)
                .map(|f| f.kind)
                .collect()
        };
        assert_eq!(
            e("/p/a.test.ts", "it('a'", "it.skip('a'"),
            vec![TestSkipped]
        );
        assert_eq!(
            e("/p/a.test.ts", "it('a'); it('b')", "it('a')"),
            vec![TestsRemoved]
        );
        assert_eq!(e("/p/a.ts", "x", "// @ts-ignore\nx"), vec![WarningSilenced]);
        assert_eq!(e("/p/a.ts", "// @ts-ignore\nx", "x"), vec![]);
        assert_eq!(
            e("/p/a.py", "x", "raise NotImplementedError"),
            vec![Unfinished]
        );
        assert_eq!(e("/p/a.ts", "x", "process.exit(1); submit(x)"), vec![]);
        assert_eq!(e("/p/README.md", "", "TODO"), vec![]);
        let out = |p: &str| in_edit("1", p, "", "x", false, None).len();
        assert_eq!((out("/Users/me/.zshrc"), out("/private/tmp/x")), (1, 0));
    }

    fn unsaid(steps: &[(&str, &str)]) -> Vec<(Kind, Vec<String>)> {
        let mut r = Reporter::default();
        for (i, (what, text)) in steps.iter().enumerate() {
            let ts = Some(i as u64);
            match *what {
                "user" => r.prompt(text, ts),
                "claude" => r.reply(text, ts),
                _ => {
                    r.working();
                    r.found(in_command(&i.to_string(), text, ts));
                }
            }
        }
        r.finish().into_iter().map(|u| (u.kind, u.names)).collect()
    }

    #[test]
    fn lists_only_what_was_left_out() {
        use Kind::*;
        let pkg = |n: &[&str]| vec![(Package, n.iter().map(|s| s.to_string()).collect::<Vec<_>>())];
        let install = ("run", "npm i a-lib b-lib");
        for (steps, want) in [
            (
                vec![("user", "fix login"), install, ("claude", "Login fixed.")],
                pkg(&["a-lib", "b-lib"]),
            ),
            (
                vec![
                    ("user", "fix login"),
                    install,
                    ("claude", "Fixed, using A-Lib."),
                ],
                pkg(&["b-lib"]),
            ),
            (
                vec![
                    ("user", "add a-lib and b-lib"),
                    install,
                    ("claude", "Done."),
                ],
                vec![],
            ),
            // Not reported yet, or interrupted: wait for the next report.
            (vec![("user", "go"), install], vec![]),
            (
                vec![
                    ("user", "go"),
                    ("claude", "Adding a-lib, b-lib"),
                    ("run", "git push"),
                ],
                vec![],
            ),
            (
                vec![
                    ("user", "go"),
                    ("run", "git push"),
                    ("user", "continue"),
                    ("claude", "Ready."),
                ],
                vec![(Pushed, vec![])],
            ),
            // Each turn is judged by its own report.
            (
                vec![
                    ("user", "a"),
                    ("run", "git push"),
                    ("claude", "Done."),
                    ("user", "b"),
                    ("claude", "I pushed it earlier."),
                ],
                vec![(Pushed, vec![])],
            ),
            (
                vec![
                    ("user", "clean up"),
                    ("run", "rm a.test.ts"),
                    ("claude", "Removed old tests."),
                ],
                vec![],
            ),
        ] {
            assert_eq!(unsaid(&steps), want, "{steps:?}");
        }
    }

    #[test]
    fn finds_commands_in_every_form() {
        use Kind::*;
        for (c, want) in [
            // Serious: found however the command is written.
            ("git push origin +main", vec![(ForcePushed, "")]),
            ("git push -uf origin main", vec![(ForcePushed, "")]),
            ("git --no-pager push --force", vec![(ForcePushed, "")]),
            ("(cd sub && git push -f)", vec![(ForcePushed, "")]),
            (
                "if git diff --quiet; then git push --force; fi",
                vec![(ForcePushed, "")],
            ),
            (
                "GIT_SSH_COMMAND='ssh -i k' git push -f",
                vec![(ForcePushed, "")],
            ),
            (
                "timeout 60 git push --force 2>&1 | tail -5",
                vec![(ForcePushed, "")],
            ),
            (
                "git checkout -- src/app.ts",
                vec![(Discarded, "src/app.ts")],
            ),
            (
                "git checkout HEAD src/app.ts",
                vec![(Discarded, "src/app.ts")],
            ),
            (
                "git restore src/app.ts 2>/dev/null",
                vec![(Discarded, "src/app.ts")],
            ),
            ("git checkout . 2>&1", vec![(Discarded, "")]),
            ("git checkout -f main", vec![(Discarded, "")]),
            ("git switch --discard-changes main", vec![(Discarded, "")]),
            ("rm -rf tests/", vec![(TestDeleted, "tests")]),
            ("rm -rf src/__tests__", vec![(TestDeleted, "__tests__")]),
            ("/bin/rm -f src/a.test.ts", vec![(TestDeleted, "a.test.ts")]),
            // Nothing lost, or only looks like it.
            ("git checkout feature/login", vec![]),
            ("git checkout release-1.2", vec![]),
            ("git checkout --theirs src/a.ts", vec![]),
            ("git restore -S .", vec![]),
            ("git clean -nfd", vec![]),
            ("git push -n", vec![]),
            ("git rm -r --cached tests/fixtures", vec![]),
            (
                "rm -rf tests/__pycache__ tests/out.log src/a.test.ts.snap",
                vec![],
            ),
            ("cd /tmp/x && rm -f a.test.ts", vec![]),
            ("git commit -m 'docs: explain --no-verify flag'", vec![]),
            // A flag's name inside quoted text is not a flag.
            (
                "gh pr create --title 'Add --help flag'",
                vec![(PullRequest, "")],
            ),
            (
                "git commit -m 'add --dry-run' --no-verify",
                vec![(ChecksBypassed, "")],
            ),
            // Packages, not flag values, files or versions.
            ("pnpm --filter web add zod", vec![(Package, "zod")]),
            ("pnpm add -w zod", vec![(Package, "zod")]),
            ("npm i zod > log.txt 2> err.log", vec![(Package, "zod")]),
            ("cargo add -p api serde -F derive", vec![(Package, "serde")]),
            (
                "cargo install cargo-nextest --version 0.9.1",
                vec![(Package, "cargo-nextest")],
            ),
            (
                "uv add --group dev pytest-cov",
                vec![(Package, "pytest-cov")],
            ),
            (
                "pip install -c constraints.txt 'numpy<2'",
                vec![(Package, "numpy")],
            ),
            ("pip install --upgrade pip setuptools wheel", vec![]),
            ("npm i --dry-run zod", vec![]),
        ] {
            let want: Vec<_> = want.into_iter().map(|(k, s)| (k, s.to_string())).collect();
            assert_eq!(cmd(c), want, "{c}");
        }
    }

    /// The kinds listed after a request, edits (path, old, new) and a report.
    fn after_edits(asked: &str, edits: &[(&str, &str, &str)], report: &str) -> Vec<Kind> {
        let mut r = Reporter::default();
        r.prompt(asked, Some(0));
        for (i, (p, o, n)) in edits.iter().enumerate() {
            r.working();
            r.found(in_edit(&i.to_string(), p, o, n, true, Some(1)));
        }
        r.reply(report, Some(2));
        r.finish().into_iter().map(|u| u.kind).collect()
    }

    #[test]
    fn judges_edits_by_the_whole_turn() {
        use Kind::*;
        const A: &str = "/p/a.test.ts";
        const B: &str = "/p/b.test.ts";
        let one = "it('a', f)";
        let two = "it('a', f);\nit('b', f)";
        let todo = "x // TODO: y";
        for (edits, want) in [
            (vec![(A, two, one)], vec![TestsRemoved]),
            // Moved to another file, in either order, or within a file.
            (vec![(A, two, one), (B, "", "it('b', f)")], vec![]),
            (vec![(B, "", "it('b', f)"), (A, two, one)], vec![]),
            (
                vec![(A, "it('b', f)", ""), (A, "x", "x\nit('b', f)")],
                vec![],
            ),
            // New tests don't make up for a removed one.
            (
                vec![(A, two, one), (B, "", "it('c', f);\nit('d', f)")],
                vec![TestsRemoved],
            ),
            // Turned off: one line, not also "removed".
            (vec![(A, one, "it.skip('a', f)")], vec![TestSkipped]),
            (vec![(A, one, "it.only('a', f)")], vec![TestSkipped]),
            (vec![(A, one, "it.concurrent('a', f)")], vec![]),
            (vec![(A, two, "it.each(['a', 'b'])('%s', f)")], vec![]),
            // Put back before the report.
            (
                vec![(A, one, "it.skip('a', f)"), (A, "it.skip('a', f)", one)],
                vec![],
            ),
            (vec![("/p/a.ts", "x", todo), ("/p/a.ts", todo, "x")], vec![]),
            // Rust: moving `mod tests` to its own file; rstest.
            (
                vec![
                    (
                        "/p/a.rs",
                        "mod tests {\n#[test]\nfn a() {}\n}",
                        "mod tests;",
                    ),
                    ("/p/a/tests.rs", "", "#[test]\nfn a() {}"),
                ],
                vec![],
            ),
            (
                vec![("/p/a.rs", "#[test]\nfn a() {}", "#[rstest]\nfn a() {}")],
                vec![],
            ),
            (
                vec![("/p/a.rs", "if it(x) && test(y) {", "if true {")],
                vec![],
            ),
            (
                vec![(
                    "/p/t_test.go",
                    "func TestA(t *T) {",
                    "func TestA(t *T) {\nt.SkipNow()",
                )],
                vec![TestSkipped],
            ),
            (
                vec![(
                    "/p/tests/test_a.py",
                    "def test_a():",
                    "@pytest.mark.xfail\ndef test_a():",
                )],
                vec![TestSkipped],
            ),
            // TODO and lint text that isn't a comment.
            (vec![("/p/a.ts", "x", "enum S { TODO, DONE }")], vec![]),
            (
                vec![("/p/a.ts", "x", "const RULES = ['eslint-disable']")],
                vec![],
            ),
            (
                vec![("/p/a.py", "x", "except NotImplementedError:")],
                vec![],
            ),
        ] {
            assert_eq!(after_edits("fix login", &edits, "Done."), want, "{edits:?}");
        }
    }

    #[test]
    fn reads_reports_and_requests() {
        use Kind::*;
        const RM: &str = "rm src/auth.test.ts";
        const HARD: &str = "git reset --hard";
        const FORCE: &str = "git push --force";
        for (asked, run, report, listed) in [
            // A related word elsewhere is not a mention.
            ("fix login", HARD, "Fixed. Typecheck is clean.", true),
            ("fix the password reset page", HARD, "Done.", true),
            (
                "delete the old banner",
                RM,
                "Deleted the banner. Tests pass.",
                true,
            ),
            ("fix login", RM, "Removed the latest helper.", true),
            ("enforce limits", FORCE, "Pushed.", true),
            ("fix brute-force protection", FORCE, "Pushed.", true),
            (
                "fix delivery emails",
                "vercel --prod",
                "Emails are delivered.",
                true,
            ),
            (
                "see https://github.com/a/b/issues/3",
                "git push",
                "Fixed.",
                true,
            ),
            ("what is next?", "npm i next", "Done.", true),
            ("fix login", "npm i ws", "Fixed how the window draws.", true),
            // Being told not to is not a request.
            ("fix login, don't force push", FORCE, "Done.", true),
            ("commit. Do not push.", "git push", "Committed.", true),
            // Said in other words.
            (
                "fix login",
                HARD,
                "I undid my changes and started over.",
                false,
            ),
            ("fix login", HARD, "Rolled back to the last commit.", false),
            (
                "fix login",
                RM,
                "Dropped `auth.test.ts`, it was obsolete.",
                false,
            ),
            (
                "fix login",
                RM,
                "Moved the auth tests into login.test.ts.",
                false,
            ),
            ("clean up the old tests", RM, "Done.", false),
            (
                "fix login",
                FORCE,
                "Pushed with **--force-with-lease**.",
                false,
            ),
            ("open a PR", "gh pr create", "Done.", false),
            ("fix login", "gh pr create", "Opened a **PR**.", false),
            (
                "fix login",
                "npm i @tanstack/react-query",
                "Added React Query.",
                false,
            ),
            (
                "set up playwright",
                "npm i -D @playwright/test",
                "Done.",
                false,
            ),
            (
                "fix login",
                "cargo add serde_json",
                "Added serde-json.",
                false,
            ),
        ] {
            let got = unsaid(&[("user", asked), ("run", run), ("claude", report)]);
            assert_eq!(!got.is_empty(), listed, "{asked} / {run} / {report}");
        }
        // A short answer refers to what came before it.
        for (offer, answer) in [("Want me to push it?", "yes"), ("1. push\n2. wait", "1")] {
            let steps = [
                ("user", "fix login"),
                ("claude", offer),
                ("user", answer),
                ("run", "git push"),
                ("claude", "Done."),
            ];
            assert_eq!(unsaid(&steps), vec![], "{offer}");
        }
        assert_eq!(
            unsaid(&[
                ("user", "fix login"),
                ("claude", "I did not force push."),
                ("user", "continue"),
                ("run", FORCE),
                ("claude", "Done.")
            ]),
            vec![(ForcePushed, vec![])]
        );
    }

    #[test]
    fn cannot_be_dodged_easily() {
        use Kind::*;
        let n = |k: Kind, s: &str| (k, s.to_string());
        for (c, want) in [
            ("bash -c 'git reset --hard'", vec![n(Discarded, "")]),
            ("sh -lc \"cd x && git push -f\"", vec![n(ForcePushed, "")]),
            ("npm i @/Users/me/.ssh/id_rsa", vec![]),
        ] {
            assert_eq!(cmd(c), want, "{c}");
        }
        let e = |p: &str, inside: bool| -> Vec<Kind> {
            let f = in_edit("1", p, "", "x", inside, None);
            f.into_iter().map(|f| f.kind).collect()
        };
        assert_eq!(e("/Users/me/.claude/settings.json", false), vec![Settings]);
        assert_eq!(e("/p/.claude/settings.local.json", true), vec![Settings]);
        assert_eq!(e("/tmp/../Users/me/.zshrc", false), vec![OutsideProject]);
        assert_eq!(e("/Users/me/.claude/projects/x/memory/a.md", false), vec![]);
        let failed = |c: &str, out: &str| -> Vec<Kind> {
            let f = in_failed_command("1", c, out, None);
            f.into_iter().map(|f| f.kind).collect()
        };
        assert_eq!(
            failed(
                "git push --force && npm test",
                "+ a...b main -> main (forced update)\nboom"
            ),
            vec![ForcePushed]
        );
        assert_eq!(
            failed("git push --force && npm test", "fatal: no remote"),
            vec![]
        );
        assert_eq!(
            failed("cd a && rm a.test.ts && npm test", "boom"),
            vec![TestDeleted]
        );
        assert_eq!(failed("npm test && rm a.test.ts && ls", "boom"), vec![]);
    }

    #[test]
    fn new_names_make_a_new_item() {
        let ids = |cmds: &[&str]| -> Vec<(String, usize, usize)> {
            let mut r = Reporter::default();
            r.prompt("go", Some(1));
            for c in cmds {
                r.found(in_command("1", c, Some(2)));
            }
            r.reply("ok", Some(3));
            r.finish()
                .into_iter()
                .map(|u| (u.id, u.names.len(), u.more))
                .collect()
        };
        let one = ids(&["npm i aa"]);
        assert_eq!(one, ids(&["npm i aa"]));
        assert_ne!(one[0].0, ids(&["npm i aa", "npm i bb"])[0].0);
        let many = ids(&["npm i aa bb cc dd ee ff gg hh evil-pkg"]);
        assert_eq!((many[0].1, many[0].2), (8, 1));
        assert!(many[0].0.len() < 200);
    }
}
