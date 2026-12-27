//! The comment about a proof. Every text in it can come from the pull request or a model.

use std::fmt::Write;

use knightsaber_github::CiState;
use knightsaber_proof::{Gap, Judged, Kind, Outcome, ProofResult, Verdict};

use super::store::Proof;
use crate::art::Picture;
use crate::look::Look;
use crate::markdown::{safe, safe_line};

pub(super) const MARKER: &str = "<!-- ai-review-proof -->";
const MAX_LINE_BYTES: usize = 240;

/// Everything that the comment is made of.
pub(super) struct Report<'a> {
    pub proof: &'a Proof,
    pub result: &'a ProofResult,
    /// The item that the pictures show.
    pub lead: Option<&'a Judged>,
    /// The names of the stored files.
    pub files: &'a [String],
    /// Whether GitHub can load the previews.
    pub has_previews: bool,
}

pub(super) fn running(proof: &Proof) -> String {
    format!(
        "**Proof is running.** The old and the new version of the app are being tried for `{}`. \
         This comment will show the result.\n\n{MARKER}",
        short(&proof.head_sha)
    )
}

pub(super) fn write(report: &Report<'_>, look: &Look) -> String {
    let Report {
        proof,
        result,
        lead,
        ..
    } = *report;
    let mut text = banner(result.outcome(), look);
    let counts = result.counts();
    let _ = write!(
        text,
        "\n\n**Proven** {} · **Failed** {} · **Got worse** {} · **Not checked** {}",
        counts.proven, counts.failed, counts.worse, counts.not_checked
    );
    if let Some(problem) = &result.problem {
        let _ = write!(text, "\n\n{}", safe(&line(problem)));
    }
    if let Some(lead) = lead {
        let _ = write!(
            text,
            "\n\n### {}\n\n{} {}",
            cell(&lead.item.title),
            mark(lead.verdict, look),
            cell(&lead.reason)
        );
        recordings(&mut text, report, lead, look);
    }
    others(&mut text, report, look);
    of_the_team(&mut text, report, look);
    regressions(&mut text, report, look);
    if result.is_weak {
        text.push_str(
            "\n\nThis app needs Docker, which gives it full power over the machine that tried it. \
             So this result shows less than usual.",
        );
    }
    let link = look
        .origin()
        .map(|origin| format!("[View full proof report]({origin}/proofs/{}) · ", proof.id));
    let _ = write!(
        text,
        "\n\n<sub>Proof on `{}`{} · {}Comment `/prove` to run it again. It only informs and never \
         blocks a merge.</sub>\n\n{MARKER}",
        short(&proof.head_sha),
        if proof.is_automatic {
            ", started by itself"
        } else {
            ""
        },
        link.unwrap_or_default()
    );
    text
}

fn banner(outcome: Outcome, look: &Look) -> String {
    let (picture, text) = match outcome {
        Outcome::Matches => (Picture::ProofMatches, "Proof: matches what the PR says"),
        Outcome::Failed => (
            Picture::ProofFailed,
            "Proof: does not match what the PR says",
        ),
        Outcome::Regression => (
            Picture::ProofRegression,
            "Proof: something that worked before is broken",
        ),
        Outcome::NotChecked => (
            Picture::ProofNotChecked,
            "Proof: not everything could be checked",
        ),
    };
    look.banner(picture, text)
}

pub(crate) const fn word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Proven => "Proven",
        Verdict::Failed => "Failed",
        Verdict::Regression => "Got worse",
        Verdict::Same => "Same",
        Verdict::AlreadyBroken => "Already broken before",
        Verdict::NotChecked => "Not checked",
    }
}

fn mark(verdict: Verdict, look: &Look) -> String {
    let icon = match verdict {
        Verdict::Proven | Verdict::Same => look.icon(Picture::Matches, "✅"),
        Verdict::Failed | Verdict::Regression => look.icon(Picture::Regression, "❌"),
        Verdict::AlreadyBroken => look.icon(Picture::ShouldFix, "⚠️"),
        Verdict::NotChecked => look.icon(Picture::NotChecked, "➖"),
    };
    format!("{icon} **{}**:", word(verdict))
}

