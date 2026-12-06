//! `dux projects env`: a project's environment variables, read from the
//! projects listing and changed one variable at a time by the running dux,
//! which merges each change into the saved set itself.

use serde_json::json;

use super::{AnsweredChange, find_project, projects};
use crate::client::connect::Client;
use crate::client::output::{self, Listing, Row, Shape};
use crate::client::transport::Method;
use crate::client::wait::segment;
use crate::client::{CliError, Exit};
use crate::config_keys::HeldBack;

/// `dux projects env ls <project>`: the variable names, with their values only
/// when `values` is [`HeldBack::Shown`].
///
/// # Errors
///
/// Fails when the dux cannot be reached or refuses, or `query` names no single project.
pub fn project_env_ls(
    client: &Client,
    query: &str,
    values: HeldBack,
    shape: Shape,
) -> Result<String, CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    let rows = crate::config_resources::env("", &project.env, values)
        .into_iter()
        .map(|item| {
            let mut cells = vec![item.name.clone()];
            cells.extend(item.value.clone());
            Row {
                id: item.name.clone(),
                cells,
                json: serde_json::to_value(&item).unwrap_or_default(),
            }
        })
        .collect();
    let headers = if values == HeldBack::Shown {
        vec!["NAME", "VALUE"]
    } else {
        vec!["NAME"]
    };
    Ok(output::render(&Listing { headers, rows }, shape))
}

/// The variable `dux projects env set` changes, found before its value is read.
#[derive(Debug)]
pub struct ProjectVariable {
    project_id: String,
    project_name: String,
    name: String,
}

impl ProjectVariable {
    /// What `dux projects env set` asks before it reads the value; it never
    /// names the value.
    pub fn set_question(&self) -> String {
        format!(
            "Set {} in project {}'s environment",
            self.name, self.project_name
        )
    }

    /// The change that sets the variable to `value`.
    ///
    /// # Errors
    ///
    /// Fails, without repeating the value, when an agent could not start with it.
    pub fn set(&self, value: &str) -> Result<AnsweredChange, CliError> {
        check_project_env_var(&self.name, value).map_err(|error| refused_here(&error))?;
        Ok(AnsweredChange::new(
            self.set_question(),
            Method::Put,
            self.path(),
            Some(json!({ "value": value })),
            format!(
                "Set {} in project {}'s environment (the value is not shown). Agents and \
                 terminals of the project started from now on get it; running ones keep what \
                 they started with.",
                self.name, self.project_name
            ),
        ))
    }

    fn path(&self) -> String {
        format!(
            "/api/v1/projects/{}/env/{}",
            segment(&self.project_id),
            segment(&self.name)
        )
    }
}

/// The variable `name` of project `query`, for `dux projects env set`. A name
/// no agent could start with is refused before anything is sent, unrepeated.
///
/// # Errors
///
/// Fails when `name` is no variable name, the dux cannot be reached or refuses, or `query` names
/// no single project.
pub fn project_env_variable(
    client: &Client,
    query: &str,
    name: &str,
) -> Result<ProjectVariable, CliError> {
    crate::config::check_global_env_var(name, "").map_err(|error| refused_here(&error))?;
    Ok(find_variable(client, query, name)?.0)
}

/// `dux projects env rm <project> <name>`: the change, asked about by name and
/// project, never by value.
///
/// # Errors
///
/// Fails when `name` is no variable name or the project does not set it, the dux cannot be
/// reached or refuses, or `query` names no single project.
pub fn project_env_rm(
    client: &Client,
    query: &str,
    name: &str,
) -> Result<AnsweredChange, CliError> {
    let (variable, set) = find_variable(client, query, name)?;
    if !set {
        // A name that is no variable name may be a value pasted where the name
        // goes, so it is refused unrepeated; one the project sets is removed
        // whatever it is, since only setting a variable checks it.
        crate::config::check_global_env_var(name, "").map_err(|error| refused_here(&error))?;
        return Err(CliError::new(
            Exit::Failed,
            format!(
                "Project {} has no environment variable {name}, so nothing was changed.",
                variable.project_name
            ),
        ));
    }
    Ok(AnsweredChange::new(
        format!(
            "Remove {name} from project {}'s environment",
            variable.project_name
        ),
        Method::Delete,
        variable.path(),
        None,
        format!(
            "Removed {name} from project {}'s environment. Agents and terminals of the project \
             started from now on no longer get the project's value; running ones keep what they \
             started with.",
            variable.project_name
        ),
    ))
}

