//! The pages about proofs, their recordings, and the previews that GitHub shows.

use std::fmt;
use std::ops::Range;

use axum::Router;
use axum::extract::{Form, Path, Query, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_RANGE, CONTENT_SECURITY_POLICY, CONTENT_TYPE, RANGE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use serde::Deserialize;

use super::pages::proofs::{ProofPage, ProofsPage, SettingsState};
use super::pages::{Nav, Page};
use super::{Admin, PageError};
use crate::proofs::{ProofSettings, ProofStore, RunnerChoice};
use crate::settings::{Mode, SettingsStore};

const RECENT_PROOFS: i64 = 50;
/// The most that one answer holds. A browser asks for the rest of a video by itself.
const MAX_PART_BYTES: i32 = 4 << 20;
pub(super) const LOWEST_USD: f64 = 0.1;
pub(super) const HIGHEST_USD: f64 = 100.0;

#[derive(Debug, Default, Deserialize)]
pub(super) struct ProofsQuery {
    before: Option<i64>,
    saved: Option<String>,
}

pub(super) async fn list(
    State(admin): State<Admin>,
    Query(query): Query<ProofsQuery>,
) -> Result<Response, PageError> {
    let state = if query.saved.is_some() {
        SettingsState::Saved
    } else {
        SettingsState::Unchanged
    };
    admin.proofs_page(query.before, state).await
}

#[derive(Deserialize)]
pub(super) struct ProofSettingsForm {
    runner: RunnerChoice,
    limit_usd: String,
    /// Browsers leave out a box that is not ticked.
    public_previews: Option<String>,
}

pub(super) async fn save_settings(
    State(admin): State<Admin>,
    Form(form): Form<ProofSettingsForm>,
) -> Result<Response, PageError> {
    let limit_usd = form.limit_usd.trim().parse::<f64>();
    let limit_usd = limit_usd
        .ok()
        .filter(|usd| (LOWEST_USD..=HIGHEST_USD).contains(usd));
    let Some(limit_usd) = limit_usd else {
        let page = admin.proofs_page(None, SettingsState::Refused).await?;
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, page).into_response());
    };
    let settings = ProofSettings {
        runner: form.runner,
        public_previews: form.public_previews.is_some(),
        limit_usd,
    };
    admin.proofs.save_settings(settings).await?;
    tracing::info!(?settings, "settings for proofs changed");
    Ok(Redirect::to("/proofs?saved=1").into_response())
}

impl Admin {
    async fn proofs_page(
        &self,
        before: Option<i64>,
        state: SettingsState,
    ) -> Result<Response, PageError> {
        let mut proofs = self.proofs.recent(before, RECENT_PROOFS + 1).await?;
        let has_older = proofs.len() > RECENT_PROOFS as usize;
        proofs.truncate(RECENT_PROOFS as usize);
        Page {
            nav: Nav::Proofs,
            is_live: self.settings.load().await?.mode == Mode::Live,
            refresh_seconds: None,
            content: ProofsPage {
                proofs,
                settings: self.proofs.settings().await?,
                can_be_public: self.github.look().origin().is_some(),
                state,
                has_older,
                has_newer: before.is_some(),
            },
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

pub(super) async fn show(
    State(admin): State<Admin>,
    Path(id): Path<i64>,
    Query(spot): Query<Spot>,
) -> Result<Response, PageError> {
    let Some(proof) = admin
        .proofs
        .get(id)
        .await?
        .filter(|proof| !proof.head_sha.is_empty())
    else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    let files = admin.proofs.file_names(id).await?;
    let is_running = proof.finished_at.is_none();
    Page {
        nav: Nav::Proofs,
        is_live: admin.settings.load().await?.mode == Mode::Live,
        refresh_seconds: is_running.then_some(10),
        content: ProofPage { proof, files, spot },
    }
    .respond()
}

pub(super) async fn file(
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
    let (start, end) = match (first.parse::<i32>(), last.parse::<i32>()) {
        (Ok(start), Ok(last)) if last >= start => (start, last.min(size - 1) + 1),
        (Ok(start), Err(_)) if last.is_empty() => (start, size),
        (Err(_), Ok(count)) if first.is_empty() && count > 0 => (size - count.min(size), size),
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
        let id = uri.path().strip_prefix("/proofs/")?.parse().ok()?;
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
        (CACHE_CONTROL, "private, max-age=300"),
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
        assert_eq!(wanted_part("bytes=-10", 100), Some(90..100));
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
        for other in [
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
