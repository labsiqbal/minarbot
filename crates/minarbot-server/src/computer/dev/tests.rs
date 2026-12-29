use super::*;
use crate::{
    computer::{
        desktop::tests::{viewer_state, Scratch, FIRST, SECOND},
        runtime::Runtime,
        setup::Backend,
    },
    db::Result as TestResult,
};

mod container;

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires a local container runtime and image; run scripts/test-computer-image.sh"]
async fn dev_computer_develops_and_stays_isolated() -> TestResult<()> {
    container::exercise(std::env::var("MINARBOT_TEST_DEV_COMPUTER_IMAGE")?).await
}

const ALPHA: &str = "a0000000-0000-4000-8000-000000000001";
const BETA: &str = "b0000000-0000-4000-8000-000000000001";
const ALPHA_TURN: &str = "a0000000-0000-4000-8000-000000000002";
const BETA_TURN: &str = "b0000000-0000-4000-8000-000000000002";
const ALPHA_TOKEN: &str = "github_pat_alphaSynthetic0123456789";
const BETA_TOKEN: &str = "github_pat_betaSynthetic9876543210";

fn check<T>(result: Result<T>) -> TestResult<T> {
    result.map_err(|error| format!("{error:?}").into())
}

fn sql(state: &AppState, sql: &str) -> TestResult<()> {
    let guard = state.database.lock().map_err(|_| "database lock")?;
    guard.connection.execute_batch(sql)?;
    Ok(())
}

/// Two projects of the first agent, each with a token and a running task.
fn state(scratch: &Scratch, backend: Backend) -> TestResult<AppState> {
    let manager = scratch.manager(Path::new("/bin/false"), 2)?;
    if let Backend::Container { image, .. } = &backend {
        manager.dev.image.set(image::Phase::Ready(image.clone()));
    }
    manager.setup.set_backend(backend);
    let state = viewer_state(scratch, manager)?;
    sql(
        &state,
        &format!(
            "INSERT INTO agents(id,name,model,instructions) VALUES('{SECOND}','Other','','');
             INSERT INTO agent_computers VALUES('{SECOND}',1,1);"
        ),
    )?;
    for (project, name, turn, token) in [
        (ALPHA, "Alpha", ALPHA_TURN, ALPHA_TOKEN),
        (BETA, "Beta", BETA_TURN, BETA_TOKEN),
    ] {
        let folder = scratch.0.join(name);
        fs::create_dir(&folder)?;
        fs::write(folder.join("owner-file"), "owner")?;
        sql(
            &state,
            &format!(
                "INSERT INTO threads(id,agent,name) VALUES('t-{name}','{FIRST}','{name}');
                 INSERT INTO local_projects(id,name,description,created,updated,channel) VALUES('{project}','{name}','',0,0,'');
                 INSERT INTO local_project_folders VALUES('{project}','{folder}');
                 INSERT INTO local_project_members VALUES('{project}','{FIRST}',1);
                 INSERT INTO local_project_threads VALUES('t-{name}','{project}','{folder}');
                 INSERT INTO project_environment_settings VALUES('{project}',1,1);
                 INSERT INTO turns(id,agent,text,status,created,thread) VALUES('{turn}','{FIRST}','','running','','t-{name}');",
                folder = folder.display()
            ),
        )?;
        check(crate::mcp::client::key(&state, true, "project-env-key"))?;
        let sealed = check(crate::mcp::client::encrypt_with(
            &state,
            token,
            &format!("{project}:GITHUB_TOKEN"),
            "project-env-key",
        ))?;
        sql(
            &state,
            &format!(
                "INSERT INTO project_environment VALUES('{project}','GITHUB_TOKEN','{sealed}',1);
                 INSERT INTO project_environment_redactions VALUES('{project}','GITHUB_TOKEN','{sealed}');
                 INSERT INTO project_development VALUES('{project}',lower('team/{name}'),'main',1,1,'topic/,fix/',1,1);"
            ),
        )?;
    }
    {
        let guard = state.database.lock().map_err(|_| "database lock")?;
        state.computer.load_browser_profiles(&guard.connection)?;
    }
    Ok(state)
}

