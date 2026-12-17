//! Step definitions for queue management scenarios.

use crate::world::MdmaWorld;
use cucumber::{given, then, when};
use mdma_client::{Deck, QueuePlace, SourceName};

#[given(regex = r#"^the queue contains "([^"]*)"$"#)]
async fn queue_contains(world: &mut MdmaWorld, hash: String) {
    world.ensure_env();
    let content_hash = world.library_hash(&hash);
    if let Err(e) = insert(world, QueuePlace::Last, content_hash) {
        world.last_error = Some(e.to_string());
    }
}

/// One entry from the audio source, put at `at` in one `QueueInsert`.
fn insert(
    world: &mut MdmaWorld,
    at: QueuePlace,
    hash: mdma_client::ContentHash,
) -> Result<(), mdma_client::PlaybackClientError> {
    world
        .playback()
        .queue_insert(at, vec![(hash, SourceName::audio())])
}

#[when(regex = r#"^I append "([^"]*)" to the queue$"#)]
async fn append_to_queue(world: &mut MdmaWorld, hash: String) {
    world.ensure_env();
    let content_hash = world.library_hash(&hash);
    match insert(world, QueuePlace::Last, content_hash) {
        Ok(()) => world.last_error = None,
        Err(e) => world.last_error = Some(e.to_string()),
    }
}

/// Send `hash` exactly as given, to see playback refuse a prefix.
#[when(regex = r#"^I append the short hash "([^"]*)" to the queue$"#)]
async fn append_short_hash_to_queue(world: &mut MdmaWorld, hash: String) {
    world.ensure_env();
    match insert(world, QueuePlace::Last, mdma_client::ContentHash::new(hash)) {
        Ok(()) => world.last_error = None,
        Err(e) => world.last_error = Some(e.to_string()),
    }
}

#[when(regex = r#"^I prepend "([^"]*)" to the queue$"#)]
async fn prepend_to_queue(world: &mut MdmaWorld, hash: String) {
    world.ensure_env();
    let content_hash = world.library_hash(&hash);
    match insert(world, QueuePlace::Next { deck: Deck::A }, content_hash) {
        Ok(()) => world.last_error = None,
        Err(e) => world.last_error = Some(e.to_string()),
    }
}

#[when("I clear the queue")]
async fn clear_queue(world: &mut MdmaWorld) {
    world.ensure_env();
    match world.playback().queue_clear() {
        Ok(()) => world.last_error = None,
        Err(e) => world.last_error = Some(e.to_string()),
    }
}

#[when("I list the queue")]
async fn list_queue(world: &mut MdmaWorld) {
    world.ensure_env();
    match world.playback().queue_list() {
        Ok(hashes) => {
            world.last_queue = hashes;
            world.last_error = None;
        }
        Err(e) => world.last_error = Some(e.to_string()),
    }
}

#[then(regex = r"^the queue should contain (\d+) tracks?$")]
async fn queue_should_contain_n(world: &mut MdmaWorld, expected: usize) {
    world.ensure_env();
    let hashes = world.playback().queue_list().expect("failed to list queue");
    assert_eq!(
        hashes.len(),
        expected,
        "Expected {} track(s) in queue, found {}",
        expected,
        hashes.len()
    );
}

#[then("the queue should be empty")]
async fn queue_should_be_empty(world: &mut MdmaWorld) {
    world.ensure_env();
    let hashes = world.playback().queue_list().expect("failed to list queue");
    assert!(
        hashes.is_empty(),
        "Expected empty queue, found {} tracks",
        hashes.len()
    );
}
