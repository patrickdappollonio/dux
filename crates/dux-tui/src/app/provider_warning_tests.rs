//! Every place the terminal UI chooses or launches a provider marks one whose
//! command was not found, and says nothing about one whose command was.

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use super::test_support::{default_bindings, render_at, screen, test_app};
use super::*;

/// An app whose providers are `here`, whose command exists, and `gone`, whose
/// command does not, with the engine's look at both already applied.
pub(crate) fn app_that_has_looked(dir: &std::path::Path) -> App {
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
                install_hint: (name == "gone").then(|| "get-gone-from-the-shop".to_string()),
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

/// The names a project's new agents are created under, for each request that
/// names a new agent without a provider picker; each starts `provider`.
fn requests_that_name_a_new_agent(
    app: &mut App,
    provider: &str,
) -> Vec<(&'static str, CreateAgentRequest)> {
    app.engine.projects[0].default_provider = dux_core::model::ProviderKind::new(provider);
    let project = app.engine.projects[0].clone();
    let mut source = app.engine.sessions[0].clone();
    source.provider = dux_core::model::ProviderKind::new(provider);
    // The fork's own project defaults to the other provider, so a prompt that
    // says `provider` for it is reading the fork source's.
    let mut fork_project = project.clone();
    fork_project.default_provider =
        dux_core::model::ProviderKind::new(if provider == "gone" { "here" } else { "gone" });
    vec![
        (
            "new agent",
            CreateAgentRequest::NewProject {
                project: project.clone(),
                custom_name: None,
                use_existing_branch: false,
                pull_before_create: false,
                copy_uncommitted_changes: false,
                cloned: None,
            },
        ),
        (
            "fork agent",
            CreateAgentRequest::ForkSession {
                project: fork_project,
                source_session: Box::new(source),
                source_label: "agent".to_string(),
                custom_name: None,
            },
        ),
        (
            "new agent from a pull request",
            CreateAgentRequest::PullRequest {
                project: project.clone(),
                host: "github.com".to_string(),
                owner_repo: "owner/repo".to_string(),
                number: 7,
                title: "A change".to_string(),
                state: "OPEN".to_string(),
                head_branch: "feature".to_string(),
                custom_name: None,
                use_existing_branch: false,
                review_copy: dux_core::worker::ReviewCopyConsent::default(),
                ask_id: None,
                agents: Vec::new(),
                cloned: None,
            },
        ),
        (
            "new agent from a managed worktree",
            CreateAgentRequest::ExistingManagedWorktree {
                project: project.clone(),
                worktree_path: std::path::PathBuf::from("/tmp/dux-wt/managed"),
                branch_name: "feature".to_string(),
                custom_name: None,
            },
        ),
        (
            "new agent from an external worktree",
            CreateAgentRequest::ExternalWorktree {
                project,
                worktree_path: std::path::PathBuf::from("/tmp/dux-wt/external"),
                branch_name: "feature".to_string(),
                custom_name: None,
                agents: Vec::new(),
                projects: Vec::new(),
            },
        ),
    ]
}

#[test]
fn every_prompt_that_names_a_new_agent_says_which_provider_starts_and_warns_when_it_is_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    for (flow, request) in requests_that_name_a_new_agent(&mut app, "gone") {
        app.open_name_new_agent_prompt(request);
        let text = screen(&render_at(&mut app, 100, 40));
        let row = text
            .lines()
            .find(|line| line.contains("Starts"))
            .unwrap_or_else(|| panic!("{flow}: the prompt does not say what starts:\n{text}"));
        assert!(row.contains("gone"), "{flow}: {row}");
        assert!(marked(row), "{flow}: no warning on {row}");
    }
}

#[test]
fn a_prompt_that_names_a_new_agent_warns_of_nothing_when_its_provider_is_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    for (flow, request) in requests_that_name_a_new_agent(&mut app, "here") {
        app.open_name_new_agent_prompt(request);
        let text = screen(&render_at(&mut app, 100, 40));
        let row = text
            .lines()
            .find(|line| line.contains("Starts"))
            .unwrap_or_else(|| panic!("{flow}: the prompt does not say what starts:\n{text}"));
        assert!(row.contains("here"), "{flow}: {row}");
        assert!(!row.contains("not found"), "{flow}: {row}");
    }
}

