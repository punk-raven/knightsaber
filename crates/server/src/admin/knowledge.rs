//! What reviews know: the rules from files that the admin confirmed, what they wrote themselves, and
//! the rule packs that they switched on.

use std::collections::HashMap;
use std::net::SocketAddr;

use axum::Router;
use axum::extract::{ConnectInfo, Form, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use knightsaber_engine::knowledge::{USUAL_UNWRITTEN, pack, pack_rule};
use serde::Deserialize;

use super::agent_setup::{
    Fields, KNOWLEDGE, PROMPTS, Repos, Shown, SwitchForm, number_or_nothing, refused, saved,
    unknown_repo, way_back,
};
use super::notice::{Done, Refusal};
use super::pages::agent_setup::{Explained, SetupPage};
use super::pages::columns::{List, Question, Told};
use super::pages::guides::{GuideDetail, GuideForm, NewGuide, ask_removal};
use super::pages::knowledge::{
    Actions, Chosen, Entries, KnowledgeDetail, MergedDetail, Origin, OwnDetail, OwnForm,
    PackDetail, PackRuleDetail, RuleDetail, Show, Spot, ask_delete, ask_forgetting, ask_search,
    show_value,
};
use super::pages::prompts::{Show as PromptShow, Spot as PromptSpot};
use super::pages::{Nav, dollars};
use super::settings::done;
use super::{Admin, PageError};
use crate::draft::{Invalid, Refused};
use crate::knowledge::{
    Answer, Bulk, KNOWLEDGE as ENTRY, KnowledgeDraft, OwnKind, OwnKnowledge, ReadingKind, Reason,
    file_key,
};
use crate::repos::{ChosenRepos, KnownRepo};
use crate::settings::Settings;

pub(super) fn routes() -> Router<Admin> {
    Router::new()
        .route(KNOWLEDGE, get(show))
        .route("/agent-setup/knowledge/rules/{id}", get(show_rule))
        .route("/agent-setup/knowledge/left-out", get(show_left_out))
        .route("/agent-setup/knowledge/read", post(read))
        .route(
            "/agent-setup/knowledge/search",
            get(ask_to_search).post(search),
        )
        .route("/agent-setup/knowledge/cancel", post(cancel))
        .route("/agent-setup/knowledge/answer", post(answer))
        .route("/agent-setup/knowledge/confirm", post(confirm))
        .route("/agent-setup/knowledge/new", get(show_new).post(add_own))
        .route(
            "/agent-setup/knowledge/own/{id}",
            get(show_own).post(save_own),
        )
        .route(
            "/agent-setup/knowledge/suggested/{id}",
            get(show_suggested).post(add_suggested),
        )
        .route(
            "/agent-setup/knowledge/suggested/{id}/dismiss",
            post(dismiss),
        )
        .route(
            "/agent-setup/knowledge/unwritten/{id}",
            get(show_unwritten).post(add_unwritten),
        )
        .route(
            "/agent-setup/knowledge/unwritten/{id}/dismiss",
            post(dismiss_unwritten),
        )
        .route("/agent-setup/knowledge/own/{id}/switch", post(switch_own))
        .route(
            "/agent-setup/knowledge/own/{id}/delete",
            get(ask_delete_own).post(delete_own),
        )
        .route("/agent-setup/knowledge/packs/{key}", get(show_pack))
        .route(
            "/agent-setup/knowledge/packs/{key}/switch",
            post(switch_pack),
        )
        .route(
            "/agent-setup/knowledge/packs/{key}/{rule}",
            get(show_pack_rule),
        )
        .route(
            "/agent-setup/knowledge/packs/{key}/{rule}/switch",
            post(switch_pack_rule),
        )
        .route("/agent-setup/knowledge/keep", post(keep))
        .route(
            "/agent-setup/knowledge/merged/{repo}/{number}",
            get(show_merged),
        )
        .route(
            "/agent-setup/knowledge/merged/{repo}/{number}/forget",
            get(ask_forget).post(forget),
        )
}

#[derive(Default, Deserialize)]
struct KnowledgeQuery {
    /// The last answer came too late.
    conflict: Option<String>,
}

#[derive(Deserialize)]
struct RepoForm {
    repo: i64,
    /// The repository that the page showed, which is empty for all of them.
    #[serde(default, deserialize_with = "number_or_nothing")]
    place: Option<i64>,
}

#[derive(Deserialize)]
struct AnswerForm {
    repo: i64,
    #[serde(default, deserialize_with = "number_or_nothing")]
    place: Option<i64>,
    rule: i64,
    answer: AnswerChoice,
    #[serde(default)]
    show: Show,
    /// Whether the rule was one of those that need an answer.
    #[serde(default)]
    was_open: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnswerChoice {
    Use,
    Except,
    Drop,
    Outdated,
    AskAgain,
}

impl From<AnswerChoice> for Answer {
    fn from(choice: AnswerChoice) -> Self {
        match choice {
            AnswerChoice::Use => Self::Use,
            AnswerChoice::Except => Self::UseWithExceptions,
            AnswerChoice::Drop => Self::Drop(Reason::Unwanted),
            AnswerChoice::Outdated => Self::Drop(Reason::Outdated),
            AnswerChoice::AskAgain => Self::AskAgain,
        }
    }
}

async fn show(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
    Query(query): Query<KnowledgeQuery>,
) -> Result<Response, PageError> {
    let view = View {
        told: shown.told(ENTRY),
        has_conflict: query.conflict.is_some(),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn show_rule(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Rule(id)),
        told: shown.told(ENTRY),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn show_left_out(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::LeftOut),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn read(
    State(admin): State<Admin>,
    Form(form): Form<RepoForm>,
) -> Result<Response, PageError> {
    admin.request(form, ReadingKind::Written).await
}

/// Says what a search costs before it begins.
async fn ask_to_search(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        asks_search: true,
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn search(
    State(admin): State<Admin>,
    Form(form): Form<RepoForm>,
) -> Result<Response, PageError> {
    admin.request(form, ReadingKind::Unwritten).await
}

async fn cancel(
    State(admin): State<Admin>,
    Form(RepoForm { repo, place }): Form<RepoForm>,
) -> Result<Response, PageError> {
    admin.knowledge.cancel(repo).await?;
    Ok(back_to(place, Show::All, None))
}

async fn answer(
    State(admin): State<Admin>,
    ConnectInfo(socket): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<AnswerForm>,
) -> Result<Response, PageError> {
    let by = admin.proxies.client(socket, &headers).to_string();
    let AnswerForm {
        repo,
        place,
        rule,
        answer,
        show,
        was_open,
    } = form;
    let answer = Answer::from(answer);
    if !admin.knowledge.answer(repo, rule, answer, &by).await? {
        let page = Spot { repo: place, show }.page("");
        let separator = if page.contains('?') { '&' } else { '?' };
        let page = format!("{page}{separator}conflict=1");
        return Ok(Redirect::to(&page).into_response());
    }
    tracing::info!(repo, rule, ?answer, by, "a rule was decided");
    if matches!(answer, Answer::Use | Answer::UseWithExceptions) {
        admin.knowledge.keep(&[file_key(rule)]).await?;
    }
    // After an answer comes the next question. Everything else stays where it was.
    let rule = (!was_open).then_some(Chosen::Rule(rule));
    Ok(back_to(place, show, rule))
}

/// Decides about the ticked rules of one list.
async fn confirm(
    State(admin): State<Admin>,
    ConnectInfo(socket): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, PageError> {
    let repo = fields.get("repo").and_then(|repo| repo.parse::<i64>().ok());
    let Some(repo) = repo else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let by = admin.proxies.client(socket, &headers).to_string();
    let ticked = fields.keys().filter_map(|name| name.strip_prefix("rule-"));
    let ticked: Vec<i64> = ticked.filter_map(|id| id.parse().ok()).collect();
    let choice = match fields.get("unconfirmed").map(String::as_str) {
        None => Bulk::ConfirmAgreed,
        Some("use") => Bulk::UseUnconfirmed,
        Some("drop") => Bulk::DropUnconfirmed,
        Some(_) => return Ok(StatusCode::BAD_REQUEST.into_response()),
    };
    let count = admin.knowledge.decide(repo, &ticked, choice, &by).await?;
    tracing::info!(repo, count, ?choice, by, "rules decided");
    if !matches!(choice, Bulk::DropUnconfirmed) {
        let used: Vec<String> = ticked.iter().copied().map(file_key).collect();
        admin.knowledge.keep(&used).await?;
    }
    let back = fields.get("back").and_then(|back| way_back(back));
    let back = back.map(|back| Redirect::to(back).into_response());
    Ok(back.unwrap_or_else(|| back_to(Some(repo), Show::Ask, None)))
}

fn back_to(repo: Option<i64>, show: Show, chosen: Option<Chosen>) -> Response {
    let spot = Spot { repo, show };
    let page = chosen.map_or_else(|| spot.page(""), |chosen| chosen.page(spot));
    Redirect::to(&page).into_response()
}

// What the admin writes themselves ----------------------------------------------------------------

async fn show_new(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(spot.seen()).await? else {
        return Ok(unknown_repo());
    };
    let view = View {
        chosen: Some(Chosen::New),
        form: Some(OwnForm {
            repos: repos.preset(),
            ..OwnForm::default()
        }),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn show_suggested(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Suggested(id)),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn add_suggested(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    admin
        .add_knowledge(Chosen::Suggested(id), spot, &Fields(fields))
        .await
}

async fn dismiss(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    admin.lessons.settle(id).await?;
    tracing::info!(id, "suggestion dismissed");
    Ok(done(&spot.page(""), Done::Dismissed))
}

async fn show_unwritten(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Unwritten(id)),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn add_unwritten(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    admin
        .add_knowledge(Chosen::Unwritten(id), spot, &Fields(fields))
        .await
}

async fn dismiss_unwritten(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    admin.knowledge.settle_suggested(id).await?;
    tracing::info!(id, "unwritten rule dismissed");
    Ok(done(&spot.page(""), Done::Dismissed))
}

async fn show_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Own(id)),
        told: shown.told(ENTRY),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn ask_delete_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Own(id)),
        asks_delete: true,
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn show_pack(
    State(admin): State<Admin>,
    Path(key): Path<String>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let Some(pack) = pack(&key) else {
        return Ok(Redirect::to(&spot.page("")).into_response());
    };
    let view = View {
        chosen: Some(Chosen::Pack(pack.key)),
        told: shown.told(ENTRY),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn switch_pack(
    State(admin): State<Admin>,
    Path(key): Path<String>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let Some(pack) = pack(&key) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let is_on = form.is_on();
    admin
        .settings
        .change(|settings| {
            if is_on {
                settings.packs.insert(pack.key.to_owned());
            } else {
                settings.packs.remove(pack.key);
            }
        })
        .await?;
    tracing::info!(pack = pack.key, is_on, "rule pack switched");
    Ok(form.answer(Ok(())))
}

async fn show_pack_rule(
    State(admin): State<Admin>,
    Path((key, rule)): Path<(String, String)>,
    Query(spot): Query<Spot>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let Some((_, rule)) = pack_rule(&format!("{key}/{rule}")) else {
        return Ok(Redirect::to(&spot.page("")).into_response());
    };
    let view = View {
        chosen: Some(Chosen::PackRule(rule.id)),
        told: shown.told(ENTRY),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn switch_pack_rule(
    State(admin): State<Admin>,
    Path((key, rule)): Path<(String, String)>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let Some((_, rule)) = pack_rule(&format!("{key}/{rule}")) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let is_on = form.is_on();
    admin
        .settings
        .change(|settings| {
            if is_on {
                settings.pack_rules_off.remove(rule.id);
            } else {
                settings.pack_rules_off.insert(rule.id.to_owned());
            }
        })
        .await?;
    if is_on {
        admin.knowledge.keep(&[rule.id.to_owned()]).await?;
    }
    tracing::info!(rule = rule.id, is_on, "rule of a pack switched");
    Ok(form.answer(Ok(())))
}

#[derive(Deserialize)]
struct KeepForm {
    /// The key of the rule.
    rule: String,
    #[serde(default)]
    back: String,
}

/// Goes on with a rule that is mostly rejected.
async fn keep(
    State(admin): State<Admin>,
    Form(form): Form<KeepForm>,
) -> Result<Response, PageError> {
    if !admin.knowledge.numbers().await?.contains_key(&form.rule) {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    admin.knowledge.keep(&[form.rule]).await?;
    let back = way_back(&form.back).unwrap_or(KNOWLEDGE);
    Ok(done(back, Done::Kept))
}

async fn show_merged(
    State(admin): State<Admin>,
    Path((repo, number)): Path<(i64, i64)>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Merged(repo, number)),
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn ask_forget(
    State(admin): State<Admin>,
    Path((repo, number)): Path<(i64, i64)>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let view = View {
        chosen: Some(Chosen::Merged(repo, number)),
        asks_delete: true,
        ..View::default()
    };
    admin.knowledge_page(spot, view).await
}

async fn forget(
    State(admin): State<Admin>,
    Path((repo, number)): Path<(i64, i64)>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    admin.reviewer.memories.forget(repo, &[number]).await?;
    tracing::info!(repo, number, "merged change forgotten");
    Ok(done(&spot.page(""), Done::Forgotten))
}

fn read_own(fields: &Fields) -> OwnForm {
    let kind = match fields.one("kind").as_str() {
        "background" => OwnKind::Background,
        _ => OwnKind::Rule,
    };
    OwnForm {
        seen: fields.one("seen"),
        kind,
        title: fields.one("name"),
        text: fields.one("text"),
        reason: fields.one("reason"),
        bad_example: fields.one("bad_example"),
        good_example: fields.one("good_example"),
        repos: fields.picked("repos"),
        patterns: fields.picked("folders"),
        refusal: None,
        theirs: None,
    }
}

async fn add_own(
    State(admin): State<Admin>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    admin
        .add_knowledge(Chosen::New, spot, &Fields(fields))
        .await
}

fn own_page(id: i64, spot: Spot, draft: &KnowledgeDraft) -> String {
    Chosen::Own(id).page(spot.with(draft.repos()))
}

async fn save_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let mut form = read_own(&Fields(fields));
    let stored = admin.knowledge.own_entry(id).await?;
    let refusal = match admin.knowledge_draft(&form, stored.as_ref()).await? {
        Err(reason) => Refusal::Invalid(reason),
        Ok(draft) => match admin.knowledge.save_own(id, &form.seen, &draft).await? {
            Ok(()) => {
                tracing::info!(id, "knowledge changed");
                return Ok(saved(&own_page(id, spot, &draft), Done::Saved));
            }
            Err(reason) => Refusal::Refused(ENTRY, reason),
        },
    };
    let stored = admin.knowledge.own_entry(id).await?;
    let (chosen, refusal) = match &stored {
        Some(_) => (Chosen::Own(id), refusal),
        // An entry that is gone can still be saved as a new one.
        None => (Chosen::New, Refusal::Refused(ENTRY, Refused::Gone)),
    };
    if let Some(stored) = stored.filter(|_| refusal == Refusal::Refused(ENTRY, Refused::Changed)) {
        // Saving again is a decision, now that the other text can be seen.
        form.seen = stored.state();
        form.theirs = Some(stored.whole_text());
    }
    form.refusal = Some(refusal);
    let view = View {
        chosen: Some(chosen),
        form: Some(form),
        ..View::default()
    };
    Ok(refused(admin.knowledge_page(spot, view).await?))
}

async fn switch_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let is_on = form.is_on();
    let result = admin.knowledge.switch_own(id, is_on).await?;
    if is_on
        && result.is_ok()
        && let Some(own) = admin.knowledge.own_entry(id).await?
    {
        admin.knowledge.keep(&[own.key()]).await?;
    }
    tracing::info!(id, is_on, ?result, "knowledge switched");
    Ok(form.answer(result))
}

async fn delete_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    admin.knowledge.delete_own(id).await?;
    tracing::info!(id, "knowledge deleted");
    Ok(done(&spot.page(""), Done::Deleted))
}

/// What the page shows besides the list.
#[derive(Default)]
pub(super) struct View {
    /// Missing for the first entry of the list.
    pub chosen: Option<Chosen>,
    /// Missing to show what is stored.
    pub form: Option<OwnForm>,
    pub guide_form: Option<GuideForm>,
    pub asks_delete: bool,
    pub asks_search: bool,
    pub has_conflict: bool,
    pub told: Told,
}

impl Admin {
    /// Queues a reading for the limit that is set.
    async fn request(&self, form: RepoForm, kind: ReadingKind) -> Result<Response, PageError> {
        let RepoForm { repo, place } = form;
        let limit_usd = self.settings.load().await?.reading_usd;
        if !self.knowledge.request(repo, kind, limit_usd).await? {
            return Ok(StatusCode::NOT_FOUND.into_response());
        }
        Ok(back_to(place, Show::All, None))
    }

    async fn search_question(&self, repo: &KnownRepo, spot: Spot) -> Result<Question, PageError> {
        let settings = self.settings.load_for(repo.repo_id).await?;
        let providers = self.providers.list().await?;
        let steps = ReadingKind::Unwritten.steps().iter();
        // The first model answers, unless its provider is down.
        let prices = steps.zip(&USUAL_UNWRITTEN).map(|(step, usual)| {
            let first = settings
                .gateways(*step, &providers)
                .ok()?
                .into_iter()
                .next();
            Some(first?.price?.cost_of(usual))
        });
        let usual_usd = prices.sum::<Option<f64>>();
        Ok(ask_search(repo, spot, usual_usd, settings.reading_usd))
    }

    /// Adds an entry from the form of a new one or of a suggestion.
    async fn add_knowledge(
        &self,
        from: Chosen,
        spot: Spot,
        fields: &Fields,
    ) -> Result<Response, PageError> {
        let mut form = read_own(fields);
        let refusal = match self.knowledge_draft(&form, None).await? {
            Err(reason) => Refusal::Invalid(reason),
            Ok(draft) => match self.knowledge.add_own(&draft).await? {
                Ok((id, is_on)) => {
                    match from {
                        Chosen::Suggested(id) => self.lessons.settle(id).await?,
                        Chosen::Unwritten(id) => self.knowledge.settle_suggested(id).await?,
                        _ => {}
                    }
                    tracing::info!(id, is_on, "knowledge added");
                    let told = if is_on {
                        Done::KnowledgeAdded
                    } else {
                        Done::KnowledgeAddedOff
                    };
                    return Ok(saved(&own_page(id, spot, &draft), told));
                }
                Err(reason) => Refusal::Refused(ENTRY, reason),
            },
        };
        form.refusal = Some(refusal);
        let view = View {
            chosen: Some(from),
            form: Some(form),
            ..View::default()
        };
        Ok(refused(self.knowledge_page(spot, view).await?))
    }

    async fn knowledge_draft(
        &self,
        form: &OwnForm,
        stored: Option<&OwnKnowledge>,
    ) -> Result<Result<KnowledgeDraft, Invalid>, PageError> {
        let known = self.knowledge.repos().await?;
        let before = stored.map_or_else(ChosenRepos::default, |own| own.repos.0.clone());
        let repos = ChosenRepos::read(&form.repos, &known, &before);
        Ok(repos.and_then(|repos| {
            KnowledgeDraft::read(
                form.kind,
                &form.title,
                &form.text,
                [&form.reason, &form.bad_example, &form.good_example],
                repos,
                &form.patterns,
            )
        }))
    }

    async fn entries(&self, repos: &Repos) -> Result<Entries, PageError> {
        let own = self.knowledge.own_entries(repos.place.repo).await?;
        let mut suggestions = self.lessons.suggestions().await?;
        let mut unwritten = self.knowledge.suggested_rules().await?;
        let Settings {
            packs,
            pack_rules_off,
            ..
        } = self.settings.load().await?;
        let numbers = self.knowledge.numbers().await?;
        let (merged, merged_count) = self.reviewer.memories.entries(repos.place.repo).await?;
        if let Some(repo) = repos.place.repo {
            suggestions.retain(|suggestion| suggestion.repo_id == repo);
            unwritten.retain(|own| own.repo_id == repo);
        }
        // With only one repository, there is nothing to choose.
        let only = match &repos.known[..] {
            [only] => Some(only.repo_id),
            _ => None,
        };
        let Some(repo) = repos.place.repo.or(only) else {
            let rejected = numbers.iter();
            let rejected = rejected.filter(|(_, numbers)| numbers.is_mostly_rejected());
            let rejected = rejected.map(|(key, _)| key);
            return Ok(Entries {
                rejected_elsewhere: self.knowledge.used_by_repo(rejected).await?,
                own,
                suggestions,
                unwritten,
                merged,
                merged_count,
                packs,
                pack_rules_off,
                numbers,
                questions: self.knowledge.questions().await?,
                ..Entries::default()
            });
        };
        let mut rules = self.knowledge.rules(repo).await?;
        // The most consequential ones first.
        rules.sort_by_key(|rule| (rule.paused.is_none(), rule.claim.topic));
        Ok(Entries {
            repo: Some(repo),
            questions: Vec::new(),
            rules,
            guides: self.knowledge.guides(repo).await?,
            own,
            suggestions,
            unwritten,
            merged,
            merged_count,
            packs,
            pack_rules_off,
            numbers,
            rejected_elsewhere: Vec::new(),
            readings: self.knowledge.readings(repo, ReadingKind::Written).await?,
            searches: self
                .knowledge
                .readings(repo, ReadingKind::Unwritten)
                .await?,
        })
    }

    pub(super) async fn knowledge_page(
        &self,
        spot: Spot,
        view: View,
    ) -> Result<Response, PageError> {
        let Some(repos) = self.repos_at(spot.seen()).await? else {
            return Ok(unknown_repo());
        };
        let entries = self.entries(&repos).await?;
        let mut known = repos.known.iter();
        let repo = known.find(|repo| Some(repo.repo_id) == entries.repo);
        let chosen = view.chosen.or_else(|| entries.first(spot.show));
        let on_github = self.on_github();
        let mut question = None;
        if let Some(repo) = repo.filter(|_| view.asks_search && !entries.is_reading()) {
            question = Some(self.search_question(repo, spot).await?);
        }
        let detail = match (chosen, repo) {
            (Some(Chosen::Rule(id)), Some(repo)) => {
                let rule = entries.rules.iter().position(|rule| rule.id == id);
                let Some(rule) = rule else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                let rule = entries.rules[rule].clone();
                KnowledgeDetail::Rule(Box::new(RuleDetail::new(
                    rule, repo, &entries, &on_github, spot,
                )))
            }
            (Some(Chosen::Own(id)), _) => {
                let Some(stored) = self.knowledge.own_entry(id).await? else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                question = view.asks_delete.then(|| ask_delete(&stored, spot));
                let form = view
                    .form
                    .unwrap_or_else(|| stored_form(&stored, &repos.known));
                KnowledgeDetail::Own(Box::new(OwnDetail {
                    repos: repos.clone(),
                    on_github,
                    counts: entries.numbers_of_own(&stored, spot),
                    stored: Some(stored),
                    origin: None,
                    similar: Vec::new(),
                    form,
                    place: spot,
                }))
            }
            (Some(Chosen::Merged(repo, number)), _) => {
                let Some(entry) = self.reviewer.memories.entry(repo, number).await? else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                question = view.asks_delete.then(|| ask_forgetting(&entry, spot));
                KnowledgeDetail::Merged(MergedDetail {
                    entry,
                    on_github,
                    place: spot,
                })
            }
            (Some(Chosen::Pack(key)), _) => {
                let Some(pack) = pack(key) else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                KnowledgeDetail::Pack(PackDetail {
                    pack,
                    is_on: entries.packs.contains(key),
                    off: entries.pack_rules_off.clone(),
                    numbers: entries.numbers.clone(),
                    place: spot,
                })
            }
            (Some(Chosen::PackRule(id)), _) => {
                let Some(detail) = PackRuleDetail::new(id, &entries, spot) else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                KnowledgeDetail::PackRule(detail)
            }
            (Some(Chosen::Suggested(id)), _) => {
                let mut all = entries.suggestions.iter();
                let Some(suggestion) = all.find(|suggestion| suggestion.id == id) else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                let form = view.form;
                KnowledgeDetail::Own(Box::new(OwnDetail {
                    stored: None,
                    counts: None,
                    repos: repos.clone(),
                    on_github,
                    form: form.unwrap_or_else(|| OwnForm::suggested(suggestion, &repos.known)),
                    origin: Some(Origin::Lesson(suggestion.clone())),
                    similar: self.knowledge.similar_own(&suggestion.text).await?,
                    place: spot,
                }))
            }
            (Some(Chosen::Unwritten(id)), _) => {
                let mut all = entries.unwritten.iter();
                let Some(own) = all.find(|own| own.id == id) else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                let form = view.form;
                KnowledgeDetail::Own(Box::new(OwnDetail {
                    stored: None,
                    counts: None,
                    repos: repos.clone(),
                    on_github,
                    form: form.unwrap_or_else(|| OwnForm::unwritten(own, &repos.known)),
                    origin: Some(Origin::Unwritten(own.clone())),
                    similar: self.knowledge.similar_own(&own.rule.text).await?,
                    place: spot,
                }))
            }
            (Some(Chosen::New), _) => KnowledgeDetail::Own(Box::new(OwnDetail {
                stored: None,
                counts: None,
                origin: None,
                similar: Vec::new(),
                repos: repos.clone(),
                on_github,
                form: view.form.unwrap_or_default(),
                place: spot,
            })),
            (Some(Chosen::Guide(id)), Some(repo)) => {
                let mut all = entries.guides.iter();
                let Some(guide) = all.find(|guide| guide.id == id).cloned() else {
                    return Ok(Redirect::to(&spot.page("")).into_response());
                };
                question = view
                    .asks_delete
                    .then(|| ask_removal(&guide, repo.repo_id, spot));
                let limit_usd = self.settings.load().await?.reading_usd;
                let detail =
                    GuideDetail::new(guide, repo.repo_id, &entries, on_github, spot, limit_usd);
                KnowledgeDetail::Guide(Box::new(detail))
            }
            (Some(Chosen::NewGuide), Some(repo)) => KnowledgeDetail::NewGuide(Box::new(NewGuide {
                repo: repo.clone(),
                form: view.guide_form.unwrap_or_default(),
                on_github,
                place: spot,
            })),
            (Some(Chosen::LeftOut), _) if !entries.left_out().is_empty() => {
                KnowledgeDetail::LeftOut(entries.left_out().to_vec())
            }
            _ => {
                self.nothing_chosen(!repos.known.is_empty(), &entries, spot.show)
                    .await?
            }
        };
        let groups = entries.groups(spot, chosen, &repos);
        let left_out = entries.left_out().len();
        let more = (left_out > 0).then(|| ("Files that were not read", Chosen::LeftOut.page(spot)));
        let add_guide = "Add a rule file of another repository";
        let add_guide = repo.map(|_| (add_guide, Chosen::NewGuide.page(spot)));
        let prompts = PromptSpot {
            repo: spot.repo,
            show: PromptShow::Knowledge,
        };
        let list = List {
            status: if repos.known.is_empty() {
                String::new()
            } else {
                entries.status()
            },
            filters: entries.filters(spot),
            groups,
            empty: "Nothing here.",
            more: more
                .into_iter()
                .chain(add_guide)
                .chain([("Prompts for knowledge", prompts.at(PROMPTS))])
                .collect(),
            here: chosen.map_or_else(|| spot.page(""), |chosen| chosen.page(spot)),
            ..List::default()
        };
        let conflict =
            "That rule has changed in the meantime, so nothing was saved. This is how it is now.";
        // Shows progress without a script, but never takes a page away that is being filled in.
        let is_quiet = matches!(
            &detail,
            KnowledgeDetail::Explained(_)
                | KnowledgeDetail::NoFiles
                | KnowledgeDetail::Rule(_)
                | KnowledgeDetail::Merged(_)
                | KnowledgeDetail::Pack(_)
                | KnowledgeDetail::PackRule(_)
                | KnowledgeDetail::Guide(_)
        );
        let reloads = entries.is_reading() && !entries.has_questions() && is_quiet;
        let settings = match spot.repo {
            Some(repo) => self.settings.load_for(repo).await?,
            None => self.settings.load().await?,
        };
        SetupPage {
            nav: Nav::Knowledge,
            mode: settings.mode,
            starts: self.starts(&settings).await?,
            refresh_seconds: reloads.then_some(10),
            alerts: view
                .has_conflict
                .then(|| conflict.to_owned())
                .into_iter()
                .collect(),
            stay: KNOWLEDGE.to_owned(),
            show: (spot.show != Show::All).then(|| show_value(spot.show)),
            repos,
            actions: Actions {
                repo: entries.repo,
                place: spot,
                is_reading: entries.is_reading(),
                was_read: entries.readings.complete.is_some(),
            },
            list_id: "knowledge",
            list,
            detail,
            question,
            told: view.told,
        }
        .respond()
    }

    /// Says why there is nothing to show.
    async fn nothing_chosen(
        &self,
        has_repo: bool,
        entries: &Entries,
        show: Show,
    ) -> Result<KnowledgeDetail, PageError> {
        if has_repo && show == Show::Merged {
            let text = if self.settings.load().await?.memory.is_on {
                "When a reviewed pull request is merged, what it changed appears here."
            } else {
                "Reviews can remember what merged pull requests changed. Switch it on in the settings, under Memory."
            };
            return Ok(KnowledgeDetail::Explained(Explained {
                title: "No merged changes yet",
                text: text.to_owned(),
            }));
        }
        let complete = entries.readings.complete.as_ref();
        if complete.is_some_and(|reading| reading.files.is_empty() && reading.left_out.0.is_empty())
        {
            return Ok(KnowledgeDetail::NoFiles);
        }
        let limit = dollars(self.settings.load().await?.reading_usd);
        let (title, text) = if !has_repo {
            (
                "No repositories yet",
                "Install the GitHub App on a repository. It appears here within an hour, or right after a restart of the server.".to_owned(),
            )
        } else if entries.repo.is_none() {
            (
                "Nothing here for all repositories",
                "Here is what reviews know about your code: the rules from the files of a repository, and what you add yourself. Choose a repository above to read its rules, or press \"Add knowledge\".".to_owned(),
            )
        } else if complete.is_none() && !entries.is_reading() {
            (
                "The rules of this repository have not been read",
                format!(
                    "Reading finds the rules in files like AGENTS.md, CLAUDE.md and CONTRIBUTING.md and compares each one with the code. You then decide which ones reviews use. One reading costs at most {limit}."
                ),
            )
        } else if entries.searches.is_running() {
            (
                "Looking for unwritten rules",
                "Rules that the code clearly follows appear in the list.".to_owned(),
            )
        } else if entries.is_reading() {
            (
                "Reading the rules",
                "What is found appears in the list.".to_owned(),
            )
        } else {
            (
                "Nothing left to clear up",
                "Reviews use only confirmed rules and what you added.".to_owned(),
            )
        };
        Ok(KnowledgeDetail::Explained(Explained { title, text }))
    }
}

fn stored_form(stored: &OwnKnowledge, known: &[KnownRepo]) -> OwnForm {
    let rationale = stored.rationale();
    OwnForm {
        seen: stored.state(),
        reason: rationale.reason.unwrap_or_default(),
        bad_example: rationale.bad_example.unwrap_or_default(),
        good_example: rationale.good_example.unwrap_or_default(),
        kind: stored.kind,
        title: stored.title.clone(),
        text: stored.text.clone(),
        repos: stored.repos.names(known),
        patterns: stored.patterns.clone(),
        refusal: None,
        theirs: None,
    }
}
