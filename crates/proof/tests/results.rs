//! What a runner sends back, from honest results to hostile ones.
#![allow(clippy::unwrap_used, reason = "a test may stop at once")]

use std::io::{Cursor, Write};
use std::sync::LazyLock;

use knightsaber_proof::{
    Check, Clip, Evidence, Expected, Item, Kind, Moment, Outcome, ProofResult, Refused, Role, Side,
    Step, Tone, Verdict, file_name, judge, preview,
};
use serde_json::{Value, json};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

type Files = Vec<(String, Vec<u8>)>;

static PICTURE: LazyLock<Vec<u8>> = LazyLock::new(|| png(1280, 720));

fn items() -> Vec<Item> {
    let open = Step::Open { path: "/".into() };
    let click = Step::Click {
        role: Role::Button,
        name: "Search".into(),
    };
    let item = |id: &str, kind, steps, text: &str| Item {
        id: id.into(),
        kind,
        title: format!("Shows {text}"),
        steps,
        checks: vec![Check::Text { text: text.into() }],
        own: None,
    };
    vec![
        item("c1", Kind::Claim, vec![open.clone()], "Total: $450.00"),
        item("f1", Kind::Flow, vec![open, click], "Northwind"),
    ]
}

fn expected(items: &[Item]) -> Expected<'_> {
    Expected {
        proof: "one-time",
        run: 7,
        base: "base",
        head: "head",
        items,
    }
}

fn seen(held: bool, text: &str, steps: usize) -> Value {
    json!({
        "stopped": null, "steps_ms": vec![10; steps], "checks": [held], "checked_ms": 900,
        "address": "/", "text": text, "outline": "", "page_errors": [], "server_errors": [],
        "target": [640, 200], "length_ms": 2400,
    })
}

fn stuck(step: usize, why: &str) -> Value {
    let mut attempt = seen(true, "", step);
    attempt["checks"] = json!([]);
    attempt["stopped"] = json!({"step": step, "why": why});
    attempt
}

fn report(c1: (Vec<Value>, Vec<Value>), f1: (Vec<Value>, Vec<Value>)) -> Value {
    let side = json!({"problem": null, "seconds": 3, "log": ""});
    json!({
        "format": 1, "proof": "one-time", "run": "7", "attempt": "1", "base": "base",
        "head": "head", "out_of_time": false, "old": side, "new": side,
        "items": {"c1": {"old": c1.0, "new": c1.1}, "f1": {"old": f1.0, "new": f1.1}},
    })
}

fn works() -> (Vec<Value>, Vec<Value>) {
    (
        vec![seen(true, "Northwind", 2)],
        vec![seen(true, "Northwind", 2)],
    )
}

fn appears() -> (Vec<Value>, Vec<Value>) {
    let old = seen(false, "Invoices", 1);
    (
        vec![old.clone(), old],
        vec![seen(true, "Total: $450.00", 1)],
    )
}

