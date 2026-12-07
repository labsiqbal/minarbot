//! Fake Antigravity (`agy`) CLI and ACP stdio peer.
use minarbot_testkit::fake::{self, antigravity};

fn main() -> std::process::ExitCode {
    fake::main(antigravity::main)
}
