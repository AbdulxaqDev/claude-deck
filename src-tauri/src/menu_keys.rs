//! Keeps the Shortcuts page (src/shortcuts.ts) honest: every app shortcut listed
//! there must be a menu item in main.rs with the same accelerator, and no two menu
//! items may share one.

const MAIN_RS: &str = include_str!("main.rs");
const SHORTCUTS_TS: &str = include_str!("../../src/shortcuts.ts");

/// The string literals that follow each `marker` in `src`, `n` per match.
fn literal_calls(src: &str, marker: &str, n: usize) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = src;
    while let Some(i) = rest.find(marker) {
        rest = &rest[i + marker.len()..];
        let mut args = Vec::new();
        let mut s = rest;
        for _ in 0..n {
            let Some(open) = s.find('"') else { break };
            // Only whitespace and a comma may sit between the arguments.
            if !s[..open].chars().all(|c| c.is_whitespace() || c == ',') {
                break;
            }
            let Some(len) = s[open + 1..].find('"') else {
                break;
            };
            args.push(s[open + 1..open + 1 + len].to_string());
            s = &s[open + 2 + len..];
        }
        if args.len() == n {
            out.push(args);
        }
    }
    out
}

/// (id, accelerator) of every menu item built with the `item` helper in main.rs.
fn menu_items() -> Vec<(String, String)> {
    literal_calls(MAIN_RS, "&item(", 3)
        .into_iter()
        .map(|a| (a[0].clone(), a[2].clone()))
        .collect()
}

#[test]
fn shortcuts_page_matches_menu() {
    let menu = menu_items();
    assert!(menu.len() >= 10, "menu items not found in main.rs");
    let listed = literal_calls(SHORTCUTS_TS, "app(", 2);
    assert!(
        listed.len() >= 10,
        "app shortcuts not found in shortcuts.ts"
    );
    for l in &listed {
        let (id, accel) = (&l[0], &l[1]);
        let Some((_, real)) = menu.iter().find(|(m, _)| m == id) else {
            panic!("shortcuts.ts lists menu id {id:?}, which main.rs doesn't have");
        };
        assert_eq!(
            real, accel,
            "menu item {id:?}: main.rs says {real}, shortcuts.ts says {accel}"
        );
    }
}

#[test]
fn no_duplicate_accelerators() {
    let menu = menu_items();
    for (i, (id, accel)) in menu.iter().enumerate() {
        for (other, a2) in &menu[i + 1..] {
            assert_ne!(accel, a2, "menu items {id:?} and {other:?} share {accel}");
        }
    }
}
