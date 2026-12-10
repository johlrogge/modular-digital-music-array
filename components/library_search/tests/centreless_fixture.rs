//! The golden fixture of centreless strings the browser writes (ADR-062, ADR-040 §3).
//! The Deno side reads the same file.

use library_search::{
    parse_key_query, parse_key_reach, parse_relative_bpm, KeyQuery, Reach, Shape,
    ToleranceDirection, ToleranceUnit,
};
use serde_json::Value;

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/centreless.json")).unwrap()
}

fn list<'a>(f: &'a Value, name: &str) -> &'a Vec<Value> {
    f[name].as_array().unwrap_or_else(|| panic!("{name}"))
}

fn strings<'a>(f: &'a Value, name: &str) -> impl Iterator<Item = &'a str> {
    list(f, name).iter().map(|v| v.as_str().unwrap())
}

#[test]
fn bpm_strings_parse_as_expected_and_display_back() {
    let f = fixture();
    assert!(!list(&f, "bpm").is_empty());
    for case in list(&f, "bpm") {
        let input = case["input"].as_str().unwrap();
        let t = parse_relative_bpm(input).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(
            t.amount.0,
            case["amount_micros"].as_u64().unwrap(),
            "{input}"
        );
        let unit = match case["unit"].as_str().unwrap() {
            "bpm" => ToleranceUnit::Bpm,
            "percent" => ToleranceUnit::Percent,
            other => panic!("{other}"),
        };
        assert_eq!(t.unit, unit, "{input}");
        let direction = match case["direction"].as_str().unwrap() {
            "both" => ToleranceDirection::Both,
            "up" => ToleranceDirection::Up,
            "down" => ToleranceDirection::Down,
            other => panic!("{other}"),
        };
        assert_eq!(t.direction, direction, "{input}");
        assert_eq!(t.to_string(), input);
    }
}

#[test]
fn rejected_bpm_strings_are_errors() {
    let f = fixture();
    for input in strings(&f, "bpm_rejected") {
        assert!(parse_relative_bpm(input).is_err(), "{input:?}");
    }
}

#[test]
fn key_reach_strings_parse_as_expected_and_display_back() {
    let f = fixture();
    assert!(!list(&f, "key").is_empty());
    for case in list(&f, "key") {
        let input = case["input"].as_str().unwrap();
        let r = parse_key_reach(input).unwrap_or_else(|e| panic!("{input}: {e}"));
        let steps = case["steps"].as_u64().unwrap() as u8;
        let reach = match case["direction"].as_str().unwrap() {
            "both" => Reach::Both(steps),
            "up" => Reach::Up(steps),
            "down" => Reach::Down(steps),
            other => panic!("{other}"),
        };
        assert_eq!(r.reach, reach, "{input}");
        let shape = match case["shape"].as_str().unwrap() {
            "straight" => Shape::Straight,
            "any_path" => Shape::AnyPath,
            other => panic!("{other}"),
        };
        assert_eq!(r.shape, shape, "{input}");
        let jumps: Vec<i8> = case["jumps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| j.as_i64().unwrap() as i8)
            .collect();
        assert_eq!(r.jumps, jumps, "{input}");
        assert_eq!(r.to_string(), input);
    }
}

#[test]
fn rejected_key_reach_strings_are_errors() {
    let f = fixture();
    for input in strings(&f, "key_rejected") {
        assert!(parse_key_reach(input).is_err(), "{input:?}");
    }
}

#[test]
fn key_queries_the_server_resolves_to_parse_and_display_back() {
    let f = fixture();
    for case in list(&f, "key_query") {
        let input = case["input"].as_str().unwrap();
        let q = parse_key_query(input).unwrap_or_else(|e| panic!("{input}: {e}"));
        let operands = match &q {
            KeyQuery::All(ops) => ops.as_slice().len(),
            _ => 1,
        };
        assert_eq!(
            operands as u64,
            case["operands"].as_u64().unwrap(),
            "{input}"
        );
        assert_eq!(q.to_string(), input);
    }
    for input in strings(&f, "key_query_rejected") {
        assert!(parse_key_query(input).is_err(), "{input:?}");
    }
}
