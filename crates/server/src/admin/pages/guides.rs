//! The page of a rule file of another repository, and the form to add one.

use knightsaber_ui::components::{BadgeVariant, Button};
use knightsaber_ui::parts::{TextField, TextKind};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use time::OffsetDateTime;

use super::agent_setup::{FilesField, Problem, guard};
use super::columns::{DetailHead, Question, Row, quiet_link, save_button, tag_of};
use super::knowledge::{AboutRepo, Chosen, Entries, FactLine, Link, Linker, Spot, count};
use super::on_github::OnGitHub;
use super::provider_parts::quiet_button;
use super::settings::Labeled;
use super::{age, dollars};
use crate::admin::notice::Refusal;
use crate::draft::Invalid;
use crate::knowledge::{Decision, GuideProblem, StoredGuide, StoredRule};
use crate::proofs::short;
use crate::repos::KnownRepo;

pub(super) fn guide_row(guide: &StoredGuide, place: Spot, chosen: Option<Chosen>) -> Row {
    let this = Chosen::Guide(guide.id);
    let tag = if guide.newer_commit.is_some() {
        Some((BadgeVariant::Warning, "Newer version"))
    } else {
        (!guide.was_read).then_some((BadgeVariant::Secondary, "Not read yet"))
    };
    Row {
        href: this.page(place),
        name: file_name(guide).to_owned(),
        about: format!("{} · {}", guide.source, short(&guide.commit_sha)),
        tag,
        is_current: chosen == Some(this),
        ..Row::default()
    }
}

fn file_name(guide: &StoredGuide) -> &str {
    let last = guide.path.rsplit('/').next();
    last.unwrap_or(&guide.path)
}

/// The place of a rule that comes from this guide, at the version that was read.
pub(super) fn guide_line(on_github: &OnGitHub, guide: &StoredGuide, line: u32) -> Link {
    let link = linker(on_github, guide).link(&guide.path, line);
    Link {
        label: format!("{}:{line}", guide.name()),
        ..link
    }
}

fn linker<'a>(on_github: &'a OnGitHub, guide: &'a StoredGuide) -> Linker<'a> {
    Linker {
        on_github,
        repo: &guide.source,
        commit: &guide.commit_sha,
    }
}

/// Before a guide is removed.
pub(in crate::admin) fn ask_removal(guide: &StoredGuide, repo: i64, place: Spot) -> Question {
    let this = Chosen::Guide(guide.id);
    Question {
        title: format!("Remove {}?", file_name(guide)),
        text:
            "The rules from it go with it, also those you confirmed. Findings that name them stay."
                .into(),
        is_danger: true,
        button: "Remove",
        action: place.page(&format!("{}/delete", this.below())),
        back: this.page(place),
        fields: vec![("repo", repo.to_string())],
    }
}

pub(in crate::admin) struct GuideDetail {
    guide: StoredGuide,
    on_github: OnGitHub,
    repo: i64,
    place: Spot,
    is_reading: bool,
    /// How many rules come from it, and how many of them reviews use.
    rules: usize,
    in_use: usize,
    limit_usd: f64,
}

