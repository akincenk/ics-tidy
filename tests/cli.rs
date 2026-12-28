use std::process::Command;

fn run(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_ics-tidy"))
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("binary runs");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

const FILES: [&str; 3] = [
    "examples/work.ics",
    "examples/home.ics",
    "examples/team-shared.ics",
];

#[test]
fn agenda_of_the_example_week() {
    let mut args = vec![
        "agenda",
        "--from",
        "2026-11-23",
        "--days",
        "7",
        "--tz",
        "America/Vancouver",
    ];
    args.extend(FILES);
    let (code, out, err) = run(&args);
    assert_eq!(code, 0, "{err}");
    for line in [
        "Tue 2026-11-24",
        "  06:30-07:30    Gym  [home]",
        "  15:00-16:00    Dentist  [work, home]",
        "  07:00-07:15    Warehouse standup (moved for delivery) (Dock 3 office)  [work]",
        "  22:00-02:00+1d Night delivery window (help a friend move)  [home]",
        "  all day        Quarterly stock take (until Sun 2026-11-29)  [work]",
    ] {
        assert!(out.contains(line), "missing {line:?} in\n{out}");
    }
    assert!(
        !out.contains("Wed 2026-11-25\n  08:30"),
        "EXDATE instance shown"
    );
    assert!(!out.contains("Forklift"), "cancelled event shown");
    assert_eq!(out.matches("Warehouse standup").count(), 2, "{out}");
    assert!(!err.contains("unknown time zone"), "{err}");
    assert!(
        err.contains("removed 1 same-UID copies and 1 same title-and-time entries"),
        "{err}"
    );
}

#[test]
fn events_from_another_zone_are_converted() {
    let (code, out, err) = run(&[
        "agenda",
        "--from",
        "2026-11-24",
        "--days",
        "2",
        "--tz",
        "America/Toronto",
        FILES[0],
        FILES[1],
    ]);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("  11:00-11:45    Supplier call (Izmir plant)  [work]"),
        "{out}"
    );
    // Written with the Windows name "Pacific Standard Time".
    assert!(
        out.contains("  13:00-14:30    Car service  [home]"),
        "{out}"
    );
}

#[test]
fn csv_output() {
    let (code, out, _) = run(&[
        "agenda",
        "--from",
        "2026-11-26",
        "--to",
        "2026-11-26",
        "--tz",
        "America/Vancouver",
        "--format",
        "csv",
        FILES[0],
        FILES[1],
    ]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "start,end,all_day,summary,location,calendar,uid,cancelled\r\n\
         2026-11-26T06:30,2026-11-26T07:30,false,Gym,,home,B1E3C0DE-0005@home.example,false\r\n\
         2026-11-26T15:00,2026-11-26T16:00,false,Dentist,,\"work, home\",dentist-shared@example.com,false\r\n"
    );
}