#[test]
fn the_card_of_a_stopped_agent_beside_its_terminals_warns_of_a_missing_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.engine.sessions[0].provider = dux_core::model::ProviderKind::new("gone");
    let backend = ratatui::backend::TestBackend::new(90, 24);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            let area = frame.area();
            app.render_short_agent_card(frame, area);
        })
        .expect("render");
    let text = screen(terminal.backend().buffer());
    assert!(text.contains(" gone  isn't running"), "{text}");
    assert!(text.contains("dux-no-such-provider-cli"), "{text}");
    assert!(text.contains("not installed or was not detected"), "{text}");
}

#[test]
fn the_inherit_row_of_the_project_provider_picker_warns_when_the_global_default_is_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.engine.config.defaults.provider = "gone".to_string();
    let project = app.engine.projects[0].clone();
    app.open_change_project_default_provider_for(&project, None);
    let text = screen(&render_at(&mut app, 160, 30));
    let inherit = text
        .lines()
        .find(|line| line.contains("remove project override") || line.contains("current setting"))
        .unwrap_or_else(|| panic!("no inherit row in:\n{text}"));
    assert!(marked(inherit), "{inherit}");
    let named = row_of(&text, "here");
    assert!(!named.contains("not found"), "{named}");
}

#[test]
fn the_inherit_row_is_quiet_when_the_global_default_is_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.engine.config.defaults.provider = "here".to_string();
    let project = app.engine.projects[0].clone();
    app.open_change_project_default_provider_for(&project, None);
    let text = screen(&render_at(&mut app, 160, 30));
    let inherit = text
        .lines()
        .find(|line| line.contains("remove project override") || line.contains("current setting"))
        .unwrap_or_else(|| panic!("no inherit row in:\n{text}"));
    assert!(!inherit.contains("not found"), "{inherit}");
}

#[test]
fn a_provider_row_carries_the_install_hint_when_it_has_room_and_keeps_the_note_when_it_has_not() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.open_change_default_provider_prompt();
    let wide = screen(&render_at(&mut app, 200, 30));
    let row = row_of(&wide, "gone");
    assert!(
        marked(row) && row.contains("get-gone-from-the-shop"),
        "{row}"
    );

    let narrow = screen(&render_at(&mut app, 80, 30));
    let row = row_of(&narrow, "gone");
    assert!(marked(row), "{row}");
    assert!(!row.contains("get-gone-from-the-shop"), "{row}");
}

#[test]
fn the_logo_screen_of_a_stopped_agent_warns_of_a_missing_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.engine.sessions[0].provider = dux_core::model::ProviderKind::new("gone");
    app.selected_left = 1;
    let text = screen(&render_at(&mut app, 160, 50));
    assert!(
        app.welcome_logo.visible,
        "the logo screen is not shown:\n{text}"
    );
    assert!(text.contains("dux-no-such-provider-cli"), "{text}");
    assert!(text.contains("not installed or was not detected"), "{text}");
}

#[test]
fn the_logo_screen_of_a_stopped_agent_is_quiet_when_its_command_is_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.engine.sessions[0].provider = dux_core::model::ProviderKind::new("here");
    app.selected_left = 1;
    let text = screen(&render_at(&mut app, 160, 50));
    assert!(
        app.welcome_logo.visible,
        "the logo screen is not shown:\n{text}"
    );
    assert!(
        !text.contains("not installed or was not detected"),
        "{text}"
    );
}

#[test]
fn a_new_tab_made_without_a_picker_still_starts_and_tells_of_a_missing_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.selected_left = 1;
    app.engine.config.providers.commands.shift_remove("here");
    let tabs = app.engine.agent_tabs.len();
    app.open_new_tab_provider_prompt().expect("open the tab");

    assert!(
        matches!(app.prompt, PromptState::None),
        "no picker is shown"
    );
    assert_eq!(app.engine.agent_tabs.len(), tabs + 1, "the tab is created");
    let status = app.status.text();
    assert!(status.contains("dux-no-such-provider-cli"), "{status}");
    assert!(
        status.contains("not installed or was not detected"),
        "{status}"
    );
}

