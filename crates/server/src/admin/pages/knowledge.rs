use knightsaber_engine::knowledge::{Claim, Evidence, Kind, LeftOut, Outcome, Place};
use knightsaber_ui::components::{
    Badge, BadgeVariant, Button, ButtonColor, ButtonType, ButtonVariant, Card, CardDescription,
    TableCell, TableRow,
};
use knightsaber_ui::parts::{
    ActionButton, Checkbox, CodeText, Column, Fold, FoldLook, FramedTable, PhoneLabel, ValueGroup,
    ValueOption, ValueSelect,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};
use sqlx::types::Json;
use time::OffsetDateTime;

use super::settings::{Labeled, PageAlert};
use super::{age, upper_first};
use crate::knowledge::{
    Decision, KnownRepo, Paused, Reading, ReadingStatus, Reason, StoredRule, allowable_files,
};

const SHOWN_PLACES: usize = 6;
const RULE_FILE_NAMES: [&str; 9] = [
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    "CONTRIBUTING.md",
    ".claude/rules/*.md",
    ".cursor/rules/*.mdc",
    ".cursorrules",
    ".github/copilot-instructions.md",
    ".github/instructions/*.md",
];

pub(in crate::admin) struct KnowledgePage {
    pub repos: Vec<KnownRepo>,
    pub current: Option<RepoView>,
    /// The last answer came too late.
    pub has_conflict: bool,
    /// What one reading may cost.
    pub limit: String,
}

impl KnowledgePage {
    /// Shows progress without a script, but never takes a page away that is being filled in.
    pub fn reloads(&self) -> bool {
        self.current.as_ref().is_some_and(|repo| {
            repo.is_reading
                && repo.questions.is_empty()
                && repo.agreed.is_empty()
                && repo.unconfirmed.is_empty()
        })
    }
}

pub(in crate::admin) struct RepoView {
    id: i64,
    name: String,
    /// One line with the age and the counts.
    summary: String,
    was_read: bool,
    is_reading: bool,
    has_no_files: bool,
    has_rules: bool,
    notices: Vec<PageNotice>,
    questions: Vec<Question>,
    agreed: Vec<ListedRule>,
    /// Those that the code neither shows to be kept nor to be broken.
    unconfirmed: Vec<ListedRule>,
    in_use: Vec<RuleInUse>,
    not_used: Vec<UnusedRule>,
    left_out: Vec<LeftOut>,
}

struct PageNotice {
    text: String,
    is_error: bool,
}

struct Link {
    label: String,
    url: String,
}

struct EvidenceView {
    text: String,
    places: Vec<Link>,
    more_places: usize,
    note: String,
}

struct AnswerButton {
    label: String,
    value: &'static str,
}

struct Question {
    id: i64,
    title: String,
    source: Link,
    quote: String,
    evidence: EvidenceView,
    scope: String,
    /// The suggested one first.
    answers: Vec<AnswerButton>,
}

/// One of many rules that are decided together.
struct ListedRule {
    id: i64,
    text: String,
    /// Empty when all in the list have the same.
    outcome: &'static str,
    source: Link,
    quote: String,
    evidence: EvidenceView,
    scope: String,
}

struct RuleInUse {
    id: i64,
    text: String,
    paused: Option<&'static str>,
    allowed: String,
    scope: String,
    source: Link,
    confirmed: String,
}

struct UnusedRule {
    id: i64,
    text: String,
    reason: String,
    source: Link,
    can_be_asked_again: bool,
}

/// Points at the version of the files that was read.
struct Linker<'a> {
    repo: &'a str,
    commit: &'a str,
}