fn icon(verdict: Verdict, look: &Look) -> String {
    let mark = mark(verdict, look);
    mark.split(" **").next().unwrap_or_default().to_owned()
}

fn recordings(text: &mut String, report: &Report<'_>, lead: &Judged, look: &Look) {
    let Some(origin) = look.origin() else {
        return;
    };
    let Proof {
        id, preview_token, ..
    } = report.proof;
    let has = |name: &str| report.files.iter().any(|file| file == name);
    let opening = lead.item.steps.first().map(ToString::to_string);
    let opening = opening.unwrap_or_default();
    for (side, name, times, seen) in [
        ("old", "Before", lead.old_times, &lead.before),
        ("new", "After", lead.new_times, &lead.after),
    ] {
        let Some(times) = times else { continue };
        if !has(&format!("{}-{side}.webm", lead.item.id)) {
            continue;
        }
        let _ = write!(text, "\n\n**{name}**\n\n");
        let page = |ms: u32| {
            let second = ms / 1000;
            let item = &lead.item.id;
            format!("{origin}/proofs/{id}?item={item}&side={side}&t={second}#{item}")
        };
        let gif = format!("{}.gif", name.to_lowercase());
        if report.has_previews && has(&gif) {
            let _ = write!(
                text,
                "<a href=\"{}\"><img src=\"{origin}/proof-preview/{preview_token}/{gif}\" \
                 width=\"1000\" alt=\"Recording of the app: {name}\"></a>\n\n",
                page(0)
            );
        }
        let _ = write!(
            text,
            "[Watch full video]({}) · [{} {}]({}) · [{} {}]({})",
            page(0),
            clock(times.opened_ms),
            cell(&opening),
            page(times.opened_ms),
            clock(times.checked_ms),
            cell(seen),
            page(times.checked_ms)
        );
    }
}

/// The other claims, and what could not be tried.
fn others(text: &mut String, report: &Report<'_>, look: &Look) {
    let mut lines = entries(report, Kind::Claim, look);
    let gaps = report.result.gaps.iter().filter(|gap| gap.own.is_none());
    lines.extend(gaps.map(|gap| gap_entry(gap, look)));
    if !lines.is_empty() {
        let _ = write!(text, "\n\n**Also checked**\n\n{}", lines.join("\n"));
    }
}

/// What the team wants to be tried every time, with what there was no room for.
fn of_the_team(text: &mut String, report: &Report<'_>, look: &Look) {
    let mut lines = entries(report, Kind::Own, look);
    let gaps = report.result.gaps.iter().filter(|gap| gap.own.is_some());
    let (waiting, looked_at): (Vec<&Gap>, Vec<&Gap>) = gaps.partition(|gap| gap.waits);
    lines.extend(looked_at.into_iter().map(|gap| gap_entry(gap, look)));
    // All that wait do so for the same reason, or for two at most, so their names are enough.
    for waiting in waiting.chunk_by(|one, next| one.reason == next.reason) {
        let titles: Vec<String> = waiting.iter().map(|gap| cell(&gap.title)).collect();
        let (icon, reason) = (icon(Verdict::NotChecked, look), cell(&waiting[0].reason));
        lines.push(format!(
            "- {icon} {} · _Not tried_. {reason}",
            titles.join(", ")
        ));
    }
    if !lines.is_empty() {
        let _ = write!(text, "\n\n**Proofs of the team**\n\n{}", lines.join("\n"));
    }
}

fn gap_entry(gap: &Gap, look: &Look) -> String {
    let icon = icon(Verdict::NotChecked, look);
    let (title, reason) = (cell(&gap.title), cell(&gap.reason));
    format!("- {icon} {title} · _Not checked_. {reason}")
}

