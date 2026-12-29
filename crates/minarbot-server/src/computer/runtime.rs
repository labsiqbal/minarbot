use super::{error, Result};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::Command;

pub const REPOSITORY: &str = "ghcr.io/labsiqbal/minarbot-computer";
const COMMAND_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Clone, Debug)]
pub(super) enum Runtime {
    Podman(PathBuf),
    Docker {
        binary: PathBuf,
        socket: PathBuf,
        rootless: bool,
    },
}

pub(super) fn program(names: &[&str]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    names
        .iter()
        .map(|name| Path::new("/usr/bin").join(name))
        .find(|path| {
            path.metadata()
                .is_ok_and(|stat| stat.is_file() && stat.permissions().mode() & 0o111 != 0)
        })
}

async fn output(mut command: Command, args: &[&str]) -> Option<String> {
    let output = tokio::time::timeout(
        COMMAND_TIMEOUT,
        command
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

impl Runtime {
    fn command(&self) -> Command {
        let mut command = match self {
            Self::Podman(binary) => {
                let mut command = Command::new(binary);
                command.arg("--remote=false");
                command
            }
            Self::Docker { binary, socket, .. } => {
                let mut command = Command::new(binary);
                command
                    .arg("--host")
                    .arg(format!("unix://{}", socket.display()))
                    .env_remove("DOCKER_CONTEXT");
                command
            }
        };
        command.kill_on_drop(true);
        command
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Podman(_) => "Podman",
            Self::Docker { .. } => "Docker",
        }
    }

    pub async fn podman() -> Option<Self> {
        let runtime = Self::Podman(program(&["podman"])?);
        (output(
            runtime.command(),
            &["info", "--format", "{{.Host.Security.Rootless}}"],
        )
        .await
        .as_deref()
            == Some("true"))
        .then_some(runtime)
    }

    pub async fn detect() -> Option<Self> {
        if let Some(podman) = Self::podman().await {
            return Some(podman);
        }
        let binary = program(&["docker"])?;
        let rootless_socket = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .map(|path| path.join("docker.sock"));
        for socket in rootless_socket
            .into_iter()
            .chain([PathBuf::from("/var/run/docker.sock")])
        {
            use std::os::unix::fs::FileTypeExt;
            if !socket.is_absolute()
                || !socket
                    .metadata()
                    .is_ok_and(|stat| stat.file_type().is_socket())
            {
                continue;
            }
            let mut runtime = Self::Docker {
                binary: binary.clone(),
                socket,
                rootless: false,
            };
            if let Some(info) = output(
                runtime.command(),
                &["info", "--format", "{{json .SecurityOptions}}"],
            )
            .await
            {
                if let Self::Docker { rootless, .. } = &mut runtime {
                    *rootless = info.contains("name=rootless");
                }
                return Some(runtime);
            }
        }
        None
    }

    pub async fn has_image(&self, image: &str) -> bool {
        output(
            self.command(),
            &[
                "image",
                "inspect",
                "--format",
                "{{json .RepoDigests}}",
                image,
            ],
        )
        .await
        .and_then(|output| serde_json::from_str::<Vec<String>>(&output).ok())
        .is_some_and(|digests| digests.iter().any(|digest| digest == image))
    }

    pub async fn pull(&self, image: &str) -> Result<()> {
        let status = tokio::time::timeout(
            Duration::from_secs(30 * 60),
            self.command()
                .args(["pull", image])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await;
        if !status.is_ok_and(|status| status.is_ok_and(|status| status.success())) {
            return Err(error(
                503,
                format!("{} could not download the Computer image.", self.label()),
            ));
        }
        if !self.has_image(image).await {
            return Err(error(
                503,
                "Downloaded Computer image failed digest verification.",
            ));
        }
        Ok(())
    }

    pub async fn has_tag(&self, tag: &str) -> bool {
        let args = ["image", "inspect", "--format", "{{.Id}}", tag];
        output(self.command(), &args).await.is_some()
    }

    /// Builds `tag` from the folder `context`, on top of the image `base`.
    pub async fn build(&self, tag: &str, base: &str, context: &Path) -> Result<()> {
        let status = tokio::time::timeout(
            Duration::from_secs(60 * 60),
            self.command()
                .args(["build", "--build-arg"])
                .arg(format!("BASE={base}"))
                .args(["--tag", tag, "--file"])
                .arg(context.join("Containerfile"))
                .arg(context)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status(),
        )
        .await;
        if status.is_ok_and(|status| status.is_ok_and(|status| status.success())) {
            return Ok(());
        }
        Err(error(
            503,
            format!(
                "{} could not build the Computer image with development tools. Check the internet connection and free disk space, then try again.",
                self.label()
            ),
        ))
    }

    /// Removes this install's older images in `repository`.
    pub async fn prune(&self, repository: &str, keep: &str) {
        let args = [
            "image",
            "ls",
            "--format",
            "{{.Repository}}:{{.Tag}}",
            repository,
        ];
        let listed = output(self.command(), &args).await.unwrap_or_default();
        for tag in listed.lines().filter(|tag| {
            *tag != keep
                && tag
                    .strip_prefix(repository)
                    .is_some_and(|rest| rest.starts_with(':'))
        }) {
            let _ = output(self.command(), &["image", "rm", tag]).await;
        }
    }

    pub async fn remove(&self, name: &str) -> bool {
        let filter = format!("name=^/?{name}$");
        let list = ["ps", "-aq", "--filter", &filter];
        if output(self.command(), &list)
            .await
            .is_some_and(|ids| ids.is_empty())
            || output(self.command(), &["rm", "-f", name]).await.is_some()
        {
            return true;
        }

        // Automatic removal can already be in progress while the name is
        // still listed. Keep the lease until the runtime confirms it is gone.
        tokio::time::timeout(COMMAND_TIMEOUT, async {
            loop {
                match output(self.command(), &list).await {
                    Some(ids) if ids.is_empty() => return true,
                    Some(_) => tokio::time::sleep(Duration::from_millis(100)).await,
                    None => return false,
                }
            }
        })
        .await
        .unwrap_or(false)
    }

    pub fn launch(
        &self,
        name: &str,
        dir: &Path,
        profile: &Path,
        proxy: &Path,
        mounts: &[super::project_mounts::ProjectMount],
        dev: Option<super::dev::limits::Limits>,
    ) -> Result<Command> {
        let mut command = self.command();
        command.args([
            "run",
            "--rm",
            "-i",
            "--pull=never",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
            "--log-driver=none",
            "--tmpfs",
            "/tmp:rw,exec,mode=1777",
            "--tmpfs",
            "/run:rw,mode=755",
            "--shm-size=256m",
            "--hostname=minarbot-desktop",
            "--name",
            name,
        ]);
        if let Some(limits) = dev {
            limits.apply(&mut command);
        }
        if matches!(self, Self::Podman(_)) {
            command.arg("--userns=keep-id");
        }
        let uid = rustix::process::geteuid().as_raw();
        let gid = rustix::process::getegid().as_raw();
        let user = match self {
            Self::Docker { rootless: true, .. } => "0:0".into(),
            _ => format!("{uid}:{gid}"),
        };
        command.args(["--user", &user]);
        // D-Bus requires a passwd entry. Rootful Docker uses the host UID but
        // does not add its identity to the image as rootless Podman does.
        let passwd = match self {
            Self::Docker {
                rootless: false, ..
            } if uid != 0 => {
                let path = dir.join(".container-passwd");
                let contents = format!(
                    "root:x:0:0:root:/root:/usr/sbin/nologin\nminarbot:x:{uid}:{gid}:Minarbot:/home/desktop:/bin/sh\n"
                );
                minarbot_launcher::files::durable(&path, contents.as_bytes())
                    .map_err(|_| error(503, "Could not prepare Computer container identity."))?;
                Some((path, "/etc/passwd:ro,Z"))
            }
            _ => None,
        };
        let proxy_dir = proxy
            .parent()
            .ok_or_else(|| error(503, "Invalid proxy path."))?;
        for (source, target) in [
            (dir.join(super::dev::home(dev.is_some())), "/home/desktop:Z"),
            (profile.to_owned(), "/home/desktop/chrome:Z"),
            (dir.join("x11"), "/run/minarbot:Z"),
            (proxy_dir.to_owned(), "/run/minarbot-proxy:ro,z"),
        ]
        .into_iter()
        .chain(passwd)
        {
            let path = minarbot_launcher::files::absolute(&source)
                .map_err(|_| error(503, "Invalid desktop mount path."))?;
            let path = path
                .to_str()
                .filter(|path| !path.contains(':'))
                .ok_or_else(|| error(503, "Invalid desktop mount path."))?;
            // SELinux needs private labels on agent mounts and a shared label on the proxy.
            command.args(["--volume", &format!("{path}:{target}")]);
        }
        super::project_mounts::apply_container_mounts(&mut command, mounts)?;
        Ok(command)
    }
}

#[cfg(test)]
#[tokio::test]
async fn removal_waits_for_automatic_cleanup_and_requires_a_live_runtime() -> crate::db::Result<()>
{
    use std::{fs, os::unix::fs::PermissionsExt};

    let dir = tempfile::tempdir()?;
    let cli = dir.path().join("podman");
    fs::write(
        &cli,
        r#"#!/bin/sh
case "$2" in
  ps)
    if [ -e "$0.gone" ]; then exit 0; fi
    if [ -e "$0.removing" ]; then : > "$0.gone"; fi
    echo container-id ;;
  rm)
    echo "$4" >> "$0.removing"
    exit 1 ;;
  *) exit 1 ;;
esac
"#,
    )?;
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700))?;
    let runtime = Runtime::Podman(cli.clone());
    assert!(runtime.remove("desktop").await);
    assert_eq!(
        fs::read_to_string(cli.with_extension("removing"))?,
        "desktop\n"
    );
    fs::remove_file(cli)?;
    assert!(!runtime.remove("desktop").await);
    Ok(())
}
