//! Helpers the tests of several modules share.

/// Run `body` on a thread of its own and wait for it to end, however long that takes: the wait is
/// on the thread, never on the clock. (A panic in `body` is reported here too.)
pub(crate) fn bounded(body: impl FnOnce() + Send + 'static) {
    let finished = std::thread::spawn(body).join();
    assert!(finished.is_ok(), "the test body panicked");
}
