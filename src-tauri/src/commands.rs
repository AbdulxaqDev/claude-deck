//! Understands short commands for Deck itself ("open project bookshop", "inbox"),
//! spoken or typed. Plain rules and name matching: instant, offline, no AI.
//!
//! Only harmless actions exist here: show something, or start an empty chat. Words like
//! "delete", "close", "send" or "allow" are refused, so a misheard word can at most open
//! the wrong page.

use serde::{Deserialize, Serialize};

/// A project or chat that can be opened.
#[derive(Deserialize, Clone, Default)]
pub struct Named {
    pub id: String,
    pub name: String,
    /// What the user said when they chose this one before.
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Deserialize, Default)]
pub struct Input {
    /// What was heard: the best guess first, then the engine's other guesses.
    pub texts: Vec<String>,
    pub projects: Vec<Named>,
    pub chats: Vec<Named>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    /// "project", "chat", "newChat" or "page"
    pub kind: &'static str,
    /// Project path, chat id or page name.
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Outcome {
    /// Clear: do it.
    Do {
        action: Action,
    },
    /// Close, but not sure: the user picks.
    Choose {
        heard: String,
        actions: Vec<Action>,
    },
    /// Something voice must never do.
    Refused {
        word: String,
    },
    Unknown {
        heard: String,
    },
}

const SURE: f64 = 0.8;
const MAYBE: f64 = 0.5;
/// How much better the best name must be than the second.
const CLEAR_LEAD: f64 = 0.1;
const MAX_CHOICES: usize = 3;

const POLITE: &[&str] = &[
    "please", "hey", "ok", "okay", "now", "so", "and", "um", "uh", "deck", "just", "can", "could",
    "you",
];
const LEADS: &[&str] = &[
    "i want to",
    "i would like to",
    "i d like to",
    "let s",
    "lets",
    "let me",
];
const VERBS: &[&str] = &[
    "keep working on",
    "continue working on",
    "work on",
    "take me back to",
    "take me to",
    "bring me to",
    "go back to",
    "switch back to",
    "switch over to",
    "switch to",
    "change to",
    "move to",
    "jump to",
    "navigate to",
    "go to",
    "continue with",
    "continue",
    "resume",
    "reopen",
    "open up",
    "open",
    "bring up",
    "pull up",
    "show me",
    "show",
    "display",
    "find",
    "goto",
    "see",
    "select",
    "turn on",
    "enable",
    "use",
    "go",
];
const NEVER: &[&str] = &[
    "delete",
    "remove",
    "close",
    "quit",
    "exit",
    "kill",
    "end",
    "allow",
    "approve",
    "accept",
    "deny",
    "reject",
    "send",
    "stop",
    "cancel",
    "clear",
    "erase",
    "trash",
    "publish",
    "push",
    "commit",
    "rename",
    "restart",
    "uninstall",
];
const ARTICLES: &[&str] = &["the", "my", "a", "an", "this", "that", "to"];
const PROJECT_WORDS: &[&str] = &["project", "projects", "folder", "repo", "repository"];
const CHAT_WORDS: &[&str] = &["chat", "chats", "conversation", "session", "one"];

/// What can be said → the page or switch it means.
const PAGES: &[(&str, &[&str])] = &[
    ("inbox", &["inbox", "in box", "my inbox", "messages"]),
    (
        "today",
        &["today", "today page", "recap", "summary of today"],
    ),
    (
        "review",
        &[
            "review",
            "review panel",
            "review changes",
            "changes",
            "diff",
        ],
    ),
    (
        "system",
        &[
            "system",
            "system monitor",
            "system page",
            "monitor",
            "cpu",
            "memory",
            "temperature",
            "temperatures",
        ],
    ),
    (
        "keys",
        &["shortcuts", "shortcuts page", "keyboard shortcuts", "keys"],
    ),
    (
        "themes",
        &["themes", "theme", "theme picker", "appearance", "colors"],
    ),
    ("news", &["what s new", "whats new", "what is new", "news"]),
    (
        "dark",
        &["dark theme", "dark mode", "dark", "dark team", "night mode"],
    ),
    (
        "light",
        &[
            "light theme",
            "light mode",
            "light",
            "light team",
            "bright mode",
            "day mode",
        ],
    ),
    ("next", &["next chat", "next", "next one"]),
    (
        "previous",
        &["previous chat", "previous", "previous one", "last chat"],
    ),
    (
        "attention",
        &[
            "next chat that needs me",
            "chat that needs me",
            "what needs me",
            "next attention",
            "who needs me",
        ],
    ),
    (
        "sidebar",
        &[
            "sidebar",
            "side bar",
            "hide sidebar",
            "hide the sidebar",
            "hide side bar",
            "toggle sidebar",
            "fold sidebar",
        ],
    ),
];

/// Lowercase words only: "Book_Shop.app" → "book shop app"
fn words(s: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut prev_lower = false;
    for c in s.chars() {
        if !c.is_alphanumeric() {
            out.push(String::new());
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            out.push(String::new());
        }
        prev_lower = c.is_lowercase();
        if let Some(w) = out.last_mut() {
            w.extend(c.to_lowercase());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

fn strip_prefix_words<'a>(w: &'a [String], phrase: &str) -> Option<&'a [String]> {
    let p: Vec<&str> = phrase.split(' ').collect();
    (w.len() >= p.len() && w.iter().zip(&p).all(|(a, b)| a == b)).then(|| &w[p.len()..])
}

fn drop_while<'a>(mut w: &'a [String], list: &[&str]) -> &'a [String] {
    while let Some((f, rest)) = w.split_first() {
        if !list.contains(&f.as_str()) {
            break;
        }
        w = rest;
    }
    w
}

