//! Fake Pi (`pi`) CLI and `--mode rpc` stdio peer.
use minarbot_testkit::fake::{self, pi};

fn main() -> std::process::ExitCode {
    fake::main(pi::main)
}
