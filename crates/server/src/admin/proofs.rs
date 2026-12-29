//! The proofs that an admin wrote, what came of all proofs, their recordings, and the previews that GitHub shows.

use std::fmt;
use std::ops::Range;

use axum::Router;
use axum::extract::{DefaultBodyLimit, Form, Path, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_RANGE, CONTENT_SECURITY_POLICY, CONTENT_TYPE, RANGE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use serde::Deserialize;

use super::agent_setup::{
    Fields, PROMPTS, PROOFS, Place, RESULTS, Repos, Shown, SwitchForm, refused, saved, unknown_repo,
};
use super::notice::{Done, Refusal};
use super::pages::agent_setup::{Explained, NewButton, SetupPage};
use super::pages::columns::{Filter, Group, List, Question, Told};
use super::pages::prompts::{Show, Spot as PromptSpot};
use super::pages::proofs::{
    self as page, LastRun, OwnDetail, OwnForm, ProofDetail, ProofPage, ResultDetail,
};
use super::pages::{Nav, Page};
use super::proof_setup::SETUP;
use super::settings::done;
use super::{Admin, MAX_LIST_BYTES, PageError};
use crate::draft::{Invalid, Refused};
use crate::proofs::{PROOF, Proof, ProofDraft, ProofField, ProofRow, ProofStore, StoredOwn};
use crate::repos::ChosenRepos;
use crate::settings::{Mode, SettingsStore};

const RECENT_PROOFS: i64 = 50;
/// The most that one answer holds. A browser asks for the rest of a video by itself.
const MAX_PART_BYTES: i32 = 4 << 20;

pub(super) fn routes() -> Router<Admin> {
    let forms = Router::new()
        .route("/agent-setup/proofs/new", get(show_new).post(add_own))
        .route("/agent-setup/proofs/own/{id}", get(show_own).post(save_own))
        .layer(DefaultBodyLimit::max(MAX_LIST_BYTES));
    Router::new()
        .route(PROOFS, get(list))
        .route("/agent-setup/proofs/own/{id}/switch", post(switch_own))
        .route(
            "/agent-setup/proofs/own/{id}/delete",
            get(ask_delete_own).post(delete_own),
        )
        .route(RESULTS, get(results))
        .route("/agent-setup/proofs/results/{id}", get(show_result))
        .route("/agent-setup/proofs/results/{id}/full", get(show))
        // Comments on GitHub show pictures and link to them under this address.
        .route("/proofs/{id}/files/{name}", get(file))
        .merge(super::proof_setup::routes())
        .merge(forms)
}

async fn list(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let told = shown.told(PROOF);
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    let own = admin.proofs.own_proofs(place.repo).await?;
    let Some(first) = own.first() else {
        let explained = Explained {
            title: "No own proofs yet",
            text: "Here you write down what has to work every time. Press \"New proof\", say what a person would do in the app and what must happen, and it is tried with every proof of a matching pull request.".to_owned(),
        };
        let detail = ProofDetail::Explained(explained);
        let shown = Listed::Own { own, current: None };
        return admin.proofs_page(shown, detail, repos, None, told).await;
    };
    let current = first.id;
    let detail = admin.own_detail(first.clone(), None, &repos).await?;
    let shown = Listed::Own {
        own,
        current: Some(current),
    };
    admin.proofs_page(shown, detail, repos, None, told).await
}

async fn show_new(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    let form = OwnForm {
        repos: repos.preset(),
        ..OwnForm::default()
    };
    admin.new_own(form, repos, shown.told(PROOF)).await
}

async fn show_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
    Query(shown): Query<Shown>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    let told = shown.told(PROOF);
    admin.own_view(id, repos, None, false, told).await
}

async fn ask_delete_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
) -> Result<Response, PageError> {
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    let told = Told::default();
    admin.own_view(id, repos, None, true, told).await
}

