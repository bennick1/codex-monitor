//! All fixtures are synthetic. Never point these tests at a real Codex home.
#[path = "fast_requests_tests.rs"]
mod request_metadata;
#[path = "fast_requests_compat_tests.rs"]
mod request_metadata_compat;
use super::{
    aggregate, normalize, parser,
    reader::{Scanner, Source},
    store,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use tempfile::TempDir;

const AT: &str = "2026-09-05T01:00:00Z";
fn usage(input: i64, output: i64) -> Value {
    json!({"input_tokens":input,"output_tokens":output,"total_tokens":input+output,"cached_input_tokens":0,"reasoning_output_tokens":0})
}
fn meta(thread: &str) -> Value {
    json!({"type":"session_meta","payload":{"id":thread,"session_id":"shared-session","cwd":"SECRET-CWD","instructions":"SECRET-PROMPT"}})
}
fn turn(id: &str) -> Value {
    json!({"type":"turn_context","payload":{"turn_id":id}})
}
fn modern(thread: &str, id: &str, input: i64, total: i64) -> Value {
    json!({"type":"token_usage_record","timestamp":AT,"payload":{"thread_id":thread,"turn_id":"turn-a","response_id":id,"usage":usage(input,0),"thread_token_usage":usage(total,0)}})
}
fn legacy(total: i64, last: i64) -> Value {
    json!({"type":"event_msg","timestamp":AT,"payload":{"type":"token_count","info":{"total_token_usage":usage(total,0),"last_token_usage":usage(last,0)}}})
}
fn write(path: &Path, values: &[Value]) {
    let mut f = fs::File::create(path).unwrap();
    for v in values {
        writeln!(f, "{v}").unwrap();
    }
}
fn append(path: &Path, values: &[Value]) {
    let mut f = fs::OpenOptions::new().append(true).open(path).unwrap();
    for v in values {
        writeln!(f, "{v}").unwrap();
    }
}
struct Harness {
    temp: TempDir,
    home: PathBuf,
    path: PathBuf,
    db: rusqlite::Connection,
    scanner: Scanner,
    source: Source,
}
impl Harness {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("人工 Codex");
        fs::create_dir_all(home.join("sessions")).unwrap();
        let path = temp.path().join("app/token-statistics.sqlite3");
        let db = store::open(&path).unwrap();
        let source = Source::configured(Some(home.clone().into_os_string()), None).unwrap();
        Self {
            temp,
            home,
            path,
            db,
            scanner: Scanner::new(),
            source,
        }
    }
    fn log(&self) -> PathBuf {
        self.home.join("sessions/rollout-synthetic.jsonl")
    }
    fn scan(&mut self) {
        self.scanner
            .scan(&mut self.db, &self.source, &AtomicBool::new(false), |_| {})
            .unwrap();
    }
    fn snapshot(&mut self) -> aggregate::Snapshot {
        self.query("2026-09-05T02:00:00Z", "Asia/Shanghai")
    }
    fn query(&mut self, q: &str, tz: &str) -> aggregate::Snapshot {
        let root = self.source.resolve().unwrap().1;
        let snapshot = aggregate::query(
            &mut self.db,
            &root,
            DateTime::parse_from_rfc3339(q).unwrap().with_timezone(&Utc),
            tz.parse().unwrap(),
        )
        .unwrap();
        assert_model_invariants(&snapshot);
        snapshot
    }
    fn restart(&mut self) {
        self.db = store::open(&self.path).unwrap();
        self.scanner = Scanner::new();
    }
    fn total(&mut self) -> String {
        self.snapshot().total.unwrap().total_tokens
    }
}

#[test]
fn core_counts_do_not_add_subsets() {
    let u=parser::usage(r#"{"input_tokens":100,"cached_input_tokens":40,"output_tokens":20,"reasoning_output_tokens":5,"total_tokens":120}"#).unwrap();
    assert_eq!(u.total(), Some(120));
    let mut h = Harness::new();
    let mut r = modern("main", "r1", 100, 100);
    r["payload"]["usage"] = json!({"input_tokens":100,"cached_input_tokens":40,"output_tokens":20,"reasoning_output_tokens":5,"total_tokens":120});
    r["payload"]["thread_token_usage"] = r["payload"]["usage"].clone();
    write(&h.log(), &[meta("main"), r]);
    h.scan();
    let s = h.snapshot();
    assert_eq!(s.status, "ready");
    assert_eq!(s.total.unwrap().total_tokens, "120");
}

#[test]
fn modern_replay_scan_restart_archive_delete_and_reimport_are_idempotent() {
    let mut h = Harness::new();
    let r = modern("main", "r1", 120, 120);
    write(&h.log(), &[meta("main"), r.clone(), r]);
    h.scan();
    assert_eq!(h.total(), "120");
    h.scan();
    h.restart();
    h.scan();
    assert_eq!(h.total(), "120");
    let archived = h.home.join("archived_sessions");
    fs::create_dir(&archived).unwrap();
    fs::copy(h.log(), archived.join("copy.jsonl")).unwrap();
    h.scan();
    assert_eq!(h.total(), "120");
    let original = fs::read(h.log()).unwrap();
    fs::remove_file(h.log()).unwrap();
    fs::remove_file(archived.join("copy.jsonl")).unwrap();
    h.restart();
    h.scan();
    assert_eq!(h.total(), "120");
    assert!(h.snapshot().coverage.retained_missing_files >= 1);
    fs::write(h.log(), original).unwrap();
    h.scan();
    assert_eq!(h.total(), "120");
}

#[test]
fn idle_scans_only_update_file_availability_when_it_changes() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    h.db.execute_batch(
        "CREATE TEMP TABLE file_updates(id TEXT);
         CREATE TEMP TRIGGER record_file_update AFTER UPDATE ON main.source_files
         BEGIN INSERT INTO file_updates VALUES(new.id); END;",
    )
    .unwrap();
    let updates = |db: &rusqlite::Connection| {
        db.query_row("SELECT count(*) FROM file_updates", [], |row| {
            row.get::<_, i64>(0)
        })
        .unwrap()
    };
    h.scan();
    assert_eq!(updates(&h.db), 0);

    // A previously missing source becoming readable still restores its state.
    h.db.execute("UPDATE source_files SET availability='missing'", [])
        .unwrap();
    h.db.execute("DELETE FROM file_updates", []).unwrap();
    h.scan();
    assert_eq!(updates(&h.db), 1);
    assert_eq!(h.total(), "120");
    assert_eq!(h.snapshot().coverage.retained_missing_files, 0);
    h.db.execute("DELETE FROM file_updates", []).unwrap();
    h.scan();
    assert_eq!(updates(&h.db), 0);

    fs::remove_file(h.log()).unwrap();
    h.scan();
    assert_eq!(updates(&h.db), 1);
    assert_eq!(h.total(), "120");
    assert_eq!(h.snapshot().coverage.retained_missing_files, 1);
    h.db.execute("DELETE FROM file_updates", []).unwrap();
    h.scan();
    assert_eq!(updates(&h.db), 0);
}

#[test]
fn legacy_differences_repeated_metadata_and_rollbacks() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(120, 120),
            meta("main"),
            legacy(120, 120),
            json!({"type":"compacted","payload":{"summary":"synthetic-only"}}),
            json!({"type":"event_msg","payload":{"type":"task_started"}}),
            json!({"type":"turn_context","payload":{"model":"synthetic-model-change"}}),
            legacy(170, 50),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "170");
    assert_eq!(h.snapshot().status, "ready");
    append(&h.log(), &[legacy(20, 20), legacy(40, 20)]);
    h.scan();
    assert_eq!(h.total(), "170");
    assert_eq!(h.snapshot().status, "partial");
}

#[test]
fn mixed_forward_bracket_keeps_legacy_prefix() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            modern("main", "r1", 120, 120),
            legacy(1120, 120),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1120");
    assert_eq!(h.snapshot().status, "ready");
    append(&h.log(), &[modern("main", "r2", 50, 170), legacy(1170, 50)]);
    h.scan();
    assert_eq!(h.total(), "1170");
    h.restart();
    h.scan();
    assert_eq!(h.total(), "1170");
}

#[test]
fn late_response_without_evidence_remains_pending_after_deletion() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            legacy(1120, 120),
        ],
    );
    h.scan();
    h.restart();
    append(&h.log(), &[modern("main", "r1", 120, 120)]);
    h.scan();
    assert_eq!(h.total(), "1120");
    assert_eq!(h.snapshot().quality.pending_count, "1");
    fs::remove_file(h.log()).unwrap();
    h.restart();
    h.scan();
    assert_eq!(h.total(), "1120");
    assert_eq!(h.snapshot().status, "partial");
}

#[test]
fn richer_verified_alias_replaces_committed_legacy_after_restart() {
    let mut h = Harness::new();
    let old = vec![
        meta("main"),
        legacy(1000, 1000),
        turn("turn-a"),
        legacy(1120, 120),
    ];
    write(&h.log(), &old);
    h.scan();
    h.restart();
    write(
        &h.home.join("sessions/richer.jsonl"),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            modern("main", "r1", 120, 120),
            legacy(1120, 120),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1120");
    assert_eq!(h.snapshot().status, "ready");
    let replacements: i64 =
        h.db.query_row("SELECT count(*) FROM reconciliation_links", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(replacements, 1);
    h.restart();
    h.scan();
    assert_eq!(h.total(), "1120");
}

#[test]
fn equal_usage_distinct_responses_and_subagents_are_not_merged() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            modern("main", "r1", 120, 120),
            modern("main", "r2", 120, 240),
        ],
    );
    let mut child = meta("child");
    child["payload"]["parent_thread_id"] = json!("main");
    write(
        &h.home.join("sessions/child.jsonl"),
        &[child, modern("child", "r3", 120, 120)],
    );
    h.scan();
    assert_eq!(h.total(), "360");
}

#[test]
fn transition_pending_survives_batch_restart_and_legacy_only_replay() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            modern("main", "r1", 120, 120),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1000");
    h.restart();
    append(&h.log(), &[legacy(1120, 120)]);
    h.scan();
    assert_eq!(h.total(), "1120");
    write(
        &h.home.join("sessions/legacy-only.jsonl"),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            legacy(1120, 120),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1120");
}

#[test]
fn multi_response_complete_bracket_replaces_one_legacy_gap() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            legacy(1170, 50),
        ],
    );
    h.scan();
    assert_eq!(
        h.snapshot().time_uncertain_totals.unwrap().total_tokens,
        "170"
    );
    write(
        &h.home.join("sessions/richer.jsonl"),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            modern("main", "r1", 120, 120),
            modern("main", "r2", 50, 170),
            legacy(1170, 50),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1170");
    assert_eq!(
        h.snapshot().time_uncertain_totals.unwrap().total_tokens,
        "0"
    );
    h.restart();
    h.scan();
    assert_eq!(h.total(), "1170");
}

#[test]
fn equal_values_turn_or_time_without_complete_sequence_do_not_match() {
    for alter in ["turn", "gap", "cumulative", "prefix"] {
        let mut h = Harness::new();
        let mut r = modern("main", "r1", 120, 120);
        if alter == "turn" {
            r["payload"]["turn_id"] = json!("unrelated");
        }
        if alter == "cumulative" {
            r["payload"]["thread_token_usage"] = usage(240, 0);
        }
        let mut values = vec![meta("main"), legacy(1000, 1000), turn("turn-a"), r];
        if alter == "gap" {
            values.push(json!({"type":"unrecognized-format","payload":{}}));
        }
        values.push(legacy(1120, 120));
        if alter == "prefix" {
            values[1] = legacy(1000, 500);
        }
        write(&h.log(), &values);
        h.scan();
        assert_eq!(h.snapshot().status, "partial", "{alter}");
        if alter == "prefix" {
            // The gap is before the known C=1000 baseline, outside this bracket.
            assert_eq!(h.total(), "120");
            assert_eq!(h.snapshot().quality.issue_counts["missingPrefix"], "1");
        } else {
            assert_ne!(h.snapshot().quality.pending_count, "0", "{alter}");
        }
    }
}

#[test]
fn unmatched_transition_cannot_reuse_a_later_equal_legacy_delta() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            modern("main", "r1", 120, 120),
            legacy(1100, 100),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1000");
    h.restart();
    append(&h.log(), &[legacy(1220, 120)]);
    h.scan();
    // r1 preceded C=1100. Matching its 120 to the LATER 1100→1220
    // interval would only be a numeric coincidence in the same turn.
    assert_eq!(h.total(), "1000");
    assert_eq!(h.snapshot().quality.pending_count, "1");
    assert_eq!(h.snapshot().status, "partial");
}

#[test]
fn response_conflicts_and_fork_legacy_prefixes_are_isolated() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    let mut child = meta("child");
    child["payload"]["parent_thread_id"] = json!("main");
    write(
        &h.home.join("sessions/child.jsonl"),
        &[
            child,
            modern("main", "r1", 120, 120),
            modern("child", "r2", 50, 50),
            legacy(120, 120),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "170");
    assert_eq!(h.snapshot().status, "partial");
    append(&h.log(), &[modern("main", "r1", 121, 121)]);
    h.scan();
    assert_eq!(h.total(), "170");
    assert_ne!(h.snapshot().quality.ambiguous_count, "0");
}

#[test]
fn same_thread_legacy_fork_does_not_select_latest_mtime() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), legacy(120, 120), legacy(170, 50)]);
    h.scan();
    write(
        &h.home.join("sessions/conflict.jsonl"),
        &[meta("main"), legacy(120, 120), legacy(200, 80)],
    );
    h.scan();
    assert_eq!(h.total(), "170");
    assert_eq!(h.snapshot().status, "partial");
}

