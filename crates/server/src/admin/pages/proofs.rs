use knightsaber_proof::{
    Item, Judged, Kind, Moment, Outcome, ProofResult, Side, Verdict, file_name,
};
use knightsaber_ui::components::{
    Badge, BadgeVariant, Button, ButtonType, Card, TableCell, TableRow,
};
use knightsaber_ui::parts::{
    Checkbox, CodeText, Column, Dot, EmptyState, Fold, FoldLook, FramedTable, NumberField,
    StatTile, StatTone, ValueGroup, ValueOption, ValueSelect,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::settings::{Labeled, PageAlert};
use super::{age, dollars};
use crate::admin::proofs::{HIGHEST_USD, LOWEST_USD, Spot};
use crate::art::{ICON_SIZE, Picture};
use crate::proofs::{
    Proof, ProofRow, ProofSettings, ProofStatus, RunnerChoice, ci_row, clock, short, word,
};

/// What became of the form on this page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum SettingsState {
    Unchanged,
    Saved,
    Refused,
}

/// All proofs, and the settings that only they need.
pub(in crate::admin) struct ProofsPage {
    pub proofs: Vec<ProofRow>,
    pub settings: ProofSettings,
    /// Without a public address, GitHub cannot load any picture.
    pub can_be_public: bool,
    pub state: SettingsState,
    pub has_older: bool,
    pub has_newer: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ProofsPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let older = self.proofs.last().filter(|_| self.has_older);
        let older = older.map(|proof| format!("/proofs?before={}", proof.id));
        let (has_newer, proofs) = (self.has_newer, self.proofs);
        html_sync! {
            <h1 class="pb-title">"Proofs"</h1>
            <p class="pb-lead">
                "A proof tries a pull request in the real app, the old version against the new one. Someone with write access starts it with the comment /prove."
            </p>
            {SettingsCard {
                settings: self.settings,
                can_be_public: self.can_be_public,
                state: self.state,
            }}
            <section class="pb-section" aria-labelledby="proofs-heading">
                <h2 class="pb-heading" id="proofs-heading">"Recent proofs"</h2>
                {if proofs.is_empty() {
                    EmptyState::<()> {
                        title: "No proofs yet",
                        description: "Comment /prove on a pull request to start one.",
                        action: None,
                    }.render(cx)?;
                } else {
                    let column = |label| Column { label, at_end: false };
                    FramedTable {
                        columns: &["Repository", "Pull request", "Result", "Checked", "Time"].map(column),
                        rows: Rows { proofs: &proofs },
                    }.render(cx)?;
                }}
                {if has_newer || older.is_some() {
                    html_sync! {
                        <nav class="pb-row" aria-label="Pages of proofs">
                            {has_newer.then(|| html_sync! {
                                <a class="pb-link" href="/proofs">"Newest proofs"</a>
                            })}
                            {if let Some(older) = older {
                                html_sync! { <a class="pb-link" href={older}>"Older proofs"</a> }
                                    .render(cx)?;
                            }}
                        </nav>
                    }.render(cx)?;
                }}
            </section>
        }
        .render(cx)
    }
}

struct SettingsCard {
    settings: ProofSettings,
    can_be_public: bool,
    state: SettingsState,
}

const fn runner_value(choice: RunnerChoice) -> &'static str {
    match choice {
        RunnerChoice::Auto => "auto",
        RunnerChoice::GitHub => "git_hub",
        RunnerChoice::Blacksmith => "blacksmith",
    }
}

impl<L: DataLoader> WebRenderSync<L> for SettingsCard {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ProofSettings {
            runner,
            public_previews,
            limit_usd,
        } = self.settings;
        let options = [
            (RunnerChoice::Auto, "Automatic"),
            (RunnerChoice::GitHub, "GitHub"),
            (RunnerChoice::Blacksmith, "Blacksmith"),
        ];
        let options = options.map(|(choice, label)| ValueOption {
            value: runner_value(choice),
            label,
            disabled: false,
        });
        let groups = [ValueGroup {
            label: None,
            options: &options,
        }];
        let limit = format!("{limit_usd:.2}");
        let state = self.state;
        html_sync! {
            <section class="pb-section" aria-labelledby="proof-settings-heading">
                <h2 class="pb-heading" id="proof-settings-heading">"Settings"</h2>
                {(state == SettingsState::Refused).then_some(PageAlert { text: "Not saved. The limit has to be between $0.10 and $100.", is_error: true })}
                <form method="post" action="/proofs">
                    {Card {
                        children: Some(html_sync! {
                            <div class="pb-grid-2">
                                {Labeled {
                                    id: "runner",
                                    label: "Runs on",
                                    control: ValueSelect {
                                        id: Some("runner"),
                                        name: Some("runner"),
                                        groups: &groups,
                                        value: Some(runner_value(runner)),
                                        ..ValueSelect::default()
                                    },
                                }}
                                {Labeled {
                                    id: "limit_usd",
                                    label: "Limit for the model calls of one proof",
                                    control: NumberField {
                                        id: "limit_usd",
                                        name: "limit_usd",
                                        value: &limit,
                                        min: LOWEST_USD,
                                        max: HIGHEST_USD,
                                        required: true,
                                        ..NumberField::default()
                                    },
                                }}
                            </div>
                            <p class="pb-lead">
                                "Automatic uses Blacksmith where a repository already does, and GitHub elsewhere. When no Blacksmith runner takes the job within 3 minutes, it moves to GitHub."
                            </p>
                            {Checkbox {
                                name: "public_previews",
                                checked: public_previews,
                                children: "Show previews in comments",
                            }}
                            <p class="pb-lead">
                                {if self.can_be_public {
                                    "Anyone who has the secret link of a preview can then see it, also without signing in. Full videos always need the sign-in. Nothing is public in Silent mode."
                                } else {
                                    "This also needs an address at which GitHub reaches this server, from the GitHub setup or from PUBLIC_URL. Without it, comments have no pictures."
                                }}
                            </p>
                            <div class="pb-row">
                                {Button {
                                    button_type: ButtonType::Submit,
                                    children: Some("Save"),
                                    ..Button::default()
                                }}
                                <span class="pb-save-status" role="status">
                                    {(state == SettingsState::Saved).then_some("Saved")}
                                </span>
                            </div>
                        }),
                        ..Card::default()
                    }}
                </form>
            </section>
        }
        .render(cx)
    }
}

