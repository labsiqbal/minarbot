use super::*;
use std::time::Duration;

/// Two machines that each answer only when the peer timeout runs out keep the
/// page waiting for one timeout, not two, and their answers keep the order of
/// the machine list.
#[tokio::test(start_paused = true)]
async fn machines_are_asked_at_once_and_answer_in_list_order() -> Result<()> {
    let timeout = Duration::from_secs(10);
    let machines = [json!({"id": "first"}), json!({"id": "second"})];
    let started = tokio::time::Instant::now();
    let answers = statuses(&machines, |machine| async move {
        // The first machine answers last.
        let delay = if machine["id"] == "first" {
            timeout
        } else {
            timeout / 2
        };
        tokio::time::sleep(delay).await;
        json!({"machine": machine["id"]})
    })
    .await;
    assert_eq!(started.elapsed(), timeout);
    assert_eq!(
        answers,
        [json!({"machine": "first"}), json!({"machine": "second"})]
    );
    Ok(())
}