fn good() -> Value {
    report(appears(), works())
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut file = Vec::new();
    let mut encoder = png::Encoder::new(&mut file, width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder
        .add_text_chunk("Comment".into(), "<script>alert(1)</script>".into())
        .unwrap();
    let mut writer = encoder.write_header().unwrap();
    let row = |y: u32| (0..width).flat_map(move |x| [(x / 8) as u8, (y / 4) as u8, 200]);
    let pixels: Vec<u8> = (0..height).flat_map(row).collect();
    writer.write_image_data(&pixels).unwrap();
    writer.finish().unwrap();
    file
}

fn webm() -> Vec<u8> {
    let mut file = vec![0x1a, 0x45, 0xdf, 0xa3, 0x87, 0x42, 0x82, 0x84];
    file.extend(b"webm\x18\x53\x80\x67 and the rest");
    file
}

fn only_report(report: &Value) -> Files {
    vec![("result.json".to_owned(), report.to_string().into_bytes())]
}

fn files(report: &Value) -> Files {
    let mut files = only_report(report);
    for id in ["c1", "f1"] {
        for side in [Side::Old, Side::New] {
            for moment in [Moment::Start, Moment::End] {
                files.push((file_name(id, side, Some(moment)), PICTURE.clone()));
            }
            files.push((file_name(id, side, None), webm()));
        }
    }
    files
}

fn pack(files: &Files) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, bytes) in files {
        archive.start_file(name.as_str(), options).unwrap();
        archive.write_all(bytes).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

fn read(files: &Files) -> Result<Evidence, Refused> {
    Evidence::read(pack(files), expected(&items()))
}

fn result(report: &Value) -> ProofResult {
    let items = items();
    let mut files = files(report);
    // Decoding pictures takes long in a test, and these are the ones that count.
    files.retain(|(name, _)| !name.contains("start") && !name.starts_with("f1"));
    let evidence = read(&files).unwrap();
    ProofResult {
        items: judge(&items, &evidence),
        ..ProofResult::default()
    }
}

fn verdicts(report: &Value) -> (Verdict, Verdict, Outcome) {
    let result = result(report);
    let [claim, flow] = result.items.as_slice() else {
        panic!("{result:?}");
    };
    (claim.verdict, flow.verdict, result.outcome())
}

#[test]
fn a_change_that_does_what_it_says_is_proven() {
    assert_eq!(
        verdicts(&good()),
        (Verdict::Proven, Verdict::Same, Outcome::Matches)
    );
}

#[test]
fn a_broken_change_is_never_proven() {
    let old = vec![seen(false, "Invoices", 1); 2];
    let wrong = vec![seen(false, "Total: $650.00", 1); 3];
    let broken = report((old.clone(), wrong), works());
    assert_eq!(
        verdicts(&broken),
        (Verdict::Failed, Verdict::Same, Outcome::Failed)
    );

    // The runner says that it held, and the page it sent along says something else.
    let lie = report(
        (old.clone(), vec![seen(true, "Total: $650.00", 1)]),
        works(),
    );
    assert_eq!(verdicts(&lie).0, Verdict::NotChecked);
    let inside = report(
        (old.clone(), vec![seen(true, "Total: $450.001", 1)]),
        works(),
    );
    assert_eq!(verdicts(&inside).0, Verdict::NotChecked);

    let held = seen(true, "Total: $450.00", 1);
    for new in [
        vec![],
        vec![stuck(0, "failed"); 3],
        vec![stuck(0, "not_found"); 3],
        // Unsteady: it counts neither for nor against the change.
        vec![held.clone(), seen(false, "Total: $650.00", 1), held.clone()],
        vec![seen(false, "Total: $650.00", 1); 2],
    ] {
        let (claim, _, outcome) = verdicts(&report((old.clone(), new), works()));
        assert_eq!((claim, outcome), (Verdict::NotChecked, Outcome::NotChecked));
    }
}

#[test]
fn a_failure_says_which_number_was_there_instead() {
    let old = vec![seen(false, "Invoices", 1); 2];
    let reason = |new: Vec<Value>| {
        let result = result(&report((old.clone(), new), works()));
        assert_eq!(result.items[0].verdict, Verdict::Failed);
        result.items[0].reason.clone()
    };
    let missing = "\"Total: $450.00\" is not there, in 3 of 3 tries.";
    let wrong = seen(false, "Invoices\nTotal: $650.00\nInvoice 1", 1);
    assert_eq!(
        reason(vec![wrong.clone(); 3]),
        format!("{missing} The page shows \"Total: $650.00\" instead.")
    );
    let other = seen(false, "Total: $651.00", 1);
    assert_eq!(reason(vec![wrong.clone(), wrong, other]), missing);
    assert_eq!(reason(vec![seen(false, "Invoices", 1); 3]), missing);
}

#[test]
fn a_claim_needs_an_old_version_without_it() {
    let held = seen(true, "Total: $450.00", 1);
    let missing = seen(false, "Invoices", 1);
    for old in [
        vec![],
        vec![held.clone()],
        vec![missing.clone()],
        vec![missing.clone(), held.clone()],
        vec![stuck(0, "failed"); 2],
        // The old page shows it, although the runner denies that.
        vec![seen(false, "Total: $450.00", 1); 2],
    ] {
        let shown = format!("{old:?}");
        let (claim, ..) = verdicts(&report((old, vec![held.clone()]), works()));
        assert_eq!(claim, Verdict::NotChecked, "{shown}");
    }
}

/// The outlines are as Playwright writes them.
#[test]
fn a_field_check_looks_at_its_own_field() {
    const USD: &str = "- combobox \"Currency\":\n  - option \"USD\" [selected]\n  - option \"EUR\"";
    const EUR: &str = "- combobox \"Currency\":\n  - option \"USD\"\n  - option \"EUR\" [selected]";
    let claim = |label: &str, value: &str, old: &str, new: (bool, &str)| {
        let seen = |held: bool, outline: &str| {
            let mut seen = seen(held, "Prices in EUR", 1);
            seen["outline"] = json!(outline);
            seen
        };
        let mut items = items();
        items[0].checks = vec![Check::Field {
            label: label.into(),
            value: value.into(),
        }];
        let tries = if new.0 { 1 } else { 3 };
        let c1 = (vec![seen(false, old); 2], vec![seen(new.0, new.1); tries]);
        let mut files = files(&report(c1, works()));
        files.retain(|(name, _)| !name.contains("start") && !name.starts_with("f1"));
        let evidence = Evidence::read(pack(&files), expected(&items)).unwrap();
        judge(&items, &evidence)[0].verdict
    };
    // The value also stands among the options and elsewhere on the page.
    assert_eq!(claim("Currency", "EUR", USD, (true, EUR)), Verdict::Proven);
    assert_eq!(claim("Currency", "EUR", USD, (false, USD)), Verdict::Failed);

    let named = "- textbox \"Name *\" [disabled]: Ann";
    let empty = "- textbox \"Name *\"\n- text: Ann";
    let hinted = "- textbox \"Name\":\n  - /placeholder: Bob\n  - text: Ann";
    assert_eq!(claim("Name", "", named, (true, empty)), Verdict::Proven);
    assert_eq!(claim("Name", "", named, (false, named)), Verdict::Failed);
    assert_eq!(claim("Name", "", named, (false, hinted)), Verdict::Failed);
    assert_eq!(
        claim("name", "Bob", named, (false, hinted)),
        Verdict::Failed
    );
    let odd = "- 'textbox \"Say: \\\"hi\\\"\"': Ann\n- text: Bob";
    assert_eq!(
        claim("Say: \"hi\"", "Bob", odd, (false, odd)),
        Verdict::Failed
    );

    // A new field, which the old page does not mention at all.
    let new_field = "- searchbox \"Search\"";
    assert_eq!(claim("Search", "", USD, (true, new_field)), Verdict::Proven);
    let mentioned = "- button \"Search\"";
    let verdict = claim("Search", "", mentioned, (true, new_field));
    assert_eq!(verdict, Verdict::NotChecked);

    for (label, value, unclear) in [
        // The runner denies what the page shows.
        ("Currency", "EUR", EUR),
        ("Name", "Ann", hinted),
        ("Name", "", empty),
        // One of two fields holds it, and nobody can say which one was meant.
        (
            "Name",
            "Ann",
            "- textbox \"Name\": Bob\n- textbox \"Last name\": Ann",
        ),
        // The outline does not say what the field holds, or does not name the field.
        (
            "Currency",
            "EUR",
            "- combobox \"Currency\": Euro\n- text: EUR",
        ),
        (
            "Currency",
            "EUR",
            "- combobox \"Currency\":\n  - option \"Euro\" [selected]\n- text: EUR",
        ),
        (
            "Currency",
            "EUR",
            "- combobox \"Currency\":\n  - option \"USD\"\n  - option \"EUR\"",
        ),
        ("Colour", "EUR", USD),
        ("Colour", "", USD),
    ] {
        let verdict = claim(label, value, unclear, (false, unclear));
        assert_eq!(verdict, Verdict::NotChecked, "{label} {value} {unclear}");
    }
}

#[test]
fn an_own_proof_has_to_hold_in_the_new_version_whatever_the_old_one_did() {
    let holds = seen(true, "Northwind", 2);
    let missing = seen(false, "Invoices", 2);
    for (old, new, expected) in [
        (vec![holds.clone()], vec![holds.clone()], Verdict::Proven),
        (
            vec![missing.clone(); 2],
            vec![holds.clone()],
            Verdict::Proven,
        ),
        (
            vec![holds.clone()],
            vec![missing.clone(); 3],
            Verdict::Regression,
        ),
        // It was like that before the change.
        (
            vec![missing.clone(); 2],
            vec![missing.clone(); 3],
            Verdict::AlreadyBroken,
        ),
        (
            vec![holds.clone()],
            vec![missing.clone(), holds.clone(), holds.clone()],
            Verdict::NotChecked,
        ),
        (
            vec![stuck(1, "not_found"); 2],
            vec![stuck(1, "not_found"); 3],
            Verdict::NotChecked,
        ),
        (vec![holds.clone()], vec![], Verdict::NotChecked),
        (vec![], vec![], Verdict::NotChecked),
        // The page does not show what the runner says.
        (
            vec![holds.clone()],
            vec![seen(true, "Invoices", 2)],
            Verdict::NotChecked,
        ),
    ] {
        let shown = format!("{old:?} {new:?}");
        let mut items = items();
        items[1].kind = Kind::Own;
        let mut evidence = files(&report(appears(), (old, new)));
        evidence.retain(|(name, _)| !name.contains("start") && !name.starts_with("c1"));
        let evidence = Evidence::read(pack(&evidence), self::expected(&items)).unwrap();
        assert_eq!(judge(&items, &evidence)[1].verdict, expected, "{shown}");
    }
}

#[test]
fn a_failed_own_proof_says_which_number_was_there_instead() {
    let held = vec![seen(true, "Total: $450.00", 1)];
    let wrong = vec![seen(false, "Total: $650.00", 1); 3];
    let mut items = items();
    items[0].kind = Kind::Own;
    let mut evidence = files(&report((held, wrong), works()));
    evidence.retain(|(name, _)| !name.contains("start"));
    let evidence = Evidence::read(pack(&evidence), expected(&items)).unwrap();
    let own = &judge(&items, &evidence)[0];
    assert_eq!(own.verdict, Verdict::Regression);
    assert_eq!(
        own.reason,
        "It worked before. Now: \"Total: $450.00\" is not there, in 3 of 3 tries. The page shows \
         \"Total: $650.00\" instead."
    );
}

#[test]
fn what_worked_before_has_to_go_on_working() {
    let works = seen(true, "Northwind", 2);
    let empty = seen(false, "Nothing found", 2);
    let flow = |old: Vec<Value>, new: Vec<Value>| verdicts(&report(appears(), (old, new)));
    let before = vec![works.clone()];
    for new in [vec![empty.clone(); 3], vec![stuck(1, "not_found"); 3]] {
        let found = flow(before.clone(), new);
        // A proven claim does not hide it.
        assert_eq!(
            found,
            (Verdict::Proven, Verdict::Regression, Outcome::Regression)
        );
    }
    let mut crash = works.clone();
    crash["page_errors"] = json!(["x is undefined"]);
    let found = flow(before.clone(), vec![crash; 3]);
    assert_eq!(found.1, Verdict::Regression);

    let unsteady = vec![empty.clone(), works.clone(), works.clone()];
    assert_eq!(flow(before, unsteady).1, Verdict::NotChecked);
    let found = flow(vec![empty.clone(); 2], vec![empty.clone()]);
    assert_eq!(found.1, Verdict::AlreadyBroken);
    assert_eq!(found.2, Outcome::NotChecked);
    let found = flow(vec![empty; 2], vec![works]);
    assert_eq!(found.1, Verdict::NotChecked);
}

#[test]
fn an_app_that_no_longer_starts_got_worse() {
    let mut broken = report((vec![], vec![]), (vec![], vec![]));
    broken["new"]["problem"] = json!("start");
    let result = result(&broken);
    assert_eq!(result.outcome(), Outcome::Regression);
    assert_eq!(result.items[0].item.title, "The app starts");
    assert_eq!(result.counts().not_checked, 2);

    let mut both = broken.clone();
    both["old"]["problem"] = json!("install");
    let both = self::result(&both);
    assert_eq!(both.outcome(), Outcome::NotChecked);
    assert_eq!(both.items.len(), 2);
}

#[test]
fn a_version_that_ran_out_of_time_did_not_get_worse() {
    for (side, reason) in [
        (
            "new",
            "The new version was not ready before the time limit.",
        ),
        (
            "old",
            "The old version was not ready before the time limit.",
        ),
    ] {
        let mut late = report((vec![], vec![]), (vec![], vec![]));
        late[side]["problem"] = json!("install");
        late[side]["late"] = json!(true);
        let result = result(&late);
        assert_eq!(result.outcome(), Outcome::NotChecked, "{side}");
        assert_eq!(result.items.len(), 2);
        assert!(result.items.iter().all(|one| one.reason == reason));
    }
}

#[test]
fn a_result_belongs_to_exactly_one_run() {
    for (field, value) in [
        ("proof", "another"),
        ("run", "8"),
        ("attempt", "2"),
        ("base", "head"),
        ("head", "base"),
    ] {
        let mut other = good();
        other[field] = json!(value);
        let refused = read(&only_report(&other)).unwrap_err();
        assert!(matches!(refused, Refused::OtherRun), "{field}");
    }
    let mut newer = good();
    newer["format"] = json!(2);
    assert!(matches!(
        read(&only_report(&newer)),
        Err(Refused::OtherFormat)
    ));
}

#[test]
fn a_result_that_does_not_fit_the_plan_is_refused() {
    let mut unknown = good();
    unknown["items"]["c9"] = unknown["items"]["c1"].clone();
    let mut many = good();
    many["items"]["c1"]["new"] = json!(vec![seen(true, "", 1); 4]);
    let mut more_checks = good();
    more_checks["items"]["c1"]["new"][0]["checks"] = json!([true, true]);
    let mut beyond = good();
    beyond["items"]["c1"]["new"] = json!([stuck(5, "not_found")]);
    for bad in [unknown, many, more_checks, beyond, json!([]), json!("x")] {
        assert!(
            matches!(read(&only_report(&bad)), Err(Refused::BadReport)),
            "{bad}"
        );
    }
}

/// The page crashed between two checks, so the runner could only do the first one.
#[test]
fn a_crash_between_two_checks_only_loses_its_own_attempt() {
    let mut items = items();
    let link = Check::Element {
        role: Role::Link,
        name: "Northwind".into(),
    };
    items[0].checks.push(link);
    let mut crashed = seen(true, "", 1);
    crashed["address"] = json!("");
    crashed["checked_ms"] = json!(null);
    crashed["page_errors"] = json!(["The page could not be read: locator.all: Target crashed"]);
    let report = report((vec![crashed.clone(); 2], vec![crashed; 3]), works());
    let evidence = Evidence::read(pack(&files(&report)), expected(&items)).unwrap();
    let judged = judge(&items, &evidence);
    assert_eq!(judged[0].verdict, Verdict::NotChecked);
    assert_eq!(judged[1].verdict, Verdict::Same);
}

#[test]
fn an_archive_with_anything_else_is_refused_as_a_whole() {
    for name in [
        "../result.json",
        "/etc/passwd",
        "c1-new-end.svg",
        "c1-new-end.html",
        "c1-new-end.png/",
        "folder/c1-new-end.png",
        "c1-new-end.png\0.html",
        "C1-NEW-END.PNG",
        "c2-new-end.png",
    ] {
        let mut files = only_report(&good());
        files.push((name.to_owned(), b"<svg onload=alert(1)>".to_vec()));
        assert!(
            matches!(read(&files), Err(Refused::UnexpectedFile)),
            "{name}"
        );
    }
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    archive
        .add_symlink("result.json", "/etc/passwd", options)
        .unwrap();
    let archive = archive.finish().unwrap().into_inner();
    let read = Evidence::read(archive, expected(&items()));
    assert!(matches!(read, Err(Refused::UnexpectedFile)));

    let garbage = Evidence::read(b"not an archive".to_vec(), expected(&items()));
    assert!(matches!(garbage, Err(Refused::Unreadable)));
    let without = vec![("c1-new.webm".to_owned(), webm())];
    assert!(matches!(self::read(&without), Err(Refused::NoReport)));
}

#[test]
fn a_small_archive_cannot_fill_the_memory() {
    let mut files = only_report(&good());
    files[0].1 = vec![b' '; (6 << 20) + 1];
    let archive = pack(&files);
    assert!(archive.len() < 1 << 20);
    let read = Evidence::read(archive, expected(&items()));
    assert!(matches!(read, Err(Refused::TooLarge)));
    // A recording that is too large only takes itself away.
    let mut files = only_report(&good());
    let long = [webm(), vec![0; 16 << 20]].concat();
    files.insert(0, ("c1-new.webm".to_owned(), long));
    files.insert(1, ("c1-old.webm".to_owned(), webm()));
    let kept = self::read(&files).unwrap().files;
    assert_eq!(kept.keys().collect::<Vec<_>>(), ["c1-old.webm"]);
    let huge = Evidence::read(vec![0; (48 << 20) + 1], expected(&items()));
    assert!(matches!(huge, Err(Refused::TooLarge)));
}

#[test]
fn only_real_pictures_and_videos_are_kept() {
    let mut files = files(&good());
    let mut replace = |name: &str, bytes: &[u8]| {
        let file = files.iter_mut().find(|(known, _)| known == name).unwrap();
        file.1 = bytes.to_vec();
    };
    replace(
        "c1-old-start.png",
        b"<svg xmlns='http://www.w3.org/2000/svg'/>",
    );
    replace("c1-old-end.png", &png(1280, 721));
    replace("c1-new-start.png", &PICTURE[..900]);
    replace("c1-new.webm", b"<html><script>alert(1)</script>");
    replace("f1-new.webm", b"\x1a\x45\xdf\xa3\x88\x42\x82\x88matroska");
    let evidence = read(&files).unwrap();
    let kept: Vec<&str> = evidence.files.keys().map(String::as_str).collect();
    assert_eq!(
        kept,
        [
            "c1-new-end.png",
            "c1-old.webm",
            "f1-new-end.png",
            "f1-new-start.png",
            "f1-old-end.png",
            "f1-old-start.png",
            "f1-old.webm"
        ]
    );
    // Nothing but the pixels is left of a picture.
    let picture = &evidence.files["c1-new-end.png"];
    assert!(!picture.windows(8).any(|part| part == b"<script>"));
    // Without its recording a claim is not proven, whatever the report says.
    let judged = judge(&items(), &evidence);
    assert_eq!(judged[0].verdict, Verdict::NotChecked);
}

#[test]
fn text_from_a_page_is_cleaned() {
    let mut noisy = good();
    noisy["items"]["f1"]["new"][0]["server_errors"] = json!(vec!["a\u{202e}\n\u{1b}[2Jb"; 50]);
    let address = format!("/{}", "a".repeat(499));
    noisy["items"]["f1"]["new"][0]["address"] = json!(address);
    noisy["items"]["f1"]["new"][0]["target"] = json!([-5, 99999]);
    noisy["items"]["f1"]["new"][0]["text"] = json!("x".repeat(90_000));
    noisy["new"]["log"] = json!("line\r\n\u{7}next");
    let evidence = read(&only_report(&noisy)).unwrap();
    let shown = evidence.shown("f1", Side::New).unwrap();
    assert_eq!(shown.server_errors, ["a [2Jb"; 5]);
    assert_eq!(shown.target, None);
    assert_eq!(shown.address, address, "as long as a check can name it");
    assert_eq!(shown.text.len(), 20_000);
    assert_eq!(evidence.report.new.unwrap().log, "line\nnext");
}

#[test]
fn the_preview_is_a_small_moving_picture() {
    let judged = result(&good()).items;
    let mut clip = Clip {
        start: &PICTURE,
        end: &PICTURE,
        start_caption: "Open the list",
        end_caption: "Total: $450.00 \u{1f600}",
        target: Some((1279, 0)),
        times: judged[0].new_times.unwrap(),
        tone: Tone::Good,
    };
    let gif = preview(&clip).unwrap();
    assert!(gif.starts_with(b"GIF89a"));
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut frames = options.read_info(Cursor::new(&gif)).unwrap();
    assert_eq!((frames.width(), frames.height()), (1000, 612));
    let (mut length, mut whole_pages) = (0, 0);
    while let Some(frame) = frames.read_next_frame().unwrap() {
        length += frame.delay;
        whole_pages += usize::from(frame.height > 300);
    }
    assert_eq!(length, 700);
    // Each one makes the file much larger, and GitHub does not wait for a large one.
    assert!(whole_pages <= 5, "{whole_pages}");
    clip.end = b"<svg/>";
    assert!(preview(&clip).is_none());
}

#[test]
fn a_caption_of_wide_letters_is_no_reason_to_fail() {
    let judged = result(&good()).items;
    for letter in ["W", "m", "@"] {
        let caption = letter.repeat(70);
        let clip = Clip {
            start: &PICTURE,
            end: &PICTURE,
            start_caption: &caption,
            end_caption: &caption,
            target: None,
            times: judged[0].new_times.unwrap(),
            tone: Tone::Good,
        };
        assert!(preview(&clip).is_some(), "{letter}");
    }
}

#[test]
fn a_downloaded_file_can_prove_a_claim() {
    let claim = |old: Value, new: (bool, Value)| {
        let seen = |held: bool, files: &Value| {
            let mut seen = seen(held, "Invoices", 1);
            if !files.is_null() {
                seen["files"] = files.clone();
            }
            seen
        };
        let mut items = items();
        items[0].checks = vec![Check::File {
            name: "invoices".into(),
            text: "id,Tax".into(),
        }];
        let tries = if new.0 { 1 } else { 3 };
        let c1 = (vec![seen(false, &old); 2], vec![seen(new.0, &new.1); tries]);
        let mut files = files(&report(c1, works()));
        files.retain(|(name, _)| !name.contains("start") && !name.starts_with("f1"));
        let evidence = Evidence::read(pack(&files), expected(&items)).unwrap();
        let judged = judge(&items, &evidence).swap_remove(0);
        (judged.verdict, judged.reason)
    };
    let file = |name: &str, text: Value| json!([{"name": name, "text": text}]);
    let before = || file("invoices-2026.csv", json!("id,total\n1,450"));
    let after = || file("Invoices-2026.csv", json!("id,tax,total\n1,50,450"));
    assert_eq!(claim(before(), (true, after())).0, Verdict::Proven);
    assert_eq!(claim(json!([]), (true, after())).0, Verdict::Proven);
    assert_eq!(claim(before(), (false, before())).0, Verdict::Failed);
    assert_eq!(claim(before(), (false, json!([]))).0, Verdict::Failed);

    // The runner denies what it sends along, or says that another file will do.
    assert_eq!(claim(before(), (false, after())).0, Verdict::NotChecked);
    let other = file("customers.csv", json!("id,tax"));
    assert_eq!(claim(before(), (true, other)).0, Verdict::NotChecked);
    // Nobody could read it, so nobody can say that it lacks something.
    let unread = file("invoices.xlsx", Value::Null);
    assert_eq!(claim(before(), (false, unread)).0, Verdict::NotChecked);
    let (verdict, reason) = claim(Value::Null, (false, Value::Null));
    assert_eq!(verdict, Verdict::NotChecked);
    assert!(reason.contains("out of date"), "{reason}");
}