#[test]
fn source_locator_skips_unchanged_writes_and_still_switches_roots() {
    let h = Harness::new();
    let changes = |db: &rusqlite::Connection| {
        db.query_row("SELECT total_changes()", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    let before = changes(&h.db);
    assert_eq!(
        store::source(&h.db, "synthetic-locator", Some("first-root")).unwrap(),
        Some("first-root".into())
    );
    assert_eq!(changes(&h.db) - before, 2);
    let before = changes(&h.db);
    store::source(&h.db, "synthetic-locator", Some("first-root")).unwrap();
    assert_eq!(changes(&h.db), before);

    store::source(&h.db, "other-locator", Some("second-root")).unwrap();
    let before = changes(&h.db);
    store::source(&h.db, "synthetic-locator", Some("second-root")).unwrap();
    assert_eq!(changes(&h.db) - before, 1);
    assert_eq!(
        store::source(&h.db, "synthetic-locator", None).unwrap(),
        Some("second-root".into())
    );
    let before = changes(&h.db);
    store::source(&h.db, "synthetic-locator", Some("second-root")).unwrap();
    assert_eq!(changes(&h.db), before);
}

#[test]
fn unreadable_root_preserves_namespace_and_does_not_switch_sources() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    let root = h.source.resolve().unwrap().1;
    fs::rename(&h.home, h.temp.path().join("temporarily-away")).unwrap();
    assert!(h
        .scanner
        .scan(&mut h.db, &h.source, &AtomicBool::new(false), |_| {})
        .is_err());
    assert_eq!(
        store::source(&h.db, &h.source.locator, None).unwrap(),
        Some(root.clone())
    );
    let s = aggregate::query(
        &mut h.db,
        &root,
        "2026-09-05T02:00:00Z".parse().unwrap(),
        chrono_tz::UTC,
    )
    .unwrap();
    assert_eq!(s.total.unwrap().total_tokens, "120");
    let second = h.temp.path().join("separate-home");
    fs::create_dir(&second).unwrap();
    let separate = Source::configured(Some(second.into_os_string()), None).unwrap();
    let (root2, _) = h
        .scanner
        .scan(&mut h.db, &separate, &AtomicBool::new(false), |_| {})
        .unwrap();
    assert_ne!(root, root2);
    assert_eq!(
        aggregate::query(&mut h.db, &root2, Utc::now(), chrono_tz::UTC)
            .unwrap()
            .status,
        "empty"
    );
    assert!(Source::configured(Some("".into()), Some(h.home.clone())).is_err());
    assert!(Source::configured(None, None).is_err());
}

#[test]
fn truncate_rewrite_and_same_length_edit_preserve_old_facts() {
    let mut h = Harness::new();
    let first = vec![
        meta("main"),
        modern("main", "r1", 120, 120),
        modern("main", "r2", 50, 170),
    ];
    write(&h.log(), &first);
    h.scan();
    write(&h.log(), &first[..2]);
    h.scan();
    assert_eq!(h.total(), "170");
    write(&h.log(), &[meta("main"), modern("main", "r3", 120, 120)]);
    h.scan();
    assert_eq!(h.total(), "290");
    h.restart();
    h.scan();
    assert_eq!(h.total(), "290");
}

#[test]
fn natural_week_month_and_empty_month_boundary() {
    let mut h = Harness::new();
    let mut august = modern("main", "a", 120, 120);
    august["timestamp"] = json!("2026-08-31T01:00:00Z");
    let mut september = modern("main", "b", 50, 170);
    september["timestamp"] = json!("2026-09-01T01:00:00Z");
    write(&h.log(), &[meta("main"), august, september]);
    h.scan();
    let s = h.snapshot();
    assert_eq!(s.this_week.unwrap().total_tokens, "170");
    assert_eq!(s.this_month.unwrap().total_tokens, "50");
    assert_eq!(
        s.this_week_start_utc.unwrap(),
        "2026-08-30T16:00:00.000000000Z"
    );
    let s = h.query("2026-09-30T16:00:00Z", "Asia/Shanghai");
    assert_eq!(s.this_month.unwrap().total_tokens, "0");
    assert_eq!(
        s.this_month_start_utc.as_deref(),
        Some(s.query_at_utc.as_str())
    );
    assert_eq!(s.total.unwrap().total_tokens, "170");
    let s = h.query("2027-01-01T00:00:00Z", "UTC");
    assert_eq!(
        s.this_week_start_utc.unwrap(),
        "2026-12-28T00:00:00.000000000Z"
    );
}

#[test]
fn dst_timezone_changes_skipped_and_repeated_midnight() {
    use chrono::{NaiveDate, TimeZone};
    let ny = chrono_tz::America::New_York;
    let before = aggregate::day_start(NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(), ny).unwrap();
    let after = aggregate::day_start(NaiveDate::from_ymd_opt(2026, 3, 9).unwrap(), ny).unwrap();
    assert_eq!((after - before).num_hours(), 23);
    let before = aggregate::day_start(NaiveDate::from_ymd_opt(2026, 11, 1).unwrap(), ny).unwrap();
    let after = aggregate::day_start(NaiveDate::from_ymd_opt(2026, 11, 2).unwrap(), ny).unwrap();
    assert_eq!((after - before).num_hours(), 25);
    let skipped = aggregate::day_start(
        NaiveDate::from_ymd_opt(2011, 12, 30).unwrap(),
        chrono_tz::Pacific::Apia,
    )
    .unwrap();
    assert_eq!(skipped.to_rfc3339(), "2011-12-30T10:00:00+00:00");
    let havana = chrono_tz::America::Havana;
    let date = NaiveDate::from_ymd_opt(2020, 11, 1).unwrap();
    let earliest = havana
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .earliest()
        .unwrap();
    assert_eq!(
        aggregate::day_start(date, havana).unwrap(),
        earliest.with_timezone(&Utc)
    );
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    assert_eq!(
        h.query("2026-09-05T02:00:00Z", "Asia/Shanghai")
            .today
            .unwrap()
            .total_tokens,
        "120"
    );
    let s = h.query("2026-09-05T02:00:00Z", "America/Los_Angeles");
    assert_eq!(s.today_start_utc.unwrap(), "2026-09-04T07:00:00.000000000Z");
    assert_eq!(s.total.unwrap().total_tokens, "120");
    let shanghai = h.query("2026-09-05T08:00:00Z", "Asia/Shanghai");
    let los_angeles = h.query("2026-09-05T08:00:00Z", "America/Los_Angeles");
    assert_eq!(shanghai.today.unwrap().total_tokens, "120");
    assert_eq!(los_angeles.today.unwrap().total_tokens, "0");
    assert_eq!(shanghai.generation, los_angeles.generation);
    assert_eq!(los_angeles.total.unwrap().total_tokens, "120");
}

#[test]
fn future_undated_and_uncertain_times_never_become_today() {
    let mut h = Harness::new();
    let mut future = modern("main", "f", 120, 120);
    future["timestamp"] = json!("2026-09-06T00:00:00Z");
    let mut undated = modern("main", "u", 50, 170);
    undated["timestamp"] = json!("invalid");
    write(&h.log(), &[meta("main"), future, undated]);
    h.scan();
    let s = h.snapshot();
    assert_eq!(s.total.unwrap().total_tokens, "50");
    assert_eq!(s.today.unwrap().total_tokens, "0");
    assert_eq!(s.future_deferred_totals.unwrap().total_tokens, "120");
    assert_eq!(s.undated_totals.unwrap().total_tokens, "50");
    assert_eq!(
        h.query("2026-09-06T00:00:00Z", "UTC")
            .total
            .unwrap()
            .total_tokens,
        "50"
    );
    assert_eq!(
        h.query("2026-09-06T00:00:00.000000001Z", "UTC")
            .total
            .unwrap()
            .total_tokens,
        "170"
    );
    let mut h = Harness::new();
    let mut gap = legacy(170, 20);
    gap["timestamp"] = json!("2026-09-06T00:00:00Z");
    write(&h.log(), &[meta("main"), legacy(120, 120), gap]);
    h.scan();
    assert_eq!(h.total(), "120");
    let s = h.query("2026-09-07T02:00:00Z", "UTC");
    assert_eq!(s.time_uncertain_totals.unwrap().total_tokens, "50");
    assert_eq!(s.today.unwrap().total_tokens, "0");
}

#[test]
fn optional_missing_invalid_and_integer_boundaries() {
    for raw in [
        r#"{"input_tokens":-1,"output_tokens":0,"total_tokens":0}"#,
        r#"{"input_tokens":1.5,"output_tokens":0,"total_tokens":1.5}"#,
        r#"{"input_tokens":9223372036854775807,"output_tokens":1,"total_tokens":9223372036854775808}"#,
        r#"{"last_token_usage":{}}"#,
    ] {
        assert!(parser::usage(raw).is_none());
    }
    let mut h = Harness::new();
    let mut r = modern("main", "large", 9007199254740993, 9007199254740993);
    r["payload"]["usage"]
        .as_object_mut()
        .unwrap()
        .remove("cached_input_tokens");
    r["payload"]["usage"]["reasoning_output_tokens"] = json!(1);
    write(&h.log(), &[meta("main"), r]);
    h.scan();
    let s = h.snapshot();
    let totals = s.total.unwrap();
    assert_eq!(totals.total_tokens, "9007199254740993");
    assert_eq!(totals.cached_input_tokens, None);
    assert_eq!(totals.reasoning_output_tokens, None);
    assert_eq!(s.status, "partial");
    let mut h = Harness::new();
    write(
        &h.log(),
        &[meta("main"), modern("main", "max", i64::MAX, i64::MAX)],
    );
    h.scan();
    assert_eq!(h.total(), i64::MAX.to_string());
    append(&h.log(), &[modern("main", "overflow", 1, 1)]);
    h.scan();
    let root = h.source.resolve().unwrap().1;
    assert_eq!(
        aggregate::query(&mut h.db, &root, Utc::now(), chrono_tz::UTC)
            .unwrap_err()
            .0,
        "aggregateOverflow"
    );
}

#[test]
fn streaming_half_line_crlf_utf8_bad_and_oversize_are_bounded() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("中文线程")]);
    let r = modern("中文线程", "response", 120, 120);
    let serialized = format!("{r}\r\n");
    let split = serialized.find("中文").unwrap() + 1;
    {
        let mut f = fs::OpenOptions::new().append(true).open(h.log()).unwrap();
        f.write_all(&serialized.as_bytes()[..split]).unwrap();
    }
    h.scan();
    assert_eq!(h.total(), "0");
    assert_eq!(h.snapshot().status, "partial");
    {
        let mut f = fs::OpenOptions::new().append(true).open(h.log()).unwrap();
        f.write_all(&serialized.as_bytes()[split..]).unwrap();
        f.write_all(b"not-json\n").unwrap();
        let bytes = vec![b'x'; super::reader::LINE_LIMIT + 1];
        f.write_all(&bytes).unwrap();
        f.write_all(b"\n").unwrap();
    }
    append(
        &h.log(),
        &[
            modern("中文线程", "r2", 50, 170),
            json!({"type":"event_msg","payload":{"type":"token_count","info":null}}),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "170");
    let s = h.snapshot();
    assert_eq!(s.quality.issue_counts["badLine"], "1");
    assert_eq!(s.quality.issue_counts["oversizeLine"], "1");
    h.scan();
    assert_eq!(h.total(), "170");
}

#[test]
fn first_cumulative_prefix_and_missing_response_never_backfill_guesses() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[meta("main"), legacy(1000, 120), legacy(1050, 50)],
    );
    h.scan();
    assert_eq!(h.total(), "50");
    assert_eq!(h.snapshot().status, "partial");
    let mut h = Harness::new();
    let mut r = modern("main", "x", 120, 120);
    r["payload"].as_object_mut().unwrap().remove("response_id");
    write(&h.log(), &[meta("main"), r, legacy(120, 120)]);
    h.scan();
    assert_eq!(h.total(), "0");
    assert_eq!(h.snapshot().status, "partial");
}

#[test]
fn empty_voice_session_and_privacy_whitelist() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            json!({"type":"response_item","payload":{"role":"user","content":"SECRET-CHAT","audio_duration":1000}}),
        ],
    );
    h.scan();
    assert_eq!(h.snapshot().status, "empty");
    assert_eq!(h.snapshot().coverage.threads_without_usage, 1);
    append(&h.log(), &[modern("main", "r1", 120, 120)]);
    h.scan();
    h.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
        .unwrap();
    let bytes = fs::read(&h.path).unwrap();
    for forbidden in [
        "SECRET-CWD",
        "SECRET-PROMPT",
        "SECRET-CHAT",
        "shared-session",
    ] {
        assert!(!bytes
            .windows(forbidden.len())
            .any(|w| w == forbidden.as_bytes()));
    }
    assert!(!serde_json::to_string(&h.snapshot())
        .unwrap()
        .contains("rollout-synthetic"));
}

#[test]
fn transaction_errors_rollback_facts_and_checkpoint_together() {
    for point in ["facts", "checkpoint", "committed"] {
        let mut h = Harness::new();
        write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
        h.scan();
        let old_offset: i64 =
            h.db.query_row("SELECT max(offset) FROM source_files", [], |r| r.get(0))
                .unwrap();
        append(&h.log(), &[modern("main", "r2", 50, 170)]);
        normalize::FAILURE.with(|f| f.set(Some(point)));
        assert!(h
            .scanner
            .scan(&mut h.db, &h.source, &AtomicBool::new(false), |_| {})
            .is_err());
        normalize::FAILURE.with(|f| f.set(None));
        let new_offset: i64 =
            h.db.query_row("SELECT max(offset) FROM source_files", [], |r| r.get(0))
                .unwrap();
        if point == "committed" {
            assert!(new_offset > old_offset);
            assert_eq!(h.total(), "170");
        } else {
            assert_eq!(new_offset, old_offset);
            assert_eq!(h.total(), "120");
        }
        h.restart();
        h.scan();
        assert_eq!(h.total(), "170");
    }
}

#[test]
fn database_busy_disk_full_unknown_versions_and_corruption_preserve_files() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    append(&h.log(), &[modern("main", "r2", 50, 170)]);
    let other = store::open(&h.path).unwrap();
    other.execute_batch("BEGIN IMMEDIATE").unwrap();
    assert_eq!(
        h.scanner
            .scan(&mut h.db, &h.source, &AtomicBool::new(false), |_| {})
            .unwrap_err()
            .0,
        "databaseBusy"
    );
    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(h.total(), "120");
    h.scan();
    assert_eq!(h.total(), "170");
    let gen = store::generation(&h.db).unwrap();
    h.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA max_page_count=1;")
        .unwrap();
    let result = h.db.execute(
        "CREATE TABLE simulated_full AS SELECT randomblob(10000000)",
        [],
    );
    assert!(result.is_err());
    assert_eq!(store::generation(&h.db).unwrap(), gen);
    assert_eq!(h.total(), "170");
    for pragma in [
        "PRAGMA user_version=999",
        "UPDATE statistics_meta SET parser_version=999",
    ] {
        let mut h = Harness::new();
        write(&h.log(), &[meta("main"), legacy(120, 120)]);
        h.scan();
        h.db.execute_batch(pragma).unwrap();
        h.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .unwrap();
        let before = fs::read(&h.path).unwrap();
        assert!(store::open(&h.path).is_err());
        assert_eq!(before, fs::read(&h.path).unwrap());
    }
    let temp = tempfile::tempdir().unwrap();
    let bad = temp.path().join("corrupt.sqlite3");
    fs::write(&bad, b"corrupt synthetic database only").unwrap();
    let before = fs::read(&bad).unwrap();
    assert!(store::open(&bad).is_err());
    assert_eq!(before, fs::read(&bad).unwrap());
}

#[test]
fn consistent_online_backup_includes_wal_and_deleted_source_history() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    let backup = h.temp.path().join("verified.sqlite3");
    store::backup(&h.db, &backup).unwrap();
    fs::remove_file(h.log()).unwrap();
    let mut recovered = store::open(&backup).unwrap();
    let root = h.source.resolve().unwrap().1;
    assert_eq!(
        aggregate::query(&mut recovered, &root, Utc::now(), chrono_tz::UTC)
            .unwrap()
            .total
            .unwrap()
            .total_tokens,
        "120"
    );
    assert!(store::backup(&h.db, &backup).is_err());
}

#[test]
#[ignore = "helper run only by the crash recovery test in a marked temporary directory"]
fn crash_child() {
    let base = PathBuf::from(std::env::var_os("TOKEN_TEST_TEMP").unwrap())
        .canonicalize()
        .unwrap();
    assert!(base.starts_with(std::env::temp_dir().canonicalize().unwrap()));
    assert_eq!(
        fs::read(base.join("synthetic-test-marker")).unwrap(),
        b"synthetic-only"
    );
    let point = std::env::var("TOKEN_TEST_POINT").unwrap();
    let point = match point.as_str() {
        "facts" => "facts",
        "checkpoint" => "checkpoint",
        "committed" => "committed",
        "replacement" => "replacement",
        _ => panic!("invalid test hook"),
    };
    let mut db = store::open(&base.join("app/token-statistics.sqlite3")).unwrap();
    let source = Source::configured(Some(base.join("人工 Codex").into_os_string()), None).unwrap();
    normalize::FAILURE.with(|v| v.set(Some(point)));
    normalize::EXIT_ON_FAILURE.with(|v| v.set(true));
    Scanner::new()
        .scan(&mut db, &source, &AtomicBool::new(false), |_| {})
        .unwrap();
    panic!("crash hook not reached");
}

#[test]
fn abrupt_process_exit_recovers_wal_before_after_commit_and_replacement() {
    for point in ["facts", "checkpoint", "committed", "replacement"] {
        let mut h = Harness::new();
        fs::write(
            h.temp.path().join("synthetic-test-marker"),
            b"synthetic-only",
        )
        .unwrap();
        if point == "replacement" {
            write(
                &h.log(),
                &[
                    meta("main"),
                    legacy(1000, 1000),
                    turn("turn-a"),
                    legacy(1120, 120),
                ],
            );
            h.scan();
            write(
                &h.home.join("sessions/richer.jsonl"),
                &[
                    meta("main"),
                    legacy(1000, 1000),
                    turn("turn-a"),
                    modern("main", "r1", 120, 120),
                    legacy(1120, 120),
                ],
            );
        } else {
            write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
            h.scan();
            append(&h.log(), &[modern("main", "r2", 50, 170)]);
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "token_stats::tests::crash_child", "--ignored"])
            .env("TOKEN_TEST_TEMP", h.temp.path())
            .env("TOKEN_TEST_POINT", point)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(91));
        h.restart();
        assert_eq!(
            h.total(),
            if point == "replacement" {
                "1120"
            } else if point == "committed" {
                "170"
            } else {
                "120"
            }
        );
        h.scan();
        assert_eq!(
            h.total(),
            if point == "replacement" {
                "1120"
            } else {
                "170"
            }
        );
    }
}

#[test]
fn concurrent_refresh_is_coalesced_and_queries_use_committed_generation() {
    use super::service::{TokenStatisticsService, Trigger};
    use std::{
        sync::{mpsc, Arc},
        time::{Duration, Instant},
    };
    let trigger = Arc::new(Trigger::default());
    let mut joins = Vec::new();
    for _ in 0..16 {
        let t = trigger.clone();
        joins.push(std::thread::spawn(move || {
            for _ in 0..100 {
                t.request();
            }
        }));
    }
    for j in joins {
        j.join().unwrap();
    }
    assert!(trigger.wait(Duration::ZERO));
    let begin = Instant::now();
    assert!(trigger.wait(Duration::from_millis(20)));
    assert!(begin.elapsed() >= Duration::from_millis(15));
    trigger.cancel();
    assert!(!trigger.wait(Duration::ZERO));
    let h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    let (send, receive) = mpsc::channel();
    let service = TokenStatisticsService::start_source(
        Some(h.path.clone()),
        Ok(h.source.clone()),
        move |event| {
            let _ = send.send(serde_json::to_value(event).unwrap());
        },
    );
    struct StopOnDrop(TokenStatisticsService);
    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.stop();
        }
    }
    let _stop = StopOnDrop(service.clone());
    // Startup is not a performance assertion: wait for the worker's completion
    // event instead of repeatedly opening SQLite while it initializes on CI.
    let deadline = Instant::now() + Duration::from_secs(30);
    let completed = loop {
        let event = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|error| {
                let snapshot = service.query();
                panic!(
                    "startup completion not received ({error}): status={}, generation={}, warnings={:?}",
                    snapshot.status, snapshot.generation, snapshot.quality.warning_codes
                );
            });
        if event["scanning"] == false {
            break event;
        }
    };
    let initial = service.query();
    assert_eq!(
        initial.status, "ready",
        "{:?}",
        initial.quality.warning_codes
    );
    assert_eq!(
        initial.generation,
        completed["generation"].as_str().unwrap()
    );
    assert!(initial.generation.parse::<u64>().unwrap() > 0);
    assert_eq!(initial.source_id.as_deref(), completed["sourceId"].as_str());
    assert_eq!(initial.total.unwrap().total_tokens, "120");
    let mut joins = Vec::new();
    for _ in 0..8 {
        let s = service.clone();
        joins.push(std::thread::spawn(move || {
            for _ in 0..20 {
                s.refresh();
                let value = s.query();
                assert_eq!(value.total.unwrap().total_tokens, "120");
            }
        }));
    }
    for j in joins {
        j.join().unwrap();
    }
}