#[test]
fn a_new_tab_made_without_a_picker_says_nothing_of_a_command_that_is_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_that_has_looked(dir.path());
    app.selected_left = 1;
    app.engine.config.providers.commands.shift_remove("gone");
    app.open_new_tab_provider_prompt().expect("open the tab");

    assert!(
        !app.status
            .text()
            .contains("not installed or was not detected"),
        "{}",
        app.status.text()
    );
}

#[test]
fn a_cli_too_old_to_track_has_no_warning_in_a_picker_and_none_when_a_tab_is_added() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_too_old_provider(dir.path());
    app.open_change_default_provider_prompt();
    let text = screen(&render_at(&mut app, 160, 30));
    let row = row_of(&text, "old");
    assert!(!row.contains('\u{26A0}'), "{row}");
    assert!(
        !row.contains("too old") && !row.contains("not found"),
        "{row}"
    );

    app.selected_left = 1;
    app.open_new_tab_provider_prompt().expect("open the tab");
    let status = app.status.text();
    assert!(!status.contains("older than"), "{status}");
    assert!(!status.contains("not installed"), "{status}");
}

#[test]
fn the_cards_of_a_stopped_tab_carry_the_too_old_note_quietly() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_too_old_provider(dir.path());
    app.engine.sessions[0].provider = dux_core::model::ProviderKind::new("old");
    let backend = ratatui::backend::TestBackend::new(110, 28);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    terminal
        .draw(|frame| {
            let area = frame.area();
            app.render_short_agent_card(frame, area);
        })
        .expect("render");
    let card = screen(terminal.backend().buffer());
    assert!(card.contains("Claude 2.1.300"), "{card}");
    assert!(!card.contains('\u{26A0}'), "{card}");
    assert_not_warning_coloured(&app, terminal.backend().buffer(), "Claude 2.1.300");

    app.selected_left = 1;
    let logo_buffer = render_at(&mut app, 160, 50);
    let logo = screen(&logo_buffer);
    assert!(app.welcome_logo.visible, "{logo}");
    assert!(logo.contains("Claude 2.1.300"), "{logo}");
    assert!(!logo.contains("not installed"), "{logo}");
    assert_not_warning_coloured(&app, &logo_buffer, "Claude 2.1.300");
}

/// Fail when the text `needle` is drawn in the warning colour, or is not drawn.
fn assert_not_warning_coloured(app: &App, buffer: &ratatui::buffer::Buffer, needle: &str) {
    let symbols: Vec<char> = needle.chars().collect();
    let area = buffer.area;
    let cell_at = |x: u16, y: u16| buffer[(x, y)].clone();
    let start = (area.y..area.y + area.height).find_map(|y| {
        (area.x..area.x + area.width).find_map(|x| {
            let fits = x + u16::try_from(symbols.len()).unwrap_or(u16::MAX) <= area.x + area.width
                && symbols.iter().enumerate().all(|(i, symbol)| {
                    cell_at(x + u16::try_from(i).unwrap_or(0), y).symbol() == symbol.to_string()
                });
            fits.then_some((x, y))
        })
    });
    let (x, y) = start.unwrap_or_else(|| panic!("{needle:?} is not drawn:\n{}", screen(buffer)));
    assert_ne!(
        app.theme.warning_fg, app.theme.hint_dim_desc_fg,
        "the theme must tell the two colours apart for this test"
    );
    assert_ne!(
        cell_at(x, y).fg,
        app.theme.warning_fg,
        "the too-old note is drawn in the warning colour"
    );
}

/// An app whose provider `old` runs a Claude of a version too old to track, with
/// the engine's look at it already applied.
fn app_with_a_too_old_provider(dir: &std::path::Path) -> App {
    let claude = dir.join("claude");
    dux_core::conversation::test_scripts::write(&claude, "echo '2.1.300 (Claude Code)'\n");
    let mut app = test_app(default_bindings());
    app.engine.config.providers.commands.clear();
    app.engine.config.providers.commands.insert(
        "old".to_string(),
        dux_core::config::ProviderCommandConfig {
            command: claude.to_string_lossy().into_owned(),
            ..Default::default()
        },
    );
    app.engine.spawn_provider_command_check();
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.engine.provider_tracking_note("old").is_none() {
        assert!(Instant::now() < deadline, "the look never reported");
        if !app.drain_one_worker_event() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    app
}
