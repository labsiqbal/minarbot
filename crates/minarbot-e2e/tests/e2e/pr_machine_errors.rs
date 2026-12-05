//! A failed pairing says why the other machine turned it away.

use crate::pr_support::{call, command, send};
use minarbot_testkit::{prelude::*, Servers};

#[tokio::test]
async fn pairing_says_why_the_other_machine_refused() -> Result<()> {
    let root_a = TestRoot::new()?;
    let root_b = TestRoot::new()?;
    let servers = Servers::reserve(2).await?;
    let a = root_a
        .start_in(&servers, ServerConfig::new().real_clock())
        .await?;
    let b = root_b
        .start_in(&servers, ServerConfig::new().real_clock())
        .await?;
    let code = call(&b, "/api/pairing-codes", Some(command()), 200).await?;
    let wrong = if code["code"] == "222222222222" {
        "333333333333"
    } else {
        "222222222222"
    };
    let request = json!({"id": new_id(), "origin": b.origin(), "code": wrong});
    let (status, body) = send(&a, "/api/machines", Some(&request), None, true).await?;
    ensure!(
        status == 400
            && body["error"]
                == "The other machine refused the pairing code. It may be wrong, expired or already used, or this machine is still paired there. Create a new code on the other machine.",
        "wrong code: {status} {body}"
    );
    Ok(())
}
