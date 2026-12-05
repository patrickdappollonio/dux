//! Shared text-macro helpers: the byte transform and the surface filter, beside
//! the macro data they read. The web's macro picker mirrors both.

use crate::config::MacroSurface;
use crate::model::SessionSurface;

/// Build the byte payload for a macro send, translating `\r\n`, `\n` and bare
/// `\r` to Alt+Enter (ESC CR) so a multi-line macro arrives as one prompt.
pub fn macro_payload_bytes(text: &str) -> Vec<u8> {
    const ALT_ENTER: &[u8] = b"\x1b\r";
    let bytes = text.as_bytes();
    let mut payload = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' if bytes.get(i + 1) == Some(&b'\n') => {
                payload.extend_from_slice(ALT_ENTER);
                i += 2;
            }
            b'\n' | b'\r' => {
                payload.extend_from_slice(ALT_ENTER);
                i += 1;
            }
            b => {
                payload.push(b);
                i += 1;
            }
        }
    }
    payload
}

/// Whether a macro of `macro_surface` is available on a target of
/// `target_surface`: the surface gate of the TUI's macro bar.
pub fn macro_matches_surface(macro_surface: MacroSurface, target_surface: SessionSurface) -> bool {
    macro_surface.matches(target_surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macro_payload_translates_newlines_to_alt_enter() {
        assert_eq!(macro_payload_bytes("hello").as_slice(), b"hello");

        assert_eq!(macro_payload_bytes("a\nb").as_slice(), b"a\x1b\rb");

        assert_eq!(macro_payload_bytes("a\rb").as_slice(), b"a\x1b\rb");

        assert_eq!(macro_payload_bytes("a\r\nb").as_slice(), b"a\x1b\rb");

        assert_eq!(
            macro_payload_bytes("a\nb\nc").as_slice(),
            b"a\x1b\rb\x1b\rc"
        );

        assert_eq!(macro_payload_bytes("\na\n").as_slice(), b"\x1b\ra\x1b\r");

        assert_eq!(macro_payload_bytes(""), Vec::<u8>::new());
    }

    #[test]
    fn macro_matches_surface_mirrors_entry_matches() {
        assert!(macro_matches_surface(
            MacroSurface::Both,
            SessionSurface::Agent
        ));
        assert!(macro_matches_surface(
            MacroSurface::Both,
            SessionSurface::Terminal
        ));
        assert!(macro_matches_surface(
            MacroSurface::Agent,
            SessionSurface::Agent
        ));
        assert!(!macro_matches_surface(
            MacroSurface::Agent,
            SessionSurface::Terminal
        ));
        assert!(macro_matches_surface(
            MacroSurface::Terminal,
            SessionSurface::Terminal
        ));
        assert!(!macro_matches_surface(
            MacroSurface::Terminal,
            SessionSurface::Agent
        ));
    }
}