fn read_own(fields: &Fields) -> OwnForm {
    OwnForm {
        seen: fields.one("seen"),
        name: fields.one("name"),
        repos: fields.picked("repos"),
        patterns: fields.picked("folders"),
        what_to_try: fields.one("what_to_try"),
        expected: fields.one("expected"),
        ..OwnForm::default()
    }
}

impl OwnForm {
    fn refuse(&mut self, refusal: Refusal, wrong: Option<ProofField>) {
        self.refusal = Some(refusal);
        self.wrong = wrong;
    }
}

async fn add_own(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let mut form = read_own(&Fields(fields));
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    match draft(&form, &repos, &ChosenRepos::default()) {
        Err((field, reason)) => form.refuse(Refusal::Invalid(reason), Some(field)),
        Ok(draft) => match admin.proofs.add_own(&draft).await? {
            Ok(id) => {
                tracing::info!(id, "own proof added");
                let place = place.with(draft.repos());
                return Ok(saved(&place.at(&page::own_page(id)), Done::ProofAdded));
            }
            Err(reason) => form.refuse(Refusal::Refused(PROOF, reason), None),
        },
    }
    Ok(refused(admin.new_own(form, repos, Told::default()).await?))
}

async fn save_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, PageError> {
    let mut form = read_own(&Fields(fields));
    let Some(repos) = admin.repos_at(place).await? else {
        return Ok(unknown_repo());
    };
    let stored = admin.proofs.own_proof(id, None).await?;
    let before = stored.map(|own| own.repos.0).unwrap_or_default();
    match draft(&form, &repos, &before) {
        Err((field, reason)) => form.refuse(Refusal::Invalid(reason), Some(field)),
        Ok(draft) => match admin.proofs.save_own(id, &form.seen, &draft).await? {
            Ok(()) => {
                tracing::info!(id, "own proof changed");
                let place = place.with(draft.repos());
                return Ok(saved(&place.at(&page::own_page(id)), Done::Saved));
            }
            Err(reason) => form.refuse(Refusal::Refused(PROOF, reason), None),
        },
    }
    let Some(stored) = admin.proofs.own_proof(id, None).await? else {
        // One that is gone can still be saved as a new one.
        form.refuse(Refusal::Refused(PROOF, Refused::Gone), None);
        return Ok(refused(admin.new_own(form, repos, Told::default()).await?));
    };
    if form.refusal == Some(Refusal::Refused(PROOF, Refused::Changed)) {
        // Saving again is a decision, now that the other texts can be seen.
        form.seen = stored.state();
        form.theirs = Some(format!("{}\n\n{}", stored.what_to_try, stored.expected));
    }
    let page = admin.own_view(id, repos, Some(form), false, Told::default());
    Ok(refused(page.await?))
}

async fn switch_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Form(form): Form<SwitchForm>,
) -> Result<Response, PageError> {
    let is_on = form.is_on();
    let result = admin.proofs.switch_own(id, is_on).await?;
    tracing::info!(id, is_on, ?result, "own proof switched");
    Ok(form.answer(result))
}

async fn delete_own(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
) -> Result<Response, PageError> {
    admin.proofs.delete_own(id).await?;
    tracing::info!(id, "own proof deleted");
    Ok(done(&place.at(PROOFS), Done::Deleted))
}

fn draft(
    form: &OwnForm,
    repos: &Repos,
    before: &ChosenRepos,
) -> Result<ProofDraft, (ProofField, Invalid)> {
    let repos = ChosenRepos::read(&form.repos, &repos.known, before);
    ProofDraft::read(
        repos.map_err(|reason| (ProofField::Repos, reason))?,
        &form.name,
        &form.patterns,
        &form.what_to_try,
        &form.expected,
    )
}

#[derive(Deserialize)]
struct ResultsQuery {
    before: Option<i64>,
}

async fn results(
    State(admin): State<Admin>,
    Query(place): Query<Place>,
    Query(ResultsQuery { before }): Query<ResultsQuery>,
) -> Result<Response, PageError> {
    let newest = admin.proofs.recent(place.repo, before, 1).await?;
    let newest = newest.first().map(|proof| proof.id);
    admin.results_page(newest, place, before).await
}

