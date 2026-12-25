use super::*;

/// A leave signals a stream before the host drops the membership and again after, and the
/// signal holds one message, so a stream that reads it late reads that it lagged. That is a
/// leave too, and not a membership revoked behind the mount's back.
#[test]
fn a_leave_signalled_twice_is_still_a_leave() {
    let (sender, mut left) = broadcast::channel(1);
    assert!(!has_left(&mut left), "no signal yet");
    sender.send(()).unwrap();
    sender.send(()).unwrap();
    assert!(has_left(&mut left));
}
