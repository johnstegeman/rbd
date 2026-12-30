//! `rbd stale` and `rbd lint` in `rbd-core` (ADR 0019): the stale cutoff with
//! an injected clock, the default and opt-in statuses, ordering, limit and
//! total, label filters and an unparseable `updated_at`; the lint per-type
//! rule table, the additive `lint_sections_<type>` config, a bad config key,
//! id mode versus set mode, `--status all`, the type filter and the counts.
mod common;

use std::path::Path;

use common::{fresh, AT};
use rbd_core::{
    close_issue, create_issue, create_wisp, lint_issues, parse_rfc3339_any_millis, stale_issues,
    update_issue, with_store_read, with_store_write, Config, Error, IssueUpdate, LintFilter,
    LintRules, NewIssue, StaleFilter, STALE_DEFAULT_DAYS, STALE_DEFAULT_LIMIT,
};

/// One day in milliseconds.
const DAY: u128 = 86_400_000;

/// Create one issue at [`AT`] and return its id.
fn seed(data: &Path, new: NewIssue) -> String {
    with_store_write(data, |conn| create_issue(conn, &new, "rbd", "tester", AT))
        .expect("create an issue")
        .id
}

/// A plain open task, acceptance unset.
fn task(data: &Path, title: &str) -> String {
    seed(
        data,
        NewIssue {
            title: title.to_string(),
            ..NewIssue::default()
        },
    )
}

/// A task with an acceptance section.
fn task_with_acceptance(data: &Path, title: &str, acceptance: &str) -> String {
    seed(
        data,
        NewIssue {
            title: title.to_string(),
            acceptance: Some(acceptance.to_string()),
            ..NewIssue::default()
        },
    )
}