fn call(name: &str, args: &Value) -> Value {
    json!({"id":uuid::Uuid::new_v4().to_string(),"type":"function","function":{"name":name,"arguments":args.to_string()}})
}

/// A container runtime that starts and records how, without a container.
fn fake(scratch: &Scratch) -> TestResult<Backend> {
    let runtime = scratch.script(
        r#"
shift # --remote=false
case "$1" in
    ps) exit 0 ;;
    run)
        printf '%s\n' "$@" > container-args
        IFS= read -r environment || exit 1
        printf '%s' "$environment" > container-environment
        echo started >> starts
        echo ready
        while IFS= read -r line; do :; done
        ;;
    *) exit 1 ;;
esac
"#,
    )?;
    Ok(Backend::Container {
        runtime: Runtime::Podman(runtime),
        image: "fixture".into(),
    })
}

#[tokio::test]
async fn a_session_gets_its_own_storage_and_nothing_of_the_owner() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, fake(&scratch)?)?;
    let shot = call("computer_screenshot", &json!({}));
    check(prepare(&state, FIRST, ALPHA_TURN, &shot).await)?;

    let args = fs::read_to_string(scratch.0.join("container-args"))?;
    let agent = state.computer.root.join(FIRST).join("projects").join(ALPHA);
    let volumes = args
        .lines()
        .zip(args.lines().skip(1))
        .filter(|(flag, _)| *flag == "--volume")
        .map(|(_, volume)| volume)
        .collect::<Vec<_>>();
    assert_eq!(volumes.len(), 4, "{volumes:?}");
    assert_eq!(
        volumes[0],
        format!("{}:/home/desktop:Z", agent.join("dev").display())
    );
    assert_eq!(
        volumes[1],
        format!(
            "{}:/home/desktop/chrome:Z",
            agent.join("dev-chrome").display()
        )
    );
    assert!(volumes[3].contains("/d-") && volumes[3].ends_with(":/run/minarbot-proxy:ro,z"));
    for flag in [
        "--network=none",
        "--read-only",
        "--cap-drop=ALL",
        "--security-opt=no-new-privileges",
        "--pids-limit=4096",
    ] {
        assert!(args.lines().any(|arg| arg == flag), "{flag}");
    }
    assert!(args.contains("--memory=") && args.contains("--cpus="));
    assert!(!args.contains("privileged") && !args.contains("docker.sock"));
    // Not even the Environment the owner exposed to Computer enters it.
    assert_eq!(
        fs::read_to_string(scratch.0.join("container-environment"))?,
        "{}"
    );
    {
        let guard = state.database.lock().map_err(|_| "database lock")?;
        let values = check(environment::computer_values(
            &state,
            &guard.connection,
            ALPHA_TURN,
            FIRST,
        ))?;
        assert!(values.is_empty());
    }

    // Finishing a second task in A does not release its first task's session.
    let second = uuid::Uuid::new_v4().to_string();
    sql(&state, &format!("INSERT INTO turns(id,agent,text,status,created,thread) VALUES('{second}','{FIRST}','','running','','t-Alpha')"))?;
    check(prepare(&state, FIRST, &second, &shot).await)?;
    sql(
        &state,
        &format!("UPDATE turns SET status='done' WHERE id='{second}'"),
    )?;
    let refused = prepare(&state, FIRST, BETA_TURN, &shot).await;
    assert_eq!(refused.err().map(|error| error.status), Some(409));
    sql(
        &state,
        &format!("UPDATE turns SET status='done' WHERE id='{ALPHA_TURN}'"),
    )?;
    check(prepare(&state, FIRST, BETA_TURN, &shot).await)?;
    let beta = fs::read_to_string(scratch.0.join("container-args"))?;
    assert!(!beta.contains(ALPHA));
    for folder in ["dev", "dev-chrome", "x11"] {
        let path = state
            .computer
            .root
            .join(FIRST)
            .join("projects")
            .join(BETA)
            .join(folder);
        assert!(
            beta.contains(path.to_str().ok_or("path")?),
            "{folder} must follow the active project"
        );
    }
    check(prepare(&state, FIRST, BETA_TURN, &shot).await)?;
    assert_eq!(
        fs::read_to_string(scratch.0.join("starts"))?
            .lines()
            .count(),
        2
    );

    for name in [
        "computer_fill_secret",
        "computer_request_secret",
        "computer_list_vault",
    ] {
        let refused = prepare(&state, FIRST, BETA_TURN, &call(name, &json!({}))).await;
        assert_eq!(refused.err().map(|error| error.status), Some(409), "{name}");
    }
    state.computer.close().await;
    Ok(())
}

