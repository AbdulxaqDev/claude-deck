//! Proof check: what a chat's own record says about its work. Finds the tests,
//! builds, type checks and linters Claude ran, whether they really succeeded,
//! and whether the code changed afterwards.
//!
//! The rule is to never report "passed" without evidence. A command's exit code
//! only counts if it reflects the check: in `npm test | tail` or `npm test; ls`
//! it doesn't, so the test runner's printed summary is used, or the result is
//! "unclear".

use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;

const MAX_OUTPUT: usize = 200 * 1024;
const MAX_COMMAND: usize = 160;
/// Longer commands are not analyzed.
const MAX_SCRIPT: usize = 16 * 1024;

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Test,
    Build,
    Types,
    Lint,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Passed,
    Failed,
    Unclear,
}

#[derive(Serialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    /// Nothing to prove: no code changed and no checks ran.
    #[default]
    Idle,
    /// Code changed, but no check ran.
    Unchecked,
    Failed,
    /// Checks passed, but code changed afterwards.
    Stale,
    Unclear,
    /// Build, types or lint passed, but no tests ran.
    NoTests,
    Passed,
}

#[derive(Serialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub kind: Kind,
    pub command: String,
    pub outcome: Outcome,
    /// Tests reported as passed, when the output says so.
    pub passed: Option<u32>,
    pub ts_ms: Option<u64>,
    #[serde(skip)]
    started_ms: Option<u64>,
    /// Code changed after this check started.
    pub stale: bool,
}

#[derive(Serialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Proof {
    pub verdict: Verdict,
    /// The latest check of each kind.
    pub checks: Vec<Check>,
    /// The last reply says tests pass.
    pub claims_pass: bool,
}

// ---------------------------------------------------------------- shell parsing

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sep {
    And,
    Or,
    Pipe,
    Semi,
    Background,
    End,
}

/// Splits a shell command into (segment, separator after it). Quotes, escapes,
/// `$(…)`, comments and heredoc bodies are never split or treated as commands.
pub fn split(cmd: &str) -> Vec<(String, Sep)> {
    let c: Vec<char> = cmd.chars().collect();
    let mut out: Vec<(String, Sep)> = Vec::new();
    let mut cur = String::new();
    let mut heredocs: Vec<String> = Vec::new();
    let mut i = 0;
    // Open quotes and parentheses. "$(…)" nests: quotes inside it are its own.
    let mut open: Vec<char> = Vec::new();
    let mut push = |cur: &mut String, sep: Sep| {
        let s = cur.trim().to_string();
        cur.clear();
        if !s.is_empty() {
            out.push((s, sep));
        }
    };
    while i < c.len() {
        let (ch, next) = (c[i], c.get(i + 1).copied());
        if let Some(q) = open.last().copied().filter(|q| *q != '(') {
            cur.push(ch);
            if ch == '\\' && q != '\'' && next.is_some() {
                cur.push(c[i + 1]);
                i += 1;
            } else if ch == q {
                open.pop();
            } else if ch == '$' && q == '"' && next == Some('(') {
                cur.push('(');
                open.push('(');
                i += 1;
            }
            i += 1;
            continue;
        }
        match ch {
            '\\' => {
                // A backslash-newline continues the line.
                match next {
                    Some('\n') => cur.push(' '),
                    Some(n) => cur.extend([ch, n]),
                    None => {}
                }
                i += 2;
                continue;
            }
            '\'' | '"' | '`' => open.push(ch),
            '(' => open.push('('),
            ')' => {
                open.pop();
            }
            '#' if cur.chars().next_back().is_none_or(char::is_whitespace) => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '<' if next == Some('<') && c.get(i + 2) == Some(&'<') => {
                cur.push_str("<<<");
                i += 3;
                continue;
            }
            '<' if next == Some('<') && !cur.contains("((") => {
                let mut j = i + 2;
                while c.get(j).is_some_and(|x| *x == '-' || *x == ' ') {
                    j += 1;
                }
                let mut word = String::new();
                while let Some(x) = c.get(j).filter(|x| {
                    !x.is_whitespace() && !matches!(x, ';' | '>' | '<' | '|' | '&' | ')')
                }) {
                    if !matches!(x, '\'' | '"' | '\\') {
                        word.push(*x);
                    }
                    j += 1;
                }
                heredocs.push(word);
                cur.push(' ');
                i = j;
                continue;
            }
            '\n' => {
                if !heredocs.is_empty() {
                    let mut j = i + 1;
                    for end in heredocs.drain(..) {
                        while j < c.len() {
                            let eol = (j..c.len()).find(|k| c[*k] == '\n').unwrap_or(c.len());
                            let line: String = c[j..eol].iter().collect();
                            j = eol + 1;
                            if line.trim() == end {
                                break;
                            }
                        }
                    }
                    i = j.min(c.len());
                } else {
                    i += 1;
                }
                if open.is_empty() {
                    push(&mut cur, Sep::Semi);
                } else {
                    cur.push(' ');
                }
                continue;
            }
            _ if !open.is_empty() => {}
            ';' => {
                push(&mut cur, Sep::Semi);
                i += 1;
                continue;
            }
            '|' => {
                let or = next == Some('|');
                push(&mut cur, if or { Sep::Or } else { Sep::Pipe });
                // "||" and "|&" are two characters.
                i += if or || next == Some('&') { 2 } else { 1 };
                continue;
            }
            '&' if next == Some('&') => {
                push(&mut cur, Sep::And);
                i += 2;
                continue;
            }
            // 2>&1 and &>file are redirections.
            '&' if next != Some('>') && !cur.ends_with(['>', '<']) => {
                push(&mut cur, Sep::Background);
                i += 1;
                continue;
            }
            _ => {}
        }
        cur.push(ch);
        i += 1;
    }
    push(&mut cur, Sep::End);
    out
}