impl Linker<'_> {
    fn link(&self, path: &str, line: u32) -> Link {
        Link {
            label: format!("{path}:{line}"),
            url: format!(
                "https://github.com/{}/blob/{}/{}#L{line}",
                self.repo,
                self.commit,
                encode_path(path)
            ),
        }
    }

    fn source(&self, claim: &Claim) -> Link {
        self.link(&claim.path, claim.lines.0)
    }

    fn evidence(&self, evidence: &Evidence) -> EvidenceView {
        let tally = evidence.tally;
        let (rest, shown): (&str, &[Place]) = match evidence.outcome {
            Outcome::Unchecked | Outcome::NoCode => ("", &[]),
            Outcome::Agrees if evidence.follow.is_empty() => ("", &[]),
            Outcome::Agrees => (" For example:", &evidence.follow),
            Outcome::Disagrees if tally.against == 1 => (" This one breaks it:", &evidence.against),
            Outcome::Disagrees => (" These break it:", &evidence.against),
        };
        let text = format!("{}{rest}", evidence.describe());
        let places = shown.iter().take(SHOWN_PLACES);
        let places: Vec<Link> = places
            .map(|place| self.link(&place.path, place.line))
            .collect();
        let hidden = match evidence.outcome {
            Outcome::Disagrees => (tally.against as usize).saturating_sub(places.len()),
            _ => 0,
        };
        EvidenceView {
            text,
            places,
            more_places: hidden,
            note: evidence.note.clone(),
        }
    }
}

fn count(number: u32, name: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {name}{plural}")
}

