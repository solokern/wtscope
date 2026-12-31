//! Branches that are never cleaned up, whatever state they are in.

/// Always protected. Configuration can add to this list and never take away from it.
pub const DEFAULT_PROTECTED: [&str; 6] = [
    "main",
    "master",
    "develop",
    "trunk",
    "release/*",
    "hotfix/*",
];

/// Whether `pattern` matches the whole of `text`. `*` stands for any number of characters,
/// slashes included, and `?` for one.
///
/// Takes at most as many steps as the product of both lengths, whatever the pattern.
pub(crate) fn matches(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    // Where the last `*` was, and how much of the text it stands for so far.
    let mut star: Option<(usize, usize)> = None;
    while let Some(byte) = text.get(t) {
        match pattern.get(p) {
            Some(b'*') => {
                star = Some((p, t));
                p += 1;
            }
            Some(c) if c == byte || *c == b'?' => {
                p += 1;
                t += 1;
            }
            _ => {
                let Some((at, taken)) = star else {
                    return false;
                };
                star = Some((at, taken + 1));
                p = at + 1;
                t = taken + 1;
            }
        }
    }
    pattern
        .get(p..)
        .is_none_or(|rest| rest.iter().all(|c| *c == b'*'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_whole_names() {
        for (pattern, text, want) in [
            ("main", "main", true),
            ("main", "maintenance", false),
            ("main", "my/main", false),
            ("release/*", "release/1.0", true),
            ("release/*", "release/1/2", true),
            ("release/*", "release", false),
            ("*-stable", "v2-stable", true),
            ("*-stable", "v2-stable-x", false),
            ("v?.x", "v1.x", true),
            ("a*b*c", "a-b-b-c", true),
            ("a*b*c", "a-c-b", false),
            ("*", "", true),
            ("", "x", false),
        ] {
            assert_eq!(
                matches(pattern.as_bytes(), text.as_bytes()),
                want,
                "{pattern} {text}"
            );
        }
    }

    #[test]
    fn a_nasty_pattern_takes_no_time() {
        let pattern = "*a".repeat(100) + "b";
        assert!(!matches(pattern.as_bytes(), "a".repeat(10_000).as_bytes()));
    }
}
