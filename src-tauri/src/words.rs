//! Fixes code words in dictated text: "NPM" → npm, "the get user by name function"
//! → getUserByName. Careful on purpose: a project name is only used when the
//! sentence says it is one ("function", "file", …), so ordinary speech stays as is.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// Names of a project, by their lowercase words: "get user" → Some("getUser").
/// None = two different names sound the same, so neither is used.
type Names = HashMap<Vec<String>, Option<String>>;

#[derive(Default)]
pub struct Glossary {
    code: Names,
    /// File names by their letters: "userprofile.tsx" → Some("UserProfile.tsx").
    files: HashMap<String, Option<String>>,
}

const MAX_WORDS: usize = 6;
const CUES: &[&str] = &[
    "function",
    "functions",
    "method",
    "class",
    "component",
    "hook",
    "variable",
    "type",
    "interface",
    "struct",
    "enum",
    "constant",
    "module",
    "helper",
];
/// Words that may stand between the cue and the name.
const FILLERS: &[&str] = &["called", "call", "calls", "named", "name", "the"];
const DECLARES: &[&str] = &[
    "function",
    "class",
    "def",
    "fn",
    "func",
    "const",
    "let",
    "var",
    "interface",
    "type",
    "struct",
    "enum",
    "trait",
    "static",
];
const EXTS: &[&str] = &[
    "ts", "tsx", "js", "jsx", "mjs", "py", "rs", "go", "swift", "java", "kt", "dart", "rb", "php",
    "c", "h", "cpp", "cs", "css", "scss", "html", "vue", "svelte", "json", "md", "toml", "yml",
    "yaml", "sh", "sql", "txt",
];
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "Pods",
    "venv",
    "__pycache__",
];
/// What the speech engine writes (lowercase) → what developers write.
const TERMS: &[(&str, &str)] = &[
    ("npm", "npm"),
    ("npx", "npx"),
    ("typescript", "TypeScript"),
    ("type script", "TypeScript"),
    ("javascript", "JavaScript"),
    ("java script", "JavaScript"),
    ("github", "GitHub"),
    ("git hub", "GitHub"),
    ("local host", "localhost"),
    ("claude code", "Claude Code"),
    ("cloud code", "Claude Code"),
    ("node js", "Node.js"),
    ("next js", "Next.js"),
    ("es lint", "ESLint"),
    ("pie test", "pytest"),
    ("pi test", "pytest"),
    ("post gres", "Postgres"),
    ("jason file", "JSON file"),
    ("the read me", "the README"),
];

impl Glossary {
    /// Read names from a project: quick, bounded, and never following links.
    pub fn scan(root: &Path) -> Self {
        let mut g = Glossary::default();
        let end = Instant::now() + Duration::from_millis(1500);
        let (mut files, mut bytes) = (0, 0);
        let mut dirs = vec![(root.to_path_buf(), 0)];
        while let Some((dir, depth)) = dirs.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                if files >= 5000 || Instant::now() > end {
                    return g;
                }
                files += 1;
                let (Ok(kind), name) = (e.file_type(), e.file_name()) else {
                    continue;
                };
                let Some(name) = name.to_str().filter(|n| !n.starts_with('.')) else {
                    continue;
                };
                if kind.is_dir() {
                    if depth < 8 && !SKIP_DIRS.contains(&name) {
                        dirs.push((e.path(), depth + 1));
                    }
                    continue;
                }
                let Some((_, ext)) = name.rsplit_once('.').filter(|(_, x)| EXTS.contains(x)) else {
                    continue;
                };
                if !kind.is_file() {
                    continue;
                }
                g.add_file(name);
                if matches!(
                    ext,
                    "json" | "md" | "txt" | "yml" | "yaml" | "html" | "css" | "scss"
                ) {
                    continue;
                }
                let size = e.metadata().map_or(u64::MAX, |m| m.len());
                if size < 256 * 1024 && bytes + size < 16 * 1024 * 1024 {
                    bytes += size;
                    if let Ok(src) = crate::fsutil::read_file(&e.path(), 256 * 1024) {
                        g.add_source(&String::from_utf8_lossy(&src));
                    }
                }
            }
        }
        g
    }

    fn add_file(&mut self, name: &str) {
        if !plain(name) {
            return;
        }
        put(&mut self.files, letters(name), name);
    }

    fn add_source(&mut self, src: &str) {
        for line in src.lines().filter(|l| l.len() < 400) {
            let mut prev = "";
            for id in line
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|s| !s.is_empty())
            {
                if DECLARES.contains(&prev) {
                    self.add_name(id);
                }
                prev = id;
            }
        }
    }

    fn add_name(&mut self, id: &str) {
        let words = split_name(id);
        if plain(id) && (2..=MAX_WORDS).contains(&words.len()) && self.code.len() < 20_000 {
            put(&mut self.code, words, id);
        }
    }
}

