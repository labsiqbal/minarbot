use std::sync::mpsc;
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_secs(2);

fn run_with_timeout<T, F>(timeout: Duration, operation: F) -> keyring::Result<T>
where
    T: Send + 'static,
    F: FnOnce() -> keyring::Result<T> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("minarbot-keyring".into())
        .spawn(move || {
            let _ = tx.send(operation());
        })
        .map_err(|err| keyring::Error::PlatformFailure(Box::new(err)))?;
    match rx.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(keyring::Error::PlatformFailure(Box::new(
            std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "system keyring operation timed out",
            ),
        ))),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(keyring::Error::PlatformFailure(
            Box::new(std::io::Error::other("system keyring worker stopped")),
        )),
    }
}

pub fn read(service: &str, name: &str) -> keyring::Result<Option<String>> {
    let service = service.to_owned();
    let name = name.to_owned();
    run_with_timeout(TIMEOUT, move || {
        match keyring::Entry::new(&service, &name)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(error),
        }
    })
}

pub fn write(service: &str, name: &str, value: &str) -> keyring::Result<()> {
    let service = service.to_owned();
    let name = name.to_owned();
    let value = value.to_owned();
    run_with_timeout(TIMEOUT, move || {
        let entry = keyring::Entry::new(&service, &name)?;
        entry.set_password(&value)?;
        match entry.get_password() {
            Ok(secret) if secret == value => Ok(()),
            Ok(_) | Err(keyring::Error::NoEntry) => Err(keyring::Error::NoEntry),
            Err(error) => Err(error),
        }
    })
}

pub fn remove(service: &str, name: &str) -> keyring::Result<()> {
    let service = service.to_owned();
    let name = name.to_owned();
    run_with_timeout(TIMEOUT, move || {
        match keyring::Entry::new(&service, &name)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(error),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn keyring_timeout_returns_fast_when_backend_hangs() -> Result<(), String> {
        let started = Instant::now();
        let result: keyring::Result<Option<String>> =
            run_with_timeout(Duration::from_millis(50), || {
                std::thread::sleep(Duration::from_millis(400));
                Ok(Some("late".into()))
            });
        let elapsed = started.elapsed();
        assert!(
            matches!(result, Err(keyring::Error::PlatformFailure(_))),
            "expected timeout platform failure, got {result:?}"
        );
        assert!(
            elapsed < Duration::from_millis(300),
            "timeout took too long: {elapsed:?}"
        );
        let fast = run_with_timeout(Duration::from_millis(200), || Ok(Some("ok".to_owned())))
            .map_err(|err| err.to_string())?;
        assert_eq!(fast.as_deref(), Some("ok"));
        Ok(())
    }
}