/// A rough English sound code: vowels dropped, similar consonants made equal.
fn sound(s: &str) -> String {
    let c: Vec<char> = s.chars().filter(|c| c.is_alphanumeric()).collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let next = c.get(i + 1).copied().unwrap_or(' ');
        let (code, n) = match (c[i], next) {
            ('p', 'h') => ("f", 2),
            ('k' | 'g' | 'c', 'h') if c[i] != 'c' => ("k", 2),
            ('c', 'h') | ('s', 'h') => ("j", 2),
            ('t', 'h') => ("t", 2),
            ('c', 'k') => ("k", 2),
            ('w', 'h') => ("w", 2),
            ('c', 'e' | 'i' | 'y') => ("s", 1),
            ('c' | 'k' | 'q' | 'g', _) => ("k", 1),
            ('x', _) => ("ks", 1),
            ('d' | 't', _) => ("t", 1),
            ('b' | 'p', _) => ("p", 1),
            ('v' | 'f', _) => ("f", 1),
            ('z' | 's', _) => ("s", 1),
            ('a' | 'e' | 'i' | 'o' | 'u' | 'y' | 'h', _) => (if i == 0 { "a" } else { "" }, 1),
            _ => ("", 0),
        };
        if n == 0 {
            if !out.ends_with(c[i]) {
                out.push(c[i]);
            }
            i += 1;
            continue;
        }
        if !code.is_empty() && !out.ends_with(code) {
            out.push_str(code);
        }
        i += n;
    }
    out
}

fn similar(a: &str, b: &str) -> f64 {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let most = a.len().max(b.len());
    if most == 0 {
        return 0.0;
    }
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.iter().enumerate() {
        let mut left = i;
        row[0] = i + 1;
        for (j, y) in b.iter().enumerate() {
            let cost = (left + usize::from(x != y))
                .min(row[j] + 1)
                .min(row[j + 1] + 1);
            left = row[j + 1];
            row[j + 1] = cost;
        }
    }
    1.0 - row[b.len()] as f64 / most as f64
}

/// How well `heard` fits a name, 0…1.
fn score(heard: &[String], name: &str) -> f64 {
    let name = words(name);
    if heard.is_empty() || name.is_empty() {
        return 0.0;
    }
    if heard == name.as_slice() {
        return 1.0;
    }
    let (h, n) = (heard.concat(), name.concat());
    if h == n {
        return 0.99;
    }
    // Part of the name: "checkout" for "Guest checkout".
    let one = |w: &str| {
        w.strip_suffix('s')
            .filter(|s| s.len() > 2)
            .unwrap_or(w)
            .to_string()
    };
    let inside = h.len() >= 3 && heard.iter().all(|w| name.iter().any(|n| one(n) == one(w)));
    let part = if inside {
        0.8 + 0.15 * h.len() as f64 / n.len() as f64
    } else {
        0.0
    };
    let letters = similar(&h, &n);
    let (sh, sn) = (sound(&h), sound(&n));
    // Very short sound codes fit everything.
    let sounds = if sh.len().min(sn.len()) >= 3 {
        similar(&sh, &sn) * 0.97
    } else {
        0.0
    };
    let close = letters.max(0.35 * letters + 0.65 * sounds);
    part.max(close * 0.98)
}

