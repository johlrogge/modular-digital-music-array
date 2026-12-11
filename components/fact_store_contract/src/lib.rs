//! The `fact-store` contract, stated once (ADR-056 decision 4).
//!
//! `fact-store` owns log identity: which logs exist and the epoch of each. The
//! memory implementation keeps both in memory; the file implementation keeps them
//! on disk exactly as ACID always has. Both must answer the same, so both expand
//! [`fact_store_contract_tests!`] in their own tests.
//!
//! The macro refers to `LogStore`, `FactStorage`, `FactEntry` and `LogName` by name,
//! so the expanding module must have them in scope. It builds every store with
//! `LogStore::temporary()` (the `test-support` feature), which is diskless for the
//! memory implementation and a self-removing directory for the file one.
//!
//! The macro's lines count for this crate's coverage, so this crate's own tests
//! expand it too, over whichever implementation the profile selects.

// The macro's scenarios name chrono through `$crate`, so an expanding crate needs no
// chrono of its own.
#[doc(hidden)]
pub use chrono;

/// Generates one `#[test]` per contract scenario in a module `contract`.
#[macro_export]
macro_rules! fact_store_contract_tests {
    () => {
        mod contract {
            use super::*;

            fn fact(v: &str) -> FactEntry {
                FactEntry {
                    value_json: format!("\"{v}\""),
                    source_json: "\"s\"".to_string(),
                }
            }

            fn recordings() -> LogName {
                LogName::new("recordings").unwrap()
            }

            fn store() -> LogStore {
                LogStore::temporary().unwrap()
            }

            fn open(store: &LogStore, name: &LogName) -> FactStorage {
                store.open_log(name).unwrap().unwrap()
            }

            fn write(storage: &FactStorage, entity: &str, v: &str) {
                storage.write_facts(entity, &[fact(v)]).unwrap();
            }

            #[test]
            fn the_owned_log_always_exists() {
                let store = store();
                assert!(store.log_exists(&LogName::library()));
                assert!(store.open_log(&LogName::library()).unwrap().is_some());
            }

            #[test]
            fn a_named_log_exists_once_created_and_not_before() {
                let store = store();
                assert!(!store.log_exists(&recordings()));
                assert!(store.open_log(&recordings()).unwrap().is_none());
                // Asking creates nothing.
                assert!(!store.log_exists(&recordings()));

                store.create_log(&recordings()).unwrap();
                assert!(store.log_exists(&recordings()));
                assert!(store.open_log(&recordings()).unwrap().is_some());
            }

            #[test]
            fn creating_a_log_twice_keeps_its_epoch_and_facts() {
                let store = store();
                store.create_log(&recordings()).unwrap();
                let first = open(&store, &recordings());
                write(&first, "recording:1", "r");
                let epoch = first.epoch().to_string();

                store.create_log(&recordings()).unwrap();
                let again = open(&store, &recordings());
                assert_eq!(again.epoch(), epoch);
                assert_eq!(again.line_count(), 1);
            }

            #[test]
            fn an_epoch_is_a_128_bit_hex_id() {
                let store = store();
                let epoch = open(&store, &LogName::library()).epoch().to_string();
                assert_eq!(epoch.len(), 32);
                assert!(epoch.chars().all(|c| c.is_ascii_hexdigit()));
            }

            #[test]
            fn an_epoch_is_created_once_and_stable_across_opens_and_writes() {
                let store = store();
                let first = open(&store, &LogName::library());
                let epoch = first.epoch().to_string();
                write(&first, "owned:1", "o");
                assert_eq!(first.epoch(), epoch);
                assert_eq!(open(&store, &LogName::library()).epoch(), epoch);
                assert_eq!(open(&store, &LogName::library()).epoch(), epoch);
            }

            #[test]
            fn epochs_differ_between_logs_and_between_stores() {
                let one = store();
                one.create_log(&recordings()).unwrap();
                let owned = open(&one, &LogName::library()).epoch().to_string();
                let named = open(&one, &recordings()).epoch().to_string();
                assert_ne!(owned, named);

                let other = open(&store(), &LogName::library()).epoch().to_string();
                assert_ne!(owned, other);
            }

            #[test]
            fn a_new_log_is_empty() {
                let store = store();
                store.create_log(&recordings()).unwrap();
                let log = open(&store, &recordings());
                assert_eq!(log.line_count(), 0);
                assert!(log.read_stream(0, 10).unwrap().lines.is_empty());
                assert!(log.read_entity("recording:1").unwrap().is_empty());
            }

            #[test]
            fn appended_facts_are_there_when_the_log_is_opened_again() {
                let store = store();
                let log = open(&store, &LogName::library());
                write(&log, "owned:1", "a");
                write(&log, "owned:2", "b");
                log.retract_facts("owned:1", &[fact("a")]).unwrap();
                let lines = log.read_stream(0, 10).unwrap().lines;
                assert_eq!(lines.len(), 3);

                let reopened = open(&store, &LogName::library());
                assert_eq!(reopened.line_count(), 3);
                assert_eq!(reopened.read_stream(0, 10).unwrap().lines, lines);
                assert_eq!(reopened.read_entity("owned:1").unwrap().len(), 2);
            }

            #[test]
            fn a_stream_is_read_in_pages_from_a_line_offset() {
                let store = store();
                let log = open(&store, &LogName::library());
                for i in 0..5 {
                    write(&log, &format!("owned:{i}"), "v");
                }
                let page = log.read_stream(1, 2).unwrap();
                assert_eq!(page.lines.len(), 2);
                assert!(page.lines[0].contains("owned:1"));
                assert_eq!(page.cursor, "line:3");
                assert!(log.read_stream(5, 2).unwrap().lines.is_empty());
            }

            #[test]
            fn logs_keep_their_facts_apart() {
                let store = store();
                store.create_log(&recordings()).unwrap();
                let owned = open(&store, &LogName::library());
                let named = open(&store, &recordings());
                write(&owned, "owned:1", "o");
                write(&named, "recording:1", "r");
                write(&named, "recording:2", "r");

                assert_eq!(owned.line_count(), 1);
                assert_eq!(named.line_count(), 2);
                assert!(owned.read_entity("recording:1").unwrap().is_empty());
                assert_eq!(named.read_entity("recording:1").unwrap().len(), 1);
                assert!(named.read_entity("owned:1").unwrap().is_empty());
            }

            #[test]
            fn a_fact_that_is_not_json_is_refused_and_nothing_is_written() {
                let store = store();
                let log = open(&store, &LogName::library());
                let bad = FactEntry {
                    value_json: "not json{{".to_string(),
                    source_json: "\"s\"".to_string(),
                };
                assert!(log.write_facts("owned:1", &[bad]).is_err());
                assert_eq!(log.line_count(), 0);
            }

            /// What `read_entity` has always answered: every line of the log whose
            /// entity is `entity`, raw, in log order.
            fn scan(log: &FactStorage, entity: &str) -> Vec<String> {
                log.read_stream(0, usize::MAX)
                    .unwrap()
                    .lines
                    .into_iter()
                    .filter(|line| acid_protocol::is_entity_match(line, entity))
                    .collect()
            }

            fn fixture(log: &FactStorage) -> Vec<String> {
                let entities: Vec<String> = (0..6).map(|i| format!("track:{i}")).collect();
                for round in 0..4 {
                    for (i, entity) in entities.iter().enumerate() {
                        if (i + round) % 3 != 0 {
                            write(log, entity, &format!("v{round}"));
                        }
                    }
                }
                log.retract_facts("track:1", &[fact("v1")]).unwrap();
                log.retract_facts("track:4", &[fact("v2")]).unwrap();
                entities
            }

            #[test]
            fn read_entity_equals_the_scan_for_every_entity() {
                let store = store();
                store.create_log(&recordings()).unwrap();
                for name in [LogName::library(), recordings()] {
                    let log = open(&store, &name);
                    let entities = fixture(&log);
                    for entity in &entities {
                        let lines = log.read_entity(entity).unwrap();
                        assert!(!lines.is_empty(), "{entity} has facts");
                        assert_eq!(lines, scan(&log, entity), "{entity} in {name}");
                    }
                    assert!(log.read_entity("track:none").unwrap().is_empty());
                    // Asking again changes nothing.
                    for entity in &entities {
                        assert_eq!(log.read_entity(entity).unwrap(), scan(&log, entity));
                    }
                }
            }

            #[test]
            fn facts_appended_after_a_read_show_up_in_the_next_read_entity() {
                let store = store();
                let log = open(&store, &LogName::library());
                write(&log, "track:1", "a");
                assert_eq!(log.read_entity("track:1").unwrap().len(), 1);
                assert!(log.read_entity("track:2").unwrap().is_empty());

                write(&log, "track:2", "b");
                write(&log, "track:1", "c");
                log.retract_facts("track:1", &[fact("a")]).unwrap();
                for entity in ["track:1", "track:2"] {
                    assert_eq!(log.read_entity(entity).unwrap(), scan(&log, entity));
                }
                assert_eq!(log.read_entity("track:1").unwrap().len(), 3);
            }

            #[test]
            fn read_entity_does_not_match_a_prefix_or_a_value_mentioning_the_entity() {
                let store = store();
                let log = open(&store, &LogName::library());
                write(&log, "track:1", "track:10");
                write(&log, "track:10", "track:1");
                assert_eq!(log.read_entity("track:1").unwrap().len(), 1);
                assert_eq!(log.read_entity("track:10").unwrap().len(), 1);
                assert_eq!(log.read_entity("track:1").unwrap(), scan(&log, "track:1"));
            }

            fn not_json() -> FactEntry {
                FactEntry {
                    value_json: "not json{{".to_string(),
                    source_json: "\"s\"".to_string(),
                }
            }

            #[test]
            fn a_batch_with_a_bad_fact_after_a_good_one_is_refused_whole() {
                let store = store();
                let log = open(&store, &LogName::library());
                assert!(log
                    .write_facts("owned:1", &[fact("good"), not_json()])
                    .is_err());
                assert_eq!(log.line_count(), 0);
                assert!(log.read_stream(0, 10).unwrap().lines.is_empty());
            }

            // ---- the fact clock (ADR-001 amendment 2026-12-11 (b)) ----------------
            // A batch reads the clock once; stamps never go backwards.

            type Stamp = $crate::chrono::DateTime<$crate::chrono::Utc>;

            fn at(secs: i64) -> Stamp {
                $crate::chrono::DateTime::from_timestamp(secs, 0).unwrap()
            }

            /// A clock that answers `secs` in turn (and the last one forever after).
            fn scripted(secs: &[i64]) -> acid_protocol::Clock {
                let times: Vec<Stamp> = secs.iter().map(|s| at(*s)).collect();
                let next = std::sync::atomic::AtomicUsize::new(0);
                std::sync::Arc::new(move || {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    times[i.min(times.len() - 1)]
                })
            }

            fn stamps(log: &FactStorage) -> Vec<Stamp> {
                log.read_stream(0, usize::MAX)
                    .unwrap()
                    .lines
                    .iter()
                    .map(|line| acid_protocol::line_stamp(line).unwrap())
                    .collect()
            }

            #[test]
            fn a_clock_that_steps_backwards_still_gives_increasing_batch_stamps() {
                // 1970 after 2026 and back: the Pi's clock was set after the first write.
                let store = LogStore::temporary_with_clock(scripted(&[1_000, 600, 600, 5_000, 10]))
                    .unwrap();
                let log = open(&store, &LogName::library());
                write(&log, "e:1", "a");
                write(&log, "e:2", "b");
                log.retract_facts("e:1", &[fact("a")]).unwrap();
                write(&log, "e:3", "c");
                write(&log, "e:4", "d");

                let stamps = stamps(&log);
                assert_eq!(stamps[0], at(1_000));
                assert_eq!(stamps[3], at(5_000));
                for pair in stamps.windows(2) {
                    assert!(pair[0] < pair[1], "{pair:?} must be strictly increasing");
                }
            }

            #[test]
            fn a_batch_shares_one_stamp_and_the_next_batch_has_a_later_one() {
                let store = LogStore::temporary_with_clock(scripted(&[50])).unwrap();
                let log = open(&store, &LogName::library());
                log.write_facts("e:1", &[fact("a"), fact("b"), fact("c")])
                    .unwrap();
                log.retract_facts("e:1", &[fact("a"), fact("b")]).unwrap();

                let stamps = stamps(&log);
                assert_eq!(stamps.len(), 5);
                assert_eq!(stamps[0], at(50));
                assert!(stamps[..3].iter().all(|s| *s == stamps[0]));
                assert!(stamps[3] > stamps[2]);
                assert_eq!(stamps[3], stamps[4]);
            }

            #[test]
            fn a_log_opened_again_continues_from_its_last_stamp() {
                let store = LogStore::temporary_with_clock(scripted(&[900, 100])).unwrap();
                write(&open(&store, &LogName::library()), "e:1", "a");
                // The log is opened again; the clock now says 100, behind the log.
                let again = open(&store, &LogName::library());
                write(&again, "e:2", "b");

                let stamps = stamps(&again);
                assert_eq!(stamps[0], at(900));
                assert!(stamps[1] > stamps[0]);
                assert!(stamps[1] < at(901));
            }

            /// A log that already has a backwards line (the prod log has one: 1970
            /// after 2026): a batch is stamped after the log's LAST line, so after
            /// the 1970 one. A stamp further up that is ahead of it is not looked for.
            #[test]
            fn a_batch_is_stamped_after_the_last_line_of_a_log_with_a_backwards_line() {
                let dir = tempfile::tempdir().unwrap();
                let seed = dir.path().join("seed.jsonl");
                let line = |stamp: &str| format!("[\"e:1\",\"v\",\"{stamp}\",\"s\",\"Assert\"]\n");
                std::fs::write(
                    &seed,
                    line("2026-03-06T10:00:00Z") + &line("1970-01-01T00:09:50Z"),
                )
                .unwrap();
                let store = LogStore::temporary_with_clock(scripted(&[0])).unwrap();
                store.seed_log(&LogName::library(), &seed).unwrap();

                let log = open(&store, &LogName::library());
                write(&log, "e:2", "c");
                let stamps = stamps(&log);
                assert_eq!(stamps.len(), 3);
                assert_eq!(
                    stamps[2],
                    stamps[1] + $crate::chrono::Duration::nanoseconds(1)
                );
                assert!(stamps[1] < stamps[0], "the log's own line is untouched");
            }

            #[test]
            fn each_log_keeps_its_own_clock_state() {
                let store = LogStore::temporary_with_clock(scripted(&[900, 100])).unwrap();
                store.create_log(&recordings()).unwrap();
                write(&open(&store, &LogName::library()), "e:1", "a");
                let named = open(&store, &recordings());
                write(&named, "r:1", "b");
                // Another log's stamps do not hold this one back.
                assert_eq!(stamps(&named), vec![at(100)]);
            }

            #[test]
            fn a_refused_batch_does_not_move_the_clock() {
                let store = LogStore::temporary_with_clock(scripted(&[10, 20])).unwrap();
                let log = open(&store, &LogName::library());
                assert!(log.write_facts("e:1", &[fact("a"), not_json()]).is_err());
                write(&log, "e:1", "b");
                assert_eq!(stamps(&log), vec![at(10)]);
            }

            #[test]
            fn a_retract_batch_with_a_bad_fact_after_a_good_one_is_refused_whole() {
                let store = store();
                let log = open(&store, &LogName::library());
                assert!(log
                    .retract_facts("owned:1", &[fact("good"), not_json()])
                    .is_err());
                assert_eq!(log.line_count(), 0);
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use acid_protocol::LogName;
    use fact_store::{FactEntry, FactStorage, LogStore};

    fact_store_contract_tests!();
}