#[tokio::test]
async fn a_token_in_a_command_is_refused_and_not_recorded() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, fake(&scratch)?)?;
    let args = json!({"command":format!("git clone https://x:{BETA_TOKEN}@github.com/a/b")});
    let call = call("computer_shell", &args);
    let turn = json!({"id":ALPHA_TURN,"agent":FIRST});
    let refused = shell::run(&state, &turn, &call, &args).await;
    assert_eq!(refused.err().map(|error| error.status), Some(400));
    let guard = state.database.lock().map_err(|_| "database lock")?;
    let recorded: String =
        guard
            .connection
            .query_row("SELECT call||result FROM flow_tool_calls", [], |row| {
                row.get(0)
            })?;
    assert!(recorded.contains("[REDACTED]") && !recorded.contains(BETA_TOKEN));
    Ok(())
}

#[test]
fn a_repository_token_never_enters_the_agent_environment() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, Backend::Host)?;
    for write in [0, 1] {
        sql(
            &state,
            &format!("UPDATE local_project_members SET write={write}"),
        )?;
        let guard = state.database.lock().map_err(|_| "database lock")?;
        let env = check(environment::values(
            &state,
            &guard.connection,
            ALPHA_TURN,
            FIRST,
        ))?;
        assert!(
            !env.contains_key("GITHUB_TOKEN"),
            "Git login exposed to the engine"
        );
    }
    Ok(())
}

#[test]
fn a_token_serves_only_a_running_task_of_its_own_project() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, Backend::Host)?;
    let forge = |host: &str| git::FORGES.iter().find(|forge| forge.host == host);
    let github = forge("github.com").ok_or("github")?;
    let gitlab = forge("gitlab.com").ok_or("gitlab")?;
    let ask = |agent: &str, project: &str, forge: &git::Forge, push: bool| {
        let guard = state.database.lock().map_err(|_| Failure::storage())?;
        let repo = if project == ALPHA {
            "team/alpha"
        } else {
            "team/beta"
        };
        credential(&state, &guard.connection, agent, project, forge, repo, push)
            .map(|grant| grant.map(|g| g.token))
    };
    let token = |project: &str| check(ask(FIRST, project, github, true));
    assert_eq!(token(ALPHA)?.as_deref(), Some(ALPHA_TOKEN));
    assert_eq!(token(BETA)?.as_deref(), Some(BETA_TOKEN));
    // A GitHub token never goes to another host.
    assert_eq!(check(ask(FIRST, ALPHA, gitlab, false))?, None);
    // Another agent, though it has a Computer too, gets nothing.
    assert!(ask(SECOND, ALPHA, github, false).is_err());

    sql(
        &state,
        &format!("UPDATE turns SET status='done' WHERE id='{BETA_TURN}'"),
    )?;
    assert!(ask(FIRST, BETA, github, false).is_err());
    assert_eq!(token(ALPHA)?.as_deref(), Some(ALPHA_TOKEN));

    sql(&state, "UPDATE local_project_members SET write=0")?;
    assert!(ask(FIRST, ALPHA, github, true).is_err());
    assert!(check(ask(FIRST, ALPHA, github, false))?.is_some());
    sql(
        &state,
        "UPDATE project_environment_settings SET expose_computer=0",
    )?;
    assert!(check(ask(FIRST, ALPHA, github, false))?.is_some());
    sql(&state, "UPDATE project_development SET github=0")?;
    assert_eq!(check(ask(FIRST, ALPHA, github, false))?, None);
    sql(&state, "UPDATE local_projects SET archived=1")?;
    assert!(ask(FIRST, ALPHA, github, false).is_err());
    sql(
        &state,
        "UPDATE local_projects SET archived=0; DELETE FROM local_project_members",
    )?;
    assert!(ask(FIRST, ALPHA, github, false).is_err());
    Ok(())
}