pub fn words(seg: &str) -> Vec<String> {
    seg.trim_start_matches(['(', '{', ' '])
        .split_whitespace()
        .map(|w| w.trim_matches(['"', '\'', ')']).to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

fn script_kind(name: &str) -> Option<Kind> {
    let n = name.to_ascii_lowercase();
    let has = |ps: &[&str]| ps.iter().any(|p| n.split([':', '-', '_']).any(|x| x == *p));
    if n.contains("watch")
        || n.contains("fix")
        || has(&[
            "setup", "seed", "clean", "update", "prepare", "install", "db", "list",
        ])
    {
        return None;
    }
    if n.contains("typecheck") || n.contains("type-check") || has(&["types", "tsc"]) {
        Some(Kind::Types)
    } else if has(&["lint", "eslint"]) {
        Some(Kind::Lint)
    } else if has(&["build"]) {
        Some(Kind::Build)
    } else if has(&["test", "tests", "e2e", "unit", "t"]) {
        Some(Kind::Test)
    } else {
        None
    }
}

/// The kind of check a single command runs, if any.
fn classify(seg: &str) -> Option<Kind> {
    const VALUE_FLAGS: [&str; 7] = [
        "--prefix",
        "-C",
        "--filter",
        "-F",
        "-w",
        "--workspace",
        "--cwd",
    ];
    let ws = words(seg);
    if ws.iter().any(|w| {
        matches!(
            w.as_str(),
            "--help"
                | "-h"
                | "--version"
                | "--no-run"
                | "--collect-only"
                | "--fixtures"
                | "--markers"
                | "--setup-plan"
                | "--list"
                | "--watch"
                | "--co"
                | "--listTests"
                | "--showConfig"
                | "--clearCache"
                | "--dry-run"
                | "--ui"
                | "-DskipTests"
                | "-Dmaven.test.skip=true"
        )
    }) {
        return None;
    }
    let mut i = 0;
    let at = |i: usize| ws.get(i).map(String::as_str);
    loop {
        let w = at(i)?;
        let assign = w
            .split_once('=')
            .is_some_and(|(k, _)| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        match w {
            _ if assign => i += 1,
            "time" | "env" | "command" | "nice" | "sudo" | "npx" | "bunx" | "exec" => i += 1,
            "timeout" | "gtimeout" => {
                i += 1;
                while at(i)?.starts_with('-') {
                    i += 1;
                }
                i += 1; // the duration
            }
            "uv" | "poetry" | "pipenv" | "rye" | "hatch" if at(i + 1) == Some("run") => i += 2,
            "bundle" | "pnpm" | "yarn" | "npm" if at(i + 1) == Some("exec") => i += 2,
            "pnpm" | "yarn" if at(i + 1) == Some("dlx") => i += 2,
            _ if i > 0 && w.starts_with('-') => i += 1,
            _ => break,
        }
    }
    let prog = at(i)?.rsplit('/').next()?.to_string();
    // Arguments without flags (and without the values of known value flags).
    let mut args: Vec<&str> = Vec::new();
    let mut k = i + 1;
    while let Some(w) = at(k) {
        if VALUE_FLAGS.contains(&w) {
            k += 1;
        } else if !w.starts_with(['-', '+']) {
            args.push(w);
        }
        k += 1;
    }
    let sub = args.first().copied().unwrap_or("");
    let flag = |f: &str| ws[i..].iter().any(|w| w == f);
    match prog.as_str() {
        "cargo" => match sub {
            "test" | "nextest" | "t" => Some(Kind::Test),
            "build" | "b" | "check" | "c" => Some(Kind::Build),
            "clippy" => Some(Kind::Lint),
            "fmt" if ws.iter().any(|w| w == "--check") => Some(Kind::Lint),
            _ => None,
        },
        "npm" | "pnpm" | "yarn" | "bun" | "deno" => match sub {
            "run" | "run-script" | "task" => script_kind(args.get(1)?),
            "lint" | "check" if prog == "deno" => Some(Kind::Lint),
            s => script_kind(s),
        },
        "vitest" | "jest" | "mocha" | "ava" | "pytest" | "py.test" | "tox" | "nox" | "rspec"
        | "phpunit" | "pest" | "ctest" | "bats" => {
            (!matches!(sub, "list" | "bench" | "init") && !flag("-N")).then_some(Kind::Test)
        }
        "playwright" | "cypress" => matches!(sub, "test" | "run").then_some(Kind::Test),
        "node" => ws.iter().any(|w| w == "--test").then_some(Kind::Test),
        "python" | "python3" => match (ws.iter().any(|w| w == "-m"), sub) {
            (true, "pytest" | "unittest") => Some(Kind::Test),
            (true, "mypy") => Some(Kind::Types),
            _ => None,
        },
        "go" if flag("-c") || flag("-list") || flag("-n") => None,
        "go" | "swift" | "dotnet" | "flutter" | "dart" => match sub {
            "test" => Some(Kind::Test),
            "build" => Some(Kind::Build),
            "vet" | "analyze" => Some(Kind::Lint),
            _ => None,
        },
        "xcodebuild" | "mvn" | "mvnw" | "gradle" | "gradlew" | "make" | "just" | "bazel" => {
            // Dry runs, and flags that hide failures.
            let hides = |w: &String| {
                (prog == "make"
                    && w.starts_with('-')
                    && !w.starts_with("--")
                    && w.contains(['n', 'i', 'k']))
                    || matches!(
                        w.as_str(),
                        "--ignore-errors" | "--keep-going" | "-fn" | "--fail-never"
                    )
                    || (w.contains("test.failure.ignore") && !w.ends_with("=false"))
            };
            if ws.iter().any(hides) || flag("-n") || (prog.starts_with("gradle") && flag("-m")) {
                return None;
            }
            // `gradle build -x test` leaves the tests out; `-scheme test` is a name.
            let value = |a: &&str| {
                ws.windows(2).any(|p| {
                    p[1] == **a && matches!(p[0].as_str(), "-x" | "-scheme" | "-target" | "-f")
                })
            };
            let any = |names: &[&str]| args.iter().any(|a| names.contains(a) && !value(a));
            if any(&["test", "tests", "check", "verify"]) {
                Some(Kind::Test)
            } else if any(&["lint"]) {
                Some(Kind::Lint)
            } else if any(&["build", "package", "assemble"]) || (prog == "make" && args.is_empty())
            {
                Some(Kind::Build)
            } else {
                None
            }
        }
        "rails" | "rake" | "artisan" | "mix" => (sub == "test").then_some(Kind::Test),
        "tsc" | "vue-tsc" | "mypy" | "pyright" => Some(Kind::Types),
        "eslint" | "flake8" | "pylint" | "golangci-lint" | "rubocop" | "biome" | "shellcheck"
        | "swiftlint" => Some(Kind::Lint),
        "ruff" => (sub != "format").then_some(Kind::Lint),
        "vite" | "next" | "webpack" | "turbo" | "tauri" => {
            args.contains(&"build").then_some(Kind::Build)
        }
        _ => None,
    }
}

/// Output redirected into a file (not `2>&1` or `/dev/null`).
fn writes_file(seg: &str) -> bool {
    seg.match_indices('>').any(|(i, _)| {
        let t = seg[i + 1..].trim_start_matches(['>', '|', ' ']);
        !t.is_empty()
            && !t.starts_with(['&', '('])
            && !t.starts_with("/dev/")
            && !t.starts_with("/tmp/")
    })
}

/// A check that also rewrites code (`eslint --fix`).
fn fixes(seg: &str) -> bool {
    words(seg).iter().any(|w| {
        matches!(
            w.as_str(),
            "--fix" | "--write" | "--fix-dangerously" | "-u" | "--updateSnapshot"
        )
    })
}

/// Shell commands known to change files, for results without a recorded diff.
fn mutates(seg: &str) -> bool {
    let ws = words(seg);
    let w = |i: usize| ws.get(i).map_or("", String::as_str);
    match w(0) {
        "sed" | "perl" => ws
            .iter()
            .any(|x| x.starts_with("-i") || x.starts_with("-pi")),
        "git" => matches!(
            w(1),
            "checkout"
                | "restore"
                | "reset"
                | "stash"
                | "pull"
                | "merge"
                | "rebase"
                | "switch"
                | "cherry-pick"
                | "revert"
                | "apply"
                | "am"
        ),
        "mv" | "cp" | "rm" | "patch" => !seg.contains("/tmp/"),
        "black" | "gofmt" | "isort" => true,
        "cargo" => w(1) == "fmt" && !ws.iter().any(|x| x == "--check"),
        _ => fixes(seg) || writes_file(seg),
    }
}

/// Parts of `if`, loops, functions, `!`: whether a command in them ran, and
/// what the exit code then means, can't be told.
fn is_control(seg: &str) -> bool {
    let first = seg.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "if" | "then"
            | "else"
            | "elif"
            | "fi"
            | "for"
            | "while"
            | "until"
            | "do"
            | "done"
            | "case"
            | "esac"
            | "!"
            | "function"
            | "exit"
            | "return"
    ) || first.ends_with("()")
        || seg.split_whitespace().nth(1) == Some("()")
}

/// The check a segment runs, and whether it is wrapped in something (a
/// subshell, `$(…)`, `bash -c`, `then …`) that hides its exit code.
fn find_check(seg: &str, deep: u8) -> Option<(Kind, bool)> {
    let s = seg.trim();
    if deep < 4 {
        let inner = if let Some(r) = s.strip_prefix('(') {
            Some((r.rsplit_once(')').map_or(r, |x| x.0), true))
        } else if let Some((k, r)) = s.split_once(char::is_whitespace).filter(|(k, _)| {
            matches!(
                *k,
                "if" | "then" | "else" | "elif" | "while" | "until" | "do" | "!" | "{"
            )
        }) {
            Some((r, k == "{"))
        } else if matches!(
            words(s).first().map(String::as_str),
            Some("bash" | "sh" | "zsh")
        ) {
            let q = s
                .find(['"', '\''])
                .filter(|i| s[..*i].contains(" -") && s[..*i].contains('c'));
            q.map(|i| (s[i + 1..].trim_end().trim_end_matches(['"', '\'']), true))
        } else if let Some((_, r)) = s
            .split_once("=$(")
            .filter(|(k, _)| k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        {
            Some((r.rsplit_once(')').map_or(r, |x| x.0), true))
        } else {
            None
        };
        if let Some((inner, keeps)) = inner {
            let segs = split(inner);
            // Only a plain `a && b && check` hands its exit code on.
            let plain = segs.iter().all(|(_, s)| matches!(s, Sep::And | Sep::End));
            return segs
                .iter()
                .filter_map(|(s, _)| find_check(s, deep + 1))
                .min_by_key(|(k, _)| *k != Kind::Test)
                .map(|(k, hidden)| (k, hidden || !keeps || !plain));
        }
    }
    classify(s).map(|k| (k, false))
}

/// Commands that neither change files nor decide the result of a check.
fn is_trivial(seg: &str) -> bool {
    if writes_file(seg) {
        return false;
    }
    let ws = words(seg);
    let first = ws.first().map_or("", String::as_str);
    matches!(
        first,
        "cd" | "echo"
            | "printf"
            | "export"
            | "set"
            | "source"
            | "."
            | "true"
            | "pwd"
            | "sleep"
            | "ls"
            | "cat"
            | "tail"
            | "head"
            | "grep"
            | "date"
    ) || first.contains('=')
}

// ---------------------------------------------------------------- runner output

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.next() == Some('[') {
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// What a test runner's printed summary says: (passed, failed) counts.
fn read_summary(out: &str) -> (Option<u32>, Option<u32>) {
    let (mut passed, mut failed): (Option<u32>, Option<u32>) = (None, None);
    let add = |slot: &mut Option<u32>, n: u32| *slot = Some(slot.unwrap_or(0).saturating_add(n));
    for line in strip_ansi(out).lines() {
        let l = line.trim();
        if l.starts_with("--- FAIL")
            || l.starts_with("FAIL\t")
            || l.starts_with("error[")
            || l.starts_with("error: ")
            || l.starts_with("FAIL ")
            || l.starts_with("ELIFECYCLE")
            || l.starts_with("** TEST FAILED **")
            || l.ends_with("Some tests failed.")
            || (l.contains("overage") && (l.contains("not met") || l.contains("does not meet")))
            || l.starts_with("npm ERR!")
            || l.starts_with("npm error")
        {
            add(&mut failed, 1);
            continue;
        }
        // Files/suites repeat the result of the tests inside them.
        // Only their failures are news: a file that can't load has no tests.
        let files = l.starts_with("Test Files") || l.starts_with("Test Suites");
        // Maven and PHPUnit: "Tests run: 5, Failures: 2, Errors: 0".
        for k in ["Failures: ", "Errors: "] {
            let n = l.split_once(k).map_or("", |x| x.1);
            let n: String = n.chars().take_while(char::is_ascii_digit).collect();
            if n.parse::<u32>().is_ok_and(|n| n > 0) {
                add(&mut failed, 1);
            }
        }
        let ws: Vec<&str> = l
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
            .collect();
        for p in ws.windows(2) {
            let Ok(n) = p[0].parse::<u32>() else { continue };
            match p[1] {
                "passed" | "passing" | "pass" if !files => add(&mut passed, n),
                "failed" | "failing" | "errors" | "error" | "fail" | "failure" | "failures" => {
                    add(&mut failed, n)
                }
                _ => {}
            }
        }
    }
    (passed, failed)
}

/// The runner says it ran nothing (or only skipped tests).
fn ran_nothing(out: &str) -> bool {
    const NOTHING: [&str; 17] = [
        "no tests found",
        "no test files",
        "no tests to run",
        "no tests ran",
        "no tests were found",
        "no tests executed",
        "no test is available",
        "no tests yet",
        "no test specified",
        "tests are skipped",
        "nothing to be done for",
        "is up to date.",
        ":test no-source",
        "ran 0 tests",
        "executed 0 tests",
        "0 examples,",
        "tests run: 0,",
    ];
    let s = strip_ansi(out).to_lowercase();
    let zero = s
        .lines()
        .map(str::trim)
        .any(|l| l.ends_with(" pass 0") || l.starts_with("ok (skipped"));
    // `go test ./...` names untested packages next to tested ones ("ok  pkg").
    let go_ok = s
        .lines()
        .any(|l| l.starts_with("ok  \t") && !l.contains("no tests to run"));
    (zero || NOTHING.iter().any(|n| s.contains(n))) && !go_ok
}

fn only_skipped(out: &str, passed: Option<u32>) -> bool {
    passed.unwrap_or(0) == 0
        && strip_ansi(out).lines().any(|l| {
            let ws: Vec<&str> = l.split_whitespace().collect();
            ws.windows(2)
                .any(|p| p[0].parse::<u32>().is_ok() && p[1].trim_end_matches(',') == "skipped")
        })
}

/// Whether a piped summary can be trusted to show failures too. Playwright and
/// mocha print them on other lines; jest reports broken files in another line.
fn complete_summary(out: &str) -> bool {
    let s = strip_ansi(out);
    let has = |p: &str| s.lines().any(|l| l.trim().starts_with(p));
    has("test result:")
        || (has("Test Suites:") && has("Tests:"))
        || (has("Test Files") && has("Tests "))
        || s.lines().any(|l| {
            l.contains(" passed") && l.contains(" in ") && l.trim().ends_with(['=', 's', ')'])
        })
}

/// A build tool's own "it worked" line.
fn printed_success(out: &str) -> bool {
    strip_ansi(out).lines().map(str::trim).any(|l| {
        l.starts_with("Finished `")
            || l.starts_with("✓ built in")
            || l.starts_with("BUILD SUCCESSFUL")
            || l.starts_with("** BUILD SUCCEEDED **")
    })
}

/// The checks in one finished command. `ok` is None if there is no exit status
/// (background, interrupted). The bool says whether a command that may have
/// changed files ran after the check.
fn evaluate(cmd: &str, ok: Option<bool>, output: &str) -> Vec<(Kind, Outcome, Option<u32>, bool)> {
    if cmd.len() > MAX_SCRIPT {
        return vec![]; // generated; not worth reading
    }
    let segs = split(cmd);
    // `set` options in effect at segment `i`.
    let option = |i: usize, short: Option<char>, long: &str| {
        segs[..i].iter().fold(false, |on, (s, _)| {
            let w = words(s);
            if w.first().is_none_or(|f| f != "set") {
                return on;
            }
            w.iter().skip(1).enumerate().fold(on, |on, (n, x)| {
                let hit = x == long && n > 0
                    || short.is_some_and(|c| {
                        !x.starts_with("--") && x.starts_with(['-', '+']) && x.contains(c)
                    });
                let off = x.starts_with('+') || (x == long && w[n].starts_with('+'));
                if hit {
                    !off
                } else {
                    on
                }
            })
        })
    };
    let control = segs.iter().any(|(s, _)| is_control(s));
    let found: Vec<Option<(Kind, bool)>> = segs.iter().map(|(s, _)| find_check(s, 0)).collect();
    let kinds: Vec<Option<Kind>> = found.iter().map(|f| f.map(|x| x.0)).collect();
    let tests = kinds.iter().filter(|k| **k == Some(Kind::Test)).count();
    let checks = kinds.iter().flatten().count();
    let only_checks = segs
        .iter()
        .zip(&kinds)
        .all(|((s, _), k)| k.is_some() || is_trivial(s));
    let (passed, failed) = read_summary(output);
    let nothing = only_skipped(output, passed) || (passed.is_none() && ran_nothing(output));
    let contradicted = failed.is_some_and(|n| n > 0);
    // Output of `grep`, `head` or a later `cat`/`echo` isn't the whole summary.
    let filtered = segs.iter().any(|(s, _)| {
        matches!(
            words(s).first().map(String::as_str),
            Some("grep" | "rg" | "head" | "awk" | "sed" | "cat" | "echo" | "printf")
        ) && !s.trim().eq("cat")
            && (s.contains("pass")
                || !matches!(
                    words(s).first().map(String::as_str),
                    Some("echo" | "printf")
                ))
    });
    // Nothing else in the command may have printed a summary of its own.
    let silent = segs.iter().enumerate().all(|(i, (s, _))| {
        let w = words(s);
        let piped = i > 0 && segs[i - 1].1 == Sep::Pipe;
        kinds[i].is_some()
            || match w.first().map_or("", String::as_str) {
                "cd" | "export" | "set" | "true" | "mkdir" | "sleep" => true,
                "tail" | "tee" | "cat" => piped,
                "echo" | "printf" => {
                    let t = s.replace("$?", "").replace("${PIPESTATUS[0]}", "");
                    !t.contains(['$', '`']) && !t.contains("pass")
                }
                _ => false,
            }
    });
    let whole = complete_summary(output) && !filtered && silent;
    let mut out = Vec::new();
    for (i, kind) in kinds.iter().enumerate() {
        let Some(kind) = *kind else { continue };
        let seg = segs[i].0.as_str();
        let hidden = found[i].is_some_and(|f| f.1);
        let (pipefail, errexit) = (option(i, None, "pipefail"), option(i, Some('e'), "errexit"));
        // Errexit ignores a failure on the left of `&&`.
        let mut in_list = false;
        let mut decides = !control && !hidden;
        for (n, (_, sep)) in segs[i..].iter().enumerate() {
            decides &= match sep {
                Sep::And => {
                    in_list = true;
                    true
                }
                Sep::End => true,
                Sep::Pipe => pipefail,
                Sep::Semi => i + n + 1 == segs.len() || (errexit && !in_list),
                Sep::Or | Sep::Background => false,
            };
            if !decides {
                break;
            }
            if *sep == Sep::Semi {
                break;
            }
        }
        let maybe_skipped = i > 0 && segs[i - 1].1 == Sep::Or;
        let by_exit = match ok {
            _ if !decides || maybe_skipped => None,
            Some(true) => Some(Outcome::Passed),
            Some(false) if only_checks => Some(Outcome::Failed),
            _ => None,
        };
        // Its own output went elsewhere, so a printed summary isn't from it.
        let redirected = seg
            .replace("2>&1", "")
            .replace("2>/dev/null", "")
            .contains('>');
        let is_test = kind == Kind::Test;
        // With several test commands a shared summary can't be attributed.
        let sole_test = is_test && tests == 1;
        let sole_check = checks == 1;
        let outcome = match by_exit {
            // "0 passed" proves nothing.
            Some(Outcome::Passed) if is_test && passed == Some(0) => Outcome::Unclear,
            // Exit 0, but the output shows failures or that nothing ran.
            Some(Outcome::Passed)
                if is_test && (contradicted || nothing || seg.contains("--if-present")) =>
            {
                Outcome::Unclear
            }
            Some(o) => o,
            None if ok.is_none() => Outcome::Unclear,
            None if failed.is_some_and(|n| n > 0) && (sole_test || sole_check) => Outcome::Failed,
            None if !is_test && sole_check && printed_success(output) => Outcome::Passed,
            None if sole_test
                && whole
                && only_checks
                && !redirected
                && !control
                && passed.is_some_and(|n| n > 0) =>
            {
                Outcome::Passed
            }
            None => Outcome::Unclear,
        };
        let count = passed.filter(|_| sole_test && outcome == Outcome::Passed);
        // Skip the rest of its own pipeline (`| tail`), then look for writers.
        let end = (i..segs.len())
            .find(|n| segs[*n].1 != Sep::Pipe)
            .unwrap_or(i);
        let tail = fixes(&segs[i].0)
            || segs[end + 1..]
                .iter()
                .zip(&kinds[end + 1..])
                .any(|((s, _), k)| fixes(s) || (k.is_none() && !is_trivial(s)));
        out.push((kind, outcome, count, tail));
    }
    // Several checks of one kind: the command is only as good as the worst.
    let rank = |o: Outcome| match o {
        Outcome::Failed => 2,
        Outcome::Unclear => 1,
        Outcome::Passed => 0,
    };
    let mut merged: Vec<(Kind, Outcome, Option<u32>, bool)> = Vec::new();
    for c in out {
        match merged.iter_mut().find(|m| m.0 == c.0) {
            Some(m) => {
                if rank(c.1) > rank(m.1) {
                    m.1 = c.1;
                    m.2 = None;
                }
                m.3 |= c.3;
            }
            None => merged.push(c),
        }
    }
    merged
}

// ---------------------------------------------------------------- the record

/// Claude Code reports exit 1 as success when the last command is one of these
/// (for them it means "no match"), even if an earlier command caused it.
fn last_is_search(cmd: &str) -> bool {
    if cmd.len() > MAX_SCRIPT {
        return true;
    }
    let segs = split(cmd);
    segs.len() > 1
        && segs.last().is_some_and(|(s, _)| {
            matches!(
                words(s).first().map(String::as_str),
                Some("grep" | "rg" | "find" | "diff" | "test" | "[")
            )
        })
}

/// Files whose edits don't invalidate a test run.
fn is_code(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    !matches!(
        ext.as_str(),
        "md" | "rst" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" | "log"
    )
}

/// "All 12 tests pass" and similar, but not "the tests don't pass yet".
fn claims_pass(text: &str) -> bool {
    const PASS: [&str; 9] = [
        "pass",
        "passes",
        "passed",
        "passing",
        "green",
        "succeed",
        "succeeds",
        "succeeded",
        "✅",
    ];
    const NEGATED: [&str; 20] = [
        "n't",
        "not ",
        "fail",
        "once ",
        "if ",
        "until",
        "should",
        "make sure",
        "will ",
        "no tests",
        "when ",
        "check that",
        "check whether",
        "ensure",
        "verify that",
        "need to",
        "to make",
        "cannot",
        "whether ",
        "before ",
    ];
    let text = text.to_lowercase().replace('’', "'");
    text.split_inclusive(['.', '\n', '!', '?', ';']).any(|s| {
        let mut s = format!(" {s}");
        for none in [
            "0 failed",
            "0 failures",
            "no failures",
            "zero failures",
            "none failed",
            "0 failing",
        ] {
            s = s.replace(none, "");
        }
        let ws: Vec<&str> = s
            .split(|c: char| !c.is_alphanumeric() && c != '✅')
            .filter(|w| !w.is_empty())
            .collect();
        ws.iter()
            .any(|w| matches!(*w, "test" | "tests" | "specs" | "testsuite"))
            && ws.iter().any(|w| PASS.contains(w))
            && !s.trim_end().ends_with('?')
            && !NEGATED.iter().any(|w| match *w {
                "if " | "once " | "when " | "not " => s.contains(&format!(" {w}")),
                w => s.contains(w),
            })
    })
}

/// MCP tools that may change files. Where they wrote isn't known, so any
/// success counts as an edit.
fn mcp_writes(name: &str) -> bool {
    name.starts_with("mcp__")
        && [
            "write", "edit", "create", "replace", "move", "delete", "patch",
        ]
        .iter()
        .any(|w| name.to_ascii_lowercase().contains(w))
}

/// Whether a pass of `new` says anything about the failure of `old`: the same
/// command, or a broader one.
fn covers(new: &str, old: &str) -> bool {
    let key = |c: &str| -> Vec<String> {
        split(c)
            .iter()
            .filter(|(s, _)| find_check(s, 0).is_some() || s.starts_with("cd "))
            .flat_map(|(s, _)| words(s))
            .filter(|w| !w.contains('>'))
            .collect()
    };
    let old = key(old);
    key(new).iter().all(|w| old.contains(w))
}

/// Collects checks and code edits from a chat's records, in order.
#[derive(Default)]
pub struct Prover {
    /// Bash calls without a result yet: id → (command, edits so far, start time).
    bash: HashMap<String, (String, u32, Option<u64>)>,
    /// File tool calls without a result yet.
    edits: HashMap<String, String>,
    edit_no: u32,
    checks: Vec<(Check, u32)>,
}

impl Prover {
    /// `in_project` says whether an absolute path belongs to the project.
    pub fn feed(&mut self, v: &Value, ts: Option<u64>, in_project: impl Fn(&str) -> bool) {
        let code = |p: &str| in_project(p) && is_code(p);
        let Some(blocks) = v.pointer("/message/content").and_then(Value::as_array) else {
            return;
        };
        for b in blocks {
            let s = |k: &str| b.get(k).and_then(Value::as_str);
            match s("type") {
                Some("tool_use") => {
                    let (Some(id), Some(name)) = (s("id"), s("name")) else {
                        continue;
                    };
                    let input = |k: &str| b.pointer(&format!("/input/{k}")).and_then(Value::as_str);
                    if name == "Bash" {
                        if let Some(c) = input("command") {
                            self.bash.insert(id.into(), (c.into(), self.edit_no, ts));
                        }
                    } else if matches!(name, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
                        if let Some(p) = input("file_path").or_else(|| input("notebook_path")) {
                            if code(p) {
                                self.edits.insert(id.into(), p.into());
                            }
                        }
                    } else if mcp_writes(name) {
                        self.edits.insert(id.into(), name.into());
                    }
                }
                Some("tool_result") => {
                    let Some(id) = s("tool_use_id") else { continue };
                    let err = b.get("is_error").and_then(Value::as_bool) == Some(true);
                    if self.edits.remove(id).is_some() {
                        if !err {
                            self.edit_no += 1;
                        }
                    } else if let Some((cmd, started, at)) = self.bash.remove(id) {
                        self.bash_result(v, b, &cmd, (started, at), err, ts, &code);
                    }
                }
                _ => {}
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bash_result(
        &mut self,
        v: &Value,
        block: &Value,
        cmd: &str,
        (started, started_ms): (u32, Option<u64>),
        err: bool,
        ts: Option<u64>,
        code: &dyn Fn(&str) -> bool,
    ) {
        let r = v.get("toolUseResult").unwrap_or(&Value::Null);
        let content = match block.get("content") {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|x| x.get("text").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        let exit_error = content
            .trim_start_matches("Error: ")
            .starts_with("Exit code ");
        if err && !exit_error {
            return; // denied, cancelled or not run
        }
        let flag = |k: &str| r.get(k).and_then(Value::as_bool) == Some(true);
        // "grep found nothing" hides exit 1, which may be the check's own.
        let no_status = r.get("backgroundTaskId").is_some()
            || flag("interrupted")
            || r.get("returnCodeInterpretation")
                .is_some_and(|x| !x.is_null())
            || content.starts_with("Command running in background")
            || content.starts_with("Command was moved to the background")
            || (!err && last_is_search(cmd));
        let ok = (!no_status).then_some(!err);
        let get = |k: &str| r.get(k).and_then(Value::as_str).unwrap_or("");
        let mut output = format!("{}\n{}", get("stdout"), get("stderr"));
        if output.trim().is_empty() {
            output = content;
        }
        if output.len() > MAX_OUTPUT {
            let mut cut = output.len() - MAX_OUTPUT;
            while !output.is_char_boundary(cut) {
                cut += 1;
            }
            output.drain(..cut);
        }
        let edited = r
            .pointer("/bashEditDiff/changedFiles")
            .and_then(Value::as_array)
            .map_or_else(
                || cmd.len() <= MAX_SCRIPT && split(cmd).iter().any(|(s, _)| mutates(s)),
                |a| a.iter().filter_map(Value::as_str).any(code),
            );
        let concurrent = self.edit_no != started;
        if edited {
            self.edit_no += 1;
        }
        for (kind, outcome, passed, tail) in evaluate(cmd, ok, &output) {
            // Edits made by the same command count as "before" the check unless
            // another command ran after it.
            let seen = if concurrent || (edited && tail) {
                started
            } else {
                self.edit_no
            };
            let command: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut command_short: String = command.chars().take(MAX_COMMAND).collect();
            if command_short.len() < command.len() {
                command_short.push('…');
            }
            let old = self.checks.iter().position(|(c, _)| c.kind == kind);
            if let Some(i) = old {
                let (c, at) = &self.checks[i];
                // An unreadable rerun doesn't erase a result that still holds,
                // but a run that ended in an error does cast doubt on a pass.
                let holds = *at == self.edit_no;
                if holds
                    && outcome == Outcome::Unclear
                    && (c.outcome == Outcome::Failed
                        || c.outcome == Outcome::Passed && ok != Some(false))
                {
                    continue;
                }
                // A narrower run doesn't clear a failure in the same code.
                if holds
                    && outcome == Outcome::Passed
                    && c.outcome == Outcome::Failed
                    && command_short != c.command
                    && !covers(cmd, &c.command)
                {
                    continue;
                }
                self.checks.remove(i);
            }
            self.checks.push((
                Check {
                    kind,
                    command: command_short,
                    outcome,
                    passed,
                    ts_ms: ts,
                    started_ms,
                    stale: false,
                },
                seen,
            ));
        }
    }

    /// Code edits made by subagents (they have their own transcripts). One made
    /// after a check started, or at an unknown time, makes that check stale.
    pub fn subagent_edits(&mut self, edits: &[(String, Option<u64>)]) {
        let code: Vec<Option<u64>> = edits
            .iter()
            .filter(|(p, _)| is_code(p))
            .map(|(_, t)| *t)
            .collect();
        if code.is_empty() {
            return;
        }
        self.edit_no += 1;
        for (c, seen) in &mut self.checks {
            let before =
                |t: &Option<u64>| matches!((t, c.started_ms), (Some(t), Some(s)) if *t < s);
            if *seen + 1 == self.edit_no && code.iter().all(before) {
                *seen = self.edit_no;
            }
        }
    }

    pub fn finish(self, last_reply: Option<&str>) -> Proof {
        // An edit without a result yet may already be on disk.
        let edit_no = self.edit_no + u32::from(!self.edits.is_empty());
        let checks: Vec<Check> = self
            .checks
            .into_iter()
            .map(|(mut c, at)| {
                c.stale = at < edit_no;
                c
            })
            .collect();
        let any = |o: Outcome| checks.iter().any(|c| c.outcome == o && !c.stale);
        let tested = checks.iter().find(|c| c.kind == Kind::Test);
        let verdict = if checks.is_empty() {
            if edit_no == 0 {
                Verdict::Idle
            } else {
                Verdict::Unchecked
            }
        } else if any(Outcome::Failed) {
            Verdict::Failed
        } else if let Some(t) = tested {
            match (t.stale, t.outcome) {
                (true, _) => Verdict::Stale,
                (false, Outcome::Passed) => Verdict::Passed,
                _ => Verdict::Unclear,
            }
        } else if any(Outcome::Passed) {
            Verdict::NoTests
        } else if checks.iter().all(|c| c.stale) {
            Verdict::Stale
        } else {
            Verdict::Unclear
        };
        Proof {
            verdict,
            checks,
            claims_pass: last_reply.is_some_and(claims_pass),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn kinds(cmd: &str) -> Vec<Kind> {
        split(cmd).iter().filter_map(|(s, _)| classify(s)).collect()
    }

    fn outcome(cmd: &str, ok: Option<bool>, out: &str) -> Outcome {
        evaluate(cmd, ok, out)[0].1
    }

    #[test]
    fn recognizes_checks() {
        use Kind::*;
        for (cmd, want) in [
            ("npm test", vec![Test]),
            ("cd web && CI=1 npm run test:unit -- --run", vec![Test]),
            ("npm --prefix web run build", vec![Build]),
            ("pnpm typecheck && pnpm lint", vec![Types, Lint]),
            ("timeout 60 npx vitest run src/a.test.ts", vec![Test]),
            ("./node_modules/.bin/jest", vec![Test]),
            ("cargo +nightly test --workspace", vec![Test]),
            ("cargo clippy -- -D warnings; cargo test", vec![Lint, Test]),
            ("uv run pytest -q", vec![Test]),
            ("python3 -m unittest", vec![Test]),
            ("./gradlew test", vec![Test]),
            ("go test ./...", vec![Test]),
            ("npx tsc --noEmit", vec![Types]),
            // Not checks:
            ("git commit -m 'npm test && cargo test'", vec![]),
            ("echo \"npm test\"", vec![]),
            (
                "cat > run.sh <<'EOF'\nnpm test\ncargo test\nEOF\nls",
                vec![],
            ),
            ("# npm test\nls", vec![]),
            ("npm run test:watch", vec![]),
            ("cargo test --no-run", vec![]),
            ("npm install vitest", vec![]),
            ("grep -r pytest .", vec![]),
            ("npm run latest", vec![]),
        ] {
            assert_eq!(kinds(cmd), want, "{cmd}");
        }
    }

    #[test]
    fn exit_codes_only_count_when_they_reflect_the_check() {
        use Outcome::*;
        for (cmd, ok, out, want) in [
            ("npm test", Some(true), "", Passed),
            ("npm test 2>&1", Some(true), "", Passed),
            ("cd a && npm test", Some(false), "", Failed),
            ("ls; npm test", Some(true), "", Passed),
            // The exit code belongs to something else.
            ("npm test | tail -5", Some(true), "", Unclear),
            ("npm test; echo done", Some(true), "", Unclear),
            ("npm test || true", Some(true), "", Unclear),
            ("npm test &", Some(true), "", Unclear),
            ("ls x || npm test", Some(true), "", Unclear),
            ("git push && npm test", Some(false), "", Unclear),
            ("npm test", None, "", Unclear),
            ("set -o pipefail; npm test | tail", Some(true), "", Passed),
            ("set -e\nnpm test\necho ok", Some(true), "", Passed),
            // The printed summary settles it.
            (
                "cargo test 2>&1 | tail -3",
                Some(true),
                "test result: ok. 12 passed; 0 failed; 1 ignored",
                Passed,
            ),
            (
                "cargo test | tail -3",
                Some(true),
                "test result: FAILED. 11 passed; 1 failed;",
                Failed,
            ),
            (
                "npx vitest run | cat",
                Some(true),
                "\u{1b}[2m Tests \u{1b}[22m \u{1b}[31m2 failed\u{1b}[39m | 3 passed (5)",
                Failed,
            ),
            (
                "pytest | tail -1",
                Some(true),
                "==== 8 passed in 0.12s ====",
                Passed,
            ),
            (
                "go test ./... | tail",
                Some(true),
                "FAIL\tshop/cart\t0.1s",
                Failed,
            ),
            (
                "cargo build | tail -1",
                Some(true),
                "Finished `dev` profile",
                Passed,
            ),
            (
                "cargo build | tail -1",
                Some(true),
                "error[E0063]: missing",
                Failed,
            ),
            ("npm run build | tail -1", Some(true), "", Unclear),
            (
                "node x.js; npm test >/dev/null 2>&1 || true",
                Some(true),
                "test result: ok. 42 passed; 0 failed",
                Unclear,
            ),
            (
                "npm test > log || true",
                Some(true),
                "test result: ok. 42 passed; 0 failed",
                Unclear,
            ),
            (
                "tail -3 old.log; npm test | tail -n 0",
                Some(true),
                "test result: ok. 4 passed; 0 failed",
                Unclear,
            ),
            (
                ". ./env.sh; cargo test || true",
                Some(true),
                "test result: ok. 4 passed; 0 failed",
                Unclear,
            ),
            (
                "echo \"$OLD\"; cargo test || true",
                Some(true),
                "test result: ok. 4 passed; 0 failed",
                Unclear,
            ),
            (
                "cargo test | tail -5; echo \"exit $?\"",
                Some(true),
                "test result: ok. 4 passed; 0 failed",
                Passed,
            ),
            // Nothing ran.
            (
                "cargo test nope",
                Some(true),
                "test result: ok. 0 passed; 0 failed;",
                Unclear,
            ),
            // Groups, keywords and comments.
            (
                "(npm test | tail -5)",
                Some(true),
                "3 failed, 12 passed",
                Failed,
            ),
            (
                "(npm test || true)",
                Some(true),
                "3 failed, 12 passed",
                Failed,
            ),
            ("(npm test || true)", Some(true), "", Unclear),
            ("(cd web && npm test)", Some(true), "", Passed),
            ("{ npm test; } | tail -1", Some(true), "", Unclear),
            ("set -e; (npm test) | tail", Some(true), "", Unclear),
            // set -e after the check doesn't cover it.
            ("npm test; set -e; true", Some(true), "", Unclear),
            ("npm test; set -e; true", Some(true), "3 failing", Failed),
            // Success that the output contradicts.
            ("npm test", Some(true), "3 failed, 12 passed", Unclear),
            (
                "pytest | tail -3",
                Some(true),
                "5 passed, 1 error in 2s",
                Failed,
            ),
            // Other commands printed, or may have hidden, part of the summary.
            (
                "npm test; echo '12 passed'",
                Some(true),
                "12 passed",
                Unclear,
            ),
            ("npm test; cat old.log", Some(true), "12 passed", Unclear),
            (
                "cargo test | grep ok",
                Some(true),
                "test result: ok. 2 passed",
                Unclear,
            ),
            ("npm test | head -5", Some(true), "3 passed", Unclear),
            (
                "npm test | tail -5; echo EXIT $?",
                Some(true),
                "12 passed",
                Unclear,
            ),
            // Nothing ran.
            (
                "npx jest --passWithNoTests",
                Some(true),
                "No tests found, exiting with code 0",
                Unclear,
            ),
            (
                "pytest",
                Some(true),
                "===== 4 skipped in 0.1s =====",
                Unclear,
            ),
            (
                "cargo test nope",
                Some(true),
                "test result: ok. 0 passed; 0 failed;",
                Unclear,
            ),
        ] {
            assert_eq!(outcome(cmd, ok, out), want, "{cmd}");
        }
    }

    #[test]
    fn hostile_commands_are_bounded() {
        let start = std::time::Instant::now();
        for cmd in [
            "tsc&&", "(", ")", "'", "\"", "<<", "<<E\n", "$(", "\\", "é|", "{ ", "#\r\n",
        ] {
            for n in [1, 2, 3, 2000, 100_000] {
                let _ = evaluate(&cmd.repeat(n), Some(true), &cmd.repeat(n));
            }
        }
        // ~3 s in a debug build on a laptop; shared CI machines are several times
        // slower. The bound only has to catch runaway (super-linear) parsing.
        assert!(start.elapsed() < std::time::Duration::from_secs(30));
    }

    #[test]
    fn detects_claims() {
        assert!(claims_pass("Done. All 12 tests pass."));
        assert!(claims_pass("The test suite is green"));
        assert!(!claims_pass("The tests don't pass yet."));
        assert!(!claims_pass("2 tests failed, 10 passed"));
        assert!(!claims_pass("Once the tests pass, I'll commit"));
        assert!(!claims_pass("I passed the value to the form."));
    }

    fn run(steps: &[Value]) -> Verdict {
        let mut p = Prover::default();
        for (i, s) in steps.iter().enumerate() {
            let id = i.to_string();
            let edit = s.get("edit").and_then(Value::as_str);
            let (name, input) = match edit {
                Some(path) => ("Edit", json!({ "file_path": path })),
                None => ("Bash", json!({ "command": s["run"] })),
            };
            let call = json!({"message":{"content":[
                {"type":"tool_use","id":id,"name":name,"input":input}]}});
            let err = s.get("fail").is_some();
            let res = json!({"message":{"content":[{"type":"tool_result","tool_use_id":id,
                "is_error":err,"content": if err { s["fail"].clone() } else { json!("ok") }}]},
                "toolUseResult":{"stdout":s.get("out").cloned().unwrap_or(json!("")),
                "bashEditDiff":{"changedFiles":s.get("changed").cloned().unwrap_or(json!([]))}}});
            for v in [call, res] {
                p.feed(&v, Some(i as u64), |p| p.starts_with("/p/"));
            }
        }
        p.finish(None).verdict
    }

    #[test]
    fn verdicts() {
        let edit = json!({"edit":"/p/a.ts"});
        let test = json!({"run":"npm test"});
        let fail = json!({"run":"npm test","fail":"Exit code 1\nboom"});
        let denied = json!({"run":"npm test","fail":"User rejected tool use"});
        let build = json!({"run":"npm run build"});
        let piped = json!({"run":"npm test | tail"});
        let sed = json!({"run":"sed -i s/a/b/ a.ts","changed":["/p/a.ts"]});
        for (steps, want) in [
            (vec![], Verdict::Idle),
            (vec![json!({"edit":"/p/README.md"})], Verdict::Idle),
            (vec![json!({"edit":"/tmp/x.ts"})], Verdict::Idle),
            (vec![edit.clone()], Verdict::Unchecked),
            (vec![edit.clone(), denied], Verdict::Unchecked),
            (vec![edit.clone(), test.clone()], Verdict::Passed),
            (
                vec![edit.clone(), test.clone(), json!({"edit":"/p/R.md"})],
                Verdict::Passed,
            ),
            (vec![test.clone(), edit.clone()], Verdict::Stale),
            (vec![edit.clone(), test.clone(), sed], Verdict::Stale),
            (vec![edit.clone(), fail.clone()], Verdict::Failed),
            (
                vec![edit.clone(), fail.clone(), test.clone()],
                Verdict::Passed,
            ),
            (vec![edit.clone(), fail, edit.clone()], Verdict::Stale),
            (vec![edit.clone(), build], Verdict::NoTests),
            (vec![edit.clone(), piped.clone()], Verdict::Unclear),
            (vec![edit, test, piped], Verdict::Passed),
        ] {
            assert_eq!(run(&steps), want, "{steps:?}");
        }
    }

    #[test]
    fn never_a_false_pass() {
        use Outcome::*;
        for (cmd, ok, out, want) in [
            // Wrapped: the exit code belongs to something else.
            ("(npm test || true)", Some(true), "", Unclear),
            ("(npm test | tail -5)", Some(true), "", Unclear),
            ("OUT=$(npx jest | tail -5)", Some(true), "", Unclear),
            (
                "cd web && (npm test || echo failed)",
                Some(true),
                "",
                Unclear,
            ),
            (
                "set -e\nif [ -f x ]; then\n  npm test\nfi",
                Some(true),
                "",
                Unclear,
            ),
            (
                "set -e\nrun() {\n  npm test\n}\necho hi",
                Some(true),
                "",
                Unclear,
            ),
            ("[ -f x ] || exit 0; npm test", Some(true), "", Unclear),
            // errexit ignores failures left of &&, and can be switched off.
            (
                "set -e\nnpm test && echo OK\ngit status",
                Some(true),
                "",
                Unclear,
            ),
            (
                "set -e\nset +e\nnpm test\necho done",
                Some(true),
                "",
                Unclear,
            ),
            ("set +o pipefail; npm test | tail", Some(true), "", Unclear),
            // An apostrophe in a comment isn't a quote.
            ("npm test # don't stop\necho done", Some(true), "", Unclear),
            (
                "npm test && wc -c <<< \"$x\"\necho done",
                Some(true),
                "",
                Unclear,
            ),
            // Several runs: the worst one counts.
            (
                "npm test --prefix a; npm test --prefix b",
                Some(true),
                "",
                Unclear,
            ),
            ("npm test & cargo test", Some(true), "", Unclear),
            // Exit 0, but the output disagrees or nothing ran.
            (
                "npm test",
                Some(true),
                "Tests: 2 failed, 3 passed, 5 total",
                Unclear,
            ),
            ("npm test --if-present", Some(true), "", Unclear),
            (
                "npx jest --passWithNoTests",
                Some(true),
                "No tests found, exiting with code 0",
                Unclear,
            ),
            (
                "npx vitest run x --passWithNoTests",
                Some(true),
                "No test files found, exiting with code 0",
                Unclear,
            ),
            (
                "make test",
                Some(true),
                "make: `test' is up to date.",
                Unclear,
            ),
            (
                "go test ./...",
                Some(true),
                "?   \tshop/cart\t[no test files]",
                Unclear,
            ),
            (
                "go test -run X ./...",
                Some(true),
                "ok  \tx\t0.1s [no tests to run]",
                Unclear,
            ),
            (
                "npx jest",
                Some(true),
                "Tests:       1 skipped, 1 total",
                Unclear,
            ),
            (
                "pytest",
                Some(true),
                "==== 1 skipped in 0.01s ====",
                Unclear,
            ),
            (
                "python3 -m unittest",
                Some(true),
                "Ran 0 tests in 0.000s\n\nOK",
                Unclear,
            ),
            (
                "node --test",
                Some(true),
                "ℹ tests 0\nℹ pass 0\nℹ fail 0",
                Unclear,
            ),
            (
                "swift test",
                Some(true),
                "Executed 0 tests, with 0 failures",
                Unclear,
            ),
            (
                "./gradlew test",
                Some(true),
                "> Task :test NO-SOURCE\nBUILD SUCCESSFUL in 1s",
                Unclear,
            ),
            // Real summaries of failed runs in which every loaded test passed.
            (
                "npx jest 2>&1 | tail -6",
                Some(true),
                "Test Suites: 1 failed, 1 passed, 2 total\nTests:       1 passed, 1 total",
                Failed,
            ),
            (
                "npx vitest run 2>&1 | tail -8",
                Some(true),
                " Test Files  1 failed | 1 passed (2)\n      Tests  1 passed (1)",
                Failed,
            ),
            (
                "npx vitest run 2>&1 | tail -8",
                Some(true),
                " Test Files  1 passed (1)\n      Tests  2 passed (2)\n     Errors  1 error",
                Failed,
            ),
            (
                "pytest | tail -1",
                Some(true),
                "==== 1 passed, 1 error in 0.02s ====",
                Failed,
            ),
            (
                "cargo test --no-fail-fast 2>&1 | tail -5",
                Some(true),
                "test result: ok. 1 passed; 0 failed;\n\nerror: 1 target failed:\n    `--lib`",
                Failed,
            ),
            // The failures are on lines that were cut off.
            (
                "npx playwright test | tail -1",
                Some(true),
                "  1 passed (220ms)",
                Unclear,
            ),
            (
                "npx mocha | grep passing",
                Some(true),
                "  1 passing (2ms)",
                Unclear,
            ),
            (
                "npm test | tail; echo '5 passed'",
                Some(true),
                "boom\n5 passed",
                Unclear,
            ),
        ] {
            assert_eq!(outcome(cmd, ok, out), want, "{cmd}");
        }
    }

    #[test]
    fn not_a_test_run() {
        for cmd in [
            "cd web # && npm test",
            "git commit -m \"$(cat <<'EOF'\nAdd \"lint && npm test\" script\nEOF\n)\"",
            "npx jest --listTests",
            "pytest --fixtures",
            "make -i test",
            "make -ik test",
            "make --ignore-errors test",
            "mvn -fn test",
            "mvn test -Dmaven.test.failure.ignore=true",
            "pytest --co -q",
            "make -n test",
            "./gradlew test --dry-run",
            "mvn verify -DskipTests",
            "go test -c ./pkg",
            "npm run test:setup",
            "npm run seed-test-db",
        ] {
            assert_eq!(kinds(cmd), vec![], "{cmd}");
        }
        assert_eq!(kinds("./gradlew build -x test"), vec![Kind::Build]);
        // A here-string or `<<EOF>file` doesn't swallow the next lines.
        assert_eq!(kinds("grep a <<< \"$v\"\nnpm test"), vec![Kind::Test]);
        assert_eq!(kinds("cat <<EOF>f\nhi\nEOF\nnpm test"), vec![Kind::Test]);
    }

    #[test]
    fn later_changes_and_failures_count() {
        let edit = json!({"edit":"/p/a.ts"});
        let test = json!({"run":"npm test"});
        let fail = json!({"run":"npm test","fail":"Exit code 1\nboom"});
        let writes = |c: &str, out: &str| json!({"run":c,"out":out,"changed":["/p/a.ts"]});
        let ok8 = "==== 8 passed in 0.1s ====";
        let long = format!("cd web\nnpm test {}", "a.test.ts ".repeat(30));
        for (steps, want) in [
            (
                vec![
                    edit.clone(),
                    json!({"run":long,"fail":"Exit code 1\nx"}),
                    json!({"run":long}),
                ],
                Verdict::Passed,
            ),
            (
                vec![edit.clone(), fail, json!({"run":"npx jest a.test.ts"})],
                Verdict::Failed,
            ),
            (
                vec![test.clone(), json!({"edit":"/p/requirements.txt"})],
                Verdict::Stale,
            ),
            (
                vec![test.clone(), json!({"edit":"/p/page.mdx"})],
                Verdict::Stale,
            ),
            (
                vec![writes("npm test && echo x >> a.ts", "")],
                Verdict::Stale,
            ),
            (
                vec![writes("npm test && npx eslint --fix .", "")],
                Verdict::Stale,
            ),
            (
                vec![writes("pytest | tail -3; sed -i s/a/b/ a.ts", ok8)],
                Verdict::Stale,
            ),
            // Claude Code reports a final grep's exit 1 as success.
            (
                vec![edit.clone(), json!({"run":"npm test && grep -q a b"})],
                Verdict::Unclear,
            ),
            (
                vec![
                    edit.clone(),
                    test.clone(),
                    json!({"run":"(cd web && npm test)","fail":"Exit code 1\n2 failed, 1 passed"}),
                ],
                Verdict::Failed,
            ),
            (
                vec![
                    edit,
                    test,
                    json!({"run":"bash -c \"npm test\"","fail":"Exit code 1\n2 failed"}),
                ],
                Verdict::Failed,
            ),
        ] {
            assert_eq!(run(&steps), want, "{steps:?}");
        }
    }
}