/// Rewrite one issue's `updated_at` line in its note, so a test controls the
/// stored timestamp a merge or convert might leave behind.
fn set_updated_at(data: &Path, id: &str, value: Option<&str>) {
    let path = data.join("Issue").join(format!("{id}.md"));
    let text = std::fs::read_to_string(&path).expect("read the note");
    let mut out = String::new();
    let mut wrote = false;
    for line in text.lines() {
        if line.starts_with("updated_at:") {
            if let Some(value) = value {
                out.push_str(&format!("updated_at: {value}\n"));
                wrote = true;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if let Some(value) = value {
        if !wrote {
            out.push_str(&format!("updated_at: {value}\n"));
        }
    }
    std::fs::write(&path, out).expect("write the note");
}

fn at_millis(text: &str) -> u128 {
    parse_rfc3339_any_millis(text).expect("a valid timestamp")
}

fn stale(data: &Path, filter: &StaleFilter, now: u128) -> rbd_core::StaleReport {
    with_store_read(data, |conn| stale_issues(conn, filter, now)).expect("stale")
}

fn stale_ids(report: &rbd_core::StaleReport) -> Vec<String> {
    report
        .issues
        .iter()
        .map(|row| row.digest.id.clone())
        .collect()
}

fn stale_err(data: &Path, filter: &StaleFilter) -> Error {
    with_store_read(data, |conn| stale_issues(conn, filter, at_millis(AT)))
        .expect_err("a usage error")
}

fn lint(data: &Path, filter: &LintFilter) -> rbd_core::LintReport {
    with_store_read(data, |conn| {
        lint_issues(conn, &LintRules::defaults(), filter)
    })
    .expect("lint")
}

fn lint_err(data: &Path, filter: &LintFilter) -> Error {
    with_store_read(data, |conn| {
        lint_issues(conn, &LintRules::defaults(), filter)
    })
    .expect_err("a lint error")
}

// --- stale ------------------------------------------------------------------

#[test]
fn the_cutoff_boundary_is_inclusive_and_days_stale_floors() {
    let data = fresh("stale-boundary");
    let id = task(&data, "an old task");
    let created = at_millis(AT);
    let days = DAY * STALE_DEFAULT_DAYS as u128;

    // One millisecond before the cutoff: not stale.
    let toosoon = stale(&data, &StaleFilter::default(), created + days - 1);
    assert!(toosoon.issues.is_empty(), "{toosoon:?}");
    assert_eq!(toosoon.total, 0);

    // Exactly N days old: stale, the boundary is inclusive.
    let at_boundary = stale(&data, &StaleFilter::default(), created + days);
    assert_eq!(stale_ids(&at_boundary), vec![id.clone()]);
    assert_eq!(at_boundary.issues[0].days_stale, Some(30));
    assert_eq!(at_boundary.days, STALE_DEFAULT_DAYS);
    assert_eq!(at_boundary.limit, STALE_DEFAULT_LIMIT);
    assert!(
        at_boundary.status.is_none(),
        "status is null on the default set"
    );

    // A day and a half more: 31 whole days, the fraction floors.
    let later = stale(
        &data,
        &StaleFilter::default(),
        created + days + DAY + DAY / 2,
    );
    assert_eq!(later.issues[0].days_stale, Some(31));
}

#[test]
fn default_statuses_are_open_in_progress_and_blocked_and_deferred_is_opt_in() {
    let data = fresh("stale-statuses");
    let open = task(&data, "open");
    let in_progress = task(&data, "in progress");
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: in_progress.clone(),
                status: Some("in_progress".to_string()),
                ..IssueUpdate::default()
            },
            AT,
        )
    })
    .expect("mark in_progress");
    let deferred = task(&data, "deferred");
    with_store_write(&data, |conn| {
        update_issue(
            conn,
            &IssueUpdate {
                id: deferred.clone(),
                status: Some("deferred".to_string()),
                ..IssueUpdate::default()
            },
            AT,
        )
    })
    .expect("mark deferred");
    let closed = task(&data, "closed");
    with_store_write(&data, |conn| close_issue(conn, &closed, None, true, AT)).expect("close");
    // A blocked issue: the stored status, which a merge can leave behind.
    let blocked = task(&data, "blocked");
    set_updated_at(&data, &blocked, Some(AT));
    {
        // Write the stored status directly, the way an old note or a merge can.
        let path = data.join("Issue").join(format!("{blocked}.md"));
        let text = std::fs::read_to_string(&path).expect("read");
        let text = text.replace("status: open", "status: blocked");
        std::fs::write(&path, text).expect("write");
    }
    // A wisp is never listed.
    let wisp_id = with_store_write(&data, |conn| {
        create_wisp(
            conn,
            &NewIssue {
                title: "scratch".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )
    })
    .expect("create a wisp")
    .id;

    let now = at_millis(AT) + DAY * 40;
    let report = stale(&data, &StaleFilter::default(), now);
    let mut ids = stale_ids(&report);
    ids.sort();
    let mut want = vec![open.clone(), in_progress.clone(), blocked.clone()];
    want.sort();
    assert_eq!(ids, want, "deferred, closed and wisps stay out");
    assert!(!ids.contains(&deferred));
    assert!(!ids.contains(&closed));
    assert!(!ids.contains(&wisp_id));

    // deferred only with `--status deferred`.
    let only_deferred = stale(
        &data,
        &StaleFilter {
            status: Some("deferred".to_string()),
            ..StaleFilter::default()
        },
        now,
    );
    assert_eq!(stale_ids(&only_deferred), vec![deferred]);
    assert_eq!(only_deferred.status.as_deref(), Some("deferred"));
}