#[test]
fn scan_failure_retains_confirmed_empty_and_future_only_results() {
    use super::service::TokenStatisticsService;
    use std::{sync::mpsc, time::Duration};
    for future_only in [false, true] {
        let h = Harness::new();
        if future_only {
            let mut r = modern("main", "future", 120, 120);
            r["timestamp"] = json!("2099-01-01T00:00:00Z");
            write(&h.log(), &[meta("main"), r]);
        }
        let (send, receive) = mpsc::channel();
        let service = TokenStatisticsService::start_source(
            Some(h.path.clone()),
            Ok(h.source.clone()),
            move |event| {
                let _ = send.send(serde_json::to_value(event).unwrap());
            },
        );
        let wait_for_scan = || loop {
            let event = receive.recv_timeout(Duration::from_secs(5)).unwrap();
            if event["scanning"] == false {
                break;
            }
        };
        wait_for_scan();
        let before = service.query();
        assert_eq!(before.status, if future_only { "partial" } else { "empty" });
        assert_eq!(before.total.unwrap().total_tokens, "0");
        fs::rename(&h.home, h.temp.path().join("temporarily-offline")).unwrap();
        service.refresh();
        wait_for_scan();
        let after = service.query();
        service.stop();
        assert_eq!(after.status, "partial");
        assert!(after.is_stale);
        assert_eq!(after.total.unwrap().total_tokens, "0");
        assert_eq!(after.last_success_at, before.last_success_at);
        assert_eq!(
            after.quality.future_deferred_count,
            if future_only { "1" } else { "0" }
        );
    }
}

#[cfg(unix)]
#[test]
fn safe_unicode_paths_links_permissions_and_cancelled_discovery() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), legacy(120, 120)]);
    h.scan();
    let outside = h.temp.path().join("outside.jsonl");
    write(&outside, &[meta("other"), modern("other", "x", 999, 999)]);
    symlink(&outside, h.home.join("sessions/escape.jsonl")).unwrap();
    symlink(h.home.join("sessions"), h.home.join("sessions/loop")).unwrap();
    h.scan();
    assert_eq!(h.total(), "120");
    assert_eq!(h.snapshot().status, "partial");
    let before = store::generation(&h.db).unwrap();
    assert!(h
        .scanner
        .scan(&mut h.db, &h.source, &AtomicBool::new(true), |_| {})
        .is_err());
    assert_eq!(store::generation(&h.db).unwrap(), before);
    let path = h.log();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o0)).unwrap();
    h.scan();
    assert_eq!(h.total(), "120");
    assert!(h.snapshot().is_stale);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    h.scan();
    assert_eq!(h.total(), "120");
}

#[test]
#[ignore = "1 GiB synthetic performance run; execute explicitly with --ignored --nocapture"]
fn synthetic_gib_backfill_and_idle_increment() {
    let mut h = Harness::new();
    let mut f = std::io::BufWriter::new(fs::File::create(h.log()).unwrap());
    writeln!(f, "{}", meta("performance-main")).unwrap();
    let padding = "s".repeat(65500);
    let body =
        format!("{{\"type\":\"response_item\",\"payload\":{{\"synthetic\":\"{padding}\"}}}}\n");
    let mut responses = 0i64;
    for i in 0..16384 {
        f.write_all(body.as_bytes()).unwrap();
        if i % 16 == 0 {
            responses += 1;
            writeln!(
                f,
                "{}",
                modern(
                    "performance-main",
                    &format!("r{responses}"),
                    120,
                    responses * 120
                )
            )
            .unwrap();
        }
    }
    f.flush().unwrap();
    drop(f);
    let bytes = fs::metadata(h.log()).unwrap().len();
    let begin = std::time::Instant::now();
    h.scan();
    let elapsed = begin.elapsed();
    let s = h.snapshot();
    assert_eq!(s.total.unwrap().total_tokens, (responses * 120).to_string());
    assert_eq!(s.coverage.read_bytes, bytes);
    println!("PERF bytes={bytes} responses={responses} backfill_ms={} read_bytes={} integrity_bytes={} sqlite={}",elapsed.as_millis(),s.coverage.read_bytes,s.coverage.integrity_read_bytes,rusqlite::version());
    let begin = std::time::Instant::now();
    h.scan();
    let s = h.snapshot();
    println!(
        "PERF idle_ms={} read_bytes={} integrity_bytes={}",
        begin.elapsed().as_millis(),
        s.coverage.read_bytes,
        s.coverage.integrity_read_bytes
    );
    assert_eq!(s.coverage.read_bytes, 0);
    assert_eq!(s.coverage.integrity_read_bytes, 0);
    let begin = std::time::Instant::now();
    h.restart();
    h.scan();
    let s = h.snapshot();
    println!(
        "PERF restart_ms={} read_bytes={} integrity_bytes={}",
        begin.elapsed().as_millis(),
        s.coverage.read_bytes,
        s.coverage.integrity_read_bytes
    );
    assert_eq!(s.coverage.read_bytes, 0);
}

#[test]
fn mixed_thread_continuation_and_late_response_after_switch() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            modern("main", "r1", 120, 120),
            legacy(1120, 120),
        ],
    );
    h.scan();
    h.restart();
    write(
        &h.home.join("sessions/continued.jsonl"),
        &[meta("main"), modern("main", "r2", 50, 170)],
    );
    h.scan();
    assert_eq!(h.total(), "1170");
    assert_eq!(h.snapshot().status, "ready");
    append(&h.log(), &[modern("main", "late-unmapped", 120, 120)]);
    h.scan();
    assert_eq!(h.total(), "1170");
    assert_eq!(h.snapshot().status, "partial");
}

#[test]
fn invalid_timestamp_type_keeps_confirmed_usage_undated() {
    let mut h = Harness::new();
    let mut r = modern("中文", "r", 120, 120);
    r["timestamp"] = json!(123456);
    write(&h.log(), &[meta("中文"), r]);
    h.scan();
    assert_eq!(h.total(), "120");
    assert_eq!(h.snapshot().undated_totals.unwrap().total_tokens, "120");
    let escaped = br#"{"type":"session_meta","payload":{"id":"\u4e2d\u6587"}}"#;
    assert!(matches!(
        parser::parse(escaped),
        super::model::Event::Meta { .. }
    ));
}

#[test]
fn collector_sqlite_full_does_not_advance_checkpoint() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    h.scan();
    let old_offset: i64 =
        h.db.query_row("SELECT max(offset) FROM source_files", [], |r| r.get(0))
            .unwrap();
    h.db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA max_page_count=1;")
        .unwrap();
    let values: Vec<_> = (1..3000)
        .map(|n| modern("main", &format!("fill{n}"), 1, 120 + n))
        .collect();
    append(&h.log(), &values);
    let result = h
        .scanner
        .scan(&mut h.db, &h.source, &AtomicBool::new(false), |_| {});
    assert_eq!(result.unwrap_err().0, "persistenceDegraded");
    assert_eq!(h.total(), "120");
    assert_eq!(
        h.db.query_row("SELECT max(offset) FROM source_files", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        old_offset
    );
}

// Tauri's mock runtime test binary currently fails to start on Windows with
// STATUS_ENTRYPOINT_NOT_FOUND before Rust can execute any test. Keep the full
// IPC exercise on supported hosts and cover the Windows registration contract
// without constructing the affected runtime. See tauri-apps/tauri#13419.
#[cfg(not(target_os = "windows"))]
#[test]
fn tauri_ipc_contract_uses_registered_independent_commands() {
    use super::service::TokenStatisticsService;
    use std::time::{Duration, Instant};
    let h = Harness::new();
    write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
    let service =
        TokenStatisticsService::start_source(Some(h.path.clone()), Ok(h.source.clone()), |_| {});
    let begin = Instant::now();
    while service.query().status != "ready" {
        assert!(begin.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(5));
    }
    let app = tauri::test::mock_builder()
        .manage(service.clone())
        .invoke_handler(tauri::generate_handler![
            super::service::get_token_statistics,
            super::service::refresh_token_statistics
        ])
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "widget", Default::default())
        .build()
        .unwrap();
    let invoke = |name: &str| {
        tauri::test::get_ipc_response(
            &window,
            tauri::webview::InvokeRequest {
                cmd: name.into(),
                callback: tauri::ipc::CallbackFn(0),
                error: tauri::ipc::CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: tauri::ipc::InvokeBody::default(),
                headers: Default::default(),
                invoke_key: tauri::test::INVOKE_KEY.into(),
            },
        )
        .unwrap()
        .deserialize::<Value>()
        .unwrap()
    };
    let result = invoke("get_token_statistics");
    assert_eq!(result["scope"], "localCodexHome");
    assert_eq!(result["sourceId"], service.query().source_id.unwrap());
    assert_eq!(result["sourceId"].as_str().unwrap().len(), 64);
    assert!(!result["sourceId"].as_str().unwrap().contains('/'));
    assert_eq!(result["total"]["totalTokens"], "120");
    assert!(result["generation"].is_string());
    assert_eq!(invoke("refresh_token_statistics")["queued"], true);
    service.stop();
}

#[cfg(target_os = "windows")]
#[test]
fn tauri_ipc_contract_registration_is_statically_checked_on_windows() {
    let source = include_str!("../lib.rs");
    assert!(source.contains("tauri::generate_handler!["));
    assert!(source.contains("token_stats::service::get_token_statistics"));
    assert!(source.contains("token_stats::service::refresh_token_statistics"));
}

#[test]
fn daily_integrity_check_detects_middle_rewrite_with_unchanged_mtime() {
    let mut h = Harness::new();
    let body = json!({"type":"response_item","payload":{"content":"synthetic".repeat(10000)}});
    write(
        &h.log(),
        &[
            meta("main"),
            modern("main", "first", 120, 120),
            body.clone(),
            modern("main", "middle-a", 50, 170),
            body,
            modern("main", "last", 20, 190),
        ],
    );
    h.scan();
    let verified = Utc::now().timestamp() - 3600;
    h.db.execute("UPDATE source_files SET verified_at=?1", [verified])
        .unwrap();
    append(&h.log(), &[modern("main", "zero", 0, 190)]);
    h.scan();
    // Appends must not postpone the daily full check indefinitely.
    assert_eq!(
        h.db.query_row("SELECT verified_at FROM source_files LIMIT 1", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        verified
    );
    let mtime = fs::metadata(h.log()).unwrap().modified().unwrap();
    let text = fs::read_to_string(h.log())
        .unwrap()
        .replace("middle-a", "middle-b");
    fs::write(h.log(), text).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .open(h.log())
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(mtime))
        .unwrap();
    h.scan();
    assert_eq!(h.total(), "190");
    assert_eq!(h.snapshot().coverage.read_bytes, 0);
    h.db.execute("UPDATE source_files SET verified_at=0", [])
        .unwrap();
    h.scan();
    assert_eq!(h.total(), "240");
    assert!(h.snapshot().coverage.integrity_read_bytes > 10000);
}

#[test]
fn observed_child_without_usage_reports_coverage_gap() {
    let mut h = Harness::new();
    let mut child = meta("child");
    child["payload"]["parent_thread_id"] = json!("main");
    write(&h.log(), &[child]);
    h.scan();
    let s = h.snapshot();
    assert_eq!(s.status, "partial");
    assert_eq!(s.quality.issue_counts["childUsageMissing"], "1");
}

#[test]
fn verified_reconciliation_can_reduce_a_synthetic_duplicate_committed_state() {
    use super::model::{key, Event, Fact};
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            legacy(1120, 120),
        ],
    );
    h.scan();
    // Simulate an already committed duplicate fact, NOT a claimed historical migration.
    let r = modern("main", "r1", 120, 120);
    let Event::Modern(record) = parser::parse(r.to_string().as_bytes()) else {
        panic!("fixture")
    };
    let root = h.source.resolve().unwrap().1;
    let id = key(&[&root, "response", &record.response]);
    let tx = h.db.transaction().unwrap();
    store::add_fact(
        &tx,
        &root,
        &Fact {
            id: id.clone(),
            thread: record.thread.clone(),
            usage: record.usage.clone(),
            at: record.at.clone(),
            end: None,
            time_status: "dated".into(),
            format: "response".into(),
        },
    )
    .unwrap();
    store::bind(&tx, &root, "response", &record.response, &id).unwrap();
    store::bump(&tx).unwrap();
    tx.commit().unwrap();
    assert_eq!(h.total(), "1240");
    write(
        &h.home.join("sessions/richer.jsonl"),
        &[
            meta("main"),
            legacy(1000, 1000),
            turn("turn-a"),
            r,
            legacy(1120, 120),
        ],
    );
    h.scan();
    assert_eq!(h.total(), "1120");
    h.restart();
    h.scan();
    assert_eq!(h.total(), "1120");
}

#[test]
fn failed_or_partial_tail_deleted_later_remains_a_reported_gap() {
    for fail in [false, true] {
        let mut h = Harness::new();
        write(&h.log(), &[meta("main"), modern("main", "r1", 120, 120)]);
        h.scan();
        if fail {
            append(&h.log(), &[modern("main", "r2", 50, 170)]);
            normalize::FAILURE.with(|f| f.set(Some("checkpoint")));
            assert!(h
                .scanner
                .scan(&mut h.db, &h.source, &AtomicBool::new(false), |_| {})
                .is_err());
            normalize::FAILURE.with(|f| f.set(None));
        } else {
            fs::OpenOptions::new()
                .append(true)
                .open(h.log())
                .unwrap()
                .write_all(b"{\"type\":")
                .unwrap();
            h.scan();
        }
        fs::remove_file(h.log()).unwrap();
        h.restart();
        h.scan();
        assert_eq!(h.total(), "120");
        let s = h.snapshot();
        assert_eq!(s.status, "partial");
        assert_eq!(s.quality.issue_counts["uncommittedSourceTail"], "1");
    }
}

fn model_turn(id: &str, model: &str) -> Value {
    json!({"type":"turn_context","payload":{"turn_id":id,"model":model,"instructions":"SECRET-PROMPT","tools":["SECRET-TOOL"]}})
}
fn assert_model_invariants(snapshot: &aggregate::Snapshot) {
    let p = &snapshot.model_statistics.as_ref().unwrap().periods;
    for (overview, period) in [(&snapshot.today, &p.today), (&snapshot.total, &p.total)] {
        assert_eq!(overview.as_ref().unwrap().total_tokens, period.total_tokens);
    }
    for period in [&p.today, &p.last7_days, &p.last30_days, &p.total]
        .into_iter()
        .chain(p.quota_period.iter())
    {
        let total: i128 = period.total_tokens.parse().unwrap();
        assert_eq!(
            period
                .models
                .iter()
                .map(|r| r.tokens.parse::<i128>().unwrap())
                .sum::<i128>(),
            total
        );
        let mut previous = i128::MAX;
        for (index, row) in period.models.iter().enumerate() {
            let n: i128 = row.tokens.parse().unwrap();
            assert!(n > 0);
            if row.model == "unknown" {
                assert_eq!(index + 1, period.models.len());
            } else {
                assert!(n <= previous);
                previous = n;
            }
            assert_eq!(row.share, ((n * 1000 + total / 2) / total) as f64 / 10.0);
        }
        if total == 0 {
            assert!(period.models.is_empty());
        }
    }
}
fn model_rows(snapshot: &aggregate::Snapshot) -> Vec<(String, String)> {
    assert_model_invariants(snapshot);
    snapshot
        .model_statistics
        .as_ref()
        .unwrap()
        .periods
        .total
        .models
        .iter()
        .map(|r| (r.model.clone(), r.tokens.clone()))
        .collect()
}

#[test]
fn model_parser_preserves_slug_and_ignores_bodies_and_invalid_optional_model() {
    use super::model::Event;
    for (value, expected) in [
        (
            json!("gpt-Synthetic.future-α"),
            Some("gpt-Synthetic.future-α"),
        ),
        (Value::Null, None),
        (json!({"text":"SECRET"}), None),
        (json!(42), None),
    ] {
        let mut event = model_turn("a", "placeholder");
        event["payload"]["model"] = value;
        match parser::parse(event.to_string().as_bytes()) {
            Event::Turn(Some(_), model, _) => assert_eq!(model.as_deref(), expected),
            _ => panic!("model metadata must not invalidate the accounting turn"),
        }
    }
    assert!(matches!(
        parser::parse(
            br#"{"type":"response_item","payload":{"model":"SECRET","content":"SECRET"}}"#
        ),
        Event::Ignore
    ));
}

