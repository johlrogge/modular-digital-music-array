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
