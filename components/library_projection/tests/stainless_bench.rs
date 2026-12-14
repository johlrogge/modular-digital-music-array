//! stainless-facts 0.7 measured with MDMA's real value type (`MusicValue`) on a copy of a
//! production fact log (ADR-063, ADR-001 amendment 2026-12-11 section 5).
//!
//! ```text
//! MDMA_BENCH_LOG=/path/to/facts.jsonl \
//!   cargo polylith cargo --profile dev test -p library-projection --release \
//!   --test stainless_bench -- --ignored --nocapture
//! ```
//!
//! Without `MDMA_BENCH_LOG` the test prints a note and passes. The log is copied to a
//! temporary directory first; nothing is written next to the original.
//!
//! It prints (1) a table of timings: a full scan, MDMA's fold cold, and a Checkpointed
//! `LiveView` cold, warm and incremental; and (2) a differential check of the
//! `LiveView`'s live set against MDMA's own "what is live" replay
//! (`library_projection::live_open_facts`), per (entity, attribute).

use library_projection::{
    live_open_facts, parse_lines, project_lines, try_parse_fact_line, FactLine, FactTag,
    UnknownKind,
};
use music_facts::{ContentHash, FactSource, MusicValue, OpenMusicValue};
use serde::{Deserialize, Serialize};
use stainless_facts::index::{CheckpointId, Checkpointed, Opened, Update};
use stainless_facts::{
    Attr, AttrKey, AttrRule, FactStreamReader, FoldPolicy, LiveView, Operation, RefKind, RefSchema,
    SchemaVersion,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// `MusicValue` for stainless. A newtype because both traits are foreign to this crate; the
/// adoption would put these impls in `music_facts`. `Eq` is claimed by hand: `MusicValue`
/// is only `PartialEq` (it holds floats), which stainless's `Folding` bound does not allow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
struct Mv(MusicValue);

impl Eq for Mv {}

impl SchemaVersion for Mv {}

/// No refs: nothing folds.
impl RefSchema<ContentHash> for Mv {
    type Attr = ();
    const REF_TAGS: &'static [&'static str] = &[];
    fn ref_target(&self) -> Option<((), &ContentHash)> {
        None
    }
    fn kind((): ()) -> RefKind {
        RefKind::Ref
    }
}

type Live = LiveView<ContentHash, Mv, FactSource>;
type CpLive = Checkpointed<Live, ContentHash, Mv, FactSource>;

fn live_config() -> (CheckpointId, FoldPolicy<()>) {
    let rule = |_: &AttrKey<()>| AttrRule::default();
    (
        CheckpointId::new("bench-live", 1).expect("a safe name"),
        FoldPolicy::new().rule(rule),
    )
}