#[test]
fn modern_models_use_explicit_turn_not_previous_turn_and_keep_unknown_last() {
    let mut h = Harness::new();
    let mut second = modern("main", "r2", 200, 300);
    second["payload"]["turn_id"] = json!("turn-b");
    let mut unlinked = modern("main", "r3", 400, 700);
    unlinked["payload"]["turn_id"] = json!("absent");
    let mut missing = modern("main", "r4", 300, 1000);
    missing["payload"]
        .as_object_mut()
        .unwrap()
        .remove("turn_id");
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "synthetic-a"),
            modern("main", "r1", 100, 100),
            model_turn("turn-b", "synthetic-b"),
            second,
            unlinked,
            missing,
        ],
    );
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("synthetic-b".into(), "200".into()),
            ("synthetic-a".into(), "100".into()),
            ("unknown".into(), "700".into())
        ]
    );
    append(&h.log(), &[model_turn("turn-b", "synthetic-conflict")]);
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("synthetic-a".into(), "100".into()),
            ("unknown".into(), "900".into())
        ]
    );
    h.scanner = Scanner::new();
    h.scan();
    assert_eq!(h.total(), "1000");
}

#[test]
fn legacy_model_boundaries_missing_context_and_uncertain_delta_are_conservative() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "synthetic-a"),
            legacy(100, 100),
            turn("turn-b"),
            legacy(200, 100),
            model_turn("turn-c", "synthetic-c"),
            json!({"type":"event_msg","payload":{"type":"task_complete"}}),
            legacy(300, 100),
            model_turn("turn-d", "synthetic-d"),
            legacy(500, 1),
        ],
    );
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("synthetic-a".into(), "100".into()),
            ("unknown".into(), "400".into())
        ]
    );
}

#[test]
fn model_conflict_across_duplicate_response_turns_does_not_change_facts() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "synthetic-a"),
            modern("main", "r1", 100, 100),
        ],
    );
    h.scan();
    let mut duplicate = modern("main", "r1", 100, 100);
    duplicate["payload"]["turn_id"] = json!("turn-b");
    append(&h.log(), &[model_turn("turn-b", "synthetic-b"), duplicate]);
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![("unknown".into(), "100".into())]
    );
}

// Snapshot the complete V1 accounting tables, including source offsets, identities,
// active flags and reconciliation. Model-only reads must leave every value intact.
fn accounting_dump(db: &rusqlite::Connection) -> Vec<String> {
    let mut out = Vec::new();
    for table in [
        "token_facts",
        "fact_identities",
        "fact_sources",
        "legacy_events",
        "reconciliation_candidates",
        "candidate_sources",
        "reconciliation_links",
        "file_chunks",
    ] {
        let mut st = db
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let count = st.column_count();
        let rows = st
            .query_map([], |r| {
                Ok((0..count)
                    .map(|i| format!("{:?}", r.get_ref(i).unwrap()))
                    .collect::<Vec<_>>()
                    .join("|"))
            })
            .unwrap();
        out.extend(rows.map(|r| format!("{table}:{}", r.unwrap())));
    }
    let mut st = db
        .prepare("SELECT id,offset,cursor FROM source_files ORDER BY id")
        .unwrap();
    out.extend(
        st.query_map([], |r| {
            Ok(format!(
                "{}|{}|{}",
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?
            ))
        })
        .unwrap()
        .map(|r| r.unwrap()),
    );
    out
}

#[test]
fn v1_migration_and_metadata_backfill_preserve_all_accounting_and_deleted_sources() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "synthetic-a"),
            modern("main", "r1", 120, 120),
        ],
    );
    let deleted = h.home.join("sessions/deleted.jsonl");
    write(
        &deleted,
        &[
            meta("deleted"),
            model_turn("turn-a", "synthetic-deleted"),
            modern("deleted", "r2", 230, 230),
        ],
    );
    h.scan();
    let before = accounting_dump(&h.db);
    let snapshot = h.snapshot();
    let totals = [
        snapshot.today.unwrap().total_tokens,
        snapshot.this_week.unwrap().total_tokens,
        snapshot.this_month.unwrap().total_tokens,
        snapshot.total.unwrap().total_tokens,
    ];
    // Reconstruct exact V1: its unchanged schema.sql plus original accounting rows.
    h.db.execute_batch("DROP TABLE quota_snapshots; DROP TABLE model_checkpoints; DROP TABLE model_identities; DROP TABLE model_turns; DROP TABLE model_repairs; DROP INDEX model_fact_lookup; DROP INDEX model_source_lookup; PRAGMA user_version=1;").unwrap();
    fs::remove_file(&deleted).unwrap();
    drop(h.db);
    h.db = store::open(&h.path).unwrap();
    assert_eq!(accounting_dump(&h.db), before);
    assert_eq!(
        h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        super::SCHEMA_VERSION
    );
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![("unknown".into(), "350".into())]
    );
    for _ in 0..2 {
        h.scanner = Scanner::new();
        h.scan();
        assert_eq!(accounting_dump(&h.db), before);
        let s = h.snapshot();
        assert_eq!(
            model_rows(&s),
            vec![
                ("synthetic-a".into(), "120".into()),
                ("unknown".into(), "230".into())
            ]
        );
        assert_eq!(
            [
                s.today.unwrap().total_tokens,
                s.this_week.unwrap().total_tokens,
                s.this_month.unwrap().total_tokens,
                s.total.unwrap().total_tokens
            ],
            totals
        );
    }
    let more = modern("main", "r3", 30, 150);
    append(&h.log(), &[more]);
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("synthetic-a".into(), "150".into()),
            ("unknown".into(), "230".into())
        ]
    );
}

#[test]
fn failed_v1_migration_rolls_back_and_foreign_v1_database_is_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("v1.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    // Force failure after the first CREATE; the complete migration must roll back.
    db.execute_batch("CREATE TABLE model_identities(blocker TEXT);")
        .unwrap();
    assert!(store::open(&path).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name='model_turns'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    db.execute_batch("DROP TABLE model_identities; PRAGMA application_id=123;")
        .unwrap();
    let before = fs::read(&path).unwrap();
    assert!(store::open(&path).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn late_model_metadata_initialization_failure_rolls_back_all_ddl() {
    for version in [1, 2] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("late-migration.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        if version == 2 {
            db.execute_batch(include_str!("model_schema.sql")).unwrap();
        }
        // Inject a failure at the last index, after the model tables and version.
        db.execute_batch("CREATE TABLE model_source_lookup(blocker TEXT)")
            .unwrap();
        let before = accounting_dump(&db);
        assert!(store::open(&path).is_err());
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            version
        );
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM sqlite_master WHERE name='model_repairs'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        if version == 1 {
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM sqlite_master WHERE name IN ('model_turns','model_identities','model_checkpoints','model_fact_lookup')",
                    [],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                0
            );
        }
        assert_eq!(accounting_dump(&db), before);
        db.execute_batch("DROP TABLE model_source_lookup").unwrap();
        let repaired = store::open(&path).unwrap();
        assert_eq!(
            repaired
                .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            super::SCHEMA_VERSION
        );
        assert_eq!(accounting_dump(&repaired), before);
    }
}

#[test]
fn model_zero_huge_tokens_and_natural_period_boundaries() {
    let mut h = Harness::new();
    assert_model_invariants(&h.snapshot());
    let mut values = vec![meta("main")];
    let huge = 9_007_199_254_740_993i64;
    for (i, at) in [
        "2026-08-01T01:00:00Z",
        "2026-09-01T01:00:00Z",
        "2026-09-04T01:00:00Z",
        "2026-09-05T01:00:00Z",
        "2026-09-06T01:00:00Z",
    ]
    .iter()
    .enumerate()
    {
        values.push(model_turn(&format!("t{i}"), &format!("synthetic-{i}")));
        let mut r = modern("main", &format!("r{i}"), huge, huge * (i as i64 + 1));
        r["timestamp"] = json!(at);
        r["payload"]["turn_id"] = json!(format!("t{i}"));
        values.push(r);
    }
    write(&h.log(), &values);
    h.scan();
    let s = h.snapshot();
    assert_model_invariants(&s);
    let p = &s.model_statistics.unwrap().periods;
    assert_eq!(p.today.models.len(), 1);
    assert!(p.quota_period.is_none());
    assert_eq!(p.last30_days.models.len(), 3);
    assert_eq!(p.total.models.len(), 4);
    assert_eq!(p.today.models[0].tokens, huge.to_string());
    assert_eq!(p.last30_days.models[0].share, 33.3);
    assert_model_invariants(&h.query("2026-09-07T00:01:00Z", "Asia/Shanghai"));
    assert_model_invariants(&h.query("2026-10-01T00:01:00Z", "Asia/Shanghai"));
}

#[test]
fn conflicted_source_cannot_poison_a_clean_turn_model() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "gpt-5.6-sol"),
            modern("main", "r1", 100, 100),
        ],
    );
    let broken = h.home.join("sessions/broken.jsonl");
    write(
        &broken,
        &[
            meta("unrelated"),
            meta("main"),
            model_turn("turn-a", "gpt-5.6-terra"),
        ],
    );
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![("gpt-5.6-sol".into(), "100".into())]
    );
    // Recreate the old bug, including a completed metadata checkpoint.
    h.db.execute("UPDATE model_turns SET conflict=1", [])
        .unwrap();
    h.db.execute("DELETE FROM model_repairs", []).unwrap();
    let before = accounting_dump(&h.db);
    let s = h.snapshot();
    let totals = [
        s.today.unwrap().total_tokens,
        s.this_week.unwrap().total_tokens,
        s.this_month.unwrap().total_tokens,
        s.total.unwrap().total_tokens,
    ];
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![("unknown".into(), "100".into())]
    );
    for repaired in [true, false] {
        assert_eq!(
            super::reader::repair_models(
                &mut h.db,
                &h.source,
                &AtomicBool::new(false),
                &mut Default::default()
            )
            .unwrap(),
            repaired
        );
        assert_eq!(accounting_dump(&h.db), before);
        let s = h.snapshot();
        assert_eq!(model_rows(&s), vec![("gpt-5.6-sol".into(), "100".into())]);
        assert_eq!(
            [
                s.today.unwrap().total_tokens,
                s.this_week.unwrap().total_tokens,
                s.this_month.unwrap().total_tokens,
                s.total.unwrap().total_tokens
            ],
            totals
        );
    }
    append(
        &h.log(),
        &[
            model_turn("turn-b", "gpt-5.6-terra"),
            {
                let mut r = modern("main", "r2", 200, 300);
                r["payload"]["turn_id"] = json!("turn-b");
                r
            },
            model_turn("turn-c", "gpt-6-astra"),
            {
                let mut r = modern("main", "r3", 300, 600);
                r["payload"]["turn_id"] = json!("turn-c");
                r
            },
        ],
    );
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("gpt-6-astra".into(), "300".into()),
            ("gpt-5.6-terra".into(), "200".into()),
            ("gpt-5.6-sol".into(), "100".into())
        ]
    );
}

#[test]
fn historical_repair_preserves_real_conflicts_missing_sources_and_unknown() {
    for missing in [false, true] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                model_turn("turn-a", "gpt-5.6-sol"),
                modern("main", "r1", 100, 100),
                model_turn("turn-a", "gpt-5.6-terra"),
                turn("turn-b"),
                legacy(200, 100),
            ],
        );
        h.scan();
        h.db.execute("DELETE FROM model_repairs", []).unwrap();
        if missing {
            fs::remove_file(h.log()).unwrap();
        }
        let before = accounting_dump(&h.db);
        let models = model_rows(&h.snapshot());
        assert_eq!(
            super::reader::repair_models(
                &mut h.db,
                &h.source,
                &AtomicBool::new(false),
                &mut Default::default()
            )
            .unwrap(),
            !missing
        );
        assert_eq!(accounting_dump(&h.db), before);
        assert_eq!(model_rows(&h.snapshot()), models);
        assert!(models.iter().all(|(m, _)| m == "unknown"));
    }
}

#[test]
fn uncertain_time_can_have_a_proven_model_without_changing_time_or_tokens() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "gpt-5.6-sol"),
            legacy(100, 100),
            legacy(300, 1),
            json!({"type":"event_msg","payload":{"type":"task_complete"}}),
            model_turn("turn-a", "gpt-5.6-sol"),
            legacy(500, 1),
        ],
    );
    h.scan();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("gpt-5.6-sol".into(), "300".into()),
            ("unknown".into(), "200".into())
        ]
    );
    let before = accounting_dump(&h.db);
    h.db.execute("DELETE FROM model_repairs", []).unwrap();
    h.db.execute("DELETE FROM model_identities WHERE identity IN (SELECT id FROM token_facts WHERE time_status='timeUncertain')", []).unwrap();
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("gpt-5.6-sol".into(), "100".into()),
            ("unknown".into(), "400".into())
        ]
    );
    h.restart();
    h.scan();
    assert_eq!(accounting_dump(&h.db), before);
    assert_eq!(
        model_rows(&h.snapshot()),
        vec![
            ("gpt-5.6-sol".into(), "300".into()),
            ("unknown".into(), "200".into())
        ]
    );
}

#[test]
fn available_attribution_backfills_even_when_an_unrelated_source_is_missing() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            model_turn("turn-a", "gpt-5.6-sol"),
            legacy(100, 100),
            legacy(300, 1),
        ],
    );
    let lost = h.home.join("sessions/lost.jsonl");
    write(
        &lost,
        &[meta("lost"), modern("lost", "lost-response", 50, 50)],
    );
    h.scan();
    h.db.execute("DELETE FROM model_repairs", []).unwrap();
    h.db.execute(
        "UPDATE model_identities SET turn=NULL WHERE kind='legacy'",
        [],
    )
    .unwrap();
    fs::remove_file(lost).unwrap();
    let before = accounting_dump(&h.db);
    for _ in 0..2 {
        assert!(super::reader::repair_models(
            &mut h.db,
            &h.source,
            &AtomicBool::new(false),
            &mut Default::default()
        )
        .unwrap());
        assert_eq!(accounting_dump(&h.db), before);
        assert_eq!(
            model_rows(&h.snapshot()),
            vec![
                ("gpt-5.6-sol".into(), "300".into()),
                ("unknown".into(), "50".into())
            ]
        );
    }
}

#[test]
fn quota_period_boundaries_preserve_overview_and_model_invariants() {
    let mut h = Harness::new();
    let reset = aggregate::QuotaWindow {
        resets_at: "2026-09-11T09:09:19+08:00".into(),
        window_seconds: 604800,
    };
    let q = DateTime::parse_from_rfc3339("2026-09-07T12:00:00+08:00")
        .unwrap()
        .with_timezone(&Utc);
    assert_eq!(
        reset.start(q).unwrap(),
        DateTime::parse_from_rfc3339("2026-09-04T09:09:19+08:00").unwrap()
    );
    let mut records = vec![meta("main")];
    for (index, at) in [
        "2026-09-04T09:09:18+08:00",
        "2026-09-04T09:09:19+08:00",
        "2026-09-05T10:00:00+08:00",
        "2026-09-06T10:00:00+08:00",
        "2026-09-07T10:00:00+08:00",
        "2026-09-07T12:00:00+08:00",
        "2026-09-07T12:00:01+08:00",
    ]
    .iter()
    .enumerate()
    {
        let turn = format!("turn-{index}");
        if index != 3 {
            records.push(model_turn(
                &turn,
                if index == 2 {
                    "codex-auto-review"
                } else {
                    "synthetic-model"
                },
            ));
        }
        let mut event = modern(
            "main",
            &format!("response-{index}"),
            100,
            (index as i64 + 1) * 100,
        );
        event["timestamp"] = json!(at);
        event["payload"]["turn_id"] = json!(turn);
        records.push(event);
    }
    write(&h.log(), &records);
    h.scan();
    let root = h.source.resolve().unwrap().1;
    let query = |h: &mut Harness, window: Option<&aggregate::QuotaWindow>| {
        aggregate::query_with_quota(&mut h.db, &root, q, chrono_tz::Asia::Shanghai, window).unwrap()
    };
    let baseline = query(&mut h, None);
    assert!(baseline
        .model_statistics
        .as_ref()
        .unwrap()
        .periods
        .quota_period
        .is_none());
    let with_quota = query(&mut h, Some(&reset));
    for key in ["today", "thisWeek", "thisMonth", "total"] {
        assert_eq!(
            serde_json::to_value(&baseline).unwrap()[key],
            serde_json::to_value(&with_quota).unwrap()[key]
        );
    }
    assert_eq!(with_quota.this_week.as_ref().unwrap().total_tokens, "100");
    assert_eq!(
        with_quota
            .future_deferred_totals
            .as_ref()
            .unwrap()
            .total_tokens,
        "200"
    );
    let period = with_quota
        .model_statistics
        .unwrap()
        .periods
        .quota_period
        .unwrap();
    assert_eq!(period.total_tokens, "400");
    assert_eq!(
        period
            .models
            .iter()
            .map(|m| m.tokens.parse::<i64>().unwrap())
            .sum::<i64>(),
        400
    );
    assert_eq!(period.models.last().unwrap().model, "unknown");
    assert_eq!(period.models.last().unwrap().share, 25.0);
    assert!(period
        .models
        .iter()
        .any(|m| m.model == "codex-auto-review" && m.tokens == "100"));
    for bad in [
        aggregate::QuotaWindow {
            resets_at: "bad".into(),
            window_seconds: 604800,
        },
        aggregate::QuotaWindow {
            resets_at: reset.resets_at.clone(),
            window_seconds: 3600,
        },
        aggregate::QuotaWindow {
            resets_at: q.to_rfc3339(),
            window_seconds: 604800,
        },
        aggregate::QuotaWindow {
            resets_at: "2026-10-11T09:09:19+08:00".into(),
            window_seconds: 604800,
        },
    ] {
        assert!(query(&mut h, Some(&bad))
            .model_statistics
            .unwrap()
            .periods
            .quota_period
            .is_none());
    }
}

