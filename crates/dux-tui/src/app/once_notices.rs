//! One-time messages about how dux keeps conversations: each waits on the
//! status line for its turn, and is said once it reached the line.

use std::collections::HashSet;

use dux_core::engine::EventReaction;

use super::App;

impl App {
    /// Mark the one-time message on the status line as said, and put back on
    /// the line every one still unsaid that left it before its turn, as when a
    /// warning took the line from the infos waiting behind it.
    pub(super) fn tell_unsaid_notices(&mut self) {
        if self.engine.unsaid_notices().is_empty() {
            return;
        }
        if let Some(key) = self.status.most_recent().and_then(|status| status.key) {
            self.engine.notice_shown(&key);
        }
        let open: HashSet<Option<String>> = self
            .status
            .snapshot()
            .into_iter()
            .map(|status| status.key)
            .collect();
        for notice in self.engine.unsaid_notices() {
            if !open.contains(&notice.key) {
                self.apply_reaction(EventReaction::Status(notice));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use crate::app::test_support::{default_bindings, test_app};

    /// Two messages said at once, then a warning that takes the line from the
    /// infos behind it: each still reaches the line in turn, and only then is
    /// it said.
    #[test]
    fn every_one_time_message_reaches_the_line_before_it_is_said() {
        let mut app = test_app(default_bindings());
        while app.engine.worker_rx.try_recv().is_ok() {}
        app.engine
            .say_once_for_tests("first", "The first thing to know.".into());
        app.engine
            .say_once_for_tests("second", "The second thing to know.".into());
        while let Ok(event) = app.engine.worker_rx.try_recv() {
            let reaction = app.engine.process_worker_event(event);
            app.apply_reaction(reaction);
        }
        app.set_warning("Something else went wrong.");
        app.tell_unsaid_notices();
        assert!(
            !app.engine.said_for_tests("first") && !app.engine.said_for_tests("second"),
            "neither has been on the line yet"
        );

        let mut shown = Vec::new();
        for _ in 0..10 {
            app.tell_unsaid_notices();
            let Some(status) = app.status.most_recent() else {
                break;
            };
            if status.tone != "warning" {
                shown.push(status.message);
            }
            let on_line = app.status.showing().expect("a message on the line");
            app.status.clear_shown(&on_line, Instant::now());
        }
        app.tell_unsaid_notices();
        assert!(
            shown.contains(&"The first thing to know.".to_string())
                && shown.contains(&"The second thing to know.".to_string()),
            "{shown:?}"
        );
        assert!(app.engine.said_for_tests("first") && app.engine.said_for_tests("second"));
        assert!(app.engine.unsaid_notices().is_empty());
    }
}
