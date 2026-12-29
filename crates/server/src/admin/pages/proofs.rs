//! The proofs that an admin wrote and the results, and the page of one proof.

use knightsaber_proof::{
    Gap, Item, Judged, Kind, Moment, Outcome, ProofResult, Side, Verdict, file_name,
};
use knightsaber_ui::components::{Badge, BadgeVariant, Card};
use knightsaber_ui::parts::{CodeText, Dot, Fold, FoldLook, StatTile, StatTone};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use serde::Deserialize;
use sqlx::types::Json;
use time::OffsetDateTime;

use super::agent_setup::{
    Explained, FilesField, FormEnd, NameField, OnOrOff, Problem, Reach, ReposField, ShortText,
    entry_switch, guard, mark,
};
use super::columns::{DetailHead, Question, Row, SmallBox, tag_of};
use super::knowledge::files;
use super::on_github::OnGitHub;
use super::settings::PageAlert;
use super::starts::CopyCommand;
use super::{age, dollars, link_button, main_button, words};
use crate::admin::agent_setup::{PROOFS, Place, RESULTS, Repos};
use crate::admin::notice::Refusal;
use crate::admin::proof_setup::SETUP;
use crate::admin::proofs::Spot;
use crate::art::{ICON_SIZE, Picture};
use crate::draft::Refused;
use crate::proofs::{
    MAX_TEXT_CHARS, Proof, ProofField, ProofRow, ProofStatus, StoredOwn, ci_row, clock, short, word,
};
use crate::repos::KnownRepo;

const WHEN_IT_RUNS: &str =
    "Together with every proof of a matching pull request. It never blocks a merge.";
const NOT_TRIED: &str = "Not tried yet. Comment /prove on a pull request to start.";

pub(in crate::admin) fn own_page(id: i64) -> String {
    format!("{PROOFS}/own/{id}")
}

pub(in crate::admin) fn result_page(id: i64) -> String {
    format!("{RESULTS}/{id}")
}

pub(in crate::admin) fn own_row(own: &StoredOwn, current: Option<i64>, repos: &Repos) -> Row {
    let page = own_page(own.id);
    let verdict = own.last_result.as_ref().map(|Json(last)| last.verdict);
    Row {
        name: words::name(&own.name).into_owned(),
        mark: mark(&own.repos, repos),
        about: files(&own.patterns),
        tag: Some(last_tag(verdict)),
        switch: Some(entry_switch(&page, own.is_on, &own.repos, repos.place)),
        is_current: current == Some(own.id),
        href: repos.place.at(&page),
        ..Row::default()
    }
}

fn last_tag(verdict: Option<Verdict>) -> (BadgeVariant, &'static str) {
    match verdict {
        Some(Verdict::Proven | Verdict::Same) => (BadgeVariant::Success, "Matches"),
        Some(Verdict::Failed | Verdict::Regression | Verdict::AlreadyBroken) => {
            (BadgeVariant::Destructive, "Does not match")
        }
        Some(Verdict::NotChecked) => (BadgeVariant::Secondary, "Not checked"),
        None => (BadgeVariant::Secondary, "Not tried yet"),
    }
}

/// Adds where a page of the list of results begins.
pub(in crate::admin) fn with_before(page: String, before: Option<i64>) -> String {
    let Some(before) = before else {
        return page;
    };
    let separator = if page.contains('?') { '&' } else { '?' };
    format!("{page}{separator}before={before}")
}

/// `before` keeps the page of the list.
pub(in crate::admin) fn result_row(
    proof: &ProofRow,
    current: Option<i64>,
    before: Option<i64>,
    place: Place,
) -> Row {
    let result = proof.result.as_ref().map(|Json(result)| result);
    let ago = age(OffsetDateTime::now_utc() - proof.created_at);
    let page = place.at(&result_page(proof.id));
    Row {
        href: with_before(page, before),
        name: format!("#{} {}", proof.number, CodeText(&proof.title).plain()),
        about: if proof.is_automatic && !proof.never_ran {
            format!("{} · {ago} · by itself", proof.repo)
        } else {
            format!("{} · {ago}", proof.repo)
        },
        tag: Some(state(proof.never_ran, proof.status, result)),
        is_current: current == Some(proof.id),
        ..Row::default()
    }
}