#[test]
fn empty_quota_period_is_zero_not_unavailable() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("empty")]);
    h.scan();
    let q = DateTime::parse_from_rfc3339(AT)
        .unwrap()
        .with_timezone(&Utc);
    let window = aggregate::QuotaWindow {
        resets_at: "2026-09-11T00:00:00Z".into(),
        window_seconds: 604800,
    };
    let root = h.source.resolve().unwrap().1;
    let s =
        aggregate::query_with_quota(&mut h.db, &root, q, chrono_tz::UTC, Some(&window)).unwrap();
    let period = s.model_statistics.unwrap().periods.quota_period.unwrap();
    assert_eq!(period.total_tokens, "0");
    assert!(period.models.is_empty());
}

#[test]
fn rolling_model_periods_use_exact_half_open_utc_windows() {
    use chrono::Duration;
    for (q_text, zone) in [
        ("2026-09-09T12:00:00Z", chrono_tz::Asia::Shanghai),
        ("2026-03-09T12:00:00Z", chrono_tz::America::New_York),
        ("2026-11-02T12:00:00Z", chrono_tz::America::New_York),
    ] {
        for seconds in [604800, 2592000] {
            let mut h = Harness::new();
            let q = DateTime::parse_from_rfc3339(q_text)
                .unwrap()
                .with_timezone(&Utc);
            let start = q - Duration::seconds(seconds);
            assert_eq!((q - start).num_seconds(), seconds);
            let mut records = vec![meta("main")];
            for (index, at) in [
                start - Duration::nanoseconds(1),
                start,
                q - Duration::days(6),
                q - Duration::nanoseconds(1),
                q,
                q + Duration::seconds(1),
            ]
            .into_iter()
            .enumerate()
            {
                let turn = format!("rolling-{index}");
                // An explicit missing context exercises the existing unknown remainder.
                if index != 2 {
                    records.push(model_turn(&turn, &format!("synthetic-{index}")));
                }
                let mut event = modern("main", &format!("r{index}"), 100, (index as i64 + 1) * 100);
                event["timestamp"] = json!(aggregate::utc_string(at));
                event["payload"]["turn_id"] = json!(turn);
                records.push(event);
            }
            write(&h.log(), &records);
            h.scan();
            let s = h.query(q_text, zone.name());
            assert_model_invariants(&s);
            let p = &s.model_statistics.as_ref().unwrap().periods;
            let period = if seconds == 604800 {
                &p.last7_days
            } else {
                &p.last30_days
            };
            assert_eq!(period.total_tokens, "300");
            assert_eq!(period.models.len(), 3);
            assert_eq!(period.models.last().unwrap().model, "unknown");
            assert_eq!(period.models.last().unwrap().tokens, "100");
            assert_eq!(s.total.as_ref().unwrap().total_tokens, "400");
            assert_eq!(
                s.future_deferred_totals.as_ref().unwrap().total_tokens,
                "200"
            );
            assert_eq!(s.today.as_ref().unwrap().total_tokens, "100");
            assert_eq!(
                s.today_start_utc.as_ref().unwrap(),
                &aggregate::utc_string(
                    aggregate::day_start(q.with_timezone(&zone).date_naive(), zone).unwrap()
                )
            );
            let api = serde_json::to_value(&s).unwrap();
            let keys: Vec<_> = api["modelStatistics"]["periods"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                ["last30Days", "last7Days", "quotaPeriod", "today", "total"]
            );
            for key in ["today", "thisWeek", "thisMonth", "total"] {
                assert!(api[key].is_object());
            }
        }
    }
}

#[test]
fn rolling_periods_cross_monday_and_month_boundaries() {
    let mut h = Harness::new();
    let mut records = vec![meta("main")];
    for (index, at) in [
        "2026-08-10T12:00:00Z",
        "2026-08-31T23:59:59Z",
        "2026-09-01T00:00:00Z",
        "2026-09-02T12:00:00Z",
        "2026-09-06T23:59:59Z",
        "2026-09-07T00:00:00Z",
    ]
    .iter()
    .enumerate()
    {
        let mut event = modern("main", &format!("r{index}"), 100, (index as i64 + 1) * 100);
        event["timestamp"] = json!(at);
        records.push(event);
    }
    write(&h.log(), &records);
    h.scan();
    let s = h.query("2026-09-09T12:00:00Z", "UTC");
    let p = s.model_statistics.as_ref().unwrap();
    assert_eq!(p.periods.last7_days.total_tokens, "300");
    assert_eq!(p.periods.last30_days.total_tokens, "600");
    assert_eq!(s.this_week.unwrap().total_tokens, "100");
    assert_eq!(s.this_month.unwrap().total_tokens, "400");
}

fn completed_turn(id: &str, at: &str) -> Value {
    json!({"type":"event_msg","timestamp":"2026-09-05T09:00:00Z","payload":{"type":"task_complete","turn_id":id,"completed_at": DateTime::parse_from_rfc3339(at).unwrap().timestamp(), "last_agent_message":"SECRET-BODY"}})
}
fn effort_turn(id: &str, model: &str, effort: Option<&str>) -> Value {
    json!({"type":"turn_context","payload":{"turn_id":id,"model":model,"effort":effort,"prompt":"SECRET-PROMPT"}})
}
fn quota_window() -> aggregate::QuotaWindow {
    aggregate::QuotaWindow {
        resets_at: "2026-09-10T00:00:00Z".into(),
        window_seconds: 604800,
    }
}
fn by_turn(h: &mut Harness) -> Value {
    let root = h.source.resolve().unwrap().1;
    serde_json::to_value(
        aggregate::query_with_quota(
            &mut h.db,
            &root,
            DateTime::parse_from_rfc3339("2026-09-05T10:00:00Z")
                .unwrap()
                .with_timezone(&Utc),
            chrono_tz::UTC,
            Some(&quota_window()),
        )
        .unwrap()
        .turn_statistics,
    )
    .unwrap()
}
fn observation(h: &mut Harness, time: &str, percent: f64, reset: &str) -> super::Result<bool> {
    let root = h.source.resolve().unwrap().1;
    let weekly = crate::models::UsageWindow {
        remaining_percent: percent,
        resets_at: Some(reset.into()),
        window_seconds: 604800,
    };
    super::turns::observe(
        &mut h.db,
        &root,
        Some(&weekly),
        DateTime::parse_from_rfc3339(time)
            .unwrap()
            .with_timezone(&Utc),
    )
}

#[test]
fn quota_week_newest_first_keeps_each_turn_metadata_together() {
    for with_fast in [false, true] {
        let mut h = Harness::new();
        let mut values = vec![meta("main")];
        let mut total = 0;
        for (id, model, effort, tokens, completed) in [
            ("turn-01", "synthetic-oldest", Some("xhigh"), 11, "01:00"),
            ("turn-03", "synthetic-newest", Some("high"), 33, "03:00"),
            ("turn-02", "synthetic-middle", None, 22, "02:00"),
        ] {
            total += tokens;
            let mut fact = modern("main", &format!("response-{id}"), tokens, total);
            fact["payload"]["turn_id"] = json!(id);
            if with_fast {
                values.push(fast_settings(
                    "main",
                    Some(if id == "turn-02" {
                        "default"
                    } else {
                        "priority"
                    }),
                ));
            }
            values.extend([
                effort_turn(id, model, effort),
                fact,
                completed_turn(id, &format!("2026-09-05T{completed}:00Z")),
            ]);
        }
        write(&h.log(), &values);
        h.scan();
        for (at, remaining) in [
            ("2026-09-05T01:05:00Z", 65.125),
            ("2026-09-05T03:05:00Z", 80.0),
        ] {
            observation(&mut h, at, remaining, &quota_window().resets_at).unwrap();
        }
        assert_eq!(
            by_turn(&mut h)["turns"],
            json!([
                {
                    "model": "synthetic-newest", "effort": "high", "tokens": "33",
                    "completedAt": "2026-09-05T03:00:00.000000000Z",
                    "weeklyRemaining": 80.0,
                    "quotaObservedAt": "2026-09-05T03:05:00.000000000Z",
                    "isPartial": false, "fastMode": if with_fast { Some(true) } else { None }
                },
                {
                    "model": "synthetic-middle", "effort": null, "tokens": "22",
                    "completedAt": "2026-09-05T02:00:00.000000000Z",
                    "weeklyRemaining": null, "quotaObservedAt": null, "isPartial": false, "fastMode": if with_fast { Some(false) } else { None }
                },
                {
                    "model": "synthetic-oldest", "effort": "xhigh", "tokens": "11",
                    "completedAt": "2026-09-05T01:00:00.000000000Z",
                    "weeklyRemaining": 65.125,
                    "quotaObservedAt": "2026-09-05T01:05:00.000000000Z",
                    "isPartial": false, "fastMode": if with_fast { Some(true) } else { None }
                }
            ])
        );
    }
}

#[test]
fn quota_week_newest_first_ties_keep_thread_then_turn_ascending_after_restart() {
    let mut h = Harness::new();
    for (thread, turns) in [
        (
            "thread-z",
            [("turn-z", "model-a", 4), ("turn-a", "model-b", 3)],
        ),
        (
            "thread-a",
            [("turn-z", "model-c", 2), ("turn-a", "model-d", 1)],
        ),
    ] {
        let mut values = vec![meta(thread)];
        let mut total = 0;
        for (turn, model, tokens) in turns {
            total += tokens;
            let mut fact = modern(thread, &format!("{thread}-{turn}"), tokens, total);
            fact["payload"]["turn_id"] = json!(turn);
            values.extend([
                effort_turn(turn, model, Some("high")),
                fact,
                completed_turn(turn, AT),
            ]);
        }
        write(&h.home.join(format!("sessions/{thread}.jsonl")), &values);
    }
    h.scan();
    let expected = [
        ("model-d", "1"),
        ("model-c", "2"),
        ("model-b", "3"),
        ("model-a", "4"),
    ];
    let initial = by_turn(&mut h);
    for restart in [false, true] {
        if restart {
            h.restart();
            h.scan();
        }
        for _ in 0..3 {
            let result = by_turn(&mut h);
            assert_eq!(result, initial);
            let rows = result["turns"].as_array().unwrap();
            assert_eq!(rows.len(), expected.len());
            for (row, (model, tokens)) in rows.iter().zip(expected) {
                assert_eq!(row["model"], model);
                assert_eq!(row["effort"], "high");
                assert_eq!(row["tokens"], tokens);
                assert_eq!(row["completedAt"], "2026-09-05T01:00:00.000000000Z");
            }
        }
    }
}

#[test]
fn turn_rows_keep_repeated_models_efforts_sessions_and_newest_first_order() {
    let mut h = Harness::new();
    let mut values = vec![meta("main")];
    for (i, effort) in [Some("high"), Some("high"), Some("xhigh"), None]
        .into_iter()
        .enumerate()
    {
        let id = format!("turn-{i}");
        let mut fact = modern("main", &format!("r{i}"), 11, 11 * (i as i64 + 1));
        fact["payload"]["turn_id"] = json!(id);
        values.extend([
            effort_turn(&id, "synthetic", effort),
            fact,
            completed_turn(&id, &format!("2026-09-05T01:0{i}:00Z")),
        ]);
    }
    write(&h.log(), &values);
    write(
        &h.home.join("sessions/second.jsonl"),
        &[
            meta("other"),
            effort_turn("turn-a", "synthetic", Some("ultra")),
            modern("other", "r-other", 7, 7),
            completed_turn("turn-a", "2026-09-05T01:05:00Z"),
        ],
    );
    h.scan();
    observation(
        &mut h,
        "2026-09-05T01:05:00Z",
        65.0,
        &quota_window().resets_at,
    )
    .unwrap();
    let before = accounting_dump(&h.db);
    let result = by_turn(&mut h);
    let rows = result["turns"].as_array().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0]["effort"], "ultra");
    assert!(rows[1]["effort"].is_null());
    assert_eq!(rows[2]["effort"], "xhigh");
    assert_eq!(rows[3]["effort"], "high");
    assert_eq!(rows[4]["effort"], "high");
    assert_eq!(rows[0]["tokens"], "7");
    assert_eq!(rows[4]["tokens"], "11");
    assert!(rows.iter().all(|r| r["weeklyRemaining"] == json!(65.0)));
    assert!(!result.to_string().contains("SECRET"));
    assert!(!result.to_string().contains("turn-a"));
    h.restart();
    h.scan();
    assert_eq!(by_turn(&mut h), result);
    assert_eq!(accounting_dump(&h.db), before);
}

#[test]
fn completion_requires_explicit_turn_and_timestamp_and_excludes_abort() {
    for mode in [
        "abort",
        "missing-turn",
        "missing-time",
        "bad-time",
        "started",
        "conflicting-time",
    ] {
        let mut h = Harness::new();
        let mut end = completed_turn("turn-a", AT);
        match mode {
            "abort" => end["payload"]["type"] = json!("turn_aborted"),
            "missing-turn" => {
                end["payload"].as_object_mut().unwrap().remove("turn_id");
            }
            "missing-time" => {
                end["payload"]
                    .as_object_mut()
                    .unwrap()
                    .remove("completed_at");
            }
            "bad-time" => end["payload"]["completed_at"] = json!("invalid"),
            "started" => end["payload"]["type"] = json!("task_started"),
            _ => {}
        }
        let mut values = vec![
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("high")),
            modern("main", "r", 10, 10),
            end,
        ];
        if mode == "abort" {
            values.push(completed_turn("turn-a", AT));
        }
        if mode == "conflicting-time" {
            values.push(completed_turn("turn-a", "2026-09-05T01:00:01Z"));
        }
        write(&h.log(), &values);
        h.scan();
        observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();

        assert!(
            by_turn(&mut h)["turns"].as_array().unwrap().is_empty(),
            "{mode}"
        );
        assert_eq!(h.total(), "10");
    }
}

#[test]
fn metadata_conflicts_are_unknown_without_losing_reliable_turn_tokens() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("high")),
            effort_turn("turn-a", "different", Some("max")),
            modern("main", "r", 10, 10),
            completed_turn("turn-a", AT),
        ],
    );
    h.scan();
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();

    let rows = by_turn(&mut h);
    assert_eq!(rows["turns"][0]["model"], "unknown");
    assert!(rows["turns"][0]["effort"].is_null());
    assert_eq!(rows["turns"][0]["tokens"], "10");
}

#[test]
fn observations_validate_precisely_and_preserve_rising_remaining() {
    let mut h = Harness::new();
    write(&h.log(), &[meta("main")]);
    h.scan();
    let root = h.source.resolve().unwrap().1;
    let now = DateTime::parse_from_rfc3339(AT)
        .unwrap()
        .with_timezone(&Utc);
    assert!(!super::turns::observe(&mut h.db, &root, None, now).unwrap());
    for invalid in [f64::NAN, f64::INFINITY, -0.01, 100.01] {
        assert!(observation(&mut h, AT, invalid, "2026-09-10T00:00:00Z").is_err());
    }
    for invalid in ["invalid", "2020-01-01T00:00:00Z", "2029-01-01T00:00:00Z"] {
        assert!(!observation(&mut h, AT, 70.0, invalid).unwrap());
    }
    assert!(observation(&mut h, AT, 65.123456, "2026-09-10T00:00:00Z").unwrap());
    assert!(observation(
        &mut h,
        "2026-09-05T01:01:00Z",
        87.654321,
        "2026-09-10T00:00:00Z"
    )
    .unwrap());
    assert!(!observation(&mut h, AT, 99.0, "2026-09-10T00:00:00Z").unwrap());
    let saved: Vec<f64> =
        h.db.prepare("SELECT remaining_percent FROM quota_snapshots ORDER BY observed_at")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
    assert_eq!(saved, vec![65.123456, 87.654321]);
    assert!(h
        .db
        .execute("UPDATE quota_snapshots SET remaining_percent=101", [])
        .is_err());
}

