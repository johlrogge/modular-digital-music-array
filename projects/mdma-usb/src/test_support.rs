//! Helpers the tests of several modules share.

use std::time::Duration;

/// Run `body` on a thread of its own and fail if it has not finished in two minutes: no test
/// blocks without bound. This is a hang guard, never a measure of time. (A panic in `body` ends
/// its thread without the send, so it is reported here too.)
pub(crate) fn bounded(body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        body();
        let _ = tx.send(());
    });
    assert!(
        rx.recv_timeout(Duration::from_secs(120)).is_ok(),
        "the test body panicked or did not finish in two minutes"
    );
}