#[test]
fn status_closed_and_bad_days_limits_are_usage_errors() {
    let data = fresh("stale-usage");
    task(&data, "x");

    let closed = stale_err(
        &data,
        &StaleFilter {
            status: Some("closed".to_string()),
            ..StaleFilter::default()
        },
    );
    assert!(matches!(closed, Error::Usage(_)), "{closed:?}");
    assert!(closed.message().contains("closed"), "{}", closed.message());
    let unknown = stale_err(
        &data,
        &StaleFilter {
            status: Some("nope".to_string()),
            ..StaleFilter::default()
        },
    );
    assert!(matches!(unknown, Error::Usage(_)), "{unknown:?}");
    assert_eq!(unknown.exit_code(), 2);

    for filter in [
        StaleFilter {
            days: 0,
            ..StaleFilter::default()
        },
        StaleFilter {
            days: -1,
            ..StaleFilter::default()
        },
        StaleFilter {
            limit: 0,
            ..StaleFilter::default()
        },
        StaleFilter {
            limit: -3,
            ..StaleFilter::default()
        },
    ] {
        let err = stale_err(&data, &filter);
        assert_eq!(err.exit_code(), 2, "{err:?}");
        assert!(matches!(err, Error::Usage(_)), "{err:?}");
    }
}

#[test]
fn order_is_oldest_first_with_the_id_as_tie_break_and_limit_counts_before_it() {
    let data = fresh("stale-order");
    let a = task(&data, "newest");
    let b = task(&data, "oldest");
    let c = task(&data, "middle");
    let d = task(&data, "same day as b");
    set_updated_at(&data, &a, Some("2026-11-25T00:00:00.000Z"));
    set_updated_at(&data, &b, Some("2026-11-01T00:00:00.000Z"));
    set_updated_at(&data, &c, Some("2026-11-15T00:00:00.000Z"));
    set_updated_at(&data, &d, Some("2026-11-01T00:00:00.000Z"));

    let now = at_millis("2026-12-30T09:00:00.000Z");
    let report = stale(&data, &StaleFilter::default(), now);
    let mut same_day = vec![b.clone(), d.clone()];
    same_day.sort();
    assert_eq!(
        stale_ids(&report),
        vec![
            same_day[0].clone(),
            same_day[1].clone(),
            c.clone(),
            a.clone()
        ]
    );

    let limited = stale(
        &data,
        &StaleFilter {
            limit: 2,
            ..StaleFilter::default()
        },
        now,
    );
    assert_eq!(
        limited.total, 4,
        "total counts every match before the limit"
    );
    assert_eq!(limited.issues.len(), 2);
    assert_eq!(stale_ids(&limited), same_day);
}

#[test]
fn labels_filter_with_the_listing_grammar() {
    let data = fresh("stale-labels");
    let both = seed(
        &data,
        NewIssue {
            title: "both".to_string(),
            labels: vec!["a".to_string(), "b".to_string()],
            ..NewIssue::default()
        },
    );
    let only_a = seed(
        &data,
        NewIssue {
            title: "a".to_string(),
            labels: vec!["a".to_string()],
            ..NewIssue::default()
        },
    );
    let now = at_millis(AT) + DAY * 40;

    // `--label a,b` is AND shorthand.
    let and = stale(
        &data,
        &StaleFilter {
            labels: vec!["a,b".to_string()],
            ..StaleFilter::default()
        },
        now,
    );
    assert_eq!(stale_ids(&and), vec![both.clone()]);

    // `--label-any` is OR.
    let any = stale(
        &data,
        &StaleFilter {
            label_any: vec!["b".to_string()],
            ..StaleFilter::default()
        },
        now,
    );
    assert_eq!(stale_ids(&any), vec![both]);

    let all = stale(&data, &StaleFilter::default(), now);
    assert_eq!(all.total, 2);
    assert!(stale_ids(&all).contains(&only_a));

    // An empty label value is a usage error even though rows exist.
    let err = stale_err(
        &data,
        &StaleFilter {
            labels: vec!["".to_string()],
            ..StaleFilter::default()
        },
    );
    assert_eq!(err.exit_code(), 2, "{err:?}");
}