#[test]
fn turns_associate_first_same_period_post_completion_observation_with_15_minute_limit() {
    for (offset, expected) in [(0, Some(63.25)), (15, Some(63.25)), (16, None)] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                effort_turn("turn-a", "synthetic", Some("high")),
                modern("main", "r", 10, 10),
                completed_turn("turn-a", AT),
            ],
        );
        write(
            &h.home.join("sessions/parallel.jsonl"),
            &[
                meta("parallel"),
                effort_turn("turn-a", "synthetic", Some("high")),
                modern("parallel", "r-other", 20, 20),
                completed_turn("turn-a", AT),
            ],
        );
        h.scan();
        observation(&mut h, "2026-09-05T00:59:59Z", 80.0, "2026-09-10T00:00:00Z").unwrap();
        observation(&mut h, "2026-09-05T01:00:00Z", 91.0, "2026-09-09T00:00:00Z").unwrap();
        observation(
            &mut h,
            &format!("2026-09-05T01:{offset:02}:00Z"),
            63.25,
            "2026-09-10T00:00:00Z",
        )
        .unwrap();
        observation(&mut h, "2026-09-05T01:20:00Z", 90.0, "2026-09-10T00:00:00Z").unwrap();
        let rows = by_turn(&mut h);
        assert_eq!(rows["turns"].as_array().unwrap().len(), 2);
        for row in rows["turns"].as_array().unwrap() {
            assert_eq!(row["weeklyRemaining"], json!(expected));
            assert_eq!(row["quotaObservedAt"].is_null(), expected.is_none());
        }
    }
}

#[test]
fn v2_to_v3_migration_rolls_back_early_and_final_ddl_and_restarts() {
    for blocker in ["quota_snapshots", "turn_completion_lookup"] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("schema.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(include_str!("schema.sql")).unwrap();
        db.execute_batch(include_str!("model_schema.sql")).unwrap();
        db.execute_batch(&format!("CREATE TABLE {blocker}(blocker TEXT)"))
            .unwrap();
        let before = accounting_dump(&db);
        assert!(store::open(&path).is_err());
        assert_eq!(
            db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            db.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('model_turns') WHERE name='effort'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(accounting_dump(&db), before);
        db.execute_batch(&format!("DROP TABLE {blocker}")).unwrap();
        drop(db);
        for _ in 0..2 {
            let migrated = store::open(&path).unwrap();
            assert_eq!(
                migrated
                    .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                super::SCHEMA_VERSION
            );
            assert_eq!(accounting_dump(&migrated), before);
        }
    }
}

#[test]
fn v3_metadata_backfill_preserves_v2_accounting_and_model_results() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("max")),
            modern("main", "r", 9007199254740993, 9007199254740993),
            completed_turn("turn-a", AT),
        ],
    );
    h.scan();
    let before = accounting_dump(&h.db);
    let overview = h.total();
    let models = model_rows(&h.snapshot());
    h.db.execute_batch("ALTER TABLE model_turns DROP COLUMN fast_mode; ALTER TABLE model_turns DROP COLUMN fast_conflict; DROP TABLE quota_snapshots; DROP INDEX turn_completion_lookup; DROP INDEX turn_identity_lookup; ALTER TABLE model_turns DROP COLUMN effort; ALTER TABLE model_turns DROP COLUMN effort_conflict; ALTER TABLE model_turns DROP COLUMN completed_at; ALTER TABLE model_turns DROP COLUMN completion_status; PRAGMA user_version=2").unwrap();
    h.restart();
    assert_eq!(accounting_dump(&h.db), before);
    assert_eq!(h.total(), overview);
    assert_eq!(model_rows(&h.snapshot()), models);
    h.scan();
    assert_eq!(accounting_dump(&h.db), before);
    assert_eq!(model_rows(&h.snapshot()), models);
    let restored = by_turn(&mut h);
    assert_eq!(restored["turns"].as_array().unwrap().len(), 1);
    assert_eq!(restored["turns"][0]["tokens"], "9007199254740993");
    assert!(restored["turns"][0]["weeklyRemaining"].is_null());
    assert!(restored["turns"][0]["quotaObservedAt"].is_null());
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();
    let rows = by_turn(&mut h);
    assert_eq!(rows["turns"][0]["tokens"], "9007199254740993");
    assert_eq!(rows["turns"][0]["effort"], "max");
    assert_eq!(rows["turns"][0]["weeklyRemaining"], json!(65.0));
}

#[test]
fn turn_legacy_ownership_excludes_unbounded_deltas_and_reconciliation_never_double_counts() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("high")),
            legacy(100, 100),
            legacy(300, 1),
            completed_turn("turn-a", AT),
            effort_turn("turn-b", "synthetic", Some("high")),
            legacy(500, 1),
            completed_turn("turn-b", "2026-09-05T01:01:00Z"),
        ],
    );
    h.scan();
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();

    let result = by_turn(&mut h);
    assert_eq!(result["turns"].as_array().unwrap().len(), 1);
    assert_eq!(result["turns"][0]["tokens"], "300");
    assert_eq!(h.total(), "500");
    let mut reconciled = Harness::new();
    write(
        &reconciled.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("high")),
            modern("main", "response-a", 120, 120),
            legacy(120, 120),
            completed_turn("turn-a", AT),
        ],
    );
    reconciled.scan();
    observation(&mut reconciled, AT, 65.0, &quota_window().resets_at).unwrap();
    assert_eq!(by_turn(&mut reconciled)["turns"][0]["tokens"], "120");
    assert_eq!(reconciled.total(), "120");
    reconciled.restart();
    reconciled.scan();
    observation(&mut reconciled, AT, 65.0, &quota_window().resets_at).unwrap();
    assert_eq!(by_turn(&mut reconciled)["turns"][0]["tokens"], "120");
}

#[test]
fn turn_identity_conflict_excludes_precise_rows_and_invalid_period_is_unavailable() {
    let mut h = Harness::new();
    let mut duplicate = modern("main", "r", 10, 10);
    duplicate["payload"]["turn_id"] = json!("turn-b");
    write(
        &h.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("high")),
            modern("main", "r", 10, 10),
            completed_turn("turn-a", AT),
            effort_turn("turn-b", "synthetic", Some("high")),
            duplicate,
            completed_turn("turn-b", AT),
        ],
    );
    h.scan();
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();

    assert!(by_turn(&mut h)["turns"].as_array().unwrap().is_empty());
    assert_eq!(h.total(), "10");
    assert!(h.snapshot().turn_statistics.is_none());
    let root = h.source.resolve().unwrap().1;
    let now = DateTime::parse_from_rfc3339(AT)
        .unwrap()
        .with_timezone(&Utc);
    for window in [
        aggregate::QuotaWindow {
            resets_at: "bad".into(),
            window_seconds: 604800,
        },
        aggregate::QuotaWindow {
            resets_at: quota_window().resets_at,
            window_seconds: 18000,
        },
    ] {
        assert!(super::turns::query(&h.db, &root, now, Some(&window), false)
            .unwrap()
            .is_none());
    }
}

#[test]
fn turn_completion_period_uses_exact_reset_and_never_natural_week() {
    let mut h = Harness::new();
    let mut events = vec![meta("main")];
    for (i, at) in [
        "2026-09-02T23:59:59Z",
        "2026-09-03T00:00:00Z",
        "2026-09-05T09:59:59Z",
        "2026-09-10T00:00:00Z",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("t-{i}");
        let mut fact = modern("main", &format!("r-{i}"), 10, 10 * (i as i64 + 1));
        fact["payload"]["turn_id"] = json!(id);
        events.extend([
            effort_turn(&id, "synthetic", Some("low")),
            fact,
            completed_turn(&id, at),
        ]);
    }
    write(&h.log(), &events);
    h.scan();
    for at in ["2026-09-03T00:00:00Z", "2026-09-05T10:00:00Z"] {
        observation(&mut h, at, 65.0, &quota_window().resets_at).unwrap();
    }
    let rows = by_turn(&mut h);
    assert_eq!(rows["turns"].as_array().unwrap().len(), 2);
    assert_eq!(
        rows["turns"][0]["completedAt"],
        "2026-09-05T09:59:59.000000000Z"
    );
    assert_eq!(
        rows["turns"][1]["completedAt"],
        "2026-09-03T00:00:00.000000000Z"
    );
}

#[test]
fn turn_future_facts_and_clock_rollback_observations_are_deferred() {
    let mut h = Harness::new();
    let mut future = modern("main", "future", 20, 30);
    future["timestamp"] = json!("2026-09-05T10:00:00Z");
    write(
        &h.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "synthetic", Some("high")),
            modern("main", "current", 10, 10),
            future,
            completed_turn("turn-a", "2026-09-05T09:59:00Z"),
        ],
    );
    h.scan();
    observation(&mut h, "2026-09-05T10:01:00Z", 77.0, "2026-09-10T00:00:00Z").unwrap();
    let result = by_turn(&mut h);
    assert_eq!(result["turns"].as_array().unwrap().len(), 1);
    assert_eq!(result["turns"][0]["tokens"], "10");
    assert!(result["turns"][0]["weeklyRemaining"].is_null());
    assert!(result["turns"][0]["quotaObservedAt"].is_null());
    observation(
        &mut h,
        "2026-09-05T10:00:00Z",
        78.0,
        &quota_window().resets_at,
    )
    .unwrap();
    let result = by_turn(&mut h);
    assert_eq!(result["turns"][0]["tokens"], "10");
    let root = h.source.resolve().unwrap().1;
    let later = DateTime::parse_from_rfc3339("2026-09-05T10:02:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let result = super::turns::query(&h.db, &root, later, Some(&quota_window()), false)
        .unwrap()
        .unwrap();
    assert_eq!(result.turns[0].tokens, "30");
    assert_eq!(result.turns[0].weekly_remaining, Some(78.0));
}

#[test]
fn v3_first_statement_failure_leaves_v2_and_all_metadata_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("early.sqlite3");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    db.execute_batch(include_str!("model_schema.sql")).unwrap();
    // Duplicate column injects failure in the first V3 ALTER, before any V3 DDL succeeds.
    db.execute_batch("ALTER TABLE model_turns ADD COLUMN effort TEXT")
        .unwrap();
    let before = accounting_dump(&db);
    assert!(store::open(&path).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('quota_snapshots','model_repairs')",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(db.query_row("SELECT COUNT(*) FROM pragma_table_info('model_turns') WHERE name IN ('completed_at','effort_conflict')",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    assert_eq!(accounting_dump(&db), before);
    db.execute_batch("ALTER TABLE model_turns DROP COLUMN effort")
        .unwrap();
    drop(db);
    let migrated = store::open(&path).unwrap();
    assert_eq!(
        migrated
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        super::SCHEMA_VERSION
    );
}

#[test]
fn lifecycle_parser_distinguishes_started_completed_and_aborted_semantics() {
    use super::model::Event;
    let started = json!({"type":"event_msg","payload":{"type":"task_started","turn_id":"turn-a"}});
    assert!(matches!(
        parser::parse(started.to_string().as_bytes()),
        Event::Started
    ));
    let completed = completed_turn("turn-a", AT);
    let complete = parser::parse(completed.to_string().as_bytes());
    let Event::Lifecycle {
        turn: Some(turn),
        completed_at: Some(at),
        aborted: false,
    } = complete
    else {
        panic!("completion metadata missing")
    };
    assert_eq!(turn, super::model::key(&["codex", "turn-a"]));
    assert_eq!(at, parser::timestamp(Some(AT)).unwrap());
    let aborted = json!({"type":"event_msg","payload":{"type":"turn_aborted","turn_id":"turn-a"}});
    assert!(matches!(
        parser::parse(aborted.to_string().as_bytes()),
        Event::Lifecycle {
            turn: Some(_),
            completed_at: None,
            aborted: true
        }
    ));
}

fn observed_turn_fixture(h: &mut Harness, completions: &[&str]) {
    let mut events = vec![meta("main")];
    for (i, at) in completions.iter().enumerate() {
        let id = format!("observed-{i}");
        let mut fact = modern(
            "main",
            &format!("observed-response-{i}"),
            10,
            10 * (i as i64 + 1),
        );
        fact["payload"]["turn_id"] = json!(id);
        events.extend([
            effort_turn(&id, "synthetic", Some("high")),
            fact,
            completed_turn(&id, at),
        ]);
    }
    write(&h.log(), &events);
    h.scan();
}

#[test]
fn turn_rows_preserve_current_period_history_without_quota_observation() {
    for (time, reset, eligible) in [
        (None, "2026-09-10T00:00:00Z", false),
        (Some("2026-09-05T00:59:59Z"), "2026-09-10T00:00:00Z", false),
        (Some("2026-09-05T01:15:01Z"), "2026-09-10T00:00:00Z", false),
        (Some(AT), "2026-09-09T00:00:00Z", false),
        (Some(AT), "2026-09-10T00:00:00Z", true),
        (Some("2026-09-05T01:15:00Z"), "2026-09-10T00:00:00Z", true),
    ] {
        let mut h = Harness::new();
        observed_turn_fixture(&mut h, &[AT]);
        if let Some(at) = time {
            observation(&mut h, at, 65.0, reset).unwrap();
        }
        let rows = by_turn(&mut h);
        assert_eq!(
            rows["turns"].as_array().unwrap().len(),
            1,
            "{time:?} / {reset}"
        );
        assert_eq!(
            rows["turns"][0]["weeklyRemaining"],
            json!(eligible.then_some(65.0))
        );
        assert_eq!(
            rows["turns"][0]["quotaObservedAt"],
            json!(if eligible {
                time.and_then(|t| parser::timestamp(Some(t)))
            } else {
                None
            })
        );
    }
}

#[test]
fn observed_turn_query_at_is_exclusive_but_observation_at_query_is_allowed() {
    let mut h = Harness::new();
    observed_turn_fixture(
        &mut h,
        &[
            "2026-09-05T09:59:59Z",
            "2026-09-05T10:00:00Z",
            "2026-09-05T10:00:01Z",
        ],
    );
    observation(
        &mut h,
        "2026-09-05T10:00:00Z",
        50.0,
        &quota_window().resets_at,
    )
    .unwrap();
    let rows = by_turn(&mut h);
    assert_eq!(rows["turns"].as_array().unwrap().len(), 1);
    assert_eq!(
        rows["turns"][0]["completedAt"],
        "2026-09-05T09:59:59.000000000Z"
    );
    assert_eq!(
        rows["turns"][0]["quotaObservedAt"],
        "2026-09-05T10:00:00.000000000Z"
    );
}

#[test]
fn invalid_quota_observation_never_populates_weekly_remaining() {
    let mut h = Harness::new();
    observed_turn_fixture(&mut h, &[AT]);
    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.01, 100.01] {
        assert!(observation(&mut h, AT, invalid, &quota_window().resets_at).is_err());
        let rows = by_turn(&mut h);
        assert_eq!(rows["turns"].as_array().unwrap().len(), 1);
        assert!(rows["turns"][0]["weeklyRemaining"].is_null());
        assert!(rows["turns"][0]["quotaObservedAt"].is_null());
    }
}

