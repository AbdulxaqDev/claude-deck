//! Input validation for values that arrive from the webview.

use std::path::{Path, PathBuf};

/// Canonical UUID text form (8-4-4-4-12 hex digits, any case).
pub fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

pub fn require_uuid(s: &str) -> Result<(), String> {
    if is_uuid(s) {
        Ok(())
    } else {
        Err("invalid session id".into())
    }
}

/// Chat ids: [A-Za-z0-9-]{1,64}. Used in env vars, socket lines and thread names.
pub fn is_chat_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
}

pub fn require_chat_id(id: &str) -> Result<(), String> {
    if is_chat_id(id) {
        Ok(())
    } else {
        Err("invalid chat id".into())
    }
}

/// `path` must be (canonically) one of the `allowed` project folders.
/// Returns the canonical path.
pub fn allowed_project<'a>(
    path: &str,
    allowed: impl IntoIterator<Item = &'a str>,
) -> Result<PathBuf, String> {
    let canon =
        std::fs::canonicalize(Path::new(path)).map_err(|_| format!("{path} is not a folder"))?;
    if !canon.is_dir() {
        return Err(format!("{path} is not a folder"));
    }
    let ok = allowed
        .into_iter()
        .filter_map(|p| std::fs::canonicalize(p).ok())
        .any(|p| p == canon);
    if ok {
        Ok(canon)
    } else {
        Err("this folder is not an open project".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids() {
        assert!(is_uuid("123e4567-e89b-42d3-a456-426614174000"));
        assert!(is_uuid("123E4567-E89B-42D3-A456-426614174000"));
        for bad in [
            "",
            "123e4567e89b42d3a456426614174000",
            "123e4567-e89b-42d3-a456-42661417400",
            "123e4567-e89b-42d3-a456-4266141740000",
            "123e4567-e89b-42d3-a456_426614174000",
            "g23e4567-e89b-42d3-a456-426614174000",
            "../../../../etc/passwd-aaaaaaaaaaaaa",
            "--dangerously-skip-permissions-xxxxx",
        ] {
            assert!(!is_uuid(bad), "{bad}");
        }
    }

    #[test]
    fn chat_ids() {
        assert!(is_chat_id("abc-123"));
        assert!(is_chat_id(&"a".repeat(64)));
        assert!(!is_chat_id(&"a".repeat(65)));
        for bad in ["", "a\0b", "a\nb", "a b", "a/b", "a=b"] {
            assert!(!is_chat_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn projects_must_be_in_allow_list() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let a_s = a.to_str().unwrap();
        // Non-canonical spelling of an allowed folder is accepted.
        let dotted = format!("{}/../a", b.display());
        assert!(allowed_project(&dotted, [a_s]).is_ok());
        assert!(allowed_project(b.to_str().unwrap(), [a_s]).is_err());
        assert!(allowed_project("/definitely/not/here", [a_s]).is_err());
        // Symlink to an allowed folder resolves to it.
        let link = d.path().join("link");
        std::os::unix::fs::symlink(&a, &link).unwrap();
        assert!(allowed_project(link.to_str().unwrap(), [a_s]).is_ok());
    }
}