#[test]
fn a_missing_or_unparseable_updated_at_sorts_first_with_days_stale_null() {
    let data = fresh("stale-no-time");
    let good = task(&data, "has a time");
    let bad = task(&data, "bad time");
    set_updated_at(&data, &good, Some("2026-11-01T00:00:00.000Z"));
    set_updated_at(&data, &bad, Some("not-a-timestamp"));

    let now = at_millis("2026-12-30T09:00:00.000Z");
    let report = stale(&data, &StaleFilter::default(), now);
    assert_eq!(stale_ids(&report), vec![bad.clone(), good.clone()]);
    assert_eq!(report.issues[0].days_stale, None);
    assert_eq!(report.issues[1].days_stale, Some(59));

    // A note with no `updated_at` line at all behaves the same way.
    let missing = task(&data, "no time");
    set_updated_at(&data, &missing, None);
    let report = stale(&data, &StaleFilter::default(), now);
    let ids = stale_ids(&report);
    assert!(ids.contains(&missing), "{ids:?}");
    let row = report
        .issues
        .iter()
        .find(|row| row.digest.id == missing)
        .expect("the row");
    assert_eq!(row.days_stale, None);
    assert_eq!(ids[2], good.clone(), "the timestamped issue sorts last");
    let mut first_two = vec![ids[0].clone(), ids[1].clone()];
    first_two.sort();
    let mut want_first = vec![bad.clone(), missing.clone()];
    want_first.sort();
    assert_eq!(
        first_two, want_first,
        "both untimed issues sort before the timed one"
    );
}

// --- lint -------------------------------------------------------------------

#[test]
fn the_default_rule_table_requires_acceptance_on_seven_types_and_none_on_chore_and_molecule() {
    let data = fresh("lint-table");
    let mut ids: Vec<(String, String)> = Vec::new();
    for type_ in [
        "task", "bug", "feature", "epic", "story", "spike", "decision", "chore", "molecule",
    ] {
        let id = seed(
            &data,
            NewIssue {
                title: format!("a {type_}"),
                type_: Some(type_.to_string()),
                ..NewIssue::default()
            },
        );
        ids.push((type_.to_string(), id));
    }
    // A clean task: acceptance after trimming is non-empty.
    let clean = task_with_acceptance(&data, "clean task", "  it works  ");
    // A whitespace-only acceptance counts as missing.
    let blank = task_with_acceptance(&data, "blank acceptance", "   \n  ");

    let report = lint(&data, &LintFilter::default());
    // Every issue is checked: the open ones (nine typed plus clean and blank).
    assert_eq!(report.checked, 11);
    assert_eq!(report.issues, 8, "seven typed types plus the blank task");
    assert_eq!(report.total, report.issues, "one warning per finding");
    let reported: Vec<String> = report.results.iter().map(|r| r.id.clone()).collect();
    assert!(!reported.contains(&clean), "the clean task has no findings");
    assert!(reported.contains(&blank));

    for (type_, id) in &ids {
        let result = report.results.iter().find(|r| &r.id == id);
        let required = matches!(
            type_.as_str(),
            "task" | "bug" | "feature" | "epic" | "story" | "spike" | "decision"
        );
        if required {
            let result = result.unwrap_or_else(|| panic!("{type_} should have a finding"));
            assert_eq!(result.missing, vec!["acceptance".to_string()]);
            assert_eq!(result.warnings, 1);
            assert_eq!(result.type_, *type_);
        } else {
            assert!(result.is_none(), "{type_} has no rule: {result:?}");
        }
    }
}

