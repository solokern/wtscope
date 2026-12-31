//! Writing to a terminal or a pipe that may be gone.

use std::io::{self, Write};
use wtscope_core::clean;

/// Prints to stdout. A reader that has left, as in `wtscope ... | head -1`, changes nothing about
/// the result.
pub(crate) fn print(text: &str) {
    let mut stdout = io::stdout().lock();
    let _ = stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush());
}

/// Prints one line to stderr. It may quote an argument or a file, so it is cleaned as a whole.
pub(crate) fn warn(message: &str) {
    let _ = writeln!(
        io::stderr().lock(),
        "wtscope: {}",
        clean(message.trim_end().as_bytes())
    );
}