/// A repository in the list of those that can be set up.
pub(in crate::admin) fn setup_row(repo: &KnownRepo, current: Option<i64>, place: Place) -> Row {
    Row {
        href: place.at(&format!("{SETUP}/{}", repo.repo_id)),
        name: repo.repo.clone(),
        is_current: current == Some(repo.repo_id),
        ..Row::default()
    }
}

/// Where the page tells what came of the button.
pub(in crate::admin) fn setup_page(
    repo: &KnownRepo,
    place: Place,
    news: SetupNews,
    pull: Option<i64>,
) -> String {
    let page = place.at(&format!("{SETUP}/{}", repo.repo_id));
    let separator = if page.contains('?') { '&' } else { '?' };
    let news = match news {
        SetupNews::Opened => "opened",
        SetupNews::StillOpen => "still_open",
        SetupNews::UpToDate => "up_to_date",
        SetupNews::Empty => "empty",
    };
    let pull = pull.map(|pull| format!("&pull={pull}")).unwrap_or_default();
    format!("{page}{separator}news={news}{pull}")
}

/// What came of asking for a setup pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(in crate::admin) enum SetupNews {
    Opened,
    StillOpen,
    UpToDate,
    Empty,
}

impl SetupNews {
    fn text(self) -> &'static str {
        match self {
            Self::Opened => {
                "The pull request is open. Check .knightsaber/PROOF.md there before you merge it."
            }
            Self::StillOpen => {
                "An earlier pull request is still open. Merge or close it first. It was not changed."
            }
            Self::UpToDate => "Everything is there and up to date.",
            Self::Empty => "The repository is empty. Push a first commit, then try again.",
        }
    }
}

/// Prepares one repository for proofs.
pub(in crate::admin) struct SetupDetail {
    pub repo: KnownRepo,
    pub place: Place,
    pub news: Option<SetupNews>,
    /// Number and address.
    pub pull: Option<(i64, String)>,
    pub problem: Option<String>,
}

impl<L: DataLoader> WebRenderSync<L> for SetupDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let name = &self.repo.repo;
        let action = self.place.at(&format!("{SETUP}/{}", self.repo.repo_id));
        let action = format!("{action}#detail");
        let command = format!("knightsaber setup-proofs {name}");
        html_sync! {
            {DetailHead { title: name, children: () }}
            {self.problem.as_deref().map(|text| PageAlert { text, is_error: true })}
            {self.news.map(|news| Came { news, pull: self.pull.as_ref() })}
            <p class="tc-quiet">"Proofs need a workflow, the program that it runs, and .knightsaber/PROOF.md, which says how the app starts. This opens a pull request with what is missing or out of date. PROOF.md is only written when there is none, and nothing is merged for you."</p>
            <form class="tc-form" method="post" action={action}>
                {main_button("Open the pull request")}
            </form>
            {SmallBox {
                title: "What the button needs",
                children: html_sync! {
                    <p class="tc-quiet">"The GitHub App needs the repository permissions Contents and Workflows, both Read and write. Reviews never use them, and the server only asks for that access while it opens the pull request. Running a proof needs Actions: Read and write. Apps from the setup have all three, unless you unticked the first two. Older ones need them added on GitHub."</p>
                },
            }}
            {SmallBox {
                title: "Without more permissions",
                children: html_sync! {
                    <p class="tc-quiet">"This command does the same with your own sign-in on GitHub:"</p>
                    <p>{CopyCommand(&command)}</p>
                },
            }}
        }
        .render(cx)
    }
}

/// The answer to the button.
struct Came<'a> {
    news: SetupNews,
    pull: Option<&'a (i64, String)>,
}

