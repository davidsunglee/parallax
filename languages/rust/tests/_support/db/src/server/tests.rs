use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

use super::{ANSWER_BUDGET, docker, until};

/// Whether a process on the host has `argument` on its command line.
async fn runs_with(argument: &str) -> bool {
    Command::new("pgrep")
        .args(["-f", argument])
        .output()
        .await
        .unwrap()
        .status
        .success()
}

#[tokio::test]
async fn a_docker_command_given_up_unanswered_is_killed() {
    let filter = format!("label=parallax-given-up-{}", std::process::id());
    let endless = ["events", "--filter", &filter];
    let mut unanswered = Box::pin(docker(&endless));
    let waited = timeout(Duration::from_secs(1), &mut unanswered).await;
    assert!(waited.is_err(), "{waited:?}");
    assert!(runs_with(&filter).await);

    drop(unanswered);
    until("the command being gone", ANSWER_BUDGET, async || {
        !runs_with(&filter).await
    })
    .await;
}