struct Rows<'a> {
    proofs: &'a [ProofRow],
}

impl<L: DataLoader> WebRenderSync<L> for Rows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let now = OffsetDateTime::now_utc();
        for proof in self.proofs {
            let result = proof.result.as_ref().map(|Json(result)| result);
            let (variant, status) = state(proof.status, result);
            let link = format!("/proofs/{}", proof.id);
            let checked = result.map(counts);
            TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! { <b>{proof.repo.as_str()}</b> }),
                        ..TableCell::default()
                    }}
                    {TableCell {
                        class: Some("is-wide"),
                        children: Some(html_sync! {
                            <a class="pb-link" href={link}>"#" {proof.number} " " {CodeText(&proof.title)}</a>
                        }),
                    }}
                    {TableCell {
                        class: Some("is-status"),
                        children: Some(html_sync! {
                            {Badge {
                                variant,
                                children: Some(html_sync! { {Dot} {status} }),
                                ..Badge::default()
                            }}
                        }),
                    }}
                    {TableCell {
                        class: checked.is_none().then_some("is-empty"),
                        children: Some(checked.as_deref().unwrap_or("-")),
                    }}
                    {TableCell {
                        class: Some("is-short"),
                        children: Some(age(now - proof.created_at)),
                    }}
                }),
            }
            .render(cx)?;
        }
        Ok(())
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

fn state(status: ProofStatus, result: Option<&ProofResult>) -> (BadgeVariant, &'static str) {
    const ACTIVE: BadgeVariant = BadgeVariant::Default;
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
            Some(Outcome::Regression) => (BadgeVariant::Destructive, "Something got worse"),
            Some(Outcome::NotChecked) | None => (BadgeVariant::Secondary, "Not checked"),
        },
    }
}

/// Everything about one proof.
pub(in crate::admin) struct ProofPage {
    pub proof: Proof,
    pub files: Vec<String>,
    pub spot: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for ProofPage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { proof, files, spot } = &self;
        let nothing = ProofResult::default();
        let result = proof.result.as_ref().map(|Json(result)| result);
        let (variant, status) = state(proof.status, result);
        let is_done = result.is_some();
        let result = result.unwrap_or(&nothing);
        let pull = format!("https://github.com/{}/pull/{}", proof.repo, proof.number);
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
        let logs = [("old", &result.old), ("new", &result.new)];
        html_sync! {
            <a class="pb-back" href="/proofs">"Back to proofs"</a>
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
                ", compared with " <span class="pb-mono">{short(&proof.base_sha)}</span>
                ". Started " {age(OffsetDateTime::now_utc() - proof.created_at)}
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
            } else {
                html_sync! {
                    <p class="pb-lead" role="status">"This page shows the result as soon as there is one."</p>
                }.render(cx)?;
            }}
            {result.problem.as_deref().map(|text| PageAlert { text, is_error: false })}
            {result.is_weak.then_some(PageAlert {
                text: "This app needs Docker, which gives it full power over the machine that tried it. So this result shows less than usual.",
                is_error: false,
            })}
            {if result.items.iter().any(|one| one.item.kind == Kind::Claim) || !result.gaps.is_empty() {
                html_sync! {
                    <section class="pb-section" aria-labelledby="claims-heading">
                        <h2 class="pb-heading" id="claims-heading">"What the pull request says"</h2>
                        {group(Kind::Claim)}
                        {for gap in &result.gaps {
                            Card {
                                children: Some(html_sync! {
                                    <h3 class="pb-proof-title">
                                        {ResultIcon(Verdict::NotChecked)} {CodeText(&gap.title)}
                                    </h3>
                                    <p class="pb-lead"><b>"Not checked. "</b> {CodeText(&gap.reason)}</p>
                                }),
                                ..Card::default()
                            }.render(cx)?;
                        }}
                    </section>
                }.render(cx)?;
            }}
            {if is_done {
                html_sync! {
                    <section class="pb-section" aria-labelledby="flows-heading">
                        <h2 class="pb-heading" id="flows-heading">"What worked before"</h2>
                        {group(Kind::Flow)}
                        {if result.items.iter().all(|one| one.item.kind != Kind::Flow) {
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
                            <div class="pb-grid-2">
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
        let file = |moment| {
            let name = file_name(id, self.side, moment);
            let is_there = self.files.contains(&name);
            is_there.then(|| format!("/proofs/{}/files/{name}", self.proof))
        };
        let (poster, video) = (file(Some(Moment::End)), file(None));
        let start = self.start.unwrap_or(0);
        let video = video.map(|video| format!("{video}#t={start}"));
        let opening = one.item.steps.first().map(ToString::to_string);
        let link = |ms: u32| {
            let (proof, side) = (self.proof, self.side);
            format!("/proofs/{proof}?item={id}&side={side}&t={}#{id}", ms / 1000)
        };
        let label = format!("{name}: {}", CodeText(&one.item.title).plain());
        html_sync! {
            <div class="pb-recording">
                <p class="pb-label">{name}</p>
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