impl<L: DataLoader> WebRenderSync<L> for Came<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let text = self.news.text();
        let link = self
            .pull
            .map(|(number, _)| format!("Open #{number} on GitHub"));
        let address = self.pull.map_or("", |(_, address)| address);
        html_sync! {
            <section class="tc-box pb-cut">
                <h3>"Result"</h3>
                <p>{text}</p>
                {link.as_deref().map(|link| html_sync! { <div>{link_button(address, link, None)}</div> })}
            </section>
        }
        .render(cx)
    }
}

/// Before an own proof is deleted.
pub(in crate::admin) fn ask_delete(own: &StoredOwn, place: Place) -> Question {
    let page = own_page(own.id);
    Question {
        title: format!("Delete {}?", words::name(&own.name)),
        text: "It is no longer tried. Earlier results stay.".into(),
        is_danger: true,
        button: "Delete",
        action: place.at(&format!("{page}/delete")),
        back: place.at(&page),
        fields: Vec::new(),
    }
}

/// The right side of the page.
pub(in crate::admin) enum ProofDetail {
    Own(Box<OwnDetail>),
    Result(Box<ResultDetail>),
    Setup(Box<SetupDetail>),
    Explained(Explained),
}

impl<L: DataLoader> WebRenderSync<L> for ProofDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        match self {
            Self::Own(detail) => detail.render(cx),
            Self::Result(detail) => detail.render(cx),
            Self::Setup(detail) => detail.render(cx),
            Self::Explained(detail) => detail.render(cx),
        }
    }
}

/// What the form of an own proof shows, which after a mistake is what was typed.
#[derive(Default)]
pub(in crate::admin) struct OwnForm {
    /// The state that it was made from.
    pub seen: String,
    pub name: String,
    pub repos: Vec<String>,
    pub patterns: Vec<String>,
    pub what_to_try: String,
    pub expected: String,
    pub refusal: Option<Refusal>,
    /// The field that the refusal is about.
    pub wrong: Option<ProofField>,
    /// The texts that someone else has saved in the meantime.
    pub theirs: Option<String>,
}

/// What came of an own proof the last time, with its recording if that is still there.
pub(in crate::admin) struct LastRun {
    pub proof: Proof,
    pub files: Vec<String>,
}

/// A proof that the admin wrote, or a new one.
pub(in crate::admin) struct OwnDetail {
    /// Missing for a new one.
    pub stored: Option<StoredOwn>,
    pub repos: Repos,
    pub form: OwnForm,
    pub last: Option<LastRun>,
}

impl<L: DataLoader> WebRenderSync<L> for OwnDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            stored,
            repos,
            form,
            last,
        } = self;
        let place = repos.place;
        let page = stored.as_ref().map(|own| own_page(own.id));
        let delete = page.as_ref();
        let delete = delete.map(|page| place.at(&format!("{page}/delete")));
        let action = place.at(page.as_deref().unwrap_or(&format!("{PROOFS}/new")));
        let cancel = place.at(page.as_deref().unwrap_or(PROOFS));
        let title = match &stored {
            Some(own) => words::name(&own.name),
            None => "New proof".into(),
        };
        let refusal = form.refusal.as_ref();
        let is_wrong = |field| form.wrong == Some(field);
        let is_taken = matches!(refusal, Some(Refusal::Refused(_, Refused::NameTaken)));
        let state = stored
            .as_ref()
            .map(|own| if own.is_on { "On" } else { "Off" });
        let target = format!("{action}#detail");
        html_sync! {
            {DetailHead { title: &title, children: state.map(OnOrOff) }}
            {stored.as_ref().map(|own| Reach { repos: &own.repos, place })}
            {Problem { refusal, theirs: form.theirs.as_deref() }}
            <form class="tc-form" method="post" action={target} data-guard={guard(refusal.is_some())}>
                <input type="hidden" name="seen" value={form.seen.as_str()} />
                {NameField {
                    label: "Name",
                    value: &form.name,
                    placeholder: "",
                    invalid: is_taken || is_wrong(ProofField::Name),
                }}
                {ReposField {
                    known: &repos.known,
                    picked: &form.repos,
                    invalid: is_wrong(ProofField::Repos),
                }}
                {FilesField {
                    label: "Folders or files, empty for all",
                    picked: &form.patterns,
                    invalid: is_wrong(ProofField::Patterns),
                }}
                {ShortText {
                    id: "what_to_try",
                    label: "What to try",
                    value: &form.what_to_try,
                    placeholder: "What a person would do in the app",
                    most: MAX_TEXT_CHARS,
                    is_required: true,
                    invalid: is_wrong(ProofField::WhatToTry),
                }}
                {ShortText {
                    id: "expected",
                    label: "What must happen",
                    value: &form.expected,
                    placeholder: "What the person should see",
                    most: MAX_TEXT_CHARS,
                    is_required: true,
                    invalid: is_wrong(ProofField::Expected),
                }}
                {FormEnd {
                    cancel: &cancel,
                    last: delete.as_deref().map(|delete| ("Delete", delete)),
                }}
            </form>
            {stored.as_ref().map(|own| LastResultBox { own, last: last.as_ref() })}
            {SmallBox {
                title: "When it runs",
                children: html_sync! { <p class="tc-quiet">{WHEN_IT_RUNS}</p> },
            }}
        }
        .render(cx)
    }
}