#[test]
fn merge_keeps_one_copy_and_reads_back_the_same() {
    let dir = std::env::temp_dir().join(format!("ics-tidy-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let merged = dir.join("merged.ics");
    let merged = merged.to_str().unwrap();
    let mut args = vec!["merge", "--by-content", "-o", merged];
    args.extend(FILES);
    let (code, _, err) = run(&args);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("15 components in, 13 out"), "{err}");
    let text = std::fs::read_to_string(merged).unwrap();
    assert_eq!(text.matches("BEGIN:VEVENT").count(), 13);
    assert_eq!(text.matches("BEGIN:VTIMEZONE").count(), 1);
    assert!(text.lines().all(|l| l.len() <= 75));
    assert!(text.contains("SEQUENCE:2"), "newer standup kept");

    let (_, from_merged, _) = run(&[
        "agenda",
        "--from",
        "2026-11-23",
        "--days",
        "7",
        "--tz",
        "America/Vancouver",
        merged,
    ]);
    let mut args = vec![
        "agenda",
        "--from",
        "2026-11-23",
        "--days",
        "7",
        "--tz",
        "America/Vancouver",
    ];
    args.extend(FILES);
    let (_, direct, _) = run(&args);
    let strip = |s: &str| {
        s.lines()
            .map(|l| l.split("  [").next().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(strip(&from_merged), strip(&direct));
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn usage_errors_exit_2() {
    assert_eq!(run(&["agenda", "missing.ics"]).0, 2);
    assert_eq!(run(&["agenda", "--tz", "Mars/Base", FILES[0]]).0, 2);
    assert_eq!(
        run(&[
            "agenda",
            "--from",
            "2026-11-23",
            "--to",
            "2026-11-01",
            FILES[0]
        ])
        .0,
        2
    );
    assert_eq!(run(&["agenda"]).0, 2);
    // Too large to add to the date: a usage error, not a panic (exit 101).
    let (code, out, err) = run(&[
        "agenda",
        "--from",
        "2026-11-23",
        "--days",
        "4294967295",
        FILES[0],
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(err.contains("goes outside the years 1 to 9999"), "{err}");
    let (code, _, err) = run(&["agenda", "--from", "9999-12-31", "--days", "2", FILES[0]]);
    assert_eq!(code, 2, "{err}");
    let (code, _, err) = run(&["agenda", "--from", "9999-12-31", "--days", "1", FILES[0]]);
    assert_eq!(code, 0, "{err}");
}

#[test]
fn control_characters_do_not_reach_the_terminal() {
    let file = std::env::temp_dir().join(format!("ics-tidy-esc-{}.ics", std::process::id()));
    std::fs::write(
        &file,
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:u\u{1b}[2J\r\nDTSTART;TZID=Nowhere:20261123T090000\r\nDTEND;TZID=Nowhere:20261123T100000\r\nSUMMARY:A\u{1b}[31mRED\r\nLOCATION:x\u{202e}y\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n",
    )
    .unwrap();
    let f = file.to_str().unwrap();
    for format in ["text", "csv"] {
        let (code, out, err) = run(&[
            "agenda",
            "--from",
            "2026-11-23",
            "--tz",
            "UTC",
            "--format",
            format,
            f,
        ]);
        assert_eq!(code, 0, "{err}");
        assert!(
            !out.contains('\u{1b}') && !err.contains('\u{1b}'),
            "{out:?} {err:?}"
        );
        assert!(out.contains("A\\u{1b}[31mRED"), "{out}");
        assert!(
            !out.contains('\u{202e}') && out.contains("x\\u{202e}y"),
            "{out}"
        );
        assert!(
            err.contains("VEVENT u\\u{1b}[2J: unknown time zone"),
            "{err}"
        );
    }
    std::fs::remove_file(file).ok();
}

#[test]
fn input_without_vcalendar_is_an_error() {
    let dir = std::env::temp_dir().join(format!("ics-tidy-novcal-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let html = dir.join("team.ics");
    std::fs::write(
        &html,
        "<!DOCTYPE html>\n<html><body>Please sign in</body></html>\n",
    )
    .unwrap();
    let empty = dir.join("empty.ics");
    std::fs::write(&empty, "\r\n").unwrap();
    let no_events = dir.join("no-events.ics");
    std::fs::write(
        &no_events,
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nEND:VCALENDAR\r\n",
    )
    .unwrap();
    let (html, empty, no_events) = (
        html.to_str().unwrap(),
        empty.to_str().unwrap(),
        no_events.to_str().unwrap(),
    );

    let (code, out, err) = run(&["agenda", FILES[0], html]);
    assert_eq!(code, 2, "{err}");
    assert!(out.is_empty(), "{out}");
    assert!(
        err.contains(
            "team.ics: no VCALENDAR found, not an iCalendar file? (first line: \"<!DOCTYPE html>\")"
        ),
        "{err}"
    );
    assert!(!err.contains("warning:"), "{err}");

    let (code, _, err) = run(&["merge", empty]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err.contains("empty.ics: empty input, no VCALENDAR"),
        "{err}"
    );

    // A calendar with no events is fine.
    let (code, _, err) = run(&["agenda", "--strict", no_events]);
    assert_eq!(code, 0, "{err}");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn strict_exits_1_on_warnings() {
    let args = [
        "agenda",
        "--from",
        "2026-11-23",
        "--tz",
        "America/Vancouver",
    ];
    let (code, out, _) = run(&[&args[..], &[FILES[1]]].concat());
    assert_eq!(code, 0, "warnings alone do not fail");
    let (code, strict_out, err) = run(&[&args[..], &["--strict", FILES[1]]].concat());
    assert_eq!(code, 1, "{err}");
    assert_eq!(strict_out, out, "output is still written");
    let (code, _, err) = run(&[&args[..], &["--strict", FILES[0]]].concat());
    assert_eq!(code, 0, "{err}");
    // Global flag: also accepted before the subcommand, and for merge.
    let bad = std::env::temp_dir().join(format!("ics-tidy-strict-{}.ics", std::process::id()));
    std::fs::write(
        &bad,
        "BEGIN:VCALENDAR\r\nnot a content line\r\nEND:VCALENDAR\r\n",
    )
    .unwrap();
    let (code, _, err) = run(&["--strict", "merge", bad.to_str().unwrap()]);
    assert_eq!(code, 1, "{err}");
    assert!(err.contains("1 warnings"), "{err}");
    std::fs::remove_file(bad).ok();
}

#[test]
fn cancelled_count_covers_only_the_range() {
    let mut args = vec![
        "agenda",
        "--from",
        "2026-11-29",
        "--tz",
        "America/Vancouver",
    ];
    args.extend(FILES);
    let (code, _, err) = run(&args);
    assert_eq!(code, 0, "{err}");
    assert!(err.contains("; 0 cancelled skipped;"), "{err}");
}

#[test]
fn include_cancelled_marks_them() {
    let mut args = vec![
        "agenda",
        "--from",
        "2026-11-26",
        "--to",
        "2026-11-26",
        "--tz",
        "America/Vancouver",
        "--include-cancelled",
    ];
    args.extend(FILES);
    let (code, out, err) = run(&args);
    assert_eq!(code, 0, "{err}");
    assert!(
        out.contains("  10:00-11:30    [cancelled] Forklift safety refresher  [team-shared]"),
        "{out}"
    );
    assert!(err.contains("; 1 cancelled shown;"), "{err}");
}

#[test]
fn rrule_warning_names_the_file() {
    let (_, _, err) = run(&[
        "agenda",
        "--from",
        "2026-11-23",
        "--tz",
        "America/Vancouver",
        "examples/home.ics",
    ]);
    assert!(
        err.contains("warning: examples/home.ics: event \"Gym\""),
        "{err}"
    );
}
