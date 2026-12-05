//! Turning a recorded driver identity into a short label a surface can render.
//! The terminal UI's twin of the web's `deviceLabel.ts`; the tests below mirror the
//! web's fixtures, so the same user agent must produce the same label on both.

use crate::background_serve::TUI_DEVICE_LABEL;

/// How long an UNRECOGNIZED label may be before it is cut, ellipsis included.
/// Sized for one line inside the center pane, beside the sentence on taking the terminal back.
pub(crate) const SHORT_LABEL_MAX_CHARS: usize = 24;

/// The operating system a `User-Agent` names, or `None`. Order matters: an
/// Android UA also contains "Linux" and an iOS UA "like Mac OS X", so the more
/// specific token is tested first.
fn detect_os(ua: &str) -> Option<&'static str> {
    if ua.contains("Android") {
        return Some("Android");
    }
    if ua.contains("iPhone") || ua.contains("iPad") || ua.contains("iPod") {
        return Some("iOS");
    }
    if ua.contains("Windows") {
        return Some("Windows");
    }
    if ua.contains("Macintosh") || ua.contains("Mac OS X") {
        return Some("macOS");
    }
    if ua.contains("Linux") {
        return Some("Linux");
    }
    None
}

/// The browser a `User-Agent` names, or `None`. Order matters: Edge and Chrome
/// both carry "Chrome/", and Chrome and Safari "Safari/", so each check excludes
/// the engines above it; Edge's mobile spellings would otherwise fall through to Chrome.
fn detect_browser(ua: &str) -> Option<&'static str> {
    if ua.contains("Edg/") || ua.contains("EdgA/") || ua.contains("EdgiOS/") {
        return Some("Edge");
    }
    if ua.contains("Firefox/") {
        return Some("Firefox");
    }
    if ua.contains("Chrome/") || ua.contains("CriOS/") {
        return Some("Chrome");
    }
    if ua.contains("Safari/") {
        return Some("Safari");
    }
    None
}

/// Cut `text` to at most `max` characters, marking the cut. A data cap on what
/// dux-core stores and sends, counted in characters, not display columns.
/// Char based, never byte based: a `User-Agent` can carry multi-byte UTF-8.
pub(crate) fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    // One character of the budget belongs to the ellipsis that says it was cut.
    let keep = max.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('\u{2026}');
    out
}