struct LastResultBox<'a> {
    own: &'a StoredOwn,
    last: Option<&'a LastRun>,
}

impl<L: DataLoader> WebRenderSync<L> for LastResultBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { own, last } = self;
        let Some(Json(result)) = &own.last_result else {
            return SmallBox {
                title: "Last result",
                children: html_sync! { <p class="tc-quiet">{NOT_TRIED}</p> },
            }
            .render(cx);
        };
        let (variant, text) = last_tag(Some(result.verdict));
        let judged = last.and_then(|last| {
            let mut items = last.proof.result.as_ref()?.items.iter();
            items.find(|one| Some(&one.item.id) == result.item.as_ref())
        });
        let when = own
            .last_tried_at
            .map(|at| age(OffsetDateTime::now_utc() - at));
        let link = own.last_proof_id.map(|id| match &result.item {
            Some(item) => format!("{}/full#{item}", result_page(id)),
            None => format!("{}/full", result_page(id)),
        });
        SmallBox {
            title: "Last result",
            children: html_sync! {
                {if let (Some(last), Some(judged)) = (last, judged) {
                    Player {
                        proof: last.proof.id,
                        judged,
                        side: Side::New,
                        files: &last.files,
                        start: None,
                    }.render(cx)?;
                }}
                <div class="pb-row">
                    {tag_of(variant, text)}
                    <span class="tc-quiet">
                        {if let Some(link) = &link {
                            html_sync! { <a class="pb-link" href={link.as_str()}>{result.repo.as_str()} " #" {result.number}</a> }.render(cx)?;
                        } else {
                            html_sync! { {result.repo.as_str()} " #" {result.number} }.render(cx)?;
                        }}
                        {when.map(|when| html_sync! { ", " {when} })}
                    </span>
                </div>
                <p class="tc-quiet">{CodeText(&result.reason)}</p>
            },
        }
        .render(cx)
    }
}

/// The most important of one proof. Everything else is on its own page.
pub(in crate::admin) struct ResultDetail {
    pub proof: Proof,
    pub files: Vec<String>,
}

