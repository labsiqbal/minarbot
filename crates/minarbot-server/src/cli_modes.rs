use crate::{
    computer, connectors, db, hub, mcp, platform, restore, restore_cli, script_cli, skill_directory,
};

pub(crate) fn worker_threads() -> usize {
    worker_threads_from(std::env::var("MINARBOT_TOKIO_WORKERS").ok().as_deref())
}

fn worker_threads_from(override_value: Option<&str>) -> usize {
    override_value
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| (1..=64).contains(&n))
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get().clamp(4, 8)))
}

pub(crate) fn try_sync_subcommand() -> Option<db::Result<()>> {
    match std::env::args().nth(1).as_deref()? {
        cmd if cmd == mcp::guide_infra::ASKPASS_COMMAND => Some(mcp::guide_infra::askpass()),
        crate::shared_data_worker::ARGUMENT => Some(crate::shared_data_worker::run()),
        crate::process_guard::ARGUMENT => {
            crate::process_guard::run(&std::env::args_os().skip(2).collect::<Vec<_>>())
        }
        "--version" if std::env::args().len() == 2 => {
            println!("{}", minarbot_launcher::about::current("minarbot-server"));
            Some(Ok(()))
        }
        "codegraph" => Some(mcp::codegraph::codegraph_command(
            &std::env::args().skip(2).collect::<Vec<_>>(),
        )),
        "mail-keyring" => Some(connectors::mail::keyring_command(
            &std::env::args().skip(2).collect::<Vec<_>>(),
        )),
        "skills" => Some((|| {
            match skill_directory::run(&std::env::args().skip(2).collect::<Vec<_>>()) {
                Ok(result) => println!("{}", serde_json::to_string_pretty(&result)?),
                Err(error) => {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
            }
            Ok(())
        })()),
        "--restore-read-only" => Some((|| {
            let [source, target]: [std::ffi::OsString; 2] = std::env::args_os()
                .skip(2)
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| "Use --restore-read-only BACKUP NEW_DATABASE.")?;
            println!("{}", restore::read_only(source.as_ref(), target.as_ref())?);
            Ok(())
        })()),
        _ => None,
    }
}

pub(crate) async fn try_async_subcommand() -> Option<db::Result<()>> {
    match std::env::args().nth(1).as_deref()? {
        "--desktop-supervisor" => Some(if !platform::LINUX_SANDBOX {
            Err(platform::COMPUTER_UNAVAILABLE.into())
        } else {
            computer::desktop_supervisor::run().await
        }),
        crate::harness::sandbox::supervisor::ARGUMENT => Some(if !platform::LINUX_SANDBOX {
            Err("The Linux sandbox supervisor runs only on Linux.".into())
        } else {
            crate::harness::sandbox::supervisor::run().await
        }),
        "--craft-mcp" => Some(computer::craft::supervise().await),
        "--device-host" => Some(if !platform::LINUX_SANDBOX {
            Err(platform::COMPUTER_UNAVAILABLE.into())
        } else {
            computer::devices::host::run().await
        }),
        "--mcp-stdio" => Some(mcp::stdio().await),
        "--hub" => Some(hub::run().await),
        command @ ("script" | "restore") => {
            let args = std::env::args().skip(2).collect::<Vec<_>>();
            let result = if command == "restore" {
                restore_cli::run(&args).await
            } else {
                script_cli::run(&args).await
            };
            println!("{result}");
            std::process::exit(result["exitCode"].as_i64().unwrap_or(1) as i32);
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_threads_respects_bounds_and_defaults() {
        let default = worker_threads_from(None);
        assert!((4..=8).contains(&default));
        assert_eq!(worker_threads_from(Some("6")), 6);
        assert_eq!(worker_threads_from(Some("0")), default);
        assert_eq!(worker_threads_from(Some("999")), default);
        assert_eq!(worker_threads_from(Some("invalid")), default);
    }
}