fn encode_path(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

impl RepoView {
    pub fn new(
        repo: &KnownRepo,
        (newest, complete): (Option<Reading>, Option<Reading>),
        rules: Vec<StoredRule>,
    ) -> Self {
        let now = OffsetDateTime::now_utc();
        let commit = [&complete, &newest].into_iter().flatten();
        let commit = commit
            .filter_map(|reading| reading.commit_sha.as_deref())
            .next();
        let linker = Linker {
            repo: &repo.repo,
            commit: commit.unwrap_or("HEAD"),
        };
        let has_rules = !rules.is_empty();
        let mut view = Self {
            id: repo.repo_id,
            name: repo.repo.clone(),
            summary: String::new(),
            was_read: complete.is_some(),
            is_reading: newest.as_ref().is_some_and(|reading| {
                matches!(
                    reading.status,
                    ReadingStatus::Queued | ReadingStatus::Running
                )
            }),
            has_no_files: complete.as_ref().is_some_and(|reading| {
                let Json(left_out) = &reading.left_out;
                reading.files.is_empty() && left_out.is_empty()
            }),
            has_rules,
            notices: newest.as_ref().and_then(notice).into_iter().collect(),
            questions: Vec::new(),
            agreed: Vec::new(),
            unconfirmed: Vec::new(),
            in_use: Vec::new(),
            not_used: Vec::new(),
            left_out: Vec::new(),
        };
        view.sort(rules, &linker, now);
        view.summary = view.summarize(newest.as_ref(), complete.as_ref(), now);
        if let Some(reading) = complete {
            view.left_out = reading.left_out.0;
        }
        view
    }

    fn sort(&mut self, mut rules: Vec<StoredRule>, linker: &Linker<'_>, now: OffsetDateTime) {
        // The most consequential ones first.
        rules.sort_by_key(|rule| (rule.paused.is_none(), rule.claim.topic));
        for rule in rules {
            let Json(claim) = &rule.claim;
            match (rule.decision, &rule.evidence) {
                (Decision::Open, Some(Json(evidence))) => {
                    let list = match evidence.outcome {
                        Outcome::Disagrees => {
                            self.questions
                                .push(question(rule.id, claim, evidence, linker));
                            continue;
                        }
                        Outcome::Agrees => &mut self.agreed,
                        Outcome::NoCode | Outcome::Unchecked => &mut self.unconfirmed,
                    };
                    list.push(ListedRule {
                        id: rule.id,
                        text: claim.text.clone(),
                        outcome: match evidence.outcome {
                            Outcome::NoCode => "No matching code",
                            Outcome::Unchecked => "Could not be checked",
                            Outcome::Agrees | Outcome::Disagrees => "",
                        },
                        source: linker.source(claim),
                        quote: claim.quote.clone(),
                        evidence: linker.evidence(evidence),
                        scope: claim.scope.describe(),
                    });
                }
                (Decision::InUse, _) => self.in_use.push(rule_in_use(&rule, linker, now)),
                (Decision::Open | Decision::NotUsed, _) => self.not_used.push(UnusedRule {
                    id: rule.id,
                    text: claim.text.clone(),
                    reason: why_not_used(&claim.kind, rule.reason),
                    source: linker.source(claim),
                    can_be_asked_again: matches!(
                        rule.reason,
                        Some(Reason::Unwanted | Reason::Outdated)
                    ),
                }),
            }
        }
    }

    fn summarize(
        &self,
        newest: Option<&Reading>,
        complete: Option<&Reading>,
        now: OffsetDateTime,
    ) -> String {
        let mut parts = Vec::new();
        if self.is_reading
            && let Some(reading) = newest
        {
            let state = match reading.status {
                ReadingStatus::Running => "Reading now, asked for",
                _ => "Waiting to be read, asked for",
            };
            parts.push(format!("{state} {}.", age(now - reading.created_at)));
        }
        if let Some(reading) = complete {
            let ended = reading.finished_at.unwrap_or(reading.created_at);
            let files = u32::try_from(reading.files.len()).unwrap_or(u32::MAX);
            parts.push(format!(
                "Read {} from {}.",
                age(now - ended),
                count(files, "file")
            ));
        }
        if self.has_rules {
            let open = self.questions.len() + self.agreed.len() + self.unconfirmed.len();
            let paused = self.in_use.iter().filter(|rule| rule.paused.is_some());
            let paused = paused.count();
            let used = self.in_use.len() - paused;
            let mut counts = vec![
                format!(
                    "{} to decide",
                    count(u32::try_from(open).unwrap_or(u32::MAX), "rule")
                ),
                format!("{used} in use"),
            ];
            if paused > 0 {
                counts.push(format!("{paused} paused"));
            }
            parts.push(format!("{}.", counts.join(", ")));
        }
        parts.join(" ")
    }
}

/// What the admin should know about the last reading.
fn notice(reading: &Reading) -> Option<PageNotice> {
    let error = reading.error.as_deref().unwrap_or_default();
    let text = match reading.status {
        ReadingStatus::Queued if !error.is_empty() => {
            format!("The last try failed and is repeated soon: {error}")
        }
        ReadingStatus::Queued | ReadingStatus::Running | ReadingStatus::Done => return None,
        ReadingStatus::Partial => format!(
            "Only a part was read. {} Read the rules again to go on, or raise the limit in \
             the settings first.",
            upper_first(error)
        ),
        ReadingStatus::Failed => format!("The rules could not be read: {error}"),
        ReadingStatus::Cancelled => {
            "The last reading was cancelled. What it had found until then is kept.".to_owned()
        }
    };
    Some(PageNotice {
        text,
        is_error: reading.status == ReadingStatus::Failed,
    })
}

fn question(id: i64, claim: &Claim, evidence: &Evidence, linker: &Linker<'_>) -> Question {
    Question {
        id,
        title: claim.question.clone(),
        source: linker.source(claim),
        quote: claim.quote.clone(),
        evidence: linker.evidence(evidence),
        scope: claim.scope.describe(),
        answers: answers(evidence),
    }
}

/// Every question can be answered with yes or no. The suggested answer comes first.
fn answers(evidence: &Evidence) -> Vec<AnswerButton> {
    let button = |label: &str, value| AnswerButton {
        label: label.to_owned(),
        value,
    };
    let mut answers = vec![button("Yes, flag it in reviews", "use")];
    answers.extend(allowable_files(evidence).map(|files| match files.len() {
        1 => button("Yes, but allow this file", "except"),
        number => button(&format!("Yes, but allow these {number} files"), "except"),
    }));
    let outdated = button("No, the document is outdated", "outdated");
    if evidence.is_outdated || evidence.tally.against > evidence.tally.follow {
        answers.insert(0, outdated);
    } else {
        answers.push(outdated);
    }
    answers
}

fn rule_in_use(rule: &StoredRule, linker: &Linker<'_>, now: OffsetDateTime) -> RuleInUse {
    let when = rule.decided_at.map(|at| age(now - at)).unwrap_or_default();
    RuleInUse {
        id: rule.id,
        text: rule.claim.text.clone(),
        paused: rule.paused.map(|paused| match paused {
            Paused::Changed => "Paused, because its text changed",
            Paused::Missing => "Paused, because its file is gone",
        }),
        allowed: rule.allowed_files.join(", "),
        scope: rule.claim.scope.describe(),
        source: linker.source(&rule.claim),
        confirmed: match &rule.decided_by {
            Some(by) => format!("{when}, from {by}"),
            None => when,
        },
    }
}

fn why_not_used(kind: &Kind, reason: Option<Reason>) -> String {
    match (reason, kind) {
        (Some(Reason::Unwanted), _) => "You decided not to use it".to_owned(),
        (Some(Reason::Outdated), _) => "You said that the document is outdated".to_owned(),
        (Some(Reason::Replaced), _) => {
            "It was in use until its text changed or went away".to_owned()
        }
        (None, Kind::Enforced(by)) => format!("Already checked by {by}"),
        (None, Kind::Workflow) => {
            "About how people or coding agents work, which reviews cannot check".to_owned()
        }
        (None, Kind::Vague | Kind::Review) => "Too general to check in a review".to_owned(),
    }
}

impl<L: DataLoader> WebRenderSync<L> for KnowledgePage {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let reloads = self.reloads();
        let Self {
            repos,
            current,
            has_conflict,
            limit,
        } = self;
        html_sync! {
            <div class="pb-head">
                <div class="pb-stack">
                    <h1 class="pb-title">"Knowledge"</h1>
                    {if let Some(repo) = &current {
                        html_sync! {
                            <p class="pb-repo">{repo.name.as_str()}</p>
                            <p class="pb-lead">{repo.summary.as_str()}</p>
                        }.render(cx)?;
                    }}
                </div>
                {if let Some(repo) = &current { ReadForm { repo }.render(cx)?; }}
            </div>
            {if repos.len() > 1 {
                RepoForm { repos: &repos, current: current.as_ref().map(|repo| repo.id) }
                    .render(cx)?;
            }}
            {has_conflict.then_some(PageAlert {
                text: "That rule has changed in the meantime, so nothing was saved. This is how it is now.",
                is_error: false,
            })}
            {match current {
                Some(repo) => RepoRules { repo, reloads, limit }.render(cx)?,
                None => Explained {
                    title: "No repositories yet",
                    text: "Install the GitHub App on a repository. It appears here within an hour, or right after a restart of the server.",
                }.render(cx)?,
            }}
        }
        .render(cx)
    }
}