impl<L: DataLoader> WebRenderSync<L> for ResultDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { proof, files } = &self;
        let result = proof.result.as_ref().map(|Json(result)| result);
        let never_ran = proof.never_ran();
        let (variant, status) = state(never_ran, proof.status, result);
        let title = format!("#{} {}", proof.number, CodeText(&proof.title).plain());
        let full = format!("{}/full", result_page(proof.id));
        let ago = age(OffsetDateTime::now_utc() - proof.created_at);
        html_sync! {
            {DetailHead {
                title: &title,
                children: html_sync! {
                    {tag_of(variant, status)}
                    {(!never_ran).then(|| link_button(&full, "Open the full result", None))}
                },
            }}
            <p class="tc-quiet">
                {proof.repo.as_str()} ", " {ago}
                {proof.is_automatic.then_some(if never_ran {
                    ". It did not start by itself"
                } else {
                    ". Started by itself"
                })}
                {result.map(counts).filter(|counts| !counts.is_empty()).map(|counts| html_sync! { ". " {counts} "." })}
            </p>
            {if let Some(result) = result {
                Summary { proof: proof.id, result, files }.render(cx)?;
            } else {
                html_sync! { <p class="tc-quiet" role="status">{no_result(proof)}</p> }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

/// What stands where the result would be.
fn no_result(proof: &Proof) -> &'static str {
    match proof.status {
        ProofStatus::Replaced => {
            "A newer commit or proof took its place before there was a result."
        }
        _ => "This page shows the result as soon as there is one.",
    }
}

struct Summary<'a> {
    proof: i64,
    result: &'a ProofResult,
    files: &'a [String],
}

impl<L: DataLoader> WebRenderSync<L> for Summary<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            proof,
            result,
            files,
        } = self;
        let has_recording = |one: &&Judged| {
            let video = file_name(&one.item.id, Side::New, None);
            let picture = file_name(&one.item.id, Side::New, Some(Moment::End));
            files.contains(&video) || files.contains(&picture)
        };
        // The one to look at first is one that went wrong.
        let is_bad = |one: &&Judged| matches!(one.verdict, Verdict::Failed | Verdict::Regression);
        let recorded = || result.items.iter().filter(has_recording);
        let shown = recorded().find(is_bad).or_else(|| recorded().next());
        let is_empty = result.items.is_empty() && result.gaps.is_empty();
        html_sync! {
            {result.problem.as_deref().map(|text| PageAlert { text, is_error: false })}
            {shown.map(|judged| html_sync! {
                <figure class="tc-figure">
                    {Player { proof, judged, side: Side::New, files, start: None }}
                    <figcaption class="tc-quiet">{CodeText(&judged.item.title)}</figcaption>
                </figure>
            })}
            {(!is_empty).then(|| SmallBox {
                title: "What was checked",
                children: html_sync! {
                    <ul class="tc-checked">
                        {for one in &result.items {
                            html_sync! {
                                <li>
                                    {tag_of(verdict_tone(one.verdict), word(one.verdict))}
                                    <span>{CodeText(&one.item.title)}</span>
                                </li>
                            }.render(cx)?;
                        }}
                        {for gap in &result.gaps {
                            html_sync! {
                                <li>
                                    {tag_of(BadgeVariant::Secondary, word(Verdict::NotChecked))}
                                    <span>{CodeText(&gap.title)}</span>
                                </li>
                            }.render(cx)?;
                        }}
                    </ul>
                },
            })}
        }
        .render(cx)
    }
}

const fn verdict_tone(verdict: Verdict) -> BadgeVariant {
    match verdict {
        Verdict::Proven | Verdict::Same => BadgeVariant::Success,
        Verdict::Failed | Verdict::Regression => BadgeVariant::Destructive,
        Verdict::AlreadyBroken => BadgeVariant::Warning,
        Verdict::NotChecked => BadgeVariant::Secondary,
    }
}

fn counts(result: &ProofResult) -> String {
    let counts = result.counts();
    [
        (counts.worse, "got worse"),
        (counts.failed, "failed"),
        (counts.proven, "proven"),
        (counts.not_checked, "not checked"),
    ]
    .into_iter()
    .filter(|(count, _)| *count > 0)
    .map(|(count, what)| format!("{count} {what}"))
    .collect::<Vec<_>>()
    .join(", ")
}

fn state(
    never_ran: bool,
    status: ProofStatus,
    result: Option<&ProofResult>,
) -> (BadgeVariant, &'static str) {
    const ACTIVE: BadgeVariant = BadgeVariant::Default;
    if never_ran {
        return (BadgeVariant::Secondary, "Not started");
    }
    match status {
        ProofStatus::Queued => (ACTIVE, "Planning"),
        ProofStatus::Starting => (ACTIVE, "Starting"),
        ProofStatus::Running => (ACTIVE, "Running"),
        ProofStatus::Judging => (ACTIVE, "Checking the result"),
        ProofStatus::Posting => (ACTIVE, "Reporting"),
        ProofStatus::Replaced => (BadgeVariant::Secondary, "Replaced"),
        ProofStatus::Done => match result.map(ProofResult::outcome) {
            Some(Outcome::Matches) => (BadgeVariant::Success, "Matches"),
            Some(Outcome::Failed) => (BadgeVariant::Destructive, "Does not match"),
            Some(Outcome::Regression) => (BadgeVariant::Destructive, "Got worse"),
            Some(Outcome::NotChecked) | None => (BadgeVariant::Secondary, "Not checked"),
        },
    }
}