fn fits(n: &Named, heard: &[String]) -> f64 {
    if n.aliases.iter().any(|a| words(a) == heard) {
        return 1.0;
    }
    score(heard, &n.name)
}

fn page(w: &[String]) -> Option<Action> {
    let said = w.join(" ");
    PAGES
        .iter()
        .find(|(_, names)| names.contains(&said.as_str()))
        .map(|(id, names)| Action {
            kind: "page",
            id: (*id).into(),
            name: names[0].into(),
        })
}

/// "new chat", "start a new chat called login page"
fn new_chat(w: &[String], original: &str) -> Option<Action> {
    let mut r = w;
    for v in ["start", "create", "open", "make", "begin"] {
        if let Some(x) = strip_prefix_words(r, v) {
            r = x;
            break;
        }
    }
    r = drop_while(r, &["a", "me"]);
    r = [
        "new chat",
        "fresh chat",
        "new chad",
        "new conversation",
        "new session",
    ]
    .iter()
    .find_map(|p| strip_prefix_words(r, p))?;
    let name = if r.is_empty() {
        String::new()
    } else {
        let rest = ["called", "named", "with the name", "with name", "for"]
            .iter()
            .find_map(|p| strip_prefix_words(r, p))?;
        if rest.is_empty() {
            return None;
        }
        // The words as they were written, with their capitals.
        let all: Vec<&str> = original.split_whitespace().collect();
        let n = rest.len().min(all.len());
        let mut s = all[all.len() - n..].join(" ");
        s.truncate(s.trim_end_matches(|c: char| c.is_ascii_punctuation()).len());
        let mut c = s.chars();
        c.next().map_or(String::new(), |f| {
            f.to_uppercase().chain(c).take(80).collect()
        })
    };
    Some(Action {
        kind: "newChat",
        id: String::new(),
        name,
    })
}

struct Reading {
    outcome: Outcome,
    rank: f64,
}

fn read(text: &str, input: &Input) -> Reading {
    let all = words(text);
    let heard = all.join(" ");
    let done = |outcome, rank| Reading { outcome, rank };
    // Something the user taught: the whole sentence.
    for (kind, list) in [("project", &input.projects), ("chat", &input.chats)] {
        if let Some(n) = list
            .iter()
            .find(|n| !all.is_empty() && n.aliases.iter().any(|a| words(a) == all))
        {
            let action = Action {
                kind,
                id: n.id.clone(),
                name: n.name.clone(),
            };
            return done(Outcome::Do { action }, 3.0);
        }
    }
    let mut w = drop_while(&all, POLITE);
    for l in LEADS {
        if let Some(r) = strip_prefix_words(w, l) {
            w = r;
            break;
        }
    }
    while w.last().is_some_and(|x| x == "please" || x == "now") {
        w = &w[..w.len() - 1];
    }
    if w.is_empty() {
        return done(Outcome::Unknown { heard }, 0.0);
    }
    if let Some(a) = page(w).or_else(|| new_chat(w, text)) {
        return done(Outcome::Do { action: a }, 2.5);
    }
    if NEVER.contains(&w[0].as_str()) {
        return done(Outcome::Refused { word: w[0].clone() }, 2.0);
    }
    let verb = VERBS.iter().find_map(|v| strip_prefix_words(w, v));
    let rest = drop_while(verb.unwrap_or(w), ARTICLES);
    if let Some(a) = page(rest) {
        return done(Outcome::Do { action: a }, 2.5);
    }
    // "project bookshop", "the bookshop project", "the checkout chat"
    let mut name = rest;
    let (mut projects, mut chats) = (true, true);
    for (list, other) in [(PROJECT_WORDS, false), (CHAT_WORDS, true)] {
        let is = |x: Option<&String>| x.is_some_and(|x| list.contains(&x.as_str()));
        let cut = if rest.len() > 1 && is(rest.last()) {
            Some(&rest[..rest.len() - 1])
        } else if rest.len() > 1 && is(rest.first()) && rest[0] != "one" {
            Some(drop_while(&rest[1..], &["called", "named", "the"]))
        } else {
            None
        };
        if let Some(c) = cut.filter(|c| !c.is_empty()) {
            name = c;
            (projects, chats) = (!other, other);
            break;
        }
    }
    if name.is_empty() {
        return done(Outcome::Unknown { heard }, 0.0);
    }
    let mut found: Vec<(f64, Action)> = vec![];
    for (on, kind, list) in [
        (projects, "project", &input.projects),
        (chats, "chat", &input.chats),
    ] {
        for n in list.iter().filter(|_| on) {
            // The kind word may be part of the name itself ("Project Apollo").
            let s = fits(n, name).max(if name.len() == rest.len() {
                0.0
            } else {
                fits(n, rest)
            });
            if s >= MAYBE {
                let action = Action {
                    kind,
                    id: n.id.clone(),
                    name: n.name.clone(),
                };
                found.push((s, action));
            }
        }
    }
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    let Some((best, first)) = found.first().cloned() else {
        return done(Outcome::Unknown { heard }, 0.1);
    };
    let second = found.get(1).map_or(0.0, |f| f.0);
    // Without "open …" it may be just talk, so it must be the whole name.
    let sure = if verb.is_some() { SURE } else { 0.97 };
    let lead = best - second >= CLEAR_LEAD || (best >= 0.99 && second < 0.99);
    // Nothing else comes near: a rougher match is enough.
    let alone = verb.is_some() && best >= 0.7 && best - second >= 0.25;
    if (best >= sure && lead) || alone {
        return done(Outcome::Do { action: first }, 1.0 + best);
    }
    let heard = if verb.is_some() {
        name.join(" ")
    } else {
        heard
    };
    let actions = found.into_iter().take(MAX_CHOICES).map(|f| f.1).collect();
    // A long sentence that only resembles a name is better left to the model.
    if verb.is_none() && w.len() > name.len().max(3) {
        return done(Outcome::Unknown { heard }, 0.2);
    }
    done(Outcome::Choose { heard, actions }, best)
}