/// Starts or cancels a reading.
struct ReadForm<'a> {
    repo: &'a RepoView,
}

impl<L: DataLoader> WebRenderSync<L> for ReadForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (action, label) = match (self.repo.is_reading, self.repo.was_read) {
            (true, _) => ("/knowledge/cancel", "Cancel the reading"),
            (false, true) => ("/knowledge/read", "Read the rules again"),
            (false, false) => ("/knowledge/read", "Read the rules"),
        };
        html_sync! {
            <form method="post" action={action}>
                <input type="hidden" name="repo" value={self.repo.id} />
                {Button {
                    button_type: ButtonType::Submit,
                    color: self.repo.is_reading.then_some(ButtonColor::Secondary),
                    variant: self.repo.is_reading.then_some(ButtonVariant::Outline),
                    children: Some(label),
                    ..Button::default()
                }}
            </form>
        }
        .render(cx)
    }
}

struct RepoForm<'a> {
    repos: &'a [KnownRepo],
    current: Option<i64>,
}

impl<L: DataLoader> WebRenderSync<L> for RepoForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let ids: Vec<String> = self
            .repos
            .iter()
            .map(|repo| repo.repo_id.to_string())
            .collect();
        let options: Vec<ValueOption<'_>> = self
            .repos
            .iter()
            .zip(&ids)
            .map(|(repo, id)| ValueOption {
                value: id,
                label: &repo.repo,
                disabled: false,
            })
            .collect();
        let groups = [ValueGroup {
            label: None,
            options: &options,
        }];
        let current = self.current.map(|id| id.to_string());
        html_sync! {
            <form class="pb-repo-form" method="get" action="/knowledge">
                {Labeled {
                    id: "repo",
                    label: "Repository",
                    control: ValueSelect {
                        id: Some("repo"),
                        name: Some("repo"),
                        groups: &groups,
                        value: current.as_deref(),
                        ..ValueSelect::default()
                    },
                }}
                {Button {
                    button_type: ButtonType::Submit,
                    color: Some(ButtonColor::Secondary),
                    variant: Some(ButtonVariant::Outline),
                    children: Some("Show"),
                    ..Button::default()
                }}
            </form>
        }
        .render(cx)
    }
}