/// Everything about one proof.
pub(in crate::admin) struct ProofPage {
    pub proof: Proof,
    pub files: Vec<String>,
    pub on_github: OnGitHub,
    pub spot: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for ProofPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            proof,
            files,
            on_github,
            spot,
        } = &self;
        let nothing = ProofResult::default();
        let result = proof.result.as_ref().map(|Json(result)| result);
        let never_ran = proof.never_ran();
        let (variant, status) = state(never_ran, proof.status, result);
        let is_done = result.is_some() && !never_ran;
        let result = result.unwrap_or(&nothing);
        let pull = on_github.pull(&proof.repo, proof.number);
        let counts = result.counts();
        let count = |count: usize| count.to_string();
        let numbers = [
            ("Proven", count(counts.proven), StatTone::Plain),
            ("Failed", count(counts.failed), tone(counts.failed)),
            ("Got worse", count(counts.worse), tone(counts.worse)),
            ("Not checked", count(counts.not_checked), StatTone::Plain),
        ];
        let group = |kind| Items {
            proof: proof.id,
            items: result
                .items
                .iter()
                .filter(|one| one.item.kind == kind)
                .collect(),
            files,
            spot,
        };
        let has = |kind| result.items.iter().any(|one| one.item.kind == kind);
        let gaps = |is_own| {
            let gaps = result.gaps.iter();
            gaps.filter(move |gap| gap.own.is_some() == is_own)
        };
        let logs = [("old", &result.old), ("new", &result.new)];
        html_sync! {
            <a class="pb-back" href={result_page(proof.id)}>"Back to results"</a>
            <div class="pb-row">
                <h1 class="pb-title">{CodeText(&proof.title)}</h1>
                {Badge {
                    variant,
                    children: Some(html_sync! { {Dot} {status} }),
                    ..Badge::default()
                }}
            </div>
            <p class="pb-lead">
                <a class="pb-link" href={pull}>{proof.repo.as_str()} " #" {proof.number}</a>
                " at " <span class="pb-mono">{short(&proof.head_sha)}</span>
                {(!proof.base_sha.is_empty()).then(|| html_sync! {
                    ", compared with " <span class="pb-mono">{short(&proof.base_sha)}</span>
                })}
                {if never_ran { ". Not started " } else if proof.is_automatic { ". Started by itself " } else { ". Started " }}
                {age(OffsetDateTime::now_utc() - proof.created_at)}
                ". The model calls cost " {dollars(proof.spent_usd)} "."
                {if let Some(run) = proof.run_url.as_deref() {
                    html_sync! { " " <a class="pb-link" href={run}>"Workflow run"</a> }.render(cx)?;
                }}
            </p>
            {if is_done {
                html_sync! {
                    <dl class="pb-stats">
                        {for (label, value, tone) in &numbers {
                            StatTile { label, value, note: None, tone: *tone }.render(cx)?;
                        }}
                    </dl>
                }.render(cx)?;
            } else if !never_ran {
                html_sync! {
                    <p class="pb-lead" role="status">{no_result(proof)}</p>
                }.render(cx)?;
            }}
            {result.problem.as_deref().map(|text| PageAlert { text, is_error: false })}
            {result.is_weak.then_some(PageAlert {
                text: "This app needs Docker, which gives it full power over the machine that tried it. So this result shows less than usual.",
                is_error: false,
            })}
            {if has(Kind::Claim) || gaps(false).next().is_some() {
                html_sync! {
                    <section class="pb-section" aria-labelledby="claims-heading">
                        <h2 class="pb-heading" id="claims-heading">"What the pull request says"</h2>
                        {group(Kind::Claim)}
                        {for gap in gaps(false) { GapCard(gap).render(cx)?; }}
                    </section>
                }.render(cx)?;
            }}
            {if has(Kind::Own) || gaps(true).next().is_some() {
                html_sync! {
                    <section class="pb-section" aria-labelledby="own-heading">
                        <h2 class="pb-heading" id="own-heading">"Proofs of the team"</h2>
                        {group(Kind::Own)}
                        {for gap in gaps(true) { GapCard(gap).render(cx)?; }}
                    </section>
                }.render(cx)?;
            }}
            {if is_done {
                html_sync! {
                    <section class="pb-section" aria-labelledby="flows-heading">
                        <h2 class="pb-heading" id="flows-heading">"What worked before"</h2>
                        {group(Kind::Flow)}
                        {if !has(Kind::Flow) {
                            html_sync! {
                                <p class="pb-lead">"Nothing was checked, so something may have got worse."</p>
                            }.render(cx)?;
                        }}
                        {if let Some((now, verdict, _)) = proof.ci.as_ref().and_then(|ci| ci_row(ci.0)) {
                            html_sync! {
                                <p class="pb-lead">
                                    {ResultIcon(verdict)} " The checks of this repository on this commit: " {now} "."
                                </p>
                            }.render(cx)?;
                        }}
                    </section>
                }.render(cx)?;
            }}
            {for (name, side) in logs {
                if let Some(side) = side.as_ref().filter(|side| !side.log.is_empty()) {
                    Fold {
                        id: None,
                        look: FoldLook::Box,
                        title: html_sync! { "What the " {name} " version wrote" },
                        children: html_sync! { <pre class="pb-log">{side.log.as_str()}</pre> },
                    }.render(cx)?;
                }
            }}
        }
        .render(cx)
    }
}

