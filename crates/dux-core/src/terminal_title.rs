//! Terminal display-title derivation, core-owned and shared by rule with the
//! web's `lib/terminals.ts`, whose `terminals.test.ts` holds the same vectors.

/// The terminal's normalized foreground command, or `None` when the shell is in
/// the foreground: trimmed, a leading `"TERM "`/`"term "` stripped, blank discarded.
pub fn terminal_foreground_display(foreground_cmd: Option<&str>) -> Option<String> {
    let trimmed = foreground_cmd?.trim();
    let cmd = trimmed
        .strip_prefix("TERM ")
        .or_else(|| trimmed.strip_prefix("term "))
        .unwrap_or(trimmed);
    if cmd.trim().is_empty() {
        None
    } else {
        Some(cmd.to_string())
    }
}

/// The terminal's number, from the trailing digits of its "Terminal N" label;
/// `None` when the label has none.
fn terminal_number(label: &str) -> Option<u64> {
    let digits: String = label
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    digits.parse().ok()
}

/// The terminal's display title: the running app's normalized name, else `label`,
/// with `vim (#2)` when another sibling (raw foregrounds, self excluded) runs it.
pub fn terminal_title(
    label: &str,
    own_foreground_cmd: Option<&str>,
    sibling_foreground_cmds: &[Option<&str>],
) -> String {
    let Some(cmd) = terminal_foreground_display(own_foreground_cmd) else {
        return label.to_string();
    };
    let collision = sibling_foreground_cmds
        .iter()
        .any(|other| terminal_foreground_display(*other).as_deref() == Some(cmd.as_str()));
    if !collision {
        return cmd;
    }
    match terminal_number(label) {
        Some(n) => format!("{cmd} (#{n})"),
        None => format!("{cmd} ({label})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Shared vectors with terminals.test.ts `terminalForeground`.
    #[test]
    fn foreground_normalization() {
        assert_eq!(terminal_foreground_display(None), None);
        assert_eq!(
            terminal_foreground_display(Some("vim")).as_deref(),
            Some("vim")
        );
        assert_eq!(
            terminal_foreground_display(Some("  npm  ")).as_deref(),
            Some("npm")
        );
        assert_eq!(
            terminal_foreground_display(Some("TERM vim")).as_deref(),
            Some("vim")
        );
        assert_eq!(
            terminal_foreground_display(Some("term vim")).as_deref(),
            Some("vim")
        );
        assert_eq!(terminal_foreground_display(Some("")), None);
        assert_eq!(terminal_foreground_display(Some("   ")), None);
        // A bare "TERM " whose trailing space is trimmed away keeps "TERM" (the
        // prefix no longer matches after the trim).
        assert_eq!(
            terminal_foreground_display(Some("TERM ")).as_deref(),
            Some("TERM")
        );
        assert_eq!(
            terminal_foreground_display(Some("  TERM vim  ")).as_deref(),
            Some("vim")
        );
    }

    // Shared vectors with terminals.test.ts `terminalTitle`. The web passes
    // siblings including self and skips self by id; this function takes the other
    // siblings' foregrounds only.
    #[test]
    fn title_idle_running_and_collision() {
        // Idle: just the label.
        assert_eq!(terminal_title("Terminal 1", None, &[]), "Terminal 1");
        // Running and unique (no other siblings): the app name alone.
        assert_eq!(terminal_title("Terminal 1", Some("vim"), &[]), "vim");
        // Normalizes the running name.
        assert_eq!(terminal_title("Terminal 1", Some("TERM htop"), &[]), "htop");
        // A command that normalizes to empty falls back to the label.
        assert_eq!(terminal_title("Terminal 1", Some("   "), &[]), "Terminal 1");
        // Collision: another sibling runs the same app -> "(#N)".
        assert_eq!(
            terminal_title("Terminal 2", Some("vim"), &[Some("vim")]),
            "vim (#2)"
        );
        // Collision is decided against the NORMALIZED sibling foreground.
        assert_eq!(
            terminal_title("Terminal 3", Some("vim"), &[Some("TERM vim")]),
            "vim (#3)"
        );
    }
}