/// Why there is nothing to decide, and what to do about it.
struct Explained<'a> {
    title: &'a str,
    text: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for Explained<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { title, text } = self;
        Card {
            children: Some(html_sync! {
                <h2 class="pb-heading">{title}</h2>
                {CardDescription { children: Some(text), ..CardDescription::default() }}
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

/// Everything about one repository, with what needs an answer first.
struct RepoRules {
    repo: RepoView,
    reloads: bool,
    limit: String,
}

impl<L: DataLoader> WebRenderSync<L> for RepoRules {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            repo,
            reloads,
            limit,
        } = self;
        html_sync! {
            {if repo.is_reading {
                let next = if reloads {
                    "The page updates itself."
                } else {
                    "Reload the page to see what is new."
                };
                html_sync! {
                    <p class="pb-lead" role="status">"This can take a few minutes. " {next}</p>
                }.render(cx)?;
            }}
            {for notice in &repo.notices {
                PageAlert { text: &notice.text, is_error: notice.is_error }.render(cx)?;
            }}
            {if !repo.was_read && !repo.is_reading {
                Explained {
                    title: "The rules of this repository have not been read",
                    text: &format!("Reading finds the rules in files like AGENTS.md, CLAUDE.md and CONTRIBUTING.md and compares each one with the code. You then decide which ones reviews use. One reading costs at most {limit}."),
                }.render(cx)?;
            }}
            {repo.has_no_files.then_some(NoFiles)}
            {if repo.has_rules { Questions { repo: &repo }.render(cx)?; }}
            {if !repo.agreed.is_empty() {
                RuleList {
                    id: "agreed",
                    repo: repo.id,
                    heading: "Docs and code agree",
                    hint: "Untick what reviews should not use yet.",
                    rules: &repo.agreed,
                    action: Button {
                        button_type: ButtonType::Submit,
                        variant: Some(ButtonVariant::Outline),
                        children: Some("Confirm the ticked rules"),
                        ..Button::default()
                    },
                }.render(cx)?;
            }}
            {if !repo.unconfirmed.is_empty() {
                RuleList {
                    id: "unconfirmed",
                    repo: repo.id,
                    heading: "Not confirmed by the code",
                    hint: "Decide for all ticked rules at once. The others stay here.",
                    rules: &repo.unconfirmed,
                    action: html_sync! {
                        {ActionButton::new("unconfirmed", "use", "Use the ticked rules")}
                        {ActionButton::new("unconfirmed", "drop", "Do not use them")}
                    },
                }.render(cx)?;
            }}
            {if repo.has_rules { RulesInUse { repo: &repo }.render(cx)?; }}
            {if !repo.not_used.is_empty() { NotUsed { repo: &repo }.render(cx)?; }}
            {if !repo.left_out.is_empty() { NotRead { files: &repo.left_out }.render(cx)?; }}
        }
        .render(cx)
    }
}

struct NoFiles;

impl<L: DataLoader> WebRenderSync<L> for NoFiles {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Card {
            children: Some(html_sync! {
                <h2 class="pb-heading">"No rule files found"</h2>
                {CardDescription {
                    children: Some("Write the rules of your team into AGENTS.md at the top of the default branch, one rule per line, and read them again. These files are read, also in folders where they apply:"),
                    ..CardDescription::default()
                }}
                <ul class="pb-tags pb-mono">
                    {for name in RULE_FILE_NAMES { html_sync! { <li>{name}</li> }.render(cx)?; }}
                </ul>
            }),
            ..Card::default()
        }
        .render(cx)
    }
}

/// A heading with the number of things under it.
struct Counted {
    id: &'static str,
    heading: &'static str,
    count: usize,
}

impl<L: DataLoader> WebRenderSync<L> for Counted {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <h2 class="pb-heading" id={self.id}>
                {self.heading}
                {(self.count > 0).then(|| html_sync! { " " <span class="pb-count">{self.count}</span> })}
            </h2>
        }
        .render(cx)
    }
}

impl<L: DataLoader> WebRenderSync<L> for &Link {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <a class="pb-link pb-place" href={self.url.as_str()}>{self.label.as_str()}</a>
        }
        .render(cx)
    }
}