#[test]
fn a_configured_lint_sections_key_is_additive_and_a_bad_key_is_exit_6() {
    let data = fresh("lint-config");
    let id = seed(
        &data,
        NewIssue {
            title: "has acceptance, no design".to_string(),
            acceptance: Some("done".to_string()),
            ..NewIssue::default()
        },
    );
    // Baseline: clean.
    let clean = lint(&data, &LintFilter::default());
    assert_eq!(clean.checked, 1);
    assert_eq!(clean.issues, 0);

    let config =
        Config::parse("schema_version: 1\nprefix: rbd\nlint_sections_task: design, notes\n")
            .expect("parse config");
    let rules = LintRules::from_config(&config).expect("lint rules");
    // `acceptance` stays required (additive only) and design and notes are added.
    assert_eq!(
        rules.required("task"),
        &[
            "acceptance".to_string(),
            "design".to_string(),
            "notes".to_string()
        ]
    );
    let report = with_store_read(&data, |conn| {
        lint_issues(conn, &rules, &LintFilter::default())
    })
    .expect("lint");
    assert_eq!(report.issues, 1);
    assert_eq!(report.total, 2);
    assert_eq!(
        report.results[0].missing,
        vec!["design".to_string(), "notes".to_string()]
    );
    assert_eq!(report.results[0].warnings, 2);
    assert_eq!(report.results[0].id, id);

    // An unknown section name is exit 6 naming the key.
    let bad_section =
        Config::parse("schema_version: 1\nprefix: rbd\nlint_sections_task: summary\n")
            .expect("parse config");
    let err = LintRules::from_config(&bad_section).expect_err("unknown section");
    assert_eq!(err.exit_code(), 6);
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert!(
        err.message().contains("lint_sections_task"),
        "{}",
        err.message()
    );
    assert!(err.message().contains("summary"), "{}", err.message());

    // An unknown issue type is exit 6 naming the key.
    let bad_type = Config::parse("schema_version: 1\nprefix: rbd\nlint_sections_widget: design\n")
        .expect("parse config");
    let err = LintRules::from_config(&bad_type).expect_err("unknown type");
    assert_eq!(err.exit_code(), 6);
    assert!(
        err.message().contains("lint_sections_widget"),
        "{}",
        err.message()
    );

    // The other keys in the config are untouched and parsed fine; a key that
    // is not a lint key never reaches the parser.
    let other = Config::parse("schema_version: 1\nprefix: rbd\nsomething_else: whatever\n")
        .expect("parse config");
    assert!(LintRules::from_config(&other).is_ok());
}

#[test]
fn id_mode_lints_exactly_the_ids_given_in_that_order_and_an_unknown_id_is_exit_3() {
    let data = fresh("lint-ids");
    let a = task(&data, "first");
    let b = task(&data, "second");
    let clean = task_with_acceptance(&data, "clean", "yes");
    // closed and deferred issues are reached in id mode; filters do not apply.
    let closed = task(&data, "closed");
    with_store_write(&data, |conn| close_issue(conn, &closed, None, true, AT)).expect("close");

    let report = lint(
        &data,
        &LintFilter {
            ids: vec![b.clone(), clean.clone(), a.clone(), closed.clone()],
            ..LintFilter::default()
        },
    );
    assert_eq!(report.checked, 4);
    assert_eq!(stale_result_ids(&report), vec![b, a.clone(), closed]);

    let err = lint_err(
        &data,
        &LintFilter {
            ids: vec![a.clone(), "rbd-00000000".to_string()],
            ..LintFilter::default()
        },
    );
    assert_eq!(err.exit_code(), 3, "{err:?}");
    assert!(matches!(err, Error::NotFound(_)), "{err:?}");

    // A wisp id is refused (exit 6): wisps are never linted.
    let wisp = with_store_write(&data, |conn| {
        create_wisp(
            conn,
            &NewIssue {
                title: "scratch".to_string(),
                ..NewIssue::default()
            },
            "rbd",
            "tester",
            AT,
        )
    })
    .expect("wisp")
    .id;
    let err = lint_err(
        &data,
        &LintFilter {
            ids: vec![a.clone(), wisp.clone()],
            ..LintFilter::default()
        },
    );
    assert_eq!(err.exit_code(), 6, "{err:?}");
    assert!(matches!(err, Error::Validation(_)), "{err:?}");
    assert!(
        err.message().contains(&wisp),
        "the wisp refusal names the id: {}",
        err.message()
    );

    // A gate id is not an issue id either: exit 3 with the same message
    // show gives it.
    let gate = with_store_write(&data, |conn| {
        rbd_core::add_gate(conn, &a, Some("owner review"), "human", "tester", AT)
    })
    .expect("add a gate")
    .id;
    let lint_err_gate = lint_err(
        &data,
        &LintFilter {
            ids: vec![gate.clone()],
            ..LintFilter::default()
        },
    );
    assert_eq!(lint_err_gate.exit_code(), 3, "{lint_err_gate:?}");
    assert!(
        matches!(lint_err_gate, Error::NotFound(_)),
        "{lint_err_gate:?}"
    );
    let show_err = with_store_read(&data, |conn| rbd_core::show_issue(conn, &gate, false))
        .expect_err("show refuses a gate id the same way");
    assert_eq!(show_err.exit_code(), 3, "{show_err:?}");
    assert_eq!(lint_err_gate.message(), show_err.message());
    assert!(lint_err_gate.message().contains(&gate), "{lint_err_gate:?}");
}