/// One line for each item of a kind that the pictures do not show.
fn entries(report: &Report<'_>, kind: Kind, look: &Look) -> Vec<String> {
    let lead = report.lead.map(|lead| &lead.item.id);
    let others = report.result.items.iter();
    let others = others.filter(|one| one.item.kind == kind && Some(&one.item.id) != lead);
    others
        .map(|one| {
            let title = cell(&one.item.title);
            let icon = icon(one.verdict, look);
            let reason = match one.verdict {
                Verdict::Proven => String::new(),
                _ => format!(". {}", cell(&one.reason)),
            };
            format!("- {icon} {title} · _{}_{reason}", word(one.verdict))
        })
        .collect()
}

fn regressions(text: &mut String, report: &Report<'_>, look: &Look) {
    let items = report.result.items.iter();
    let flows: Vec<&Judged> = items.filter(|one| one.item.kind == Kind::Flow).collect();
    let count = |verdict| flows.iter().filter(|one| one.verdict == verdict).count();
    let summary = match (count(Verdict::Regression), count(Verdict::Same)) {
        (0, 0) => format!("{} **Not checked**", icon(Verdict::NotChecked, look)),
        (0, same) if same == flows.len() => {
            format!("{} **No regressions found**", icon(Verdict::Same, look))
        }
        (0, _) => format!(
            "{} **No regressions found in what could be checked**",
            icon(Verdict::NotChecked, look)
        ),
        (1, _) => format!("{} **1 regression**", icon(Verdict::Regression, look)),
        (many, _) => format!("{} **{many} regressions**", icon(Verdict::Regression, look)),
    };
    let _ = write!(text, "\n\n**Regression check** {summary}");
    let mut rows = String::new();
    for one in &flows {
        let _ = write!(
            rows,
            "\n| {} | {} | {} | {} {} |",
            cell(&one.item.title),
            cell(&one.before),
            cell(&one.after),
            icon(one.verdict, look),
            word(one.verdict)
        );
    }
    if let Some((now, verdict, result)) = report.proof.ci.as_ref().and_then(|ci| ci_row(ci.0)) {
        let icon = icon(verdict, look);
        let _ = write!(
            rows,
            "\n| The checks of this repository on this commit | - | {now} | {icon} {result} |"
        );
    }
    if !rows.is_empty() {
        text.push_str("\n\n| Checked | Before | After | Result |\n| --- | --- | --- | --- |");
        text.push_str(&rows);
    }
    for one in flows {
        let reason = cell(&one.reason);
        let title = cell(&one.item.title);
        let is_told = report.lead.is_some_and(|lead| lead.item.id == one.item.id);
        if one.verdict != Verdict::Same && !is_told && !reason.is_empty() {
            let _ = write!(text, "\n\n{} {title}. {reason}", mark(one.verdict, look));
        }
    }
}

/// They are read and not run, so a failure can be older than the pull request.
pub(crate) fn ci_row(state: CiState) -> Option<(String, Verdict, &'static str)> {
    match state {
        CiState::None => None,
        CiState::Running => Some(("Still running".into(), Verdict::NotChecked, "Not checked")),
        CiState::Passed => Some(("All passed".into(), Verdict::Same, "Passed")),
        CiState::Failed { count } => Some((format!("{count} failed"), Verdict::Failed, "Failed")),
    }
}