fn time<T>(f: impl FnOnce() -> T) -> (T, Duration) {
    let start = Instant::now();
    let out = f();
    (out, start.elapsed())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// How a resumed sidecar was opened; an error if it was rebuilt, which would time a cold build.
fn resumed(what: &str, opened: &Opened) -> String {
    match opened {
        Opened::Updated {
            update: Update::Extended {
                indexed, skipped, ..
            },
            ..
        } => format!("resumed: {indexed} lines read, {skipped} skipped"),
        other => panic!("{what}: expected a resumed sidecar, got {other:?}"),
    }
}

/// The `{t, v}` identity of an attribute: its tag, and its canonical JSON.
fn key_of<T: Serialize>(attr: &Attr<T>) -> (String, String) {
    let value = serde_json::to_value(attr).expect("an attribute serializes");
    let tag = value
        .get("t")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?")
        .to_owned();
    (tag, value.to_string())
}

type Key = (String, String);

/// One fact of the log, as the differential reads it.
struct Ev {
    key: Key,
    source: FactSource,
    assert: bool,
    at: String,
}

fn source_label(source: &FactSource) -> String {
    let v = serde_json::to_value(source).expect("a source serializes");
    format!(
        "{}:{}",
        v["tool"].as_str().unwrap_or("?"),
        v["origin"]["type"].as_str().unwrap_or("?")
    )
}

impl Ev {
    fn label(&self) -> String {
        format!(
            "{} {} @{}",
            if self.assert { "assert " } else { "retract" },
            source_label(&self.source),
            self.at
        )
    }
}

/// The entity key of a fact line (`["<entity>", ...]`).
fn entity_of(line: &str) -> Option<&str> {
    line.strip_prefix("[\"")?
        .split_once('"')
        .map(|(entity, _)| entity)
}

/// The fact of a line as an event, `None` for what MDMA's replay skips too.
fn event_of(line: &str) -> Option<Ev> {
    let (attr, source, at, operation): (OpenMusicValue, FactSource, _, _) =
        match try_parse_fact_line(line) {
            FactLine::Known(f) => (
                Attr::Known(f.value().clone()),
                f.source().clone(),
                f.timestamp().to_rfc3339(),
                f.operation(),
            ),
            FactLine::Unknown(f) => {
                if matches!(FactTag::of_unknown(f.value()), UnknownKind::Malformed(_)) {
                    return None;
                }
                (
                    Attr::Unknown(f.value().clone()),
                    f.source().clone(),
                    f.timestamp().to_rfc3339(),
                    f.operation(),
                )
            }
            FactLine::Unparseable(_) => return None,
        };
    Some(Ev {
        key: key_of(&attr),
        source,
        assert: operation == Operation::Assert,
        at,
    })
}

fn truncate(text: &str, n: usize) -> String {
    if text.chars().count() <= n {
        text.to_owned()
    } else {
        format!("{}...", text.chars().take(n).collect::<String>())
    }
}

/// Which side of the differential an item is live on.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Side {
    MdmaOnly,
    ViewOnly,
}

/// Why the two disagree about `key`, from the events of its entity.
fn classify(evs: &[Ev], key: &Key) -> &'static str {
    let asserts: Vec<&Ev> = evs.iter().filter(|e| e.assert && e.key == *key).collect();
    let retracts: Vec<&Ev> = evs.iter().filter(|e| !e.assert && e.key == *key).collect();
    let cross = retracts
        .iter()
        .any(|r| asserts.iter().any(|a| !a.source.same_source(&r.source)));
    if cross {
        "retract by another source"
    } else if retracts.is_empty() {
        "no retract of the value"
    } else {
        "same-source retract only"
    }
}