/// The short label for a recorded driver identity, or `None` when there is
/// nothing to name. The terminal UI's fixed label passes through verbatim; a known
/// OS and browser give "Chrome on macOS"; anything else is cut to [`SHORT_LABEL_MAX_CHARS`].
pub fn short_device_label(raw: &str) -> Option<String> {
    // Control bytes first, before anything measures or matches: this is rendered into
    // a frame, so a smuggled escape sequence would move the cursor, not print.
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !crate::bidi::is_bidi_control(*c))
        .collect();
    let ua = cleaned.trim();
    if ua.is_empty() {
        return None;
    }
    if ua == TUI_DEVICE_LABEL {
        return Some(ua.to_string());
    }
    match detect_os(ua) {
        Some(os) => Some(match detect_browser(ua) {
            Some(browser) => format!("{browser} on {os}"),
            None => os.to_string(),
        }),
        None => Some(truncate_chars(ua, SHORT_LABEL_MAX_CHARS)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The web's own fixtures, mirrored LITERALLY from
    /// `crates/dux-web/web/src/lib/deviceLabel.test.ts`. Copied rather than
    /// referenced because the two parsers are in two languages: the point of the
    /// duplication is that a change to either parser that the other did not
    /// follow shows up as a failing assertion here.
    mod ua {
        pub(crate) const CHROME_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
             AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
        pub(crate) const CHROME_LINUX: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
             (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
        pub(crate) const CHROME_WINDOWS: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
             AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
        pub(crate) const SAFARI_MAC: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) \
             AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Safari/605.1.15";
        pub(crate) const FIREFOX_LINUX: &str =
            "Mozilla/5.0 (X11; Linux x86_64; rv:121.0) Gecko/20100101 Firefox/121.0";
        pub(crate) const EDGE_WINDOWS: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
             AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36 \
             Edg/120.0.0.0";
        pub(crate) const CHROME_ANDROID: &str = "Mozilla/5.0 (Linux; Android 13; Pixel 7) \
             AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36";
        pub(crate) const SAFARI_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) \
             AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1";
        pub(crate) const EDGE_ANDROID: &str = "Mozilla/5.0 (Linux; Android 13; Pixel 7) \
             AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Mobile Safari/537.36 \
             EdgA/120.0.0.0";
        pub(crate) const EDGE_IPHONE: &str = "Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) \
             AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 EdgiOS/120.0.0.0 \
             Mobile/15E148 Safari/605.1.15";
        pub(crate) const UNKNOWN_BROWSER_WINDOWS: &str =
            "SomeCrawler/2.0 (Windows NT 10.0; Win64; x64)";
    }

    /// The shared vector: every pair the web's own test asserts must produce the
    /// SAME label here. This is the anti-drift test.
    #[test]
    fn the_web_fixtures_produce_the_same_labels_here() {
        let cases = [
            (ua::CHROME_MAC, "Chrome on macOS"),
            (ua::CHROME_LINUX, "Chrome on Linux"),
            (ua::CHROME_WINDOWS, "Chrome on Windows"),
            (ua::SAFARI_MAC, "Safari on macOS"),
            (ua::FIREFOX_LINUX, "Firefox on Linux"),
            (ua::EDGE_WINDOWS, "Edge on Windows"),
            (ua::CHROME_ANDROID, "Chrome on Android"),
            (ua::SAFARI_IPHONE, "Safari on iOS"),
            // Mobile Edge: the bare desktop "Edg/" would miss both of these and
            // they would come back as Chrome, which is the same bug the web side
            // fixed by broadening its pattern.
            (ua::EDGE_ANDROID, "Edge on Android"),
            (ua::EDGE_IPHONE, "Edge on iOS"),
            // A known OS whose browser token this parser does not know.
            (ua::UNKNOWN_BROWSER_WINDOWS, "Windows"),
        ];
        for (raw, expected) in cases {
            assert_eq!(
                short_device_label(raw).as_deref(),
                Some(expected),
                "the web's fixture for {expected} must produce the same label here"
            );
        }
    }

    /// The terminal UI is the one participant that is not a browser, and its
    /// fixed label is copy already: it passes through untouched, exactly as the
    /// web's exact-match rule passes it through.
    #[test]
    fn the_terminal_uis_own_label_passes_through_verbatim() {
        assert_eq!(
            short_device_label(TUI_DEVICE_LABEL).as_deref(),
            Some(TUI_DEVICE_LABEL)
        );
    }

    /// Nothing to name is `None`, so the caller can say "another device" rather
    /// than render an empty span where a device name belongs.
    #[test]
    fn an_empty_or_blank_identity_names_nothing() {
        assert_eq!(short_device_label(""), None);
        assert_eq!(short_device_label("    "), None);
        // Control bytes alone leave nothing printable behind.
        assert_eq!(short_device_label("\u{1b}\u{7}\r\n"), None);
    }

    /// Every recognized user-agent shape fits the device-label line.
    #[test]
    fn every_recognized_shape_fits_the_line_it_is_rendered_on() {
        for raw in [
            ua::CHROME_MAC,
            ua::EDGE_IPHONE,
            ua::SAFARI_IPHONE,
            ua::CHROME_ANDROID,
        ] {
            let label = short_device_label(raw).expect("a real UA names a device");
            assert!(
                raw.chars().count() > SHORT_LABEL_MAX_CHARS,
                "the fixture has to be longer than the budget or it proves nothing"
            );
            assert!(
                label.chars().count() <= SHORT_LABEL_MAX_CHARS,
                "{label:?} is {} characters, over the {SHORT_LABEL_MAX_CHARS} the pane has",
                label.chars().count()
            );
        }
    }

    /// An unrecognized identity is cut to the budget rather than refused, and the
    /// cut is marked so nobody reads a prefix as the whole name.
    #[test]
    fn an_unrecognized_identity_is_cut_to_the_budget_and_marked() {
        let label = short_device_label(&"z".repeat(200)).expect("something was said");
        assert_eq!(label.chars().count(), SHORT_LABEL_MAX_CHARS);
        assert!(
            label.ends_with('\u{2026}'),
            "the cut must be visible: {label}"
        );

        // Short enough already: kept whole, with no ellipsis invented for it.
        assert_eq!(
            short_device_label("my-laptop").as_deref(),
            Some("my-laptop")
        );
    }

    /// The cut is CHARACTER based. A byte-based cut of multi-byte text panics
    /// inside a character, and this input is attacker-supplied.
    #[test]
    fn the_cut_never_lands_inside_a_multibyte_character() {
        let label = short_device_label(&"\u{1f600}".repeat(40)).expect("something was said");
        assert_eq!(label.chars().count(), SHORT_LABEL_MAX_CHARS);
        assert!(label.starts_with('\u{1f600}'));
    }

    /// Control bytes are stripped BEFORE anything renders the label: this value
    /// goes into a frame, and a smuggled escape sequence would move the cursor
    /// instead of printing.
    #[test]
    fn control_bytes_are_stripped_rather_than_rendered() {
        let label = short_device_label("lab\u{1b}[31mtop\u{7}").expect("something was said");
        assert!(
            !label.chars().any(char::is_control),
            "no control byte may survive into the frame: {label:?}"
        );
        assert_eq!(label, "lab[31mtop");
    }

    /// A reordering control would make the words around the label read as
    /// something else, so it goes the way control bytes do.
    #[test]
    fn bidi_controls_are_stripped() {
        let label = short_device_label("lab\u{202E}pot\u{2066}").expect("something was said");
        assert_eq!(label, "labpot");
    }
}