async fn show_result(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(place): Query<Place>,
    Query(ResultsQuery { before }): Query<ResultsQuery>,
) -> Result<Response, PageError> {
    admin.results_page(Some(id), place, before).await
}

/// What the list shows.
pub(super) enum Listed {
    Own {
        own: Vec<StoredOwn>,
        current: Option<i64>,
    },
    Results {
        proofs: Vec<ProofRow>,
        has_older: bool,
        before: Option<i64>,
        current: Option<i64>,
        is_running: bool,
    },
    /// The repositories that can be set up.
    Setup { current: Option<i64> },
}

impl Admin {
    /// Loads a proof that someone may look at. A stranger may have made a request that nobody
    /// has looked at yet.
    async fn seen_proof(&self, id: i64) -> Result<Option<Proof>, PageError> {
        let proof = self.proofs.get(id).await?;
        Ok(proof.filter(|proof| !proof.head_sha.is_empty()))
    }

    async fn results_page(
        &self,
        id: Option<i64>,
        place: Place,
        before: Option<i64>,
    ) -> Result<Response, PageError> {
        let Some(repos) = self.repos_at(place).await? else {
            return Ok(unknown_repo());
        };
        let mut is_running = false;
        let detail = match id {
            Some(id) => {
                let Some(proof) = self.seen_proof(id).await? else {
                    return Ok(StatusCode::NOT_FOUND.into_response());
                };
                is_running = proof.finished_at.is_none();
                let files = self.proofs.file_names(id).await?;
                ProofDetail::Result(Box::new(ResultDetail { proof, files }))
            }
            None => ProofDetail::Explained(Explained {
                title: "No results yet",
                text: "A proof tries a pull request in the real app, the old version against the new one. Someone with write access starts it with the comment /prove. It can also start by itself, see Settings > Automation.".to_owned(),
            }),
        };
        let proofs = self.proofs.recent(place.repo, before, RECENT_PROOFS + 1);
        let mut proofs = proofs.await?;
        let has_older = proofs.len() > RECENT_PROOFS as usize;
        proofs.truncate(RECENT_PROOFS as usize);
        let shown = Listed::Results {
            proofs,
            has_older,
            before,
            current: id,
            is_running,
        };
        self.proofs_page(shown, detail, repos, None, Told::default())
            .await
    }

    async fn own_detail(
        &self,
        stored: StoredOwn,
        form: Option<OwnForm>,
        repos: &Repos,
    ) -> Result<ProofDetail, PageError> {
        let last = match stored.last_proof_id {
            Some(id) => self.proofs.get(id).await?,
            None => None,
        };
        let last = match last {
            Some(proof) => Some(LastRun {
                files: self.proofs.file_names(proof.id).await?,
                proof,
            }),
            None => None,
        };
        let form = form.unwrap_or_else(|| OwnForm {
            seen: stored.state(),
            name: stored.name.clone(),
            repos: stored.repos.names(&repos.known),
            patterns: stored.patterns.clone(),
            what_to_try: stored.what_to_try.clone(),
            expected: stored.expected.clone(),
            ..OwnForm::default()
        });
        Ok(ProofDetail::Own(Box::new(OwnDetail {
            repos: repos.clone(),
            stored: Some(stored),
            form,
            last,
        })))
    }

    async fn own_view(
        &self,
        id: i64,
        repos: Repos,
        form: Option<OwnForm>,
        asks_delete: bool,
        told: Told,
    ) -> Result<Response, PageError> {
        let place = repos.place;
        let Some(stored) = self.proofs.own_proof(id, place.repo).await? else {
            return Ok(Redirect::to(&place.at(PROOFS)).into_response());
        };
        let question = asks_delete.then(|| page::ask_delete(&stored, place));
        let detail = self.own_detail(stored, form, &repos).await?;
        let shown = Listed::Own {
            own: self.proofs.own_proofs(place.repo).await?,
            current: Some(id),
        };
        self.proofs_page(shown, detail, repos, question, told).await
    }