/// Something that was not tried.
struct GapCard<'a>(&'a Gap);

impl<L: DataLoader> WebRenderSync<L> for GapCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Card {
            children: Some(html_sync! {
                <h3 class="pb-proof-title">
                    {ResultIcon(Verdict::NotChecked)} {CodeText(&self.0.title)}
                </h3>
                <p class="pb-lead"><b>"Not checked. "</b> {CodeText(&self.0.reason)}</p>
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

const fn tone(count: usize) -> StatTone {
    if count > 0 {
        StatTone::Bad
    } else {
        StatTone::Plain
    }
}

/// Stands next to a word that says the same.
struct ResultIcon(Verdict);

impl<L: DataLoader> WebRenderSync<L> for ResultIcon {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let picture = match self.0 {
            Verdict::Proven | Verdict::Same => Picture::Matches,
            Verdict::Failed | Verdict::Regression => Picture::Regression,
            Verdict::AlreadyBroken => Picture::ShouldFix,
            Verdict::NotChecked => Picture::NotChecked,
        };
        html_sync! {
            <img class="pb-result" src={picture.path()} alt="" width={ICON_SIZE} height={ICON_SIZE} />
        }
        .render(cx)
    }
}

struct Items<'a> {
    proof: i64,
    items: Vec<&'a Judged>,
    files: &'a [String],
    spot: &'a Spot,
}

impl<L: DataLoader> WebRenderSync<L> for Items<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        for one in self.items {
            let id = one.item.id.as_str();
            let recording = |side| Recording {
                proof: self.proof,
                judged: one,
                side,
                files: self.files,
                start: (self.spot.item == id && self.spot.side == side.to_string())
                    .then_some(self.spot.t),
            };
            html_sync! {
                <article id={id} class="pb-proof">
                    {Card {
                        children: Some(html_sync! {
                            <h3 class="pb-proof-title">
                                {ResultIcon(one.verdict)} {CodeText(&one.item.title)}
                            </h3>
                            <p class="pb-lead">
                                <b>{word(one.verdict)} ". "</b> {CodeText(&one.reason)}
                            </p>
                            <div class="pb-recordings">
                                {recording(Side::Old)}
                                {recording(Side::New)}
                            </div>
                            {Script { item: &one.item }}
                        }),
                        ..Card::default()
                    }}
                </article>
            }
            .render(cx)?;
        }
        Ok(())
    }
}