/// The variable `name` of project `query`, and whether the project sets it.
fn find_variable(
    client: &Client,
    query: &str,
    name: &str,
) -> Result<(ProjectVariable, bool), CliError> {
    let projects = projects(client)?;
    let project = find_project(&projects, query)?;
    Ok((
        ProjectVariable {
            project_id: project.id.clone(),
            project_name: project.name.clone(),
            name: name.to_string(),
        },
        project.env.contains_key(name),
    ))
}

/// Whether project variable `name` may be set to `value`: by the rule of the
/// global environment, and on one line, since the browser's and the terminal
/// UI's editors hold one variable per line. A refusal never quotes the value.
///
/// # Errors
///
/// Fails when the global environment would refuse it or `value` holds a line break.
pub(crate) fn check_project_env_var(name: &str, value: &str) -> anyhow::Result<()> {
    crate::config::check_global_env_var(name, value)?;
    if value.contains(['\n', '\r']) {
        return Err(crate::answer::Refused::invalid(
            Some("env"),
            format!(
                "The value for {name} was not saved: it holds a line break, and a project's \
                 variables are edited one per line. Nothing was changed."
            ),
        )
        .into());
    }
    Ok(())
}

fn refused_here(error: &anyhow::Error) -> CliError {
    CliError::new(Exit::Failed, format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::connect::{Target, connect};
    use crate::client::stated::{Failure, Stated};
    use crate::client::test_server::{BUILD, FakeDux, Reply, Seen, private_dir};

    /// [`crate::client::workspace::perform_answered`] with a wait long enough
    /// for any answer here.
    fn perform_answered(client: &Client, change: &AnsweredChange) -> Result<String, CliError> {
        crate::client::workspace::perform_answered(
            client,
            change,
            std::time::Duration::from_secs(10),
        )
    }

    const PROJECTS: &str = r#"[{"id":"p1","name":"app","path":"/src/app",
        "env":{"API_TOKEN":"s3cret","PORT":"8080","1BAD":"x"}}]"#;

    struct Dux {
        fake: FakeDux,
        client: Client,
        _lock: crate::lockfile::SingleInstanceLock,
        _dir: tempfile::TempDir,
    }

    fn dux(answer: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Dux {
        let dir = private_dir();
        let socket = dir.path().join("dux.sock");
        let fake = FakeDux::unix(&socket, move |seen| match seen.path.as_str() {
            "/api/v1/build" => Reply::json(200, BUILD),
            "/api/v1/projects" => Reply::json(200, PROJECTS),
            _ => answer(seen),
        });
        let lock_path = dir.path().join("dux.lock");
        let lock = crate::lockfile::SingleInstanceLock::acquire(&lock_path).unwrap();
        std::fs::write(
            &lock_path,
            format!(
                "{}\ncontrol-socket={}\n",
                std::process::id(),
                socket.display()
            ),
        )
        .unwrap();
        let client = connect(&Target::Local, &lock_path).unwrap();
        Dux {
            fake,
            client,
            _lock: lock,
            _dir: dir,
        }
    }

    fn changes(dux: &Dux) -> Vec<Seen> {
        dux.fake
            .seen()
            .into_iter()
            .filter(|seen| seen.method != "GET")
            .collect()
    }

    #[test]
    fn ls_names_the_variables_and_prints_values_only_with_show() {
        let dux = dux(|_| Reply::json(404, "{}"));
        let names = project_env_ls(&dux.client, "app", HeldBack::Masked, Shape::Table).unwrap();
        assert!(
            names.contains("API_TOKEN") && names.contains("PORT"),
            "{names}"
        );
        assert!(
            !names.contains("s3cret") && !names.contains("8080"),
            "{names}"
        );

        let shown = project_env_ls(&dux.client, "app", HeldBack::Shown, Shape::Table).unwrap();
        assert!(
            shown.contains("s3cret") && shown.contains("8080"),
            "{shown}"
        );
    }

    #[test]
    fn set_and_rm_send_one_variable_and_never_print_the_value() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("PUT" | "DELETE", "/api/v1/projects/p1/env/API_TOKEN") => Reply::json(200, ""),
            _ => Reply::json(404, "{}"),
        });
        let variable = project_env_variable(&dux.client, "app", "API_TOKEN").unwrap();
        assert_eq!(
            variable.set_question(),
            "Set API_TOKEN in project app's environment"
        );
        let set = variable.set("n3w-secret").unwrap();
        let printed = perform_answered(&dux.client, &set).unwrap();
        assert_eq!(
            printed,
            "Set API_TOKEN in project app's environment (the value is not shown). Agents and \
             terminals of the project started from now on get it; running ones keep what they \
             started with.\n"
        );

        let rm = project_env_rm(&dux.client, "app", "API_TOKEN").unwrap();
        assert_eq!(
            rm.question,
            "Remove API_TOKEN from project app's environment"
        );
        assert!(
            perform_answered(&dux.client, &rm)
                .unwrap()
                .starts_with("Removed API_TOKEN from project app's environment.")
        );

        let requests = changes(&dux);
        assert_eq!(
            requests
                .iter()
                .map(|seen| (seen.method.as_str(), seen.path.as_str(), seen.body.as_str()))
                .collect::<Vec<_>>(),
            [
                (
                    "PUT",
                    "/api/v1/projects/p1/env/API_TOKEN",
                    r#"{"value":"n3w-secret"}"#
                ),
                ("DELETE", "/api/v1/projects/p1/env/API_TOKEN", ""),
            ]
        );
    }

    #[test]
    fn a_name_or_value_no_agent_could_start_with_is_refused_unsent_and_unrepeated() {
        let dux = dux(|_| Reply::json(200, ""));
        for refused in [
            project_env_variable(&dux.client, "app", "ghp_pasted-token").unwrap_err(),
            project_env_rm(&dux.client, "app", "ghp_pasted-token").unwrap_err(),
            project_env_variable(&dux.client, "app", "API_TOKEN")
                .unwrap()
                .set("ghp_${unclosed")
                .unwrap_err(),
            project_env_variable(&dux.client, "app", "API_TOKEN")
                .unwrap()
                .set("ghp_first-line\nghp_second")
                .unwrap_err(),
            project_env_variable(&dux.client, "app", "API_TOKEN")
                .unwrap()
                .set("ghp_first-line\r")
                .unwrap_err(),
        ] {
            assert_eq!(refused.exit, Exit::Failed);
            assert!(refused.message.contains("not"), "{}", refused.message);
            assert!(!refused.message.contains("ghp_"), "{}", refused.message);
        }
        assert_eq!(changes(&dux).len(), 0, "{:?}", changes(&dux));
    }

    /// Only setting checks the name: a variable saved with a name no agent
    /// accepts (from config.toml) can still be removed.
    #[test]
    fn a_saved_variable_with_an_invalid_name_can_be_removed() {
        let dux = dux(|seen| match (seen.method.as_str(), seen.path.as_str()) {
            ("DELETE", "/api/v1/projects/p1/env/1BAD") => Reply::json(200, ""),
            _ => Reply::json(404, "{}"),
        });
        let rm = project_env_rm(&dux.client, "app", "1BAD").unwrap();
        assert_eq!(rm.question, "Remove 1BAD from project app's environment");
        assert!(
            perform_answered(&dux.client, &rm)
                .unwrap()
                .starts_with("Removed 1BAD from project app's environment.")
        );
        assert!(project_env_variable(&dux.client, "app", "1BAD").is_err());
    }

    #[test]
    fn removing_a_variable_the_project_does_not_set_changes_nothing() {
        let dux = dux(|_| Reply::json(200, ""));
        let refused = project_env_rm(&dux.client, "app", "MISSING").unwrap_err();
        assert_eq!(refused.exit, Exit::Failed);
        assert_eq!(
            refused.message,
            "Project app has no environment variable MISSING, so nothing was changed."
        );
        assert_eq!(changes(&dux).len(), 0, "{:?}", changes(&dux));
    }

    /// What the dux states decides the outcome: a save it never answered about
    /// is unknown, never a success or a plain failure.
    #[test]
    fn a_save_the_dux_never_answered_about_is_unknown() {
        let dux = dux(|seen| match seen.method.as_str() {
            "PUT" => Reply::with_headers(
                503,
                &Stated {
                    failure: Failure::NoAnswer,
                    field: Some("env".to_string()),
                    done: Vec::new(),
                    not_tried: Vec::new(),
                }
                .headers(),
                "The server stopped answering.",
            ),
            _ => Reply::json(404, "{}"),
        });
        let set = project_env_variable(&dux.client, "app", "PORT")
            .unwrap()
            .set("9090")
            .unwrap();
        let unknown = perform_answered(&dux.client, &set).unwrap_err();
        assert_eq!(unknown.exit, Exit::Unknown);
        assert_eq!(
            unknown.message,
            "This machine's dux stopped answering before it said whether the environment was \
             changed, so it may or may not have been.\nCheck what is set now before running the \
             command again."
        );
    }
}
