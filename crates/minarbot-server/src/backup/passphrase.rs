//! Reads a restore's passphrase from standard input, never from the command
//! line, where other users of the computer could see it. At a terminal it asks
//! without echoing what is typed.

use rustix::termios::{tcgetattr, tcsetattr, LocalModes, OptionalActions};
use std::io::{self, IsTerminal, Read, Write};
use zeroize::Zeroizing;

const LIMIT: u64 = 4096;

fn line(input: &mut impl Read) -> io::Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new(Vec::new());
    input.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "The passphrase is too long.",
        ));
    }
    let end = bytes
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(bytes.len());
    let mut text = Zeroizing::new(String::from_utf8(bytes[..end].to_vec()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "The passphrase is not valid text.",
        )
    })?);
    if text.ends_with('\r') {
        text.pop();
    }
    Ok(text)
}

pub fn read() -> crate::db::Result<Zeroizing<String>> {
    let stdin = io::stdin();
    if !stdin.is_terminal() {
        return Ok(line(&mut stdin.lock())?);
    }
    eprint!("Backup passphrase: ");
    io::stderr().flush()?;
    let saved = tcgetattr(&stdin)?;
    let mut quiet = saved.clone();
    quiet.local_modes.remove(LocalModes::ECHO);
    tcsetattr(&stdin, OptionalActions::Flush, &quiet)?;
    let mut typed = Zeroizing::new(String::new());
    let result = stdin.read_line(&mut typed);
    tcsetattr(&stdin, OptionalActions::Flush, &saved)?;
    eprintln!();
    result?;
    let mut reader = typed.as_bytes();
    Ok(line(&mut reader)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_is_the_passphrase() -> io::Result<()> {
        assert_eq!(
            line(&mut &b"correct horse\n"[..])?.as_str(),
            "correct horse"
        );
        assert_eq!(
            line(&mut &b"correct horse\r\nmore"[..])?.as_str(),
            "correct horse"
        );
        assert_eq!(line(&mut &b"no newline"[..])?.as_str(), "no newline");
        assert!(line(&mut &[b'a'; 5000][..]).is_err());
        Ok(())
    }
}