fn stale_result_ids(report: &rbd_core::LintReport) -> Vec<String> {
    report.results.iter().map(|r| r.id.clone()).collect()
}

#[test]
fn set_mode_defaults_to_open_in_list_order_and_takes_status_all_and_a_type_filter() {
    let data = fresh("lint-set");
    let low = seed(
        &data,
        NewIssue {
            title: "p0 task".to_string(),
            priority: Some(0),
            ..NewIssue::default()
        },
    );
    let high = seed(
        &data,
        NewIssue {
            title: "p3 task".to_string(),
            priority: Some(3),
            ..NewIssue::default()
        },
    );
    let bug = seed(
        &data,
        NewIssue {
            title: "p2 bug".to_string(),
            type_: Some("bug".to_string()),
            priority: Some(2),
            ..NewIssue::default()
        },
    );
    let closed = seed(
        &data,
        NewIssue {
            title: "closed task".to_string(),
            priority: Some(1),
            ..NewIssue::default()
        },
    );
    with_store_write(&data, |conn| close_issue(conn, &closed, None, true, AT)).expect("close");

    // Default: open issues only, in list order (priority, created_at, id).
    let open = lint(&data, &LintFilter::default());
    assert_eq!(open.checked, 3);
    assert_eq!(
        stale_result_ids(&open),
        vec![low.clone(), bug.clone(), high.clone()]
    );

    // `--status all` reaches the closed issue too.
    let all = lint(
        &data,
        &LintFilter {
            status: Some("all".to_string()),
            ..LintFilter::default()
        },
    );
    assert_eq!(all.checked, 4);
    assert!(stale_result_ids(&all).contains(&closed));

    // `--status closed` lints only the closed issue.
    let only_closed = lint(
        &data,
        &LintFilter {
            status: Some("closed".to_string()),
            ..LintFilter::default()
        },
    );
    assert_eq!(only_closed.checked, 1);
    assert_eq!(stale_result_ids(&only_closed), vec![closed]);

    // `--type bug` lints only bugs.
    let only_bug = lint(
        &data,
        &LintFilter {
            type_: Some("bug".to_string()),
            ..LintFilter::default()
        },
    );
    assert_eq!(only_bug.checked, 1);
    assert_eq!(stale_result_ids(&only_bug), vec![bug]);

    // Unknown status and unknown type are usage errors; `type all` is not a thing.
    let bad_status = lint_err(
        &data,
        &LintFilter {
            status: Some("nope".to_string()),
            ..LintFilter::default()
        },
    );
    assert_eq!(bad_status.exit_code(), 2, "{bad_status:?}");
    let bad_type = lint_err(
        &data,
        &LintFilter {
            type_: Some("widget".to_string()),
            ..LintFilter::default()
        },
    );
    assert_eq!(bad_type.exit_code(), 2, "{bad_type:?}");
}

#[test]
fn a_clean_run_reports_zero_findings_and_the_checked_count() {
    let data = fresh("lint-clean");
    task_with_acceptance(&data, "a", "yes");
    task_with_acceptance(&data, "b", "yes");
    let report = lint(&data, &LintFilter::default());
    assert_eq!(report.checked, 2);
    assert_eq!(report.issues, 0);
    assert_eq!(report.total, 0);
    assert!(report.results.is_empty());
}
