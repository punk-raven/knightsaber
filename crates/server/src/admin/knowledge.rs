//! The page where the admin decides which written rules reviews use.

use std::collections::HashMap;
use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Form, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;

use super::pages::knowledge::{KnowledgePage, RepoView};
use super::pages::{Nav, Page, dollars};
use super::{Admin, PageError};
use crate::knowledge::{Answer, Bulk, Reason};
use crate::settings::Mode;

#[derive(Deserialize)]
pub(super) struct PageQuery {
    repo: Option<i64>,
    /// The last answer came too late.
    conflict: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RepoForm {
    repo: i64,
}

#[derive(Deserialize)]
pub(super) struct AnswerForm {
    repo: i64,
    rule: i64,
    answer: AnswerChoice,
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

pub(super) async fn show(
    State(admin): State<Admin>,
    Query(query): Query<PageQuery>,
) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    let repos = admin.knowledge.repos().await?;
    let wanted = repos.iter().find(|repo| Some(repo.repo_id) == query.repo);
    if query.repo.is_some() && wanted.is_none() {
        let message = "This server does not know that repository.";
        return Ok((StatusCode::NOT_FOUND, message).into_response());
    }
    let current = match wanted.or(repos.first()) {
        Some(repo) => {
            let readings = admin.knowledge.readings(repo.repo_id).await?;
            let rules = admin.knowledge.rules(repo.repo_id).await?;
            Some(RepoView::new(repo, readings, rules))
        }
        None => None,
    };
    let page = KnowledgePage {
        repos,
        current,
        has_conflict: query.conflict.is_some(),
        limit: dollars(settings.reading_usd),
    };
    Page {
        nav: Nav::Knowledge,
        is_live: settings.mode == Mode::Live,
        refresh_seconds: page.reloads().then_some(10),
        content: page,
    }
    .respond()
}

pub(super) async fn read(
    State(admin): State<Admin>,
    Form(RepoForm { repo }): Form<RepoForm>,
) -> Result<Response, PageError> {
    let settings = admin.settings.load().await?;
    if !admin.knowledge.request(repo, settings.reading_usd).await? {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    Ok(back_to(repo, ""))
}

pub(super) async fn cancel(
    State(admin): State<Admin>,
    Form(RepoForm { repo }): Form<RepoForm>,
) -> Result<Response, PageError> {
    admin.knowledge.cancel(repo).await?;
    Ok(back_to(repo, ""))
}

pub(super) async fn answer(
    State(admin): State<Admin>,
    ConnectInfo(socket): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<AnswerForm>,
) -> Result<Response, PageError> {
    let by = admin.proxies.client(socket, &headers).to_string();
    admin
        .answer(form.repo, form.rule, form.answer.into(), &by)
        .await
}

/// Decides about the ticked rules of one list, or drops the one whose own button was pressed.
pub(super) async fn confirm(
    State(admin): State<Admin>,
    ConnectInfo(socket): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(fields): Form<HashMap<String, String>>,
) -> Result<Response, PageError> {
    let number = |name: &str| fields.get(name)?.parse::<i64>().ok();
    let Some(repo) = number("repo") else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    let by = admin.proxies.client(socket, &headers).to_string();
    if let Some(rule) = number("drop") {
        let drop = Answer::Drop(Reason::Unwanted);
        return admin.answer(repo, rule, drop, &by).await;
    }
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
    Ok(back_to(repo, "#questions"))
}

impl Admin {
    async fn answer(
        &self,
        repo: i64,
        rule: i64,
        answer: Answer,
        by: &str,
    ) -> Result<Response, PageError> {
        if !self.knowledge.answer(repo, rule, answer, by).await? {
            return Ok(back_to(repo, "&conflict=1"));
        }
        tracing::info!(repo, rule, ?answer, by, "a rule was decided");
        Ok(back_to(repo, "#questions"))
    }
}

fn back_to(repo: i64, rest: &str) -> Response {
    Redirect::to(&format!("/knowledge?repo={repo}{rest}")).into_response()
}