#[test]
fn observed_turn_provider_rollover_preserves_history_and_excludes_prior_period() {
    let mut h = Harness::new();
    observed_turn_fixture(&mut h, &[AT, "2026-09-10T00:00:00Z"]);
    observation(&mut h, AT, 50.0, &quota_window().resets_at).unwrap();
    observation(&mut h, "2026-09-10T00:00:00Z", 90.0, "2026-09-17T00:00:00Z").unwrap();
    let first = by_turn(&mut h);
    assert_eq!(first["turns"].as_array().unwrap().len(), 1);
    assert_eq!(first["turns"][0]["weeklyRemaining"], json!(50.0));
    let before = accounting_dump(&h.db);
    let root = h.source.resolve().unwrap().1;
    let window = aggregate::QuotaWindow {
        resets_at: "2026-09-17T00:00:00Z".into(),
        window_seconds: 604800,
    };
    for _ in 0..2 {
        let rows = super::turns::query(
            &h.db,
            &root,
            DateTime::parse_from_rfc3339("2026-09-10T00:01:00Z")
                .unwrap()
                .with_timezone(&Utc),
            Some(&window),
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(rows.turns.len(), 1);
        assert_eq!(rows.turns[0].weekly_remaining, Some(90.0));
        assert_eq!(rows.turns[0].completed_at, "2026-09-10T00:00:00.000000000Z");
        assert_eq!(
            h.db.query_row("SELECT COUNT(*) FROM quota_snapshots", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(
            h.db.query_row("SELECT COUNT(*) FROM model_turns", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(accounting_dump(&h.db), before);
        h.restart();
        h.scan();
    }
}

#[test]
fn optional_quota_observation_preserves_accounting_models_and_snapshot_history() {
    let mut h = Harness::new();
    observed_turn_fixture(&mut h, &[AT, "2026-09-05T05:00:00Z"]);
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();
    let before = accounting_dump(&h.db);
    let overview_and_models = serde_json::to_value(h.snapshot()).unwrap();
    let snapshot_history = h.db.query_row("SELECT quote(root)||quote(weekly_reset_at)||quote(observed_at)||quote(remaining_percent) FROM quota_snapshots", [], |r| r.get::<_, String>(0)).unwrap();
    for _ in 0..2 {
        let rows = by_turn(&mut h);
        assert_eq!(rows["turns"].as_array().unwrap().len(), 2);
        assert_eq!(rows["turns"][0]["tokens"], "10");
        assert!(rows["turns"][0]["weeklyRemaining"].is_null());
        assert!(rows["turns"][0]["quotaObservedAt"].is_null());
        assert_eq!(rows["turns"][1]["tokens"], "10");
        assert_eq!(rows["turns"][1]["weeklyRemaining"], json!(65.0));
        assert_eq!(h.total(), "20");
        assert_eq!(
            serde_json::to_value(h.snapshot()).unwrap(),
            overview_and_models
        );
        assert_eq!(accounting_dump(&h.db), before);
        assert_eq!(h.db.query_row("SELECT quote(root)||quote(weekly_reset_at)||quote(observed_at)||quote(remaining_percent) FROM quota_snapshots", [], |r| r.get::<_, String>(0)).unwrap(), snapshot_history);
    }
}

fn auto_review_fixture(models: &[&str]) -> Harness {
    let mut h = Harness::new();
    let mut events = vec![meta("main")];
    for (i, model) in models.iter().enumerate() {
        let id = format!("review-{i}");
        let at = format!("2026-09-05T01:0{i}:00Z");
        let mut fact = modern(
            "main",
            &format!("review-response-{i}"),
            10,
            10 * (i as i64 + 1),
        );
        fact["payload"]["turn_id"] = json!(id);
        events.extend([
            effort_turn(&id, model, Some("high")),
            fact,
            completed_turn(&id, &at),
        ]);
    }
    write(&h.log(), &events);
    h.scan();
    for i in 0..models.len() {
        observation(
            &mut h,
            &format!("2026-09-05T01:0{i}:00Z"),
            80.0 - i as f64,
            &quota_window().resets_at,
        )
        .unwrap();
    }
    h
}

fn quota_accounting_view(snapshot: &Value) -> Value {
    let keys = [
        "today",
        "thisWeek",
        "thisMonth",
        "total",
        "datedTotals",
        "timeUncertainTotals",
        "futureDeferredTotals",
        "modelStatistics",
        "schemaVersion",
    ];
    Value::Object(
        keys.into_iter()
            .map(|key| (key.into(), snapshot[key].clone()))
            .collect(),
    )
}

fn quota_metadata_dump(db: &rusqlite::Connection) -> Vec<String> {
    let mut dump = Vec::new();
    for table in ["model_turns", "model_identities", "quota_snapshots"] {
        let mut stmt = db
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let columns = stmt.column_count();
        dump.extend(
            stmt.query_map([], |r| {
                Ok(format!(
                    "{table}:{:?}",
                    (0..columns)
                        .map(|i| format!("{:?}", r.get_ref(i).unwrap()))
                        .collect::<Vec<_>>()
                ))
            })
            .unwrap()
            .map(|r| r.unwrap()),
        );
    }
    dump
}

#[test]
fn quota_week_auto_review_filter_preserves_accounting_and_observations_after_restart() {
    let mut h = auto_review_fixture(&["gpt-6-astra", "codex-auto-review", "gpt-6-astra"]);
    let facts = accounting_dump(&h.db);
    let metadata = quota_metadata_dump(&h.db);
    let snapshot = serde_json::to_value(h.snapshot()).unwrap();
    assert_eq!(snapshot["total"]["totalTokens"], "30");
    for key in ["today", "thisWeek", "thisMonth", "total"] {
        assert_eq!(snapshot[key]["totalTokens"], "30");
    }
    for key in ["today", "last7Days", "last30Days", "total"] {
        let models = snapshot["modelStatistics"]["periods"][key]["models"]
            .as_array()
            .unwrap();
        assert_eq!(
            models
                .iter()
                .find(|r| r["model"] == "codex-auto-review")
                .unwrap()["tokens"],
            "10"
        );
        assert_eq!(
            models.iter().find(|r| r["model"] == "gpt-6-astra").unwrap()["tokens"],
            "20"
        );
    }
    let root = h.source.resolve().unwrap().1;
    let now = DateTime::parse_from_rfc3339("2026-09-05T10:00:00Z")
        .unwrap()
        .with_timezone(&Utc);
    let mut baseline = serde_json::to_value(
        aggregate::query_with_quota(&mut h.db, &root, now, chrono_tz::UTC, Some(&quota_window()))
            .unwrap(),
    )
    .unwrap();
    baseline.as_object_mut().unwrap().remove("turnStatistics");
    for _ in 0..2 {
        let mut current = serde_json::to_value(
            aggregate::query_with_quota(
                &mut h.db,
                &root,
                now,
                chrono_tz::UTC,
                Some(&quota_window()),
            )
            .unwrap(),
        )
        .unwrap();
        let rows = current
            .as_object_mut()
            .unwrap()
            .remove("turnStatistics")
            .unwrap();
        // Restart/rescan timestamps and scan coverage counters are operational metadata.
        assert_eq!(
            quota_accounting_view(&current),
            quota_accounting_view(&baseline)
        );
        assert_eq!(
            quota_accounting_view(&serde_json::to_value(h.snapshot()).unwrap()),
            quota_accounting_view(&snapshot)
        );
        assert_eq!(accounting_dump(&h.db), facts);
        assert_eq!(quota_metadata_dump(&h.db), metadata);
        assert_eq!(
            h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            super::SCHEMA_VERSION
        );
        assert_eq!(rows["turns"].as_array().unwrap().len(), 2);
        for (i, remaining) in [78.0, 80.0].into_iter().enumerate() {
            assert_eq!(rows["turns"][i]["model"], "gpt-6-astra");
            assert_eq!(rows["turns"][i]["tokens"], "10");
            assert_eq!(rows["turns"][i]["weeklyRemaining"], json!(remaining));
        }
        h.restart();
        h.scan();
    }
}

#[test]
fn quota_week_auto_review_only_returns_existing_empty_result() {
    let mut h = auto_review_fixture(&["codex-auto-review"]);
    assert_eq!(h.total(), "10");
    assert!(by_turn(&mut h)["turns"].as_array().unwrap().is_empty());
}

#[test]
fn quota_week_auto_review_exact_match_preserves_similar_ids() {
    let models = [
        "codex-auto-review-preview",
        "Codex-auto-review",
        "other-auto-review",
        "codex-auto",
        "codex-auto-review",
    ];
    let mut h = auto_review_fixture(&models);
    let result = by_turn(&mut h);
    let rows = result["turns"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["model"].as_str().unwrap())
            .collect::<Vec<_>>(),
        models[..4].iter().rev().copied().collect::<Vec<_>>()
    );
}

#[test]
fn quota_week_auto_review_conflict_and_unknown_remain_visible() {
    let mut h = Harness::new();
    let mut unknown_fact = modern("main", "unknown-response", 10, 20);
    unknown_fact["payload"]["turn_id"] = json!("unknown-turn");
    write(
        &h.log(),
        &[
            meta("main"),
            effort_turn("turn-a", "codex-auto-review", Some("high")),
            effort_turn("turn-a", "gpt-6-astra", Some("high")),
            modern("main", "conflict-response", 10, 10),
            completed_turn("turn-a", AT),
            turn("unknown-turn"),
            unknown_fact,
            completed_turn("unknown-turn", AT),
        ],
    );
    h.scan();
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();
    let rows = by_turn(&mut h);
    assert_eq!(rows["turns"].as_array().unwrap().len(), 2);
    assert!(rows["turns"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["model"] == "unknown"));
}

#[test]
fn fresh_quota_week_history_survives_restart_without_snapshots() {
    let mut h = Harness::new();
    observed_turn_fixture(
        &mut h,
        &[AT, "2026-09-05T02:00:00Z", "2026-09-05T03:00:00Z"],
    );
    let facts = accounting_dump(&h.db);
    let metadata = quota_metadata_dump(&h.db);
    let accounting = quota_accounting_view(&serde_json::to_value(h.snapshot()).unwrap());
    let first = by_turn(&mut h);
    for _ in 0..2 {
        let current = by_turn(&mut h);
        assert_eq!(current, first);
        let rows = current["turns"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["model"], "synthetic");
            assert_eq!(row["effort"], "high");
            assert_eq!(row["tokens"], "10");
            assert_eq!(
                row["completedAt"],
                format!("2026-09-05T0{}:00:00.000000000Z", 3 - i)
            );
            assert!(row["weeklyRemaining"].is_null());
            assert!(row["quotaObservedAt"].is_null());
        }
        assert_eq!(
            h.db.query_row("SELECT COUNT(*) FROM quota_snapshots", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            super::SCHEMA_VERSION
        );
        assert_eq!(accounting_dump(&h.db), facts);
        assert_eq!(quota_metadata_dump(&h.db), metadata);
        assert_eq!(
            quota_accounting_view(&serde_json::to_value(h.snapshot()).unwrap()),
            accounting
        );
        h.restart();
        h.scan();
    }
}

#[test]
fn mixed_observed_and_unobserved_history_keeps_order_and_percentages_after_restart() {
    let mut h = Harness::new();
    observed_turn_fixture(
        &mut h,
        &[AT, "2026-09-05T02:00:00Z", "2026-09-05T03:00:00Z"],
    );
    observation(
        &mut h,
        "2026-09-05T01:05:00Z",
        80.0,
        &quota_window().resets_at,
    )
    .unwrap();
    observation(
        &mut h,
        "2026-09-05T03:10:00Z",
        75.0,
        &quota_window().resets_at,
    )
    .unwrap();
    let metadata = quota_metadata_dump(&h.db);
    let first = by_turn(&mut h);
    for _ in 0..2 {
        let current = by_turn(&mut h);
        assert_eq!(current, first);
        let rows = current["turns"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (i, expected) in [Some(75.0), None, Some(80.0)].into_iter().enumerate() {
            assert_eq!(rows[i]["weeklyRemaining"], json!(expected));
            assert_eq!(rows[i]["quotaObservedAt"].is_null(), expected.is_none());
            assert_eq!(
                rows[i]["completedAt"],
                format!("2026-09-05T0{}:00:00.000000000Z", 3 - i)
            );
        }
        assert_eq!(quota_metadata_dump(&h.db), metadata);
        h.restart();
        h.scan();
    }
}

#[test]
fn current_snapshot_never_backfills_yesterdays_unobserved_turn() {
    let mut h = Harness::new();
    observed_turn_fixture(&mut h, &["2026-09-04T01:00:00Z"]);
    let first = by_turn(&mut h);
    assert_eq!(first["turns"].as_array().unwrap().len(), 1);
    observation(
        &mut h,
        "2026-09-05T09:00:00Z",
        82.0,
        &quota_window().resets_at,
    )
    .unwrap();
    assert_eq!(by_turn(&mut h), first);
    assert!(first["turns"][0]["weeklyRemaining"].is_null());
    assert!(first["turns"][0]["quotaObservedAt"].is_null());
}

#[test]
fn unobserved_history_rollover_keeps_only_current_provider_period() {
    let mut h = Harness::new();
    observed_turn_fixture(&mut h, &[AT, "2026-09-10T00:00:00Z"]);
    let first = by_turn(&mut h);
    assert_eq!(first["turns"].as_array().unwrap().len(), 1);
    assert!(first["turns"][0]["weeklyRemaining"].is_null());
    let root = h.source.resolve().unwrap().1;
    let window = aggregate::QuotaWindow {
        resets_at: "2026-09-17T00:00:00Z".into(),
        window_seconds: 604800,
    };
    let now = DateTime::parse_from_rfc3339("2026-09-10T00:01:00Z")
        .unwrap()
        .with_timezone(&Utc);
    for observed in [false, true] {
        if observed {
            observation(&mut h, "2026-09-10T00:00:30Z", 82.0, &window.resets_at).unwrap();
        }
        let metadata = quota_metadata_dump(&h.db);
        let rows = super::turns::query(&h.db, &root, now, Some(&window), false)
            .unwrap()
            .unwrap();
        assert_eq!(rows.turns.len(), 1);
        assert_eq!(rows.turns[0].completed_at, "2026-09-10T00:00:00.000000000Z");
        assert_eq!(rows.turns[0].weekly_remaining, observed.then_some(82.0));
        assert_eq!(rows.turns[0].quota_observed_at.is_some(), observed);
        assert_eq!(
            h.db.query_row("SELECT COUNT(*) FROM model_turns", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert_eq!(quota_metadata_dump(&h.db), metadata);
    }
}

#[test]
fn quota_week_auto_review_without_observation_stays_hidden_but_by_model_keeps_it() {
    let mut h = Harness::new();
    let mut events = vec![meta("main")];
    for (i, model) in ["gpt-6-astra", "codex-auto-review", "gpt-6-astra"]
        .into_iter()
        .enumerate()
    {
        let id = format!("history-{i}");
        let mut fact = modern("main", &format!("response-{i}"), 10, 10 * (i as i64 + 1));
        fact["payload"]["turn_id"] = json!(id);
        events.extend([
            effort_turn(&id, model, Some("high")),
            fact,
            completed_turn(&id, &format!("2026-09-05T0{}:00:00Z", i + 1)),
        ]);
    }
    write(&h.log(), &events);
    h.scan();
    observation(
        &mut h,
        "2026-09-05T03:05:00Z",
        82.0,
        &quota_window().resets_at,
    )
    .unwrap();
    let facts = accounting_dump(&h.db);
    let metadata = quota_metadata_dump(&h.db);
    let accounting = quota_accounting_view(&serde_json::to_value(h.snapshot()).unwrap());
    for _ in 0..2 {
        let current = by_turn(&mut h);
        let rows = current["turns"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows
            .iter()
            .all(|r| r["model"] == "gpt-6-astra" && r["tokens"] == "10"));
        assert_eq!(rows[0]["weeklyRemaining"], json!(82.0));
        assert!(rows[1]["weeklyRemaining"].is_null());
        assert!(rows[1]["quotaObservedAt"].is_null());
        let snapshot = serde_json::to_value(h.snapshot()).unwrap();
        assert!(snapshot["modelStatistics"]["periods"]["total"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["model"] == "codex-auto-review" && r["tokens"] == "10"));
        assert_eq!(quota_accounting_view(&snapshot), accounting);
        assert_eq!(accounting_dump(&h.db), facts);
        assert_eq!(quota_metadata_dump(&h.db), metadata);
        h.restart();
        h.scan();
    }
}

fn fast_settings(thread: &str, tier: Option<&str>) -> Value {
    let mut value = json!({"type":"event_msg","payload":{"type":"thread_settings_applied","thread_id":thread,"thread_settings":{}}});
    if let Some(tier) = tier {
        value["payload"]["thread_settings"]["service_tier"] = json!(tier);
    }
    value
}

fn fast_turn(id: &str) -> Value {
    effort_turn(id, "synthetic", Some("high"))
}

fn fast_fact(thread: &str, id: &str, total: i64) -> Value {
    let mut value = modern(thread, id, 10, total);
    value["payload"]["turn_id"] = json!(id);
    value
}

#[test]
fn fast_settings_service_tier_mapping_is_tristate() {
    for (tier, expected) in [
        (Some("priority"), json!(true)),
        (Some("fast"), json!(true)),
        (Some("default"), json!(false)),
        (None, Value::Null),
        (Some("future-tier"), Value::Null),
        (Some("fastest"), Value::Null),
        (Some("FAST"), Value::Null),
    ] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", tier),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        let rows = by_turn(&mut h);
        assert_eq!(rows["turns"].as_array().unwrap().len(), 1);
        assert!(
            rows["turns"][0].get("fastMode").is_some(),
            "fastMode must always be serialized"
        );
        assert_eq!(rows["turns"][0]["fastMode"], expected, "tier {tier:?}");
    }
}

fn fast_rows(h: &mut Harness) -> Vec<Value> {
    by_turn(h)["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["fastMode"].clone())
        .collect()
}

#[test]
fn fast_settings_carry_across_turns_and_restart_until_changed() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![json!(true)]);
    h.restart();
    append(
        &h.log(),
        &[
            fast_turn("b"),
            fast_fact("main", "b", 20),
            completed_turn("b", "2026-09-05T01:01:00Z"),
            fast_settings("main", Some("default")),
            fast_turn("c"),
            fast_fact("main", "c", 30),
            completed_turn("c", "2026-09-05T01:02:00Z"),
        ],
    );
    h.scan();
    assert_eq!(
        fast_rows(&mut h),
        vec![json!(false), json!(true), json!(true)]
    );
    let before = accounting_dump(&h.db);
    let rows = by_turn(&mut h);
    h.restart();
    h.scan();
    assert_eq!(by_turn(&mut h), rows);
    assert_eq!(accounting_dump(&h.db), before);
}

#[test]
fn fast_unknown_or_missing_settings_reset_fallback() {
    for reset in [None, Some("future")] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                fast_settings("main", reset),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        assert_eq!(fast_rows(&mut h), vec![Value::Null]);
    }
}

#[test]
fn fast_continuous_repeated_context_keeps_the_turns_initial_setting() {
    for second in ["priority", "default"] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                fast_turn("a"),
                fast_settings("main", Some(second)),
                fast_turn("a"),
                fast_settings("main", Some("priority")),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        assert_eq!(fast_rows(&mut h), vec![json!(true)]);
        h.restart();
        append(
            &h.log(),
            &[fast_settings("main", Some("priority")), fast_turn("a")],
        );
        h.scan();
        assert_eq!(fast_rows(&mut h), vec![json!(true)]);
        assert_eq!(h.total(), "10");
    }
}

#[test]
fn fast_copied_parent_settings_never_inherit_but_child_settings_work() {
    for own in [false, true] {
        let mut h = Harness::new();
        let mut values = vec![meta("child"), fast_settings("parent", Some("priority"))];
        if own {
            values.push(fast_settings("child", Some("default")));
        }
        values.extend([
            fast_turn("a"),
            fast_fact("child", "a", 10),
            completed_turn("a", AT),
        ]);
        write(&h.log(), &values);
        h.scan();
        assert_eq!(
            fast_rows(&mut h),
            vec![if own { json!(false) } else { Value::Null }]
        );
    }
}

#[test]
fn fast_timeline_resets_and_thread_conflicts_clear_fallback() {
    for reset in [
        meta("main"),
        meta("other"),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back"}}),
        json!({"type":"event_msg","payload":{"type":"thread_forked"}}),
    ] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                reset,
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        let rows = fast_rows(&mut h);
        assert!(rows.iter().all(Value::is_null));
    }
}

#[test]
fn fast_decreasing_envelope_timestamp_invalidates_carried_setting() {
    let mut h = Harness::new();
    let mut setting = fast_settings("main", Some("priority"));
    setting["timestamp"] = json!("2026-09-05T00:59:00Z");
    let rewind = json!({"type":"event_msg","timestamp":"2026-09-05T00:58:59Z","payload":{"type":"task_started"}});
    write(
        &h.log(),
        &[
            meta("main"),
            setting,
            rewind,
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null]);
}

fn metadata_table_dump(db: &rusqlite::Connection, table: &str) -> Vec<String> {
    let mut stmt = db
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .unwrap();
    let count = stmt.column_count();
    stmt.query_map([], |row| {
        Ok((0..count)
            .map(|i| format!("{:?}", row.get_ref(i).unwrap()))
            .collect::<Vec<_>>()
            .join("|"))
    })
    .unwrap()
    .map(Result::unwrap)
    .collect()
}

fn downgrade_fast_v3(db: &rusqlite::Connection) {
    db.execute_batch("ALTER TABLE model_turns DROP COLUMN fast_mode; ALTER TABLE model_turns DROP COLUMN fast_conflict; PRAGMA user_version=3;").unwrap();
}

#[test]
fn fast_v4_backfill_preserves_accounting_models_quota_and_every_token_field() {
    let mut h = Harness::new();
    let mut fact = fast_fact("main", "a", 10);
    let detailed = json!({"input_tokens":9007199254740993i64,"cached_input_tokens":31,"output_tokens":97,"reasoning_output_tokens":43,"total_tokens":9007199254741090i64});
    fact["payload"]["usage"] = detailed.clone();
    fact["payload"]["thread_token_usage"] = detailed;
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fact,
            completed_turn("a", AT),
        ],
    );
    h.scan();
    observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();
    let accounting = accounting_dump(&h.db);
    let snapshots = metadata_table_dump(&h.db, "quota_snapshots");
    let snapshot = serde_json::to_value(h.snapshot()).unwrap();
    let rows = by_turn(&mut h);
    downgrade_fast_v3(&h.db);
    h.restart();
    assert_eq!(
        h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
    assert_eq!(
        h.db.query_row("SELECT COUNT(*) FROM model_checkpoints", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(accounting_dump(&h.db), accounting);
    assert_eq!(metadata_table_dump(&h.db, "quota_snapshots"), snapshots);
    h.scan();
    assert_eq!(accounting_dump(&h.db), accounting);
    assert_eq!(metadata_table_dump(&h.db, "quota_snapshots"), snapshots);
    let after = serde_json::to_value(h.snapshot()).unwrap();
    for field in [
        "today",
        "thisWeek",
        "thisMonth",
        "total",
        "datedTotals",
        "futureDeferredTotals",
        "timeUncertainTotals",
        "undatedTotals",
        "modelStatistics",
        "quality",
    ] {
        assert_eq!(after[field], snapshot[field], "{field}");
    }
    assert_eq!(by_turn(&mut h), rows);
    assert_eq!(fast_rows(&mut h), vec![json!(true)]);
}

#[test]
fn fast_v4_migration_rolls_back_both_alters_and_checkpoint_deletion() {
    for blocker in ["fast_mode", "fast_conflict", "checkpoint-delete"] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        downgrade_fast_v3(&h.db);
        match blocker {
            "checkpoint-delete" => h.db.execute_batch("CREATE TRIGGER fail_checkpoint_delete BEFORE DELETE ON model_checkpoints BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;").unwrap(),
            column => h.db.execute_batch(&format!("ALTER TABLE model_turns ADD COLUMN {column} INTEGER")).unwrap(),
        }
        let accounting = accounting_dump(&h.db);
        let checkpoints = metadata_table_dump(&h.db, "model_checkpoints");
        let columns = metadata_table_dump(&h.db, "model_turns");
        assert!(store::open(&h.path).is_err(), "{blocker}");
        assert_eq!(
            h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            3
        );
        assert_eq!(accounting_dump(&h.db), accounting);
        assert_eq!(metadata_table_dump(&h.db, "model_checkpoints"), checkpoints);
        assert_eq!(metadata_table_dump(&h.db, "model_turns"), columns);
        match blocker {
            "checkpoint-delete" => {
                h.db.execute_batch("DROP TRIGGER fail_checkpoint_delete")
                    .unwrap()
            }
            column => {
                h.db.execute_batch(&format!("ALTER TABLE model_turns DROP COLUMN {column}"))
                    .unwrap()
            }
        }
        h.restart();
        assert_eq!(
            h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            4
        );
        assert_eq!(accounting_dump(&h.db), accounting);
    }
}

#[test]
fn fast_v4_fresh_database_and_future_schema_boundary() {
    let h = Harness::new();
    assert_eq!(
        h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        4
    );
    h.db.execute_batch("PRAGMA user_version=5").unwrap();
    assert!(store::open(&h.path).is_err());
    assert_eq!(
        h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        5
    );
}

#[test]
fn fast_unproven_turn_fields_and_malformed_settings_never_infer_fast() {
    let mut malformed = fast_settings("main", Some("priority"));
    malformed["payload"]["thread_settings"] = json!("not-an-object");
    let mut missing_owner = fast_settings("main", Some("priority"));
    missing_owner["payload"]
        .as_object_mut()
        .unwrap()
        .remove("thread_id");
    for reset in [malformed, missing_owner] {
        let mut h = Harness::new();
        let mut context = fast_turn("a");
        context["payload"]["service_tier"] = json!("priority");
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                reset,
                context,
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        assert_eq!(fast_rows(&mut h), vec![Value::Null]);
    }
}

#[test]
fn fast_unknown_settings_only_reset_new_turns_and_never_rewrite_old_turns() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
            fast_settings("main", Some("future")),
            fast_turn("b"),
            fast_fact("main", "b", 20),
            completed_turn("b", "2026-09-05T01:01:00Z"),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null, json!(true)]);
    append(&h.log(), &[fast_turn("a")]);
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null, json!(true)]);
}