/// What the document says and what the code does.
struct EvidenceBox<'a> {
    source: Option<&'a Link>,
    quote: &'a str,
    evidence: &'a EvidenceView,
    scope: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for EvidenceBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            source,
            quote,
            evidence,
            scope,
        } = self;
        html_sync! {
            <div class="pb-evidence">
                <p>
                    {if let Some(source) = source {
                        html_sync! { {source} " says " }.render(cx)?;
                    } else {
                        "Written as ".render(cx)?;
                    }}
                    <q>{CodeText(quote)}</q>
                </p>
                {if !evidence.text.is_empty() {
                    html_sync! {
                        <p>
                            {CodeText(&evidence.text)}
                            {for place in &evidence.places { html_sync! { " " {place} }.render(cx)?; }}
                            {(evidence.more_places > 0)
                                .then(|| html_sync! { " and " {evidence.more_places} " more" })}
                        </p>
                    }.render(cx)?;
                }}
                {if !evidence.note.is_empty() {
                    html_sync! { <p>{CodeText(&evidence.note)}</p> }.render(cx)?;
                }}
                <p>"Applies to: " <span class="pb-mono">{scope}</span></p>
            </div>
        }
        .render(cx)
    }
}

struct Questions<'a> {
    repo: &'a RepoView,
}

impl<L: DataLoader> WebRenderSync<L> for Questions<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let repo = self.repo;
        html_sync! {
            <section class="pb-section" id="questions" aria-labelledby="questions-heading">
                <div class="pb-head">
                    {Counted {
                        id: "questions-heading",
                        heading: "Docs and code disagree",
                        count: repo.questions.len(),
                    }}
                    <p class="pb-lead">"Reviews use only confirmed rules."</p>
                </div>
                {for question in &repo.questions {
                    QuestionCard { repo: repo.id, question }.render(cx)?;
                }}
                {if repo.questions.is_empty() {
                    html_sync! { <p class="pb-lead">"Nothing left to clear up."</p> }.render(cx)?;
                }}
            </section>
        }
        .render(cx)
    }
}

struct QuestionCard<'a> {
    repo: i64,
    question: &'a Question,
}

impl<L: DataLoader> WebRenderSync<L> for QuestionCard<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self { repo, question } = self;
        let title_id = format!("question-{}", question.id);
        let title_id = title_id.as_str();
        let id = format!("rule-{}", question.id);
        html_sync! {
            <article id={id} aria-labelledby={title_id}>
                {Card {
                    children: Some(html_sync! {
                        <h3 class="pb-question" id={title_id}>{CodeText(&question.title)}</h3>
                        {EvidenceBox {
                            source: Some(&question.source),
                            quote: &question.quote,
                            evidence: &question.evidence,
                            scope: &question.scope,
                        }}
                        <form
                            class="pb-answers"
                            method="post"
                            action="/knowledge/answer"
                            role="group"
                            aria-labelledby={title_id}
                        >
                            <input type="hidden" name="repo" value={repo} />
                            <input type="hidden" name="rule" value={question.id} />
                            {for (index, answer) in question.answers.iter().enumerate() {
                                let is_suggested = index == 0;
                                let label = html_sync! {
                                    {answer.label.as_str()}
                                    {is_suggested.then(|| html_sync! { " " <small>"Suggested"</small> })}
                                };
                                ActionButton {
                                    color: (!is_suggested).then_some(ButtonColor::Secondary),
                                    ..ActionButton::new("answer", answer.value, label)
                                }.render(cx)?;
                            }}
                        </form>
                    }),
                    ..Card::default()
                }}
            </article>
        }
        .render(cx)
    }
}

/// Rules with a checkbox each, and buttons that decide about all ticked ones.
struct RuleList<'a, A> {
    id: &'static str,
    repo: i64,
    heading: &'static str,
    hint: &'static str,
    rules: &'a [ListedRule],
    action: A,
}

impl<L: DataLoader, A: WebRenderSync<L>> WebRenderSync<L> for RuleList<'_, A> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            id,
            repo,
            heading,
            hint,
            rules,
            action,
        } = self;
        let heading_id = if id == "agreed" {
            "agreed-heading"
        } else {
            "unconfirmed-heading"
        };
        html_sync! {
            <form id={id} method="post" action="/knowledge/confirm" aria-labelledby={heading_id}>
                <input type="hidden" name="repo" value={repo} />
                {Card {
                    children: Some(html_sync! {
                        <div class="pb-head">
                            <div class="pb-stack">
                                {Counted { id: heading_id, heading, count: rules.len() }}
                                <p class="pb-lead">{hint}</p>
                            </div>
                            <div class="pb-answers">{action}</div>
                        </div>
                        <ul class="pb-list pb-rules">
                            {for rule in rules { ListedRuleItem { rule }.render(cx)?; }}
                        </ul>
                    }),
                    ..Card::default()
                }}
            </form>
        }
        .render(cx)
    }
}

