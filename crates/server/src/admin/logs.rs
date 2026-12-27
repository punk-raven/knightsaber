//! The pages that show what ran and what it took.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use super::pages::list::ListQuery;
use super::pages::logs::{LogDetail, LogsPage};
use super::pages::{Nav, Page};
use super::reviews::{LIMIT, Pairs, cut};
use super::{Admin, PageError};
use crate::calls::Work;
use crate::runs::RunFilter;
use crate::settings::Mode;

pub(super) async fn show_list(
    State(admin): State<Admin>,
    Query(pairs): Pairs,
) -> Result<Response, PageError> {
    let query = ListQuery::read(pairs);
    let mut runs = admin.runs.list(&query.filter, query.after, LIMIT).await?;
    let has_older = cut(&mut runs);
    let repos = admin.runs.repos(&RunFilter::default()).await?;
    let settings = admin.settings.load().await?;
    Page {
        nav: Nav::Logs,
        is_live: settings.mode == Mode::Live,
        refresh_seconds: None,
        starts: admin.starts(&settings).await?,
        content: LogsPage {
            totals: admin.runs.totals(&query.filter).await?,
            has_any: !repos.is_empty(),
            runs,
            has_older,
            repos,
            query,
        },
    }
    .respond()
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Review,
    Reading,
}

#[derive(Deserialize)]
pub(super) struct StepQuery {
    step: Option<i64>,
}

pub(super) async fn show_run(
    State(admin): State<Admin>,
    Path((kind, id)): Path<(Kind, i64)>,
    Query(StepQuery { step }): Query<StepQuery>,
) -> Result<Response, PageError> {
    let work = match kind {
        Kind::Review => Work::Review(id),
        Kind::Reading => Work::Reading(id),
    };
    let Some((run, calls)) = admin.runs.run(work).await? else {
        let text = "This log does not exist, or it was deleted because of its age.";
        return Ok((StatusCode::NOT_FOUND, text).into_response());
    };
    let scans = match work {
        Work::Review(id) => admin.runs.scans(id).await?,
        Work::Reading(_) => None,
    };
    let settings = admin.settings.load().await?;
    Page {
        nav: Nav::Logs,
        is_live: settings.mode == Mode::Live,
        refresh_seconds: None,
        starts: admin.starts(&settings).await?,
        content: LogDetail {
            run,
            calls,
            scans,
            picked: step,
        },
    }
    .respond()
}