const CHAT_TURN: &str = "c0000000-0000-4000-8000-000000000002";

/// A running task of the first agent outside any project.
fn chat(state: &AppState) -> TestResult<()> {
    sql(
        state,
        &format!(
            "INSERT INTO threads(id,agent,name) VALUES('t-chat','{FIRST}','Chat');
             INSERT INTO turns(id,agent,text,status,created,thread) VALUES('{CHAT_TURN}','{FIRST}','','running','','t-chat');"
        ),
    )
}

fn finish(state: &AppState, turn: &str) -> TestResult<()> {
    sql(
        state,
        &format!("UPDATE turns SET status='done' WHERE id='{turn}'"),
    )
}

#[tokio::test]
async fn the_task_decides_the_mode_and_the_two_never_mix() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, fake(&scratch)?)?;
    chat(&state)?;
    let shot = call("computer_screenshot", &json!({}));
    let vault = call("computer_list_vault", &json!({}));
    let status = |result: Result<()>| result.err().map(|error| error.status);
    let develops = || {
        check(state.computer.get(FIRST))?
            .map(|desktop| desktop.develops())
            .ok_or_else(|| "Computer is off".into())
    };
    let running = |developing: bool| -> TestResult<()> {
        let now: TestResult<bool> = develops();
        assert_eq!(now?, developing);
        Ok(())
    };

    // A chat uses the ordinary Computer, with the Vault and without a shell.
    check(prepare(&state, FIRST, CHAT_TURN, &vault).await)?;
    check(state.computer.start(FIRST, 0).await)?;
    running(false)?;
    let args = fs::read_to_string(scratch.0.join("container-args"))?;
    assert!(args.contains("/home:/home/desktop:Z") && !args.contains("--memory"));
    let command = json!({"command":"true"});
    let shell = shell::run(
        &state,
        &json!({"id":CHAT_TURN,"agent":FIRST}),
        &call("computer_shell", &command),
        &command,
    )
    .await;
    assert_eq!(status(shell.map(drop)), Some(403));

    // A project task waits for it, and never closes a page the owner is asked
    // to finish or has taken over.
    assert_eq!(
        status(prepare(&state, FIRST, ALPHA_TURN, &shot).await),
        Some(409)
    );
    sql(
        &state,
        &format!(
            "UPDATE turns SET status='queued',paused=1 WHERE id='{CHAT_TURN}';
             INSERT INTO computer_waits VALUES('{CHAT_TURN}','{FIRST}','call','Sign in','waiting',1);"
        ),
    )?;
    assert_eq!(
        status(prepare(&state, FIRST, ALPHA_TURN, &shot).await),
        Some(409)
    );
    sql(
        &state,
        &format!(
            "UPDATE computer_waits SET state='returned';
             INSERT INTO computer_control VALUES('{FIRST}','user','owner','',1)
             ON CONFLICT(agent) DO UPDATE SET mode='user';"
        ),
    )?;
    assert_eq!(
        status(prepare(&state, FIRST, ALPHA_TURN, &shot).await),
        Some(409)
    );
    running(false)?;
    sql(&state, "UPDATE computer_control SET mode='agent'")?;
    finish(&state, CHAT_TURN)?;
    check(prepare(&state, FIRST, ALPHA_TURN, &shot).await)?;
    running(true)?;

    // Back in a chat, the project's session is gone before the Vault is used.
    finish(&state, ALPHA_TURN)?;
    sql(
        &state,
        &format!("UPDATE turns SET status='running',paused=0 WHERE id='{CHAT_TURN}'"),
    )?;
    check(prepare(&state, FIRST, CHAT_TURN, &vault).await)?;
    assert!(check(state.computer.get(FIRST))?.is_none());

    // The owner opens the ordinary Computer, whatever ran before it stopped.
    finish(&state, CHAT_TURN)?;
    check(prepare(&state, FIRST, BETA_TURN, &shot).await)?;
    running(true)?;
    check(state.computer.stop(FIRST).await)?;
    check(state.computer.start(FIRST, 0).await)?;
    running(false)?;
    state.computer.close().await;
    Ok(())
}