    async fn new_own(
        &self,
        form: OwnForm,
        repos: Repos,
        told: Told,
    ) -> Result<Response, PageError> {
        let detail = ProofDetail::Own(Box::new(OwnDetail {
            stored: None,
            repos: repos.clone(),
            form,
            last: None,
        }));
        let shown = Listed::Own {
            own: self.proofs.own_proofs(repos.place.repo).await?,
            current: None,
        };
        self.proofs_page(shown, detail, repos, None, told).await
    }

    pub(super) async fn proofs_page(
        &self,
        shown: Listed,
        detail: ProofDetail,
        repos: Repos,
        question: Option<Question>,
        told: Told,
    ) -> Result<Response, PageError> {
        let place = repos.place;
        let settings = match place.repo {
            Some(repo) => self.settings.show_for(repo).await?,
            None => self.settings.load().await?,
        };
        let stay = match &shown {
            Listed::Own { .. } => PROOFS.to_owned(),
            Listed::Results { .. } => RESULTS.to_owned(),
            Listed::Setup { .. } => SETUP.to_owned(),
        };
        let own = match &shown {
            Listed::Own { own, .. } => own.len(),
            _ => self.proofs.own_proofs(place.repo).await?.len(),
        };
        let filter = |name, count, href: &str, is_current| Filter {
            name,
            count,
            href: place.at(href),
            is_current,
        };
        let filters = vec![
            filter(
                "Own proofs",
                Some(own),
                PROOFS,
                matches!(shown, Listed::Own { .. }),
            ),
            filter(
                "Results",
                Some(self.proofs.count(place.repo).await?),
                RESULTS,
                matches!(shown, Listed::Results { .. }),
            ),
            filter("Set up", None, SETUP, matches!(shown, Listed::Setup { .. })),
        ];
        let prompts = PromptSpot {
            repo: place.repo,
            show: Show::Proof,
        };
        let mut refresh_seconds = None;
        let mut list = match shown {
            Listed::Setup { current } => {
                let known = repos.known.iter();
                let known = known.filter(|repo| place.repo.is_none_or(|id| id == repo.repo_id));
                List {
                    groups: vec![Group {
                        rows: known
                            .map(|repo| page::setup_row(repo, current, place))
                            .collect(),
                        ..Group::default()
                    }],
                    empty: "The GitHub App is not installed on a repository yet.",
                    ..List::default()
                }
            }
            Listed::Own { own, current } => {
                let rows = own.iter();
                let rows = rows.map(|own| page::own_row(own, current, &repos));
                List {
                    groups: vec![Group {
                        rows: rows.collect(),
                        ..Group::default()
                    }],
                    empty: "No own proofs yet.",
                    here: place.at(&current.map_or_else(|| PROOFS.to_owned(), page::own_page)),
                    ..List::default()
                }
            }
            Listed::Results {
                proofs,
                has_older,
                before,
                current,
                is_running,
            } => {
                refresh_seconds = is_running.then_some(10);
                let older = proofs.last().filter(|_| has_older);
                let older = older
                    .map(|last| ("Older", page::with_before(place.at(RESULTS), Some(last.id))));
                let newest = before.map(|_| ("Newest", place.at(RESULTS)));
                let rows = proofs.iter();
                List {
                    groups: vec![Group {
                        rows: rows
                            .map(|proof| page::result_row(proof, current, before, place))
                            .collect(),
                        ..Group::default()
                    }],
                    empty: "No results yet.",
                    more: newest.into_iter().chain(older).collect(),
                    ..List::default()
                }
            }
        };
        list.more.push(("Prompts for proofs", prompts.at(PROMPTS)));
        SetupPage {
            nav: Nav::Proofs,
            repos,
            stay,
            show: None,
            starts: self.starts(&settings).await?,
            refresh_seconds,
            alerts: Vec::new(),
            actions: NewButton {
                href: place.at(&format!("{PROOFS}/new")),
                text: "New proof",
            },
            list_id: "proofs",
            list: List { filters, ..list },
            detail,
            question,
            told,
        }
        .respond()
    }
}

