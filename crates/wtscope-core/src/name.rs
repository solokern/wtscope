//! Text that came out of a repository, and the only way to show it.

use std::{
    borrow::Cow,
    ffi::OsStr,
    fmt,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
};

/// A branch, a path or a message that somebody else wrote.
///
/// It keeps the exact bytes for comparing and for passing on to Git, and gives them away as text
/// only through [`Display`](fmt::Display), which goes through [`clean`]. A hostile branch name can
/// therefore not reach a terminal or a prompt by accident.
///
/// ```
/// use wtscope_core::Name;
///
/// let name = Name::from("fix\u{1b}[31m\nrun this");
/// assert_eq!(name.to_string(), "fix\u{fffd}\u{fffd}run this");
/// assert!(!name.is_plain());
/// ```
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(Vec<u8>);

impl Name {
    /// The exact bytes. Do not print them.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The exact name, to pass on to the operating system.
    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        OsStr::from_bytes(&self.0)
    }

    /// The exact name as a path.
    #[must_use]
    pub fn as_path(&self) -> &Path {
        Path::new(self.as_os_str())
    }

    /// Whether the text form is the name itself. If not, a command with the text form in it would
    /// be about something else.
    #[must_use]
    pub fn is_plain(&self) -> bool {
        matches!(clean(&self.0), Cow::Borrowed(_))
    }
}

impl From<&[u8]> for Name {
    fn from(bytes: &[u8]) -> Self {
        Self(bytes.to_vec())
    }
}

impl From<&str> for Name {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl From<&Path> for Name {
    fn from(path: &Path) -> Self {
        Self(path.as_os_str().as_bytes().to_vec())
    }
}

impl From<PathBuf> for Name {
    fn from(path: PathBuf) -> Self {
        Self(path.into_os_string().into_vec())
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(&clean(&self.0))
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", clean(&self.0))
    }
}

/// What stands in for everything that is taken out, so that a doctored name still looks odd.
const MARK: char = char::REPLACEMENT_CHARACTER;

/// Text without escape sequences, control characters, and characters that are invisible or change
/// the order of others. Each is replaced by `U+FFFD`, and so is what is not UTF-8.
///
/// Borrows if there was nothing to replace.
#[must_use]
pub fn clean(bytes: &[u8]) -> Cow<'_, str> {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.chars().any(is_unsafe) => Cow::Borrowed(text),
        _ => Cow::Owned(replace(&String::from_utf8_lossy(bytes))),
    }
}

fn replace(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if !is_unsafe(c) {
            out.push(c);
            continue;
        }
        out.push(MARK);
        match c {
            '\x1b' => skip_escape(&mut chars),
            '\u{9b}' => skip_parameters(&mut chars),
            '\u{90}' | '\u{98}' | '\u{9d}'..='\u{9f}' => skip_string(&mut chars),
            _ => {}
        }
    }
    out
}

/// Skips what belongs to an escape sequence. The escape character itself is already gone.
fn skip_escape(chars: &mut std::str::Chars<'_>) {
    let mut ahead = chars.clone();
    match ahead.next() {
        Some('[') => {
            skip_parameters(&mut ahead);
            *chars = ahead;
        }
        Some(']' | 'P' | 'X' | '^' | '_') => {
            skip_string(&mut ahead);
            *chars = ahead;
        }
        // Character sets and the like: any number of these, then one more.
        Some(' '..='/') => {
            let _ = ahead.find(|c| !matches!(c, ' '..='/'));
            *chars = ahead;
        }
        Some('0'..='~') => *chars = ahead,
        _ => {}
    }
}

/// The rest of a control sequence, such as a color: up to one of `@` to `~`.
fn skip_parameters(chars: &mut std::str::Chars<'_>) {
    let mut ahead = chars.clone();
    while let Some(c) = ahead.next() {
        match c {
            ' '..='?' => {}
            '@'..='~' => {
                *chars = ahead;
                return;
            }
            // Not a sequence after all, so its characters are shown.
            _ => return,
        }
    }
}

/// The rest of a control string, such as a link or a window title: up to BEL or ST.
fn skip_string(chars: &mut std::str::Chars<'_>) {
    let mut ahead = chars.clone();
    while let Some(c) = ahead.next() {
        let ended = match c {
            '\x07' | '\u{9c}' => true,
            '\x1b' => ahead.clone().next() == Some('\\') && ahead.next().is_some(),
            _ => false,
        };
        if ended {
            *chars = ahead;
            return;
        }
    }
    // Without an end, the text stays. Otherwise a name could hide everything after it.
}

/// Characters that act on a terminal, are invisible, or make text read differently from what it is.
fn is_unsafe(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // Marks that reorder text.
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{206f}'
            // Line and paragraph separators, spaces and joiners without a width.
            | '\u{2028}' | '\u{2029}' | '\u{200b}'..='\u{200d}' | '\u{2060}'..='\u{2065}'
            | '\u{ad}' | '\u{180e}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
            // Tags and variation selectors, which can carry a whole hidden message.
            | '\u{e0000}'..='\u{e0fff}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_names_stay_as_they_are() {
        for text in [
            "",
            "src/a b.rs",
            "größe/日本語.md",
            "-f",
            "a'b\"c`$(x)",
            "❤️.txt",
        ] {
            assert!(matches!(clean(text.as_bytes()), Cow::Borrowed(t) if t == text));
            assert!(Name::from(text).is_plain());
        }
    }

    #[test]
    fn whatever_acts_on_a_terminal_becomes_one_mark() {
        for (text, want) in [
            ("a\x1b[1;31mb\x1b[0m", "a?b?"),
            ("a\x1b]0;title\x07b", "a?b"),
            ("a\x1b]8;;http://x\x1b\\b", "a?b"),
            ("a\x1bPq\x1b\\b", "a?b"),
            ("a\x1b(0b\x1bcd", "a?b?d"),
            ("a\u{9b}31mb\u{9d}0;x\u{9c}c", "a?b?c"),
            ("a\nb\rc\td\0e\x7ff\u{85}g", "a?b?c?d?e?f?g"),
            ("a\u{202e}b\u{2066}c\u{200f}d\u{61c}e", "a?b?c?d?e"),
            ("a\u{200b}b\u{feff}c\u{2028}d\u{e0041}e", "a?b?c?d?e"),
        ] {
            assert_eq!(
                clean(text.as_bytes()),
                want.replace('?', "\u{fffd}"),
                "{text:?}"
            );
            assert!(!Name::from(text).is_plain());
        }
    }

    #[test]
    fn an_unfinished_sequence_cannot_hide_the_rest() {
        for (text, want) in [
            ("a\x1b]0;evil", "a?0;evil"),
            ("a\x1b[12", "a?12"),
            ("a\x1b", "a?"),
            ("a\x1b\nb", "a??b"),
            ("a\x1b[1\nb", "a?1?b"),
        ] {
            assert_eq!(
                clean(text.as_bytes()),
                want.replace('?', "\u{fffd}"),
                "{text:?}"
            );
        }
    }

    #[test]
    fn bytes_that_are_not_text_are_marked_and_kept_apart() {
        let (one, two) = (Name::from(&b"a\xff"[..]), Name::from(&b"a\xfe"[..]));
        assert_eq!(one.to_string(), "a\u{fffd}");
        assert_eq!(one.to_string(), two.to_string());
        assert_ne!(one, two);
        assert!(!one.is_plain());
        assert_eq!(format!("{one:?}"), "\"a\u{fffd}\"");
    }
}