#[test]
fn a_project_with_a_repository_brings_computer_and_its_development_mode() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, fake(&scratch)?)?;
    let enabled = || -> TestResult<bool> {
        let guard = state.database.lock().map_err(|_| "database lock")?;
        Ok(check(control::permission(&state, &guard.connection, SECOND))?["enabled"] == 1)
    };
    let mode = |turn: &str| -> TestResult<bool> {
        let guard = state.database.lock().map_err(|_| "database lock")?;
        Ok(check(project(&state, &guard.connection, turn, FIRST))?.is_some())
    };
    // The owner never decided about the second agent.
    sql(
        &state,
        &format!("DELETE FROM agent_computers WHERE agent='{SECOND}'"),
    )?;
    assert!(!enabled()?);
    sql(
        &state,
        &format!("INSERT INTO local_project_members VALUES('{ALPHA}','{SECOND}',0)"),
    )?;
    assert!(enabled()?);
    // Their decision wins over the project's.
    sql(
        &state,
        &format!("INSERT INTO agent_computers VALUES('{SECOND}',0,1)"),
    )?;
    assert!(!enabled()?);
    sql(&state, "DELETE FROM agent_computers")?;

    // Without a repository there is nothing to develop, unless the project
    // shares a GitLab login or the agent developed before projects decided.
    assert!(mode(ALPHA_TURN)?);
    sql(&state, "UPDATE project_development SET repo='',github=0")?;
    assert!(!mode(ALPHA_TURN)? && !enabled()?);
    sql(
        &state,
        &format!("INSERT INTO project_environment VALUES('{ALPHA}','GITLAB_TOKEN','',1)"),
    )?;
    assert!(mode(ALPHA_TURN)? && !mode(BETA_TURN)?);
    sql(
        &state,
        "UPDATE project_environment_settings SET expose_computer=0",
    )?;
    assert!(!mode(ALPHA_TURN)?);
    chat(&state)?;
    sql(
        &state,
        &format!("INSERT INTO computer_dev VALUES('{FIRST}')"),
    )?;
    assert!(mode(ALPHA_TURN)? && mode(BETA_TURN)? && !mode(CHAT_TURN)?);

    // Only a container can develop. Others keep the ordinary Computer.
    state.computer.setup.set_backend(Backend::Host);
    assert!(!mode(ALPHA_TURN)?);
    Ok(())
}

#[tokio::test]
async fn the_owner_deletes_its_storage() -> TestResult<()> {
    let scratch = Scratch::new()?;
    let state = state(&scratch, fake(&scratch)?)?;
    let id = || uuid::Uuid::new_v4().to_string();
    let revision = |state: &AppState| -> TestResult<Value> {
        let guard = state.database.lock().map_err(|_| "database lock")?;
        Ok(check(control::permission(state, &guard.connection, FIRST))?["revision"].clone())
    };
    let set = |body: Value| {
        let state = &state;
        async move { configure(state, FIRST, &body).await }
    };
    let shot = call("computer_screenshot", &json!({}));
    check(prepare(&state, FIRST, ALPHA_TURN, &shot).await)?;
    let agent = state.computer.root.join(FIRST);
    let home = agent.join("projects").join(ALPHA).join("dev");
    fs::write(home.join("kept"), "kept")?;
    fs::create_dir_all(agent.join("home"))?;

    let stale = set(json!({"id":id(),"revision":99,"deleteStorage":true,"confirmed":true})).await;
    assert_eq!(stale.err().map(|error| error.status), Some(409));
    let unconfirmed =
        set(json!({"id":id(),"revision":revision(&state)?,"deleteStorage":true})).await;
    assert_eq!(unconfirmed.err().map(|error| error.status), Some(400));
    assert!(home.join("kept").exists());

    let delete =
        json!({"id":id(),"revision":revision(&state)?,"deleteStorage":true,"confirmed":true});
    check(set(delete.clone()).await)?;
    assert!(check(state.computer.get(FIRST))?.is_none());
    assert!(!home.exists() && agent.join("home").exists());
    // A retried request is answered, not repeated.
    fs::create_dir_all(&home)?;
    check(set(delete).await)?;
    assert!(home.exists());
    let status = check(read(&state, FIRST).await)?;
    assert_eq!(status["image"]["state"], "ready");
    state.computer.close().await;
    Ok(())
}