struct ListedRuleItem<'a> {
    rule: &'a ListedRule,
}

impl<L: DataLoader> WebRenderSync<L> for ListedRuleItem<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let rule = self.rule;
        let id = rule.id.to_string();
        html_sync! {
            <li>
                {Checkbox {
                    name: &format!("rule-{id}"),
                    checked: true,
                    children: html_sync! {
                        {CodeText(&rule.text)}
                        {(!rule.outcome.is_empty()).then(|| html_sync! { " " {Badge {
                            variant: BadgeVariant::Secondary,
                            children: Some(rule.outcome),
                            ..Badge::default()
                        }} })}
                    },
                }}
                {&rule.source}
                {Fold {
                    id: None,
                    look: FoldLook::Line,
                    title: html_sync! {
                        "Evidence" <span class="pb-sr">" for: " {&*CodeText(&rule.text).plain()}</span>
                    },
                    children: html_sync! {
                        {EvidenceBox {
                            source: None,
                            quote: &rule.quote,
                            evidence: &rule.evidence,
                            scope: &rule.scope,
                        }}
                        {ActionButton::new("drop", &id, "Do not use this rule")}
                    },
                }}
            </li>
        }
        .render(cx)
    }
}

/// One rule and one button that changes what was decided about it.
struct ChangeForm<'a> {
    repo: i64,
    rule: i64,
    answer: &'static str,
    label: &'static str,
    /// Only for a screen reader, because the same button stands next to many rules.
    about: &'a str,
}

impl<L: DataLoader> WebRenderSync<L> for ChangeForm<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            repo,
            rule,
            answer,
            label,
            about,
        } = self;
        html_sync! {
            <form method="post" action="/knowledge/answer">
                <input type="hidden" name="repo" value={repo} />
                <input type="hidden" name="rule" value={rule} />
                {ActionButton::new(
                    "answer",
                    answer,
                    html_sync! { {label} <span class="pb-sr">": " {&*CodeText(about).plain()}</span> },
                )}
            </form>
        }
        .render(cx)
    }
}

struct RulesInUse<'a> {
    repo: &'a RepoView,
}

impl<L: DataLoader> WebRenderSync<L> for RulesInUse<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let repo = self.repo;
        let column = |label| Column {
            label,
            at_end: label == "Action",
        };
        html_sync! {
            <section class="pb-section" id="in-use" aria-labelledby="in-use-heading">
                {Counted {
                    id: "in-use-heading",
                    heading: "Rules in use",
                    count: repo.in_use.len(),
                }}
                {if repo.in_use.is_empty() {
                    html_sync! {
                        <p class="pb-lead">"No rule is in use yet. Answer a question or confirm rules above."</p>
                    }.render(cx)?;
                } else {
                    FramedTable {
                        columns: &["Rule", "Applies to", "Source", "Confirmed", "Action"].map(column),
                        rows: RulesInUseRows { repo },
                    }.render(cx)?;
                }}
            </section>
        }
        .render(cx)
    }
}

struct RulesInUseRows<'a> {
    repo: &'a RepoView,
}

impl<L: DataLoader> WebRenderSync<L> for RulesInUseRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        for rule in &self.repo.in_use {
            TableRow {
                class: None,
                children: Some(html_sync! {
                    {TableCell {
                        children: Some(html_sync! {
                            <b>{CodeText(&rule.text)}</b>
                            {rule.paused.map(|paused| Badge {
                                variant: BadgeVariant::Warning,
                                children: Some(paused),
                                ..Badge::default()
                            })}
                            {if !rule.allowed.is_empty() {
                                html_sync! {
                                    <small>
                                        "Except in " <span class="pb-mono">{rule.allowed.as_str()}</span>
                                    </small>
                                }.render(cx)?;
                            }}
                        }),
                        ..TableCell::default()
                    }}
                    {TableCell {
                        class: Some("is-wide"),
                        children: Some(html_sync! {
                            {PhoneLabel("Applies to")}
                            <span class="pb-mono">{rule.scope.as_str()}</span>
                        }),
                    }}
                    {TableCell {
                        class: Some("is-wide"),
                        children: Some(html_sync! {
                            {PhoneLabel("Source")}
                            {&rule.source}
                        }),
                    }}
                    {TableCell {
                        class: Some("is-wide"),
                        children: Some(html_sync! {
                            {PhoneLabel("Confirmed")}
                            {rule.confirmed.as_str()}
                        }),
                    }}
                    {TableCell {
                        class: Some("is-action"),
                        children: Some(ChangeForm {
                            repo: self.repo.id,
                            rule: rule.id,
                            answer: "drop",
                            label: "Stop using",
                            about: &rule.text,
                        }),
                    }}
                }),
            }
            .render(cx)?;
        }
        Ok(())
    }
}

