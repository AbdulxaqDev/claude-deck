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
enum Sep {
    And,
    Or,
    Pipe,
    Semi,
    Background,
    End,
}

/// Splits a shell command into (segment, separator after it). Quotes, escapes,
/// `$(…)`, comments and heredoc bodies are never split or treated as commands.
fn split(cmd: &str) -> Vec<(String, Sep)> {
    let c: Vec<char> = cmd.chars().collect();
    let mut out: Vec<(String, Sep)> = Vec::new();
    let mut cur = String::new();
    let mut heredocs: Vec<String> = Vec::new();
    let (mut i, mut depth) = (0, 0usize);
    let mut quote: Option<char> = None;
    let mut push = |cur: &mut String, sep: Sep| {
        let s = cur.trim().to_string();
        cur.clear();
        if !s.is_empty() {
            out.push((s, sep));
        }
    };
    while i < c.len() {
        let (ch, next) = (c[i], c.get(i + 1).copied());
        if let Some(q) = quote {
            cur.push(ch);
            if ch == '\\' && q == '"' && next.is_some() {
                cur.push(c[i + 1]);
                i += 1;
            } else if ch == q {
                quote = None;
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
            '\'' | '"' | '`' => quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '#' if cur.trim().is_empty() => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            '<' if next == Some('<') && c.get(i + 2) != Some(&'<') => {
                let mut j = i + 2;
                while c.get(j).is_some_and(|x| *x == '-' || *x == ' ') {
                    j += 1;
                }
                let mut word = String::new();
                while let Some(x) = c.get(j).filter(|x| !x.is_whitespace() && **x != ';') {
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
                if depth == 0 {
                    push(&mut cur, Sep::Semi);
                } else {
                    cur.push(' ');
                }
                continue;
            }
            _ if depth > 0 => {}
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

fn words(seg: &str) -> Vec<String> {
    seg.trim_start_matches(['(', '{', ' '])
        .split_whitespace()
        .map(|w| w.trim_matches(['"', '\'', ')']).to_string())
        .filter(|w| !w.is_empty())
        .collect()
}

fn script_kind(name: &str) -> Option<Kind> {
    let n = name.to_ascii_lowercase();
    if n.contains("watch") || n.contains("fix") {
        return None;
    }
    let has = |ps: &[&str]| ps.iter().any(|p| n.split([':', '-', '_']).any(|x| x == *p));
    if n.contains("typecheck") || n.contains("type-check") || has(&["types", "tsc"]) {
        Some(Kind::Types)
    } else if has(&["lint", "eslint"]) {
        Some(Kind::Lint)
    } else if has(&["test", "tests", "e2e", "unit", "t"]) {
        Some(Kind::Test)
    } else if has(&["build"]) {
        Some(Kind::Build)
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
            "--help" | "-h" | "--version" | "--no-run" | "--collect-only" | "--list" | "--watch"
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
        | "phpunit" | "pest" | "ctest" | "bats" => Some(Kind::Test),
        "playwright" | "cypress" => matches!(sub, "test" | "run").then_some(Kind::Test),
        "node" => ws.iter().any(|w| w == "--test").then_some(Kind::Test),
        "python" | "python3" => match (ws.iter().any(|w| w == "-m"), sub) {
            (true, "pytest" | "unittest") => Some(Kind::Test),
            (true, "mypy") => Some(Kind::Types),
            _ => None,
        },
        "go" | "swift" | "dotnet" | "flutter" | "dart" => match sub {
            "test" => Some(Kind::Test),
            "build" => Some(Kind::Build),
            "vet" | "analyze" => Some(Kind::Lint),
            _ => None,
        },
        "xcodebuild" | "mvn" | "mvnw" | "gradle" | "gradlew" | "make" | "just" | "bazel" => {
            let any = |names: &[&str]| args.iter().any(|a| names.contains(a));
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
        "eslint" | "ruff" | "flake8" | "pylint" | "golangci-lint" | "rubocop" | "biome"
        | "shellcheck" | "swiftlint" => Some(Kind::Lint),
        "vite" | "next" | "webpack" | "turbo" | "tauri" => {
            args.contains(&"build").then_some(Kind::Build)
        }
        _ => None,
    }
}

/// Commands that neither change files nor decide the result of a check.
fn is_trivial(seg: &str) -> bool {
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
    let add = |slot: &mut Option<u32>, n: u32| *slot = Some(slot.unwrap_or(0) + n);
    for line in strip_ansi(out).lines() {
        let l = line.trim();
        if l.starts_with("--- FAIL")
            || l.starts_with("FAIL\t")
            || l.starts_with("error[")
            || l.starts_with("error: could not compile")
            || l.starts_with("npm ERR!")
            || l.starts_with("npm error")
        {
            add(&mut failed, 1);
            continue;
        }
        // Files/suites repeat the result of the tests inside them.
        if l.starts_with("Test Files") || l.starts_with("Test Suites") {
            continue;
        }
        let ws: Vec<&str> = l
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
            .collect();
        for p in ws.windows(2) {
            let Ok(n) = p[0].parse::<u32>() else { continue };
            match p[1] {
                "passed" | "passing" => add(&mut passed, n),
                "failed" | "failing" | "errors" => add(&mut failed, n),
                _ => {}
            }
        }
    }
    (passed, failed)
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
    let segs = split(cmd);
    let sets = |flag: &str| {
        segs.iter().any(|(s, _)| {
            let w = words(s);
            w.first().is_some_and(|f| f == "set") && w.iter().skip(1).any(|x| x.contains(flag))
        })
    };
    let pipefail = sets("pipefail");
    let errexit = segs.iter().any(|(s, _)| {
        let w = words(s);
        w.first().is_some_and(|f| f == "set")
            && w.iter()
                .any(|x| x.starts_with('-') && !x.starts_with("--") && x.contains('e'))
    });
    let kinds: Vec<Option<Kind>> = segs.iter().map(|(s, _)| classify(s)).collect();
    let only_checks = segs
        .iter()
        .zip(&kinds)
        .all(|((s, _), k)| k.is_some() || is_trivial(s));
    let (passed, failed) = read_summary(output);
    let mut out = Vec::new();
    for (i, kind) in kinds.iter().enumerate() {
        let Some(kind) = *kind else { continue };
        let decides = segs[i..].iter().enumerate().all(|(n, (_, sep))| match sep {
            Sep::And | Sep::End => true,
            Sep::Pipe => pipefail,
            Sep::Semi => errexit || i + n + 1 == segs.len(),
            Sep::Or | Sep::Background => false,
        });
        let maybe_skipped = i > 0 && segs[i - 1].1 == Sep::Or;
        let by_exit = match ok {
            _ if !decides || maybe_skipped => None,
            Some(true) => Some(Outcome::Passed),
            Some(false) if only_checks => Some(Outcome::Failed),
            _ => None,
        };
        let is_test = kind == Kind::Test;
        // With several test commands a shared summary can't be attributed.
        let sole_test = is_test && kinds.iter().filter(|k| **k == Some(Kind::Test)).count() == 1;
        let sole_check = kinds.iter().flatten().count() == 1;
        let outcome = match by_exit {
            // "0 passed" proves nothing.
            Some(Outcome::Passed) if is_test && passed == Some(0) => Outcome::Unclear,
            Some(o) => o,
            None if ok.is_none() => Outcome::Unclear,
            None if failed.is_some_and(|n| n > 0) && (sole_test || sole_check) => Outcome::Failed,
            None if !is_test && sole_check && printed_success(output) => Outcome::Passed,
            None if sole_test && passed.is_some_and(|n| n > 0) => Outcome::Passed,
            None => Outcome::Unclear,
        };
        let count = passed.filter(|_| sole_test && outcome == Outcome::Passed);
        let tail = segs[i + 1..]
            .iter()
            .zip(&kinds[i + 1..])
            .any(|((s, _), k)| k.is_none() && !is_trivial(s) && segs[i].1 != Sep::Pipe);
        out.push((kind, outcome, count, tail));
    }
    out
}

// ---------------------------------------------------------------- the record

/// Files whose edits don't invalidate a test run.
fn is_code(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    !matches!(
        ext.as_str(),
        "md" | "mdx" | "txt" | "rst" | "png" | "jpg" | "jpeg" | "gif" | "webp" | "pdf" | "log"
    )
}

/// "All 12 tests pass" and similar, but not "the tests don't pass yet".
fn claims_pass(text: &str) -> bool {
    text.to_lowercase()
        .split(['.', '\n', '!', '?', ';'])
        .any(|s| {
            let pass = ["pass", "green", "succeed"].iter().any(|w| s.contains(w));
            let negated = [
                "n't",
                "not ",
                "fail",
                "once ",
                "if ",
                "until",
                "should",
                "make sure",
                "will ",
            ];
            s.contains("test") && pass && !negated.iter().any(|w| s.contains(w))
        })
}

/// Collects checks and code edits from a chat's records, in order.
#[derive(Default)]
pub struct Prover {
    /// Bash calls without a result yet: id → (command, edits when it started).
    bash: HashMap<String, (String, u32)>,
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
                            self.bash.insert(id.into(), (c.into(), self.edit_no));
                        }
                    } else if matches!(name, "Edit" | "MultiEdit" | "Write" | "NotebookEdit") {
                        if let Some(p) = input("file_path").or_else(|| input("notebook_path")) {
                            self.edits.insert(id.into(), p.into());
                        }
                    }
                }
                Some("tool_result") => {
                    let Some(id) = s("tool_use_id") else { continue };
                    let err = b.get("is_error").and_then(Value::as_bool) == Some(true);
                    if let Some(p) = self.edits.remove(id) {
                        if !err && code(&p) {
                            self.edit_no += 1;
                        }
                    } else if let Some((cmd, started)) = self.bash.remove(id) {
                        self.bash_result(v, b, &cmd, started, err, ts, &code);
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
        started: u32,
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
        let no_status = r.get("backgroundTaskId").is_some() || flag("interrupted");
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
            .is_some_and(|a| a.iter().filter_map(Value::as_str).any(code));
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
            let old = self.checks.iter().position(|(c, _)| c.kind == kind);
            if let Some(i) = old {
                let (c, at) = &self.checks[i];
                // An unreadable rerun doesn't erase a result that still holds.
                if outcome == Outcome::Unclear
                    && c.outcome != Outcome::Unclear
                    && *at == self.edit_no
                {
                    continue;
                }
                self.checks.remove(i);
            }
            let command: String = cmd.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut command_short: String = command.chars().take(MAX_COMMAND).collect();
            if command_short.len() < command.len() {
                command_short.push('…');
            }
            self.checks.push((
                Check {
                    kind,
                    command: command_short,
                    outcome,
                    passed,
                    ts_ms: ts,
                    stale: false,
                },
                seen,
            ));
        }
    }

    pub fn finish(self, last_reply: Option<&str>) -> Proof {
        let edit_no = self.edit_no;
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
            // Nothing ran.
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
}