fn put<K: std::hash::Hash + Eq>(map: &mut HashMap<K, Option<String>>, key: K, name: &str) {
    map.entry(key)
        .and_modify(|v| {
            if v.as_deref() != Some(name) {
                *v = None;
            }
        })
        .or_insert_with(|| Some(name.to_string()));
}

/// Project names are untrusted: only short, plain ones may enter a message.
fn plain(name: &str) -> bool {
    name.len() <= 60
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn letters(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
        .collect::<String>()
        .to_ascii_lowercase()
}

/// getUserByID, get_user_by_id → ["get", "user", "by", "id"]
fn split_name(id: &str) -> Vec<String> {
    let c: Vec<char> = id.chars().collect();
    let mut out: Vec<String> = vec![];
    let mut cur = String::new();
    for i in 0..c.len() {
        let upper = c[i].is_ascii_uppercase();
        let starts = upper
            && i > 0
            && (!c[i - 1].is_ascii_uppercase()
                || c.get(i + 1).is_some_and(|n| n.is_ascii_lowercase()));
        if (c[i] == '_' || starts) && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
        if c[i] != '_' {
            cur.push(c[i].to_ascii_lowercase());
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// A spoken word and the punctuation after it.
#[derive(Clone)]
struct Word {
    text: String,
    tail: String,
}

impl Word {
    fn low(&self) -> String {
        self.text.to_lowercase()
    }
}

fn parse(text: &str) -> Vec<Word> {
    text.split_whitespace()
        .map(|w| {
            let core = w.trim_end_matches(|c: char| c.is_ascii_punctuation());
            Word {
                text: core.to_string(),
                tail: w[core.len()..].to_string(),
            }
        })
        .collect()
}

/// `n` words from `i` that belong together (no punctuation between them).
fn run(words: &[Word], i: usize, n: usize) -> Option<&[Word]> {
    let r = words.get(i..i + n)?;
    r[..n - 1].iter().all(|w| w.tail.is_empty()).then_some(r)
}

fn replace(words: &mut Vec<Word>, i: usize, n: usize, text: &str) {
    let tail = words[i + n - 1].tail.clone();
    let text = text.to_string();
    words.splice(i..i + n, [Word { text, tail }]);
}

/// The same word, or a small grammar slip of the engine ("gets" for "get").
fn sounds_like(heard: &str, name: &str) -> bool {
    heard == name || (name.len() > 2 && heard.strip_prefix(name).is_some_and(|r| r == "s"))
}

pub fn fix(text: &str, g: &Glossary) -> String {
    let mut w = parse(text);
    // "checkout dot ts" → "checkout.ts"
    let mut i = 0;
    while i + 2 < w.len() {
        let ext = w[i + 2].low();
        if run(&w, i, 3).is_some() && w[i + 1].low() == "dot" && EXTS.contains(&ext.as_str()) {
            let name = format!("{}.{ext}", w[i].text);
            replace(&mut w, i, 3, &name);
        }
        i += 1;
    }
    let mut i = 0;
    while i < w.len() {
        fix_term(&mut w, i);
        if !fix_file(&mut w, i, g) {
            fix_name(&mut w, i, g);
        }
        i += 1;
    }
    w.iter()
        .map(|w| format!("{}{}", w.text, w.tail))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fix_term(w: &mut Vec<Word>, i: usize) {
    if w[i].text == "GIT" {
        w[i].text = "git".into();
    }
    for n in [3, 2, 1] {
        let Some(r) = run(w, i, n) else { continue };
        let said = r.iter().map(Word::low).collect::<Vec<_>>().join(" ");
        if let Some((_, term)) = TERMS.iter().find(|(s, _)| *s == said) {
            // Keep a capital at the start of a sentence ("The README").
            let first = w[i].text.chars().next().filter(|c| c.is_uppercase());
            let mut term = term.to_string();
            if let (Some(c), true) = (first, term.starts_with("the ")) {
                term.replace_range(..1, &c.to_string());
            }
            return replace(w, i, n, &term);
        }
    }
}

/// "user profile.tsx" → "UserProfile.tsx", when the project has that file.
fn fix_file(w: &mut Vec<Word>, i: usize, g: &Glossary) -> bool {
    for n in (1..=MAX_WORDS).rev() {
        let Some(r) = run(w, i, n) else { continue };
        if !r[n - 1].text.contains('.') {
            continue;
        }
        let key = letters(&r.iter().map(|w| w.text.as_str()).collect::<String>());
        if let Some(Some(name)) = g.files.get(&key) {
            replace(w, i, n, name);
            return true;
        }
    }
    false
}

fn fix_name(w: &mut Vec<Word>, i: usize, g: &Glossary) {
    for n in (2..=MAX_WORDS).rev() {
        let Some(r) = run(w, i, n) else { continue };
        let cue = |x: &Word| CUES.contains(&x.low().as_str());
        let after = r[n - 1].tail.is_empty() && w.get(i + n).is_some_and(cue);
        let before = w[..i]
            .iter()
            .rev()
            .take(3)
            .take_while(|x| x.tail.is_empty())
            .find(|x| !FILLERS.contains(&x.low().as_str()))
            .is_some_and(cue);
        if !after && !before {
            continue;
        }
        let heard: Vec<String> = r.iter().map(Word::low).collect();
        let exact = g.code.get(&heard).cloned();
        let found = exact.unwrap_or_else(|| {
            let mut near = g.code.iter().filter(|(k, _)| {
                k.len() == n && k.iter().zip(&heard).all(|(name, h)| sounds_like(h, name))
            });
            let first = near.next()?.1.clone();
            near.next().is_none().then_some(first)?
        });
        if let Some(name) = found {
            return replace(w, i, n, &name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> Glossary {
        let mut g = Glossary::default();
        g.add_source("export async function getUserById(id) {}\nconst PaymentForm = () => {}\n");
        g.add_source("fn load_book_list() {}\nfunction getBook() {}\ndef get_book(): pass\n");
        g.add_file("UserProfile.tsx");
        g.add_file("checkout.ts");
        g
    }

    fn check(said: &str, want: &str) {
        assert_eq!(fix(said, &shop()), want);
    }

    #[test]
    fn writes_code_words_like_developers() {
        check(
            "Run NPM test and commit with GIT.",
            "Run npm test and commit with git.",
        );
        check(
            "fix the type script error in local host.",
            "fix the TypeScript error in localhost.",
        );
        check(
            "Update the read me, push to git hub",
            "Update the README, push to GitHub",
        );
        check("The read me is old", "The README is old");
        check(
            "Ask Claude code to add a Jason file",
            "Ask Claude Code to add a JSON file",
        );
    }

    #[test]
    fn uses_project_names_after_a_hint() {
        check(
            "the function call gets user by ID, then stop",
            "the function call getUserById, then stop",
        );
        check(
            "In the payment form component, go",
            "In the PaymentForm component, go",
        );
        check(
            "the function load book list.",
            "the function load_book_list.",
        );
        check("open user profile dot tsx.", "open UserProfile.tsx.");
        check("Open Checkout.ts and", "Open checkout.ts and");
    }

    #[test]
    fn leaves_ordinary_speech_alone() {
        for s in [
            "get user by id and show it on the page.",
            "Show the payment form on the left.",
            "Read me the list, then get it.",
            "the function. Get user by id",
            "the function get book should stay", // two names sound like this
            "",
            "Hello!",
        ] {
            check(s, s);
        }
    }

    #[test]
    fn scan_is_bounded_and_ignores_odd_names() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::create_dir_all(p.join("src")).unwrap();
        std::fs::create_dir_all(p.join("node_modules/x")).unwrap();
        std::fs::write(
            p.join("src/BookCard.tsx"),
            "export function showBookCard() {}",
        )
        .unwrap();
        std::fs::write(
            p.join("node_modules/x/Other.ts"),
            "function otherThing() {}",
        )
        .unwrap();
        std::fs::write(p.join("src/run this; now.ts"), "").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", p.join("src/Linked.ts")).unwrap();
        let g = Glossary::scan(p);
        assert_eq!(g.files.len(), 1);
        assert_eq!(g.code.len(), 1);
        assert_eq!(
            fix("the show book card function", &g),
            "the showBookCard function"
        );
    }
}
