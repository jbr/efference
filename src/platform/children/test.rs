//! The owned-child registry's invariant: a record leaves only when its owner's
//! wait reports a reap, and `force` signals only records that are still armed.

use super::*;
use crate::platform::spawn::group_alive;
use std::process::Stdio;
use std::time::Duration;

fn sleeper(registry: &Arc<OwnedChildren>, seconds: &str) -> OwnedChild {
    let mut cmd = Command::new("bash");
    cmd.args(["-c", &format!("sleep {seconds}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    registry.spawn(&mut cmd).expect("spawn")
}

#[tokio::test]
async fn a_reap_removes_the_record_before_a_force() {
    let registry = OwnedChildren::new();
    let mut child = sleeper(&registry, "0.05");
    let pgid = child.pgid().expect("a pid");
    assert!(registry.pgids().contains(&pgid));

    let status = child.wait().await.expect("wait");
    assert!(status.success());
    assert!(registry.pgids().is_empty(), "the record left with the reap");

    registry.force();
    assert!(registry.signalled().is_empty());
    assert_eq!(registry.signal_count(), 0, "nothing was signalled");
}

#[tokio::test]
async fn a_completed_wait_is_never_signalled_by_a_later_force() {
    for _ in 0..25 {
        let registry = OwnedChildren::new();
        let mut child = sleeper(&registry, "0");
        child.wait().await.expect("wait");
        registry.force();
        assert_eq!(registry.signal_count(), 0);
    }
}

#[tokio::test]
async fn force_signals_each_group_once() {
    let registry = OwnedChildren::new();
    let mut child = sleeper(&registry, "5");
    let pgid = child.pgid().expect("a pid");

    registry.force();
    assert_eq!(registry.signal_count(), 1);
    assert!(registry.signalled().contains(&pgid));

    let status = child.wait().await.expect("wait");
    assert!(!status.success(), "the group was killed");
    assert!(registry.pgids().is_empty());

    registry.force();
    assert_eq!(
        registry.signal_count(),
        1,
        "a disarmed record is not signalled again"
    );
}

#[tokio::test]
async fn drop_kills_and_reaps_within_the_deadline() {
    let registry = OwnedChildren::new();
    let child = sleeper(&registry, "5");
    let pgid = child.pgid().expect("a pid");

    drop(child);
    tokio::time::timeout(Duration::from_secs(2), registry.wait_empty())
        .await
        .expect("the reaper reaped the group");
    assert!(!group_alive(pgid), "the group is gone");
}

#[tokio::test]
async fn drop_after_force_does_not_signal_twice() {
    let registry = OwnedChildren::new();
    let child = sleeper(&registry, "5");
    let pgid = child.pgid().expect("a pid");
    registry.force();
    assert_eq!(registry.signal_count(), 1);

    drop(child);
    tokio::time::timeout(Duration::from_secs(2), registry.wait_empty())
        .await
        .expect("the reaper reaped the group");
    assert_eq!(registry.signal_count(), 1);
    assert!(!group_alive(pgid));
}

#[tokio::test]
async fn a_kill_handle_signals_without_removing_the_record() {
    let registry = OwnedChildren::new();
    let mut child = sleeper(&registry, "5");
    let pgid = child.pgid().expect("a pid");

    let handle = child.kill_handle().expect("a registry handle");
    handle.kill();
    assert!(registry.signalled().contains(&pgid));
    assert_eq!(registry.signal_count(), 1);
    drop(handle);
    assert!(
        registry.pgids().contains(&pgid),
        "the non-owning handle leaves the record for the owner's wait"
    );

    child.wait().await.expect("wait");
    assert!(registry.pgids().is_empty());
}

#[tokio::test]
async fn force_refuses_further_spawns() {
    let registry = OwnedChildren::new();
    registry.force();
    let mut cmd = Command::new("bash");
    cmd.args(["-c", "true"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0);
    assert!(registry.spawn(&mut cmd).is_err());
}