impl GuideDetail {
    pub fn new(
        guide: StoredGuide,
        repo: i64,
        entries: &Entries,
        on_github: OnGitHub,
        place: Spot,
        limit_usd: f64,
    ) -> Self {
        let name = guide.name();
        let is_from_it = |rule: &&StoredRule| rule.claim.0.path == name;
        let rules = entries.rules.iter().filter(is_from_it);
        let used = rules
            .clone()
            .filter(|rule| rule.decision == Decision::InUse);
        Self {
            rules: rules.count(),
            in_use: used.count(),
            is_reading: entries.is_reading(),
            guide,
            on_github,
            repo,
            place,
            limit_usd,
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for GuideDetail {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            guide,
            on_github,
            repo,
            place,
            is_reading,
            rules,
            in_use,
            limit_usd,
        } = self;
        let this = Chosen::Guide(guide.id);
        let action = |what: &str| place.page(&format!("{}/{what}", this.below()));
        let whole = |commit: &str, label: String| Link {
            label,
            url: Linker {
                commit,
                ..linker(&on_github, &guide)
            }
            .file(&guide.path),
        };
        let source = whole(&guide.commit_sha, guide.name());
        let version = format!("{}, from {}", short(&guide.commit_sha), guide.followed());
        let looked = guide
            .looked_at
            .map(|at| age(OffsetDateTime::now_utc() - at));
        let applies_to = if guide.patterns.is_empty() {
            "All files, or those that it names in its first lines".to_owned()
        } else {
            guide.patterns.join(", ")
        };
        let state = if guide.was_read {
            let rules = count(u32::try_from(rules).unwrap_or(u32::MAX), "rule");
            format!("{rules} from it, {in_use} in use. Reviews use only those you confirmed.")
        } else if is_reading {
            "It is not read to its end yet.".to_owned()
        } else {
            format!(
                "It is not read to its end yet. \"Read the rules\" above does that and costs at most {}.",
                dollars(limit_usd)
            )
        };
        html_sync! {
            {DetailHead {
                title: file_name(&guide),
                children: tag_of(BadgeVariant::Default, "Rule file"),
            }}
            <dl class="tc-facts">
                {FactLine { name: "Source", value: &source }}
                {FactLine { name: "Version", value: version }}
                {FactLine { name: "Applies to", value: html_sync! { <span class="pb-mono">{applies_to}</span> } }}
                {looked.map(|value| FactLine { name: "Last looked for a newer one", value })}
            </dl>
            <p>{state}</p>
            <p class="tc-quiet">
                "Others wrote this file. Where a rule of your own says something about the same thing, yours counts. The version stays as it is until you take a newer one. If the file disappears, the rules you confirmed stay."
            </p>
            {guide.is_private.then(|| html_sync! {
                <p class="tc-quiet">
                    "The file is in a private repository. Everyone who can read the reviews of this repository can see the rules that you confirm."
                </p>
            })}
            {if let Some(newer) = &guide.newer_commit {
                let link = whole(newer, short(newer).to_owned());
                html_sync! {
                    <p>
                        "There is a newer version, " {&link}
                        ". Reading what is new in it costs at most " {dollars(limit_usd)}
                        ". Rules with the same text stay confirmed."
                    </p>
                    <form method="post" action={action("take")}>
                        {AboutRepo { repo, place }}
                        <input type="hidden" name="commit" value={newer.as_str()} />
                        {Button { children: Some("Read the newer version"), ..save_button() }}
                    </form>
                }.render(cx)?;
            }}
            <div class="pb-form-end">
                <form method="post" action={action("look")}>
                    {AboutRepo { repo, place }}
                    {quiet_button("Look for a newer version")}
                </form>
                {quiet_link(&action("delete"), "Remove")}
            </div>
        }
        .render(cx)
    }
}

/// What the form shows, which after a mistake is what was typed.
#[derive(Default)]
pub(in crate::admin) struct GuideForm {
    pub address: String,
    pub patterns: Vec<String>,
    pub refusal: Option<Refusal>,
}

pub(in crate::admin) struct NewGuide {
    pub repo: KnownRepo,
    pub form: GuideForm,
    pub on_github: OnGitHub,
    pub place: Spot,
}

impl<L: DataLoader> WebRenderSync<L> for NewGuide {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            repo,
            form,
            on_github,
            place,
        } = self;
        let example = on_github.file("owner/repository", "main", "guide.md");
        let refusal = form.refusal.as_ref();
        let action = format!("{}#detail", Chosen::NewGuide.page(place));
        let is_wrong = matches!(
            refusal,
            Some(Refusal::Guide(problem)) if *problem != GuideProblem::TooMany
        );
        let bad_files = matches!(
            refusal,
            Some(Refusal::Invalid(
                Invalid::BadPattern(_) | Invalid::TooManyPatterns
            ))
        );
        html_sync! {
            {DetailHead { title: "Add a rule file", children: () }}
            <p class="tc-quiet">
                "For " {repo.repo.as_str()} ": a guide that lives in another repository, such as the style guide of a language. It is used as it is now, and you confirm its rules like all others."
            </p>
            {Problem { refusal, theirs: None }}
            <form class="tc-form" method="post" action={action} data-guard={guard(refusal.is_some())}>
                <input type="hidden" name="repo" value={repo.repo_id} />
                // The search for folders looks into this one.
                <input type="hidden" name="repos" value={repo.repo.as_str()} />
                {Labeled {
                    id: "address",
                    label: "Address on GitHub",
                    control: TextField {
                        kind: TextKind::Code,
                        id: Some("address"),
                        name: Some("address"),
                        value: Some(&form.address),
                        placeholder: Some(&example),
                        required: true,
                        invalid: is_wrong,
                        ..TextField::default()
                    },
                }}
                {FilesField {
                    label: "Folders or files it applies to, empty for all",
                    picked: &form.patterns,
                    invalid: bad_files,
                }}
                <div class="pb-form-end">
                    {Button { children: Some("Add"), ..save_button() }}
                    {quiet_link(&place.page(""), "Cancel")}
                </div>
            </form>
            <p class="tc-quiet">
                "The repository has to be public, or private in the same account with the App installed. A private one works only for a private repository, because reviews show the rules that you confirm."
            </p>
        }
        .render(cx)
    }
}