#[test]
fn fast_changed_session_identity_cannot_regain_settings_trust() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            meta("other"),
            fast_settings("other", Some("priority")),
            fast_turn("a"),
            fast_fact("other", "a", 10),
            completed_turn("a", AT),
        ],
    );
    h.scan();
    let rows = fast_rows(&mut h);
    assert!(
        rows.is_empty(),
        "conflicted source cannot establish precise Turn ownership"
    );
    assert_eq!(
        h.db.query_row(
            "SELECT COUNT(*) FROM model_turns WHERE fast_mode IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

#[test]
fn fast_compaction_carries_settings_and_preserves_active_turn_across_restart() {
    for compacted in [
        json!({"type":"compacted","payload":{}}),
        json!({"type":"event_msg","payload":{"type":"context_compacted"}}),
    ] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                compacted.clone(),
            ],
        );
        h.scan();
        h.restart();
        append(
            &h.log(),
            &[
                fast_settings("main", Some("default")),
                fast_turn("a"),
                completed_turn("a", AT),
                fast_turn("b"),
                fast_fact("main", "b", 20),
                completed_turn("b", "2026-09-05T01:01:00Z"),
                fast_settings("main", Some("priority")),
                compacted,
                fast_turn("c"),
                fast_fact("main", "c", 30),
                completed_turn("c", "2026-09-05T01:02:00Z"),
            ],
        );
        h.scan();
        assert_eq!(
            fast_rows(&mut h),
            vec![json!(true), json!(false), json!(true)]
        );
        let accounting = accounting_dump(&h.db);
        let rows = by_turn(&mut h);
        h.restart();
        h.scan();
        assert_eq!(by_turn(&mut h), rows);
        assert_eq!(accounting_dump(&h.db), accounting);
    }
}

#[test]
fn fast_repeated_context_cannot_retroactively_fill_an_unknown_turn() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_turn("a"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
            fast_turn("b"),
            fast_fact("main", "b", 20),
            completed_turn("b", "2026-09-05T01:01:00Z"),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![json!(true), Value::Null]);
}

#[test]
fn fast_setting_after_completion_never_backdates_an_unobserved_initial_selection() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
            fast_settings("main", Some("priority")),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null]);
    request_fast_v2_repair(&h);
    h.restart();
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null]);
}

#[test]
fn fast_active_turn_checkpoint_survives_internal_reader_batch_boundary() {
    let mut h = Harness::new();
    let padding = json!({"type":"response_item","payload":{"ignored":"x".repeat(4 * 1024 * 1024)}});
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            padding.clone(),
            padding,
            fast_settings("main", Some("default")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![json!(true)]);
    let accounting = accounting_dump(&h.db);
    h.restart();
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![json!(true)]);
    assert_eq!(accounting_dump(&h.db), accounting);
}

#[test]
fn fast_independent_sources_and_noncontinuous_turn_reuse_keep_real_conflicts() {
    for boundary in [
        vec![fast_turn("b")],
        vec![completed_turn("a", AT)],
        vec![json!({"type":"event_msg","payload":{"type":"task_started"}})],
    ] {
        let mut h = Harness::new();
        let mut values = vec![
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
        ];
        values.extend(boundary);
        values.extend([
            fast_settings("main", Some("default")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ]);
        write(&h.log(), &values);
        h.scan();
        assert_eq!(fast_rows(&mut h), vec![Value::Null]);
        assert_eq!(
            h.db.query_row(
                "SELECT fast_conflict FROM model_turns WHERE fast_mode IS NOT NULL",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            1
        );
    }
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ],
    );
    write(
        &h.home.join("sessions/independent.jsonl"),
        &[
            meta("main"),
            fast_settings("main", Some("default")),
            fast_turn("a"),
        ],
    );
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null]);
    h.restart();
    h.scan();
    assert_eq!(fast_rows(&mut h), vec![Value::Null]);
}

fn request_fast_v2_repair(h: &Harness) {
    h.db.execute("UPDATE model_repairs SET revision=1", [])
        .unwrap();
}

#[test]
fn fast_v2_replay_repairs_false_null_and_obsolete_conflict_without_touching_accounting() {
    for previous in [
        "fast_mode=0,fast_conflict=0",
        "fast_mode=NULL,fast_conflict=0",
        "fast_mode=1,fast_conflict=1",
    ] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("fast")),
                json!({"type":"compacted","payload":{}}),
                fast_turn("a"),
                fast_settings("main", Some("default")),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        h.scan();
        observation(&mut h, AT, 65.0, &quota_window().resets_at).unwrap();
        let correct = by_turn(&mut h);
        assert_eq!(fast_rows(&mut h), vec![json!(true)]);
        h.db.execute(&format!("UPDATE model_turns SET {previous}"), [])
            .unwrap();
        request_fast_v2_repair(&h);
        let accounting = accounting_dump(&h.db);
        let quota = metadata_table_dump(&h.db, "quota_snapshots");
        let identities = metadata_table_dump(&h.db, "model_identities");
        for expected_repair in [true, false] {
            assert_eq!(
                super::reader::repair_models(
                    &mut h.db,
                    &h.source,
                    &AtomicBool::new(false),
                    &mut Default::default()
                )
                .unwrap(),
                expected_repair
            );
            assert_eq!(by_turn(&mut h), correct);
            assert_eq!(accounting_dump(&h.db), accounting);
            assert_eq!(metadata_table_dump(&h.db, "quota_snapshots"), quota);
            assert_eq!(metadata_table_dump(&h.db, "model_identities"), identities);
            assert_eq!(
                h.db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                4
            );
        }
        h.restart();
        h.scan();
        assert_eq!(by_turn(&mut h), correct);
        assert_eq!(accounting_dump(&h.db), accounting);
    }
}

#[test]
fn fast_v2_replay_preserves_genuine_conflict_and_missing_source_unknown() {
    for missing in [false, true] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        let other = h.home.join("sessions/independent.jsonl");
        write(
            &other,
            &[
                meta("main"),
                fast_settings("main", Some("default")),
                fast_turn("a"),
            ],
        );
        h.scan();
        request_fast_v2_repair(&h);
        if missing {
            fs::remove_file(other).unwrap();
        }
        let before = accounting_dump(&h.db);
        assert!(super::reader::repair_models(
            &mut h.db,
            &h.source,
            &AtomicBool::new(false),
            &mut Default::default()
        )
        .unwrap());
        assert_eq!(fast_rows(&mut h), vec![Value::Null]);
        assert_eq!(
            h.db.query_row("SELECT fast_conflict FROM model_turns", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(accounting_dump(&h.db), before);
    }
}

#[test]
fn fast_v2_replay_can_repair_verified_thread_when_unrelated_clean_source_is_missing() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ],
    );
    let missing = h.home.join("sessions/missing.jsonl");
    write(
        &missing,
        &[
            meta("missing"),
            fast_turn("b"),
            fast_fact("missing", "b", 10),
            completed_turn("b", "2026-09-05T01:01:00Z"),
        ],
    );
    h.scan();
    h.db.execute(
        "UPDATE model_turns SET fast_mode=NULL,fast_conflict=1 WHERE fast_mode=1",
        [],
    )
    .unwrap();
    request_fast_v2_repair(&h);
    fs::remove_file(missing).unwrap();
    let before = accounting_dump(&h.db);
    for _ in 0..2 {
        assert!(super::reader::repair_models(
            &mut h.db,
            &h.source,
            &AtomicBool::new(false),
            &mut Default::default()
        )
        .unwrap());
        assert_eq!(fast_rows(&mut h), vec![Value::Null, json!(true)]);
        assert_eq!(accounting_dump(&h.db), before);
    }
}

#[test]
fn fast_v2_replay_with_unlocalized_missing_source_never_clears_conflicts() {
    let mut h = Harness::new();
    write(
        &h.log(),
        &[
            meta("main"),
            fast_settings("main", Some("priority")),
            fast_turn("a"),
            fast_fact("main", "a", 10),
            completed_turn("a", AT),
        ],
    );
    let missing = h.home.join("sessions/missing.jsonl");
    write(&missing, &[meta("another"), meta("main"), fast_turn("a")]);
    h.scan();
    h.db.execute("UPDATE model_turns SET fast_conflict=1", [])
        .unwrap();
    request_fast_v2_repair(&h);
    fs::remove_file(missing).unwrap();
    assert!(super::reader::repair_models(
        &mut h.db,
        &h.source,
        &AtomicBool::new(false),
        &mut Default::default()
    )
    .unwrap());
    assert_eq!(fast_rows(&mut h), vec![Value::Null]);
}

#[test]
fn fast_v2_replay_missing_uncommitted_source_does_not_block_verified_thread() {
    for (contents, expected_offset, repaired) in [
        ("", 0, true),
        ("{\"type\":", 0, true),
        ("not-json\n", 9, false),
    ] {
        let mut h = Harness::new();
        write(
            &h.log(),
            &[
                meta("main"),
                fast_settings("main", Some("priority")),
                fast_turn("a"),
                fast_fact("main", "a", 10),
                completed_turn("a", AT),
            ],
        );
        let missing = h.home.join("sessions/missing.jsonl");
        fs::write(&missing, contents).unwrap();
        h.scan();
        let relative_path = missing
            .canonicalize()
            .unwrap()
            .strip_prefix(h.source.resolve().unwrap().0)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            h.db.query_row(
                "SELECT offset FROM source_files WHERE relative_path=?1",
                [relative_path],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            expected_offset
        );
        h.db.execute("UPDATE model_turns SET fast_conflict=1", [])
            .unwrap();
        request_fast_v2_repair(&h);
        fs::remove_file(missing).unwrap();
        let before = accounting_dump(&h.db);
        for _ in 0..2 {
            assert!(super::reader::repair_models(
                &mut h.db,
                &h.source,
                &AtomicBool::new(false),
                &mut Default::default()
            )
            .unwrap());
            assert_eq!(
                fast_rows(&mut h),
                vec![if repaired { json!(true) } else { Value::Null }]
            );
            assert_eq!(accounting_dump(&h.db), before);
        }
    }
}