/// The moment of a recording that a link in a comment points to.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(super) struct Spot {
    #[serde(default)]
    pub item: String,
    #[serde(default)]
    pub side: String,
    #[serde(default)]
    pub t: u32,
}

async fn show(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let Some(proof) = admin.seen_proof(id).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let files = admin.proofs.file_names(id).await?;
    let is_running = proof.finished_at.is_none();
    let settings = admin.settings.load().await?;
    Page {
        nav: Nav::Proofs,
        refresh_seconds: is_running.then_some(10),
        starts: admin.starts(&settings).await?,
        content: ProofPage {
            proof,
            files,
            on_github: admin.on_github(),
            spot,
        },
    }
    .respond()
}

async fn file(
    State(admin): State<Admin>,
    Path((id, name)): Path<(i64, String)>,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    let Some(kind) = content_type(&name) else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let range = headers.get(RANGE).and_then(|range| range.to_str().ok());
    let Some((size, _)) = admin.proofs.file(id, &name, 0..0).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let part = match range.map(|range| wanted_part(range, size)) {
        None => 0..size,
        Some(Some(part)) => part,
        Some(None) => {
            let headers = [(CONTENT_RANGE, format!("bytes */{size}"))];
            return Ok((StatusCode::RANGE_NOT_SATISFIABLE, headers).into_response());
        }
    };
    let Some((_, bytes)) = admin.proofs.file(id, &name, part.clone()).await? else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let headers = [(CONTENT_TYPE, kind), (ACCEPT_RANGES, "bytes")];
    if range.is_none() {
        return Ok((headers, bytes).into_response());
    }
    let shown = format!("bytes {}-{}/{size}", part.start, part.end - 1);
    let shown = [(CONTENT_RANGE, shown)];
    Ok((StatusCode::PARTIAL_CONTENT, headers, shown, bytes).into_response())
}

/// Never taken from the runner. Everything else has no address.
fn content_type(name: &str) -> Option<&'static str> {
    let (_, kind) = name.rsplit_once('.')?;
    match kind {
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webm" => Some("video/webm"),
        _ => None,
    }
}

fn wanted_part(range: &str, size: i32) -> Option<Range<i32>> {
    let (first, last) = range.strip_prefix("bytes=")?.split_once('-')?;
    // A browser may name an end that is far behind the last byte.
    let number = |text: &str| {
        let number = text.parse::<u64>().ok()?;
        Some(i32::try_from(number).unwrap_or(i32::MAX))
    };
    let (start, end) = match (number(first), number(last)) {
        (Some(start), Some(last)) if last >= start => (start, last.min(size - 1) + 1),
        (Some(start), None) if last.is_empty() => (start, size),
        (None, Some(count)) if first.is_empty() && count > 0 => (size - count.min(size), size),
        _ => return None,
    };
    let is_inside = (0..size).contains(&start);
    is_inside.then(|| start..end.min(start.saturating_add(MAX_PART_BYTES)))
}

/// The address of a page about a proof, read from outside and written anew, so that nothing else
/// ever becomes the target of a redirect.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct ProofLink {
    id: u32,
    spot: Option<Spot>,
}

impl ProofLink {
    pub fn read(address: &str) -> Option<Self> {
        let uri: Uri = address.parse().ok()?;
        if uri.authority().is_some() {
            return None;
        }
        // The short address is in comments, and the page itself has the other one.
        let path = uri.path();
        let id = match path.strip_prefix("/agent-setup/proofs/results/") {
            Some(rest) => rest.strip_suffix("/full")?,
            None => path.strip_prefix("/proofs/")?,
        };
        let id = id.parse().ok()?;
        let spot = Query::<Spot>::try_from_uri(&uri)
            .ok()
            .map(|Query(spot)| spot);
        let is_id = |item: &str| {
            !item.is_empty() && item.len() < 10 && item.chars().all(|c| c.is_ascii_alphanumeric())
        };
        let spot = spot.filter(|spot| is_id(&spot.item) && ["old", "new"].contains(&&*spot.side));
        Some(Self { id, spot })
    }
}