pub(crate) fn clock(ms: u32) -> String {
    let seconds = ms / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

pub(crate) fn short(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

fn line(text: &str) -> String {
    crate::markdown::shorten(&crate::markdown::one_line(text), MAX_LINE_BYTES)
}

fn cell(text: &str) -> String {
    safe_line(text, MAX_LINE_BYTES)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use sqlx::types::Json;
    use time::OffsetDateTime;

    use super::*;
    use crate::look::test_util::{ORIGIN, pictures};
    use crate::markdown::test_util::{hostile_text, read};
    use crate::proofs::ProofStatus;

    /// GitHub refuses longer comments.
    const LONGEST: usize = 65_536;

    fn proof() -> Proof {
        Proof {
            id: 1,
            installation_id: 5,
            repo_id: 9,
            repo: "acme/web".into(),
            number: 7,
            commenter: "dev".into(),
            status: ProofStatus::Posting,
            attempts: 0,
            claim: 1,
            title: String::new(),
            description: String::new(),
            head_sha: "a".repeat(40),
            base_sha: "b".repeat(40),
            workflow_branch: "main".into(),
            workflow_sha: "d".repeat(40),
            app: None,
            plan: Json::default(),
            result: None,
            ci: Some(Json(CiState::Failed { count: 2 })),
            round: 1,
            runner: "ubuntu-24.04-arm".into(),
            run_name: String::new(),
            nonce: String::new(),
            run_id: None,
            run_url: None,
            dispatching: false,
            run_open: false,
            falling_back: false,
            cancels: 0,
            dispatched_at: None,
            deadline: None,
            spent_usd: 0.0,
            preview_token: "f".repeat(64),
            was_posted: false,
            is_automatic: false,
            from_panel: false,
            counts_on: None,
            created_at: OffsetDateTime::UNIX_EPOCH,
            finished_at: None,
        }
    }

    /// As many claims, flows and gaps as a plan can have, all with this text.
    fn full(text: &str, verdict: Verdict) -> ProofResult {
        let times = serde_json::json!({"opened_ms": 900, "checked_ms": 4200, "length_ms": 6000});
        // No name of an own proof is longer.
        let name: String = text.chars().take(60).collect();
        let item = |id: String, kind: &str| {
            let title = if kind == "own" { &name } else { text };
            serde_json::json!({
                "item": {"id": id, "kind": kind, "title": title, "checks": [],
                         "steps": [{"do": "open", "path": "/"}]},
                "verdict": verdict, "reason": text, "before": text, "after": text,
                "old_times": times, "new_times": times,
            })
        };
        let claims = (1..=5).map(|number| item(format!("c{number}"), "claim"));
        let flows = (1..=4).map(|number| item(format!("f{number}"), "flow"));
        let own = (1..=5).map(|number| item(format!("o{number}"), "own"));
        let items = claims.chain(flows).chain(own).map(serde_json::from_value);
        let waiting = Gap {
            own: Some(1),
            waits: true,
            ..Gap::new(name.clone(), "At most 5 run together.")
        };
        ProofResult {
            items: items.collect::<Result<_, _>>().unwrap(),
            gaps: [vec![Gap::new(text, text); 5], vec![waiting; 15]].concat(),
            is_weak: true,
            problem: Some(text.into()),
            ..ProofResult::default()
        }
    }

    fn comment(text: &str, verdict: Verdict, has_previews: bool, look: &Look) -> String {
        let result = full(text, verdict);
        let files = ["c1-old.webm", "c1-new.webm", "before.gif", "after.gif"];
        let report = Report {
            proof: &proof(),
            result: &result,
            lead: result.items.first(),
            files: &files.map(str::to_owned),
            has_previews,
        };
        write(&report, look)
    }

    proptest! {
        #[test]
        fn hostile_text_stays_text(text in hostile_text()) {
            let body = comment(&text, Verdict::NotChecked, false, &pictures());
            let shown = read(&body);
            shown.assert_reaches_nobody();
            // Two versions with three links each, and one to the whole report.
            prop_assert_eq!(shown.links.len(), 7, "{}", &body);
            for link in &shown.links {
                prop_assert!(link.starts_with(&format!("{ORIGIN}/proofs/1")), "{}", link);
            }
            prop_assert_eq!(shown.table_rows, 5, "{}", &body);
            prop_assert!(body.ends_with(MARKER));
        }
    }

    #[test]
    fn the_longest_comment_fits() {
        for text in ["|<#".repeat(400), "\u{1f600}".repeat(400), "@".repeat(1200)] {
            for verdict in [Verdict::Regression, Verdict::NotChecked] {
                let body = comment(&text, verdict, true, &pictures());
                assert!(body.len() < LONGEST, "{}", body.len());
            }
        }
    }

    #[test]
    fn without_a_public_address_there_are_no_links() {
        let body = comment("text", Verdict::Regression, true, &Look::Emoji);
        assert!(!body.contains("http") && !body.contains("<img"), "{body}");
        assert!(body.starts_with("**Proof: something that worked before is broken**"));
    }
}