#[test]
#[ignore = "needs MDMA_BENCH_LOG; run in release with --ignored --nocapture"]
fn stainless_live_view_on_the_production_log() {
    let Ok(source) = std::env::var("MDMA_BENCH_LOG") else {
        println!("MDMA_BENCH_LOG is not set: skipping");
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let path = dir.path().join("bench.stream");
    let mut bytes = std::fs::read(&source).expect("read MDMA_BENCH_LOG");
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    std::fs::write(&path, &bytes).expect("write the copy");
    let text = String::from_utf8(bytes).expect("the log is UTF-8");
    let lines: Vec<&str> = text.lines().collect();
    println!(
        "log: a copy of {source}: {} lines, {:.1} MiB",
        lines.len(),
        text.len() as f64 / (1024.0 * 1024.0)
    );

    let mut table: Vec<(String, f64, String)> = Vec::new();
    let mut row = |name: &str, took: Duration, note: String| {
        table.push((name.to_owned(), ms(took), note));
    };

    // 1. Full decode / scan as MusicValue facts.
    let ((read, rejected), took) = time(|| {
        let (mut read, mut rejected) = (0usize, 0usize);
        for fact in FactStreamReader::<ContentHash, Attr<Mv>, FactSource>::open(&path)
            .expect("open the copy")
        {
            match fact {
                Ok(_) => read += 1,
                Err(_) => rejected += 1,
            }
        }
        (read, rejected)
    });
    row(
        "1a full scan (stainless FactStreamReader, Attr<MusicValue>)",
        took,
        format!("{read} facts, {rejected} rejected"),
    );
    let ((facts, skipped), took) = time(|| parse_lines(lines.iter().copied()));
    row(
        "1b full decode (library_projection::parse_lines)",
        took,
        format!("{} facts, {skipped:?}", facts.len()),
    );
    drop(facts);

    // 2. MDMA's fold, as the bootstrap does it: project_lines, then the lineage.
    let (_, took) = time(|| std::fs::read_to_string(&path).expect("read"));
    row("2a read the file", took, String::new());
    let mut best = Duration::MAX;
    for run in 0..3 {
        let ((tracks, plays), took) = time(|| {
            let mut projection = project_lines(lines.iter().copied());
            projection.lineage.apply_to(&mut projection.tracks);
            (projection.tracks.len(), projection.lineage)
        });
        drop(plays);
        if run == 0 {
            row(
                "2b MDMA fold cold (project_lines + lineage), 1st run",
                took,
                format!("{tracks} live tracks"),
            );
        }
        best = best.min(took);
    }
    row("2c MDMA fold, best of 3", best, String::new());

    // 3. A Checkpointed LiveView: cold, warm, incremental.
    let sidecar = CpLive::checkpoint_path(&path, &live_config()).expect("a sidecar path");
    let _ = std::fs::remove_file(&sidecar);
    let (opened, took) = time(|| CpLive::open_or_build(&path, live_config()));
    let (cold, _) = opened.expect("cold build");
    row(
        "3a LiveView cold build (open_or_build, saves)",
        took,
        format!("{} live entities", cold.get().entities().count()),
    );
    let (opened, took) = time(|| CpLive::open_or_build(&path, live_config()));
    let (_, how) = opened.expect("warm open");
    row("3b LiveView warm open", took, resumed("warm", &how));
    let sidecar_kib = std::fs::metadata(&sidecar).map_or(0, |m| m.len()) as f64 / 1024.0;

    // 4. The differential, on the cold view (built from exactly `lines`).
    differential(&lines, cold.get());

    // 3c. Incremental: append ~100 new Title asserts, then open the checkpoint again.
    let mut entities: Vec<&str> = Vec::new();
    let mut seen = BTreeSet::new();
    for entity in lines.iter().filter_map(|l| entity_of(l)) {
        if seen.insert(entity) {
            entities.push(entity);
        }
        if entities.len() == 100 {
            break;
        }
    }
    let appended: String = entities
        .iter()
        .enumerate()
        .map(|(i, e)| {
            format!(
                "[\"{e}\",{{\"t\":\"Title\",\"v\":\"bench {i}\"}},\"2026-12-11T12:00:00.{i:09}Z\",\
                 {{\"tool\":\"bench\",\"version\":\"0\",\"origin\":{{\"type\":\"User\"}}}},\"Assert\"]\n"
            )
        })
        .collect();
    {
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open for append")
            .write_all(appended.as_bytes())
            .expect("append");
    }
    let (opened, took) = time(|| CpLive::open_or_build(&path, live_config()));
    let (_, how) = opened.expect("incremental open");
    row(
        &format!("3c LiveView incremental (+{} lines)", entities.len()),
        took,
        resumed("incremental", &how),
    );

    println!("\n{:<62} {:>10}  note", "step", "ms");
    println!("{}", "-".repeat(100));
    for (name, took, note) in &table {
        println!("{name:<62} {took:>10.1}  {note}");
    }
    println!("\nLiveView sidecar: {sidecar_kib:.0} KiB");
}

fn differential(lines: &[&str], view: &Live) {
    println!("\n== differential: LiveView vs live_open_facts, per (entity, attribute) ==");

    // The view's live values per entity, as (tag, json). Malformed unknowns are left out, as
    // MDMA's replay skips them.
    let mut malformed = 0usize;
    let mut from_view: HashMap<&str, BTreeSet<Key>> = HashMap::new();
    for entity in view.entities() {
        let folded = view.view(entity).expect("a listed entity has a view");
        let set = from_view.entry(entity.as_str()).or_default();
        for attr in folded.attrs() {
            for live in attr.union() {
                if let Attr::Unknown(unknown) = live.value {
                    if matches!(FactTag::of_unknown(unknown), UnknownKind::Malformed(_)) {
                        malformed += 1;
                        continue;
                    }
                }
                set.insert(key_of(live.value));
            }
        }
    }

    let mut by_entity: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for line in lines {
        if let Some(entity) = entity_of(line) {
            by_entity.entry(entity).or_default().push(line);
        }
    }

    let (mut agree, mut differ) = (0usize, 0usize);
    let (mut entities_agree, mut entities_differ) = (0usize, 0usize);
    let mut items: BTreeMap<(String, Side, &'static str), usize> = BTreeMap::new();
    let mut examples: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
    let (mut retracts, mut matching, mut cross, mut orphan) = (0usize, 0usize, 0usize, 0usize);
    let empty = BTreeSet::new();

    for (entity, entity_lines) in &by_entity {
        let evs: Vec<Ev> = entity_lines.iter().filter_map(|l| event_of(l)).collect();

        // How the retracts of this entity line up with earlier asserts.
        let mut asserted: HashMap<&Key, Vec<&FactSource>> = HashMap::new();
        for ev in &evs {
            if ev.assert {
                asserted.entry(&ev.key).or_default().push(&ev.source);
            } else {
                retracts += 1;
                match asserted.get(&ev.key) {
                    Some(sources) if sources.iter().any(|s| s.same_source(&ev.source)) => {
                        matching += 1
                    }
                    Some(_) => cross += 1,
                    None => orphan += 1,
                }
            }
        }

        let mdma: BTreeSet<Key> = live_open_facts(entity_lines.iter().copied())
            .iter()
            .map(|l| key_of(&l.value))
            .collect();
        let view_set = from_view.get(entity).unwrap_or(&empty);

        let tags: BTreeSet<&String> = mdma.iter().chain(view_set).map(|(t, _)| t).collect();
        let mut entity_ok = true;
        for tag in tags {
            let a: BTreeSet<&Key> = mdma.iter().filter(|k| k.0 == *tag).collect();
            let b: BTreeSet<&Key> = view_set.iter().filter(|k| k.0 == *tag).collect();
            if a == b {
                agree += 1;
                continue;
            }
            differ += 1;
            entity_ok = false;
            for (side, only) in [
                (Side::MdmaOnly, a.difference(&b)),
                (Side::ViewOnly, b.difference(&a)),
            ] {
                for key in only {
                    let class = classify(&evs, key);
                    *items.entry((tag.clone(), side, class)).or_default() += 1;
                    let shown = examples.entry(class).or_default();
                    if shown.len() < 3 {
                        let history: Vec<String> = evs
                            .iter()
                            .filter(|e| e.key == **key)
                            .take(6)
                            .map(Ev::label)
                            .collect();
                        shown.push(format!(
                            "{entity}\n      {} live only in {}: {}\n      log: {}",
                            tag,
                            if side == Side::MdmaOnly {
                                "MDMA"
                            } else {
                                "LiveView"
                            },
                            truncate(&key.1, 90),
                            history.join(" | ")
                        ));
                    }
                }
            }
        }
        if entity_ok {
            entities_agree += 1;
        } else {
            entities_differ += 1;
        }
    }

    println!(
        "entities with facts: {}; LiveView lists {} live; malformed unknowns left out: {malformed}",
        by_entity.len(),
        from_view.len()
    );
    println!(
        "(entity, attribute) pairs: {} agree, {differ} disagree; entities: {entities_agree} agree, {entities_differ} with a disagreement",
        agree
    );
    println!(
        "retracts in the log: {retracts}: {matching} match an earlier same-source assert, \
         {cross} only another source's assert (ADR-018: MDMA keeps it, LiveView cancels), {orphan} with no earlier assert"
    );
    println!("\ndisagreeing values by attribute, side and class:");
    for ((tag, side, class), n) in &items {
        println!("  {tag:<18} {side:?}  {class:<28} {n}");
    }
    let mut by_class: BTreeMap<&str, usize> = BTreeMap::new();
    for ((_, _, class), n) in &items {
        *by_class.entry(class).or_default() += n;
    }
    println!("\ndisagreeing values by class: {by_class:?}");
    for (class, shown) in &examples {
        println!("\nexamples, {class}:");
        for example in shown {
            println!("  - {example}");
        }
    }
}
