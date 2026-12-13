//! The provider pickers mark a provider whose command was not found, beside its
//! name, and say nothing about one whose command was.

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use super::test_support::{default_bindings, render_at, screen, test_app};
use super::*;

/// An app whose providers are `here`, whose command exists, and `gone`, whose
/// command does not, with the engine's look at both already applied.
fn app_that_has_looked(dir: &std::path::Path) -> App {
    let present = dir.join("present-cli");
    std::fs::write(&present, "#!/bin/sh\n").expect("write the stand-in");
    std::fs::set_permissions(&present, std::fs::Permissions::from_mode(0o755))
        .expect("make it executable");
    let mut app = test_app(default_bindings());
    app.engine.config.providers.commands.clear();
    for (name, command) in [
        ("here", present),
        ("gone", std::path::PathBuf::from("dux-no-such-provider-cli")),
    ] {
        app.engine.config.providers.commands.insert(
            name.to_string(),
            dux_core::config::ProviderCommandConfig {
                command: command.to_string_lossy().into_owned(),
                ..Default::default()
            },
        );
    }
    app.engine.spawn_provider_command_check();
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.engine.provider_command_warning("gone").is_none() {
        assert!(Instant::now() < deadline, "the look never reported");
        if !app.drain_one_worker_event() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    app
}

/// Whether a row carries the warning: the glyph, the command and "not found".
fn marked(row: &str) -> bool {
    row.contains('\u{26A0}')
        && row.contains("dux-no-such-provider-cli")
        && row.contains("not found")
}

fn row_of<'a>(text: &'a str, provider: &str) -> &'a str {
    text.lines()
        .find(|line| line.contains(provider) && !line.contains("Current"))
        .unwrap_or_else(|| panic!("no row for {provider} in:\n{text}"))
}

#[test]
fn the_default_provider_picker_marks_only_the_provider_whose_command_is_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.open_change_default_provider_prompt();
    let text = screen(&render_at(&mut app, 160, 30));

    assert!(marked(row_of(&text, "gone")), "{text}");
    assert!(!row_of(&text, "here").contains("not found"), "{text}");
}

#[test]
fn the_project_default_provider_picker_marks_it_too() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    let project = app.engine.projects[0].clone();
    app.open_change_project_default_provider_for(&project, None);
    let text = screen(&render_at(&mut app, 160, 30));

    assert!(marked(row_of(&text, "gone")), "{text}");
    assert!(!row_of(&text, "here").contains("not found"), "{text}");
}

#[test]
fn the_new_tab_picker_marks_it_and_the_provider_stays_selectable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.open_new_tab_provider_prompt().expect("open the picker");
    let text = screen(&render_at(&mut app, 160, 30));

    assert!(marked(row_of(&text, "gone")), "{text}");
    assert!(!row_of(&text, "here").contains("not found"), "{text}");
    let PromptState::ChangeAgentProvider(prompt) = &app.prompt else {
        panic!("the new tab picker did not open");
    };
    assert!(prompt.options.iter().any(|o| o.provider.as_str() == "gone"));
}