/// What the browser did and looked for.
struct Script<'a> {
    item: &'a Item,
}

impl<L: DataLoader> WebRenderSync<L> for Script<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Item {
            title,
            steps,
            checks,
            ..
        } = self.item;
        if steps.is_empty() {
            return Ok(());
        }
        Fold {
            id: None,
            look: FoldLook::Line,
            title: html_sync! { "How it was tried" <span class="pb-sr">": " {&*CodeText(title).plain()}</span> },
            children: html_sync! {
                <ol class="pb-replay">
                    {for step in steps {
                        let step = step.to_string();
                        html_sync! { <li>{step}</li> }.render(cx)?;
                    }}
                    {for check in checks {
                        let check = check.to_string();
                        html_sync! { <li>"Check: " {check}</li> }.render(cx)?;
                    }}
                </ol>
            },
        }
        .render(cx)
    }
}

struct Recording<'a> {
    proof: i64,
    judged: &'a Judged,
    side: Side,
    files: &'a [String],
    /// The second at which a link in a comment wants it to begin.
    start: Option<u32>,
}

impl<L: DataLoader> WebRenderSync<L> for Recording<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let one = self.judged;
        let id = one.item.id.as_str();
        let (name, seen, times) = match self.side {
            Side::Old => ("Before", &one.before, one.old_times),
            Side::New => ("After", &one.after, one.new_times),
        };
        let opening = one.item.steps.first().map(ToString::to_string);
        let link = |ms: u32| {
            let (proof, side) = (self.proof, self.side);
            let page = result_page(proof);
            format!("{page}/full?item={id}&side={side}&t={}#{id}", ms / 1000)
        };
        html_sync! {
            <div class="pb-recording">
                <p class="pb-label">{name}</p>
                {Player { proof: self.proof, judged: one, side: self.side, files: self.files, start: self.start }}
                <p class="pb-lead">{CodeText(seen)}</p>
                {if let Some(times) = times {
                    html_sync! {
                        <p class="pb-times">
                            <a class="pb-link" href={link(times.opened_ms)}>
                                {clock(times.opened_ms)} " " {opening.as_deref()}
                            </a>
                            <a class="pb-link" href={link(times.checked_ms)}>
                                {clock(times.checked_ms)} " Checked"
                            </a>
                        </p>
                    }.render(cx)?;
                }}
            </div>
        }
        .render(cx)
    }
}

/// A recording, or the last picture of it. Nothing when there is neither.
struct Player<'a> {
    proof: i64,
    judged: &'a Judged,
    side: Side,
    files: &'a [String],
    /// The second at which a link in a comment wants it to begin.
    start: Option<u32>,
}

impl<L: DataLoader> WebRenderSync<L> for Player<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let item = &self.judged.item;
        let id = item.id.as_str();
        let name = match self.side {
            Side::Old => "Before",
            Side::New => "After",
        };
        let file = |moment| {
            let name = file_name(id, self.side, moment);
            let is_there = self.files.contains(&name);
            is_there.then(|| format!("/proofs/{}/files/{name}", self.proof))
        };
        let (poster, video) = (file(Some(Moment::End)), file(None));
        let start = self.start.unwrap_or(0);
        let video = video.map(|video| format!("{video}#t={start}"));
        let label = format!("{name}: {}", CodeText(&item.title).plain());
        html_sync! {
            {if let Some(video) = video {
                html_sync! {
                    <div class="pb-player" data-player>
                        <video
                            src={video}
                            poster={if self.start.is_none() { poster.as_deref() } else { None }}
                            width="1280"
                            height="720"
                            preload="metadata"
                            controls
                            muted
                            playsinline
                            aria-label={label}
                        ></video>
                    </div>
                }.render(cx)?;
            } else if let Some(picture) = poster {
                html_sync! {
                    <img class="pb-shot" src={picture} width="1280" height="720" alt={label} />
                }.render(cx)?;
            }}
        }
        .render(cx)
    }
}