impl fmt::Display for ProofLink {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "/proofs/{}", self.id)?;
        if let Some(Spot { item, side, t }) = &self.spot {
            write!(formatter, "?item={item}&side={side}&t={t}#{item}")?;
        }
        Ok(())
    }
}

/// Serves the previews to anyone who knows their address. GitHub needs that to show them.
pub(super) fn previews(proofs: ProofStore, settings: SettingsStore) -> Router {
    Router::new()
        .route("/proof-preview/{token}/{name}", get(preview))
        .with_state((proofs, settings))
}

async fn preview(
    State((proofs, settings)): State<(ProofStore, SettingsStore)>,
    Path((token, name)): Path<(String, String)>,
) -> Result<Response, PageError> {
    let missing = || Ok(StatusCode::NOT_FOUND.into_response());
    let is_token = token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !is_token || !["before.gif", "after.gif"].contains(&name.as_str()) {
        return missing();
    }
    let is_public = proofs.settings().await?.public_previews;
    if !is_public || settings.load().await?.mode != Mode::Live {
        return missing();
    }
    let Some(gif) = proofs.preview(&token, &name).await? else {
        return missing();
    };
    let headers = [
        (CONTENT_TYPE, "image/gif"),
        // GitHub keeps a copy for that long, so that not every reader waits for this server.
        (CACHE_CONTROL, "public, max-age=300"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (CONTENT_SECURITY_POLICY, "default-src 'none'; sandbox"),
    ];
    Ok((headers, gif).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_gets_the_part_it_asks_for() {
        assert_eq!(wanted_part("bytes=0-", 100), Some(0..100));
        assert_eq!(wanted_part("bytes=10-19", 100), Some(10..20));
        assert_eq!(wanted_part("bytes=90-500", 100), Some(90..100));
        assert_eq!(wanted_part("bytes=0-4294967295", 100), Some(0..100));
        assert_eq!(wanted_part("bytes=-10", 100), Some(90..100));
        assert_eq!(wanted_part("bytes=-4294967296", 100), Some(0..100));
        assert_eq!(wanted_part("bytes=0-", i32::MAX), Some(0..MAX_PART_BYTES));
        for wrong in [
            "bytes=100-",
            "bytes=5-1",
            "bytes=-0",
            "bytes=a-b",
            "items=0-1",
            "bytes=-",
        ] {
            assert_eq!(wanted_part(wrong, 100), None, "{wrong}");
        }
        assert_eq!(wanted_part("bytes=0-", 0), None);
    }

    #[test]
    fn only_a_page_about_a_proof_can_follow_the_sign_in() {
        let read = |address: &str| ProofLink::read(address).map(|link| link.to_string());
        assert_eq!(read("/proofs/12").as_deref(), Some("/proofs/12"));
        assert_eq!(
            read("/proofs/12?item=c1&side=new&t=4").as_deref(),
            Some("/proofs/12?item=c1&side=new&t=4#c1")
        );
        assert_eq!(
            read("/proofs/12?item=%22%3E&side=new").as_deref(),
            Some("/proofs/12")
        );
        assert_eq!(
            read("/agent-setup/proofs/results/12/full?item=c1&side=new&t=4").as_deref(),
            Some("/proofs/12?item=c1&side=new&t=4#c1")
        );
        for other in [
            "/agent-setup/proofs/results/12",
            "https://evil.test/proofs/1",
            "//evil.test/proofs/1",
            "/proofs/1/files/a.png",
            "/proofs/",
            "/",
            "",
            "/proofs/-1",
            "javascript:alert(1)",
        ] {
            assert_eq!(read(other), None, "{other}");
        }
    }
}
