//! Tests for InstanceId: new is unique, parse round-trip, path-safe.

use mmm_runtime::InstanceId;

#[test]
fn new_is_unique() {
    let a = InstanceId::new();
    let b = InstanceId::new();
    assert_ne!(a, b);
    assert!(!a.as_str().is_empty());
    assert!(!b.as_str().is_empty());
}

#[test]
fn parse_round_trip() {
    let id = InstanceId::new();
    let s = id.to_string();
    let parsed = InstanceId::parse(&s).unwrap();
    assert_eq!(id, parsed);
    assert_eq!(parsed.as_str(), s);
}

#[test]
fn parse_uuid_like() {
    let s = "550e8400-e29b-41d4-a716-446655440000";
    let id = InstanceId::parse(s).unwrap();
    assert_eq!(id.as_str(), s);
}

#[test]
fn parse_rejects_empty() {
    assert!(InstanceId::parse("").is_err());
}

#[test]
fn parse_rejects_slash() {
    assert!(InstanceId::parse("id/extra").is_err());
    assert!(InstanceId::parse("id\\back").is_err());
}

#[test]
fn parse_allows_semicolon_new_format() {
    let s = "2026-02-26T04:30:11.605Z;ba5469ba";
    let id = InstanceId::parse(s).unwrap();
    assert_eq!(id.as_str(), s);
    assert!(s.contains(';'));
}

#[test]
fn format_is_path_safe() {
    let id = InstanceId::new();
    let s = id.as_str();
    assert!(
        !s.contains('/') && !s.contains('\\') && !s.chars().any(|c| c.is_whitespace()),
        "instance_id should be path-safe: {:?}",
        s
    );
}