struct NotUsed<'a> {
    repo: &'a RepoView,
}

impl<L: DataLoader> WebRenderSync<L> for NotUsed<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let repo = self.repo;
        Fold {
            id: Some("not-used"),
            look: FoldLook::Box,
            title: Counted {
                id: "not-used-heading",
                heading: "Not used",
                count: repo.not_used.len(),
            },
            children: html_sync! {
                <ul class="pb-list">
                    {for rule in &repo.not_used {
                        html_sync! {
                            <li>
                                <p class="pb-finding-title">{CodeText(&rule.text)}</p>
                                <p class="pb-finding-text">{CodeText(&rule.reason)} ". " {&rule.source}</p>
                                {rule.can_be_asked_again.then_some(ChangeForm {
                                    repo: repo.id,
                                    rule: rule.id,
                                    answer: "ask_again",
                                    label: "Ask me again",
                                    about: &rule.text,
                                })}
                            </li>
                        }.render(cx)?;
                    }}
                </ul>
            },
        }
        .render(cx)
    }
}

struct NotRead<'a> {
    files: &'a [LeftOut],
}

impl<L: DataLoader> WebRenderSync<L> for NotRead<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let files = self.files;
        Fold {
            id: None,
            look: FoldLook::Box,
            title: Counted {
                id: "not-read-heading",
                heading: "Files that were not read",
                count: files.len(),
            },
            children: html_sync! {
                <ul class="pb-list">
                    {for file in files {
                        html_sync! {
                            <li>
                                <span class="pb-mono">{file.path.as_str()}</span> ": " {&*file.reason}
                            </li>
                        }.render(cx)?;
                    }}
                </ul>
            },
        }
        .render(cx)
    }
}

#[cfg(test)]
mod tests {
    use knightsaber_engine::knowledge::Tally;

    use super::*;

    fn evidence(follow: u32, against: u32) -> Evidence {
        let place = |line| Place {
            path: format!("src/{line}.py"),
            line,
        };
        Evidence {
            outcome: Outcome::Disagrees,
            tally: Tally {
                follow,
                against,
                files: 9,
                ..Tally::default()
            },
            follow: Vec::new(),
            against: (1..=against).map(place).collect(),
            is_outdated: false,
            note: String::new(),
        }
    }

    fn values(evidence: &Evidence) -> Vec<&'static str> {
        answers(evidence)
            .iter()
            .map(|answer| answer.value)
            .collect()
    }

    #[test]
    fn the_suggested_answer_comes_first() {
        assert_eq!(values(&evidence(41, 2)), ["use", "except", "outdated"]);
        assert_eq!(values(&evidence(2, 9)), ["outdated", "use", "except"]);
        // Too many files to name.
        assert_eq!(values(&evidence(50, 30)), ["use", "outdated"]);
        let mut old = evidence(41, 2);
        old.is_outdated = true;
        assert_eq!(values(&old)[0], "outdated");
    }

    #[test]
    fn places_link_to_the_version_that_was_read() {
        let linker = Linker {
            repo: "acme/web",
            commit: "c1",
        };
        let link = linker.link("src/[id]/a b#.ts", 3);
        assert_eq!(link.label, "src/[id]/a b#.ts:3");
        assert_eq!(
            link.url,
            "https://github.com/acme/web/blob/c1/src/%5Bid%5D/a%20b%23.ts#L3"
        );
        let shown = linker.evidence(&evidence(41, 9));
        assert_eq!(shown.text, "41 of 50 places follow it. These break it:");
        assert_eq!((shown.places.len(), shown.more_places), (6, 3));
    }
}
