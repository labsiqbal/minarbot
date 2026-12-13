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
                == "The other machine refused the pairing code. Check the code on the other machine. If it expired or was already used, show a new one.",
        "wrong code: {status} {body}"
    );
    Ok(())
}

#[tokio::test]
async fn remote_pairing_requires_a_return_address_before_redeeming_a_code() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root.start(ServerConfig::new().real_clock()).await?;
    let request =
        json!({"id": new_id(), "origin":"https://workstation.invalid:4318", "code":"23456789ABCD"});
    for _ in 0..2 {
        let (status, body) = send(&app, "/api/machines", Some(&request), None, true).await?;
        ensure!(
            status == 409
                && body["error"]
                    .as_str()
                    .is_some_and(|m| m.contains("Tailscale HTTPS")),
            "local return address: {status} {body}"
        );
    }
    ensure!(
        crate::pr_support::machines(&app).await?.is_empty(),
        "unexpected pending machine"
    );
    Ok(())
}

#[tokio::test]
async fn remote_code_issuer_rejects_loopback_before_consuming_code() -> Result<()> {
    let root = TestRoot::new()?;
    let app = root
        .start(
            ServerConfig::new()
                .real_clock()
                .option("allowedOrigins", json!(["https://home.example.test:4317"])),
        )
        .await?;
    let code = call(&app, "/api/pairing-codes", Some(command()), 200).await?;
    let mut body = json!({"code":code["code"],"returnPairing":{"id":new_id(),"name":"Laptop","version":"1.0.0","origin":"http://127.0.0.1:4318"}});
    let (status, _) = send(&app, "/api/pairing/redeem", Some(&body), None, false).await?;
    ensure!(
        status == 400,
        "accepted loopback from a remote peer: {status}"
    );
    body["returnPairing"]["origin"] = json!("https://laptop.example.test:4318");
    let (status, _) = send(&app, "/api/pairing/redeem", Some(&body), None, false).await?;
    ensure!(status == 200, "the code could not be reused: {status}");
    Ok(())
}
