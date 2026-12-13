//! POSIX shell quoting for text dux shows a user to paste into a shell: one rule,
//! shared with the web's `lib/shellQuote.ts`.

/// `s` as one POSIX shell word, whatever it contains.
pub(crate) fn single_quote(s: &str) -> String {
    // quote-ok: shell quoting, not a sentence.
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_plain_text_in_single_quotes() {
        assert_eq!(single_quote("feature-x"), "'feature-x'");
    }

    #[test]
    fn spells_an_apostrophe_by_leaving_and_reentering_the_quotes() {
        assert_eq!(single_quote("it's"), "'it'\\''s'");
    }

    #[test]
    fn leaves_double_quotes_and_dollars_inert() {
        assert_eq!(single_quote("a\"$b`c"), "'a\"$b`c'");
    }
}