/// The best reading of all guesses. A refusal in the best guess always wins.
pub fn understand(input: &Input) -> Outcome {
    let mut best: Option<Reading> = None;
    for (i, t) in input.texts.iter().take(12).enumerate() {
        let r = read(t.get(..300).unwrap_or(t), input);
        if i == 0 && matches!(r.outcome, Outcome::Refused { .. }) {
            return r.outcome;
        }
        // Other guesses must be clearly better than the first one.
        if best.as_ref().is_none_or(|b| r.rank > b.rank + 0.02)
            && !(i > 0 && matches!(r.outcome, Outcome::Refused { .. }))
        {
            best = Some(r);
        }
    }
    best.map_or(
        Outcome::Unknown {
            heard: String::new(),
        },
        |b| b.outcome,
    )
}

#[tauri::command]
pub fn command_match(input: Input) -> Outcome {
    understand(&input)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(list: &[&str]) -> Vec<Named> {
        list.iter()
            .map(|n| Named {
                id: format!("id:{n}"),
                name: (*n).into(),
                aliases: vec![],
            })
            .collect()
    }

    fn desk() -> Input {
        Input {
            texts: vec![],
            projects: named(&[
                "bookshop",
                "claude_deck",
                "abdulkarim",
                "vr_ui_team",
                "weather-station",
                "photoAlbumClone",
            ]),
            chats: named(&[
                "Guest checkout",
                "Payment bug",
                "Stock counter app server health",
                "ISBN search",
                "Login page",
                "Login tests",
            ]),
        }
    }

    fn say(texts: &[&str]) -> Outcome {
        understand(&Input {
            texts: texts.iter().map(|s| s.to_string()).collect(),
            ..desk()
        })
    }

    fn does(said: &str, kind: &str, name: &str) {
        match say(&[said]) {
            Outcome::Do { action } => {
                assert_eq!((action.kind, action.name.as_str()), (kind, name), "{said}")
            }
            o => panic!("{said}: {o:?}"),
        }
    }

    fn goes(said: &str, id: &str) {
        match say(&[said]) {
            Outcome::Do { action } => {
                assert_eq!((action.kind, action.id.as_str()), ("page", id), "{said}")
            }
            o => panic!("{said}: {o:?}"),
        }
    }

    #[test]
    fn opens_projects_and_chats() {
        does("Open project bookshop.", "project", "bookshop");
        does("open the book shop project", "project", "bookshop");
        does("Go to Claude Deck", "project", "claude_deck");
        does(
            "Please switch to the weather station",
            "project",
            "weather-station",
        );
        does("open project VR UI team", "project", "vr_ui_team");
        does("Show me photo album clone", "project", "photoAlbumClone");
        does("Open the guest checkout chat.", "chat", "Guest checkout");
        does("take me to the checkout chat", "chat", "Guest checkout");
        does(
            "I want to continue with the payment bug",
            "chat",
            "Payment bug",
        );
        does("I want to keep working on the bugs", "chat", "Payment bug");
        does(
            "open stock counter",
            "chat",
            "Stock counter app server health",
        );
        does("ISBN search", "chat", "ISBN search");
    }

    #[test]
    fn forgives_mishearing() {
        does("Go to clogged deck.", "project", "claude_deck");
        does("open project Abdul Kareem", "project", "abdulkarim");
        does("open the payments bug", "chat", "Payment bug");
        does("open project VRU team", "project", "vr_ui_team");
        // The second guess of the speech engine is the right one.
        let o = say(&["go to clock tech", "go to claude deck"]);
        assert!(matches!(o, Outcome::Do { action } if action.name == "claude_deck"));
    }

    #[test]
    fn shows_pages() {
        for (s, id) in [
            ("Inbox", "inbox"),
            ("Show me the inbox.", "inbox"),
            ("open today", "today"),
            ("review", "review"),
            ("go to the system monitor", "system"),
            ("switch to dark mode", "dark"),
            ("switch to the dark team", "dark"),
            ("light theme please", "light"),
            ("What's new", "news"),
            ("show keyboard shortcuts", "keys"),
            ("next chat", "next"),
            ("hide the sidebar", "sidebar"),
            ("Open themes", "themes"),
        ] {
            goes(s, id);
        }
    }

    #[test]
    fn starts_chats() {
        does("New chat.", "newChat", "");
        does("New chat called payment bug.", "newChat", "Payment bug");
        does(
            "Start a new chat named ISBN Import",
            "newChat",
            "ISBN Import",
        );
        assert!(matches!(
            say(&["new chat window design"]),
            Outcome::Unknown { .. } | Outcome::Choose { .. }
        ));
    }

    #[test]
    fn never_does_dangerous_things() {
        for s in [
            "Delete the payment bug chat",
            "close guest checkout",
            "Please allow it",
            "send it",
            "stop Claude",
            "Quit",
        ] {
            assert!(matches!(say(&[s]), Outcome::Refused { .. }), "{s}");
        }
        // Not through another guess either.
        assert!(matches!(
            say(&["close the chat", "open the guest checkout chat"]),
            Outcome::Refused { .. }
        ));
    }

    #[test]
    fn asks_when_unsure() {
        let Outcome::Choose { actions, .. } = say(&["open login"]) else {
            panic!()
        };
        assert_eq!(actions.len(), 2);
        // The same name twice.
        let mut d = desk();
        d.chats.push(Named {
            id: "other".into(),
            name: "Payment bug".into(),
            aliases: vec![],
        });
        d.texts = vec!["open payment bug".into()];
        assert!(matches!(understand(&d), Outcome::Choose { actions, .. } if actions.len() == 2));
    }

    #[test]
    fn leaves_the_rest_alone() {
        for s in [
            "Open the README file and tell me what this project does.",
            "Why is the payment page so slow?",
            "Open the checkout page and fix the button.",
            "Write a test for the inbox.",
            "Make the header light blue",
            "Add a dark theme to the settings page",
            "hello",
            "",
            "Show me how the login works",
        ] {
            assert!(
                !matches!(say(&[s]), Outcome::Do { .. }),
                "{s}: {:?}",
                say(&[s])
            );
        }
    }

    #[test]
    fn remembers_what_the_user_meant() {
        let mut d = desk();
        d.projects[2].aliases = vec!["doll tag".into(), "my usual stuff".into()];
        for t in ["open project doll tag", "My usual stuff."] {
            d.texts = vec![t.into()];
            assert!(
                matches!(understand(&d), Outcome::Do { action } if action.name == "abdulkarim"),
                "{t}"
            );
        }
    }

    /// Real transcripts, one JSON `Input` per line: DECK_HEARD=file cargo test
    /// heard_commands -- --ignored --nocapture
    #[test]
    #[ignore]
    fn heard_commands() {
        let Ok(p) = std::env::var("DECK_HEARD") else {
            return;
        };
        for l in std::fs::read_to_string(p).unwrap().lines() {
            let i: Input = serde_json::from_str(l).unwrap();
            println!("OUT {}", serde_json::to_string(&understand(&i)).unwrap());
        }
    }
}
