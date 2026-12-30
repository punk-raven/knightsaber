//! Reviews a pull request inside a GitHub workflow. `action.yml` starts it.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use clap::Parser;
use knightsaber::budget::{RunBudget, dollars};
use knightsaber_github::{PullRequestInfo, RepoClient, RepoName};
use knightsaber_llm::{Budget, HttpClient};
use knightsaber_scan::Coverage;
use knightsaber_server::{Limits, ReviewedOnce, hide_panic_messages, review_once};
use secrecy::{ExposeSecret, SecretString};
use tracing_subscriber::filter::LevelFilter;

use event::Event;

mod check;
mod event;
mod models;

const MAX_COVERAGE_BYTES: u64 = 50 * 1024 * 1024;

/// GitHub sets those with its name in a workflow, and `action.yml` the others.
#[derive(Debug, Parser)]
#[command(version, about = "Reviews a pull request inside a GitHub workflow")]
struct Args {
    #[arg(long, env)]
    github_event_name: String,
    #[arg(long, env)]
    github_event_path: PathBuf,
    #[arg(long, env)]
    github_repository: RepoName,
    #[arg(long, env, default_value = "https://api.github.com")]
    github_api_url: String,
    #[arg(long, env, default_value_t = 0)]
    github_run_id: i64,
    /// Reads the pull request and writes the comments.
    #[arg(long, env, hide_env_values = true)]
    github_token: SecretString,
    /// The most that all calls to models together may cost, in US dollars.
    #[arg(long, env, default_value_t = Limits::default().review_usd(), value_parser = dollars)]
    max_usd: f64,
    /// A report of a coverage tool about this version of the code.
    #[arg(long, env)]
    coverage_report: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> ExitCode {
    // Not from RUST_LOG, which a workflow can set for its own programs.
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(LevelFilter::INFO)
        .with_writer(std::io::stderr)
        .init();
    hide_panic_messages();
    match run(Args::parse()).await {
        Ok(result) => {
            println!("{result}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            // Shown on the page of the run too.
            println!(
                "::error title=knightsaber::{}",
                escaped(&format!("{error:#}"))
            );
            ExitCode::FAILURE
        }
    }
}

/// Returns a line that says what was done, or why nothing was.
async fn run(args: Args) -> Result<String> {
    let path = &args.github_event_path;
    let payload = std::fs::read(path).with_context(|| format!("could not read {path:?}"))?;
    let event = Event::read(&args.github_event_name, &payload)
        .context("the event of this run cannot be read")?;
    let number = match &event {
        Event::Ignored(why) => return Ok(nothing(why)),
        Event::Changed { number, .. } | Event::Asked { number, .. } => *number,
    };
    if args.github_token.expose_secret().trim().is_empty() {
        anyhow::bail!("the token for GitHub is empty. Check github-token in the workflow");
    }
    let url = args.github_api_url.trim_end_matches('/');
    let repo = RepoClient::with_token(url, args.github_token, args.github_repository).await?;
    let info = repo.pull_request(number).await?;
    if let Some(why) = reason_to_stop(&event, &info, &repo).await? {
        return Ok(nothing(why));
    }

    let run_id = args.github_run_id;
    // An input that is not set is empty.
    let report = args
        .coverage_report
        .filter(|path| !path.as_os_str().is_empty());
    let coverage = report.and_then(|path| match read_coverage(&path) {
        Ok(coverage) => Some(coverage),
        Err(error) => {
            // Tests that failed often leave none, and the review is worth it all the same.
            let text = escaped(&format!("{error:#}"));
            println!("::warning title=knightsaber::{text}");
            None
        }
    });
    let mut cancelled = check::Cancelled::listen()?;
    let check = check::start(&repo, &info.head_sha, run_id).await;
    let result = tokio::select! {
        result = review(&repo, number, info, run_id, args.max_usd, coverage.as_ref()) => Some(result),
        () = cancelled.wait() => None,
    };
    if let Some(check) = check {
        check::finish(&repo, check, result.as_ref()).await;
    }
    Ok(match result.context("the run was cancelled")?? {
        ReviewedOnce::Posted { findings, new } => {
            format!("Reviewed pull request #{number}. Findings: {findings}, new comments: {new}.")
        }
        ReviewedOnce::NothingToReview => {
            nothing("the pull request only changes files that are not reviewed")
        }
        ReviewedOnce::Replaced => nothing(
            "the pull request has changed in the meantime. The run for the new commit reviews it, \
             or a new comment that says /review",
        ),
        ReviewedOnce::Closed => nothing("the pull request was closed or became a draft"),
    })
}

async fn review(
    repo: &RepoClient,
    number: i64,
    info: PullRequestInfo,
    run_id: i64,
    max_usd: f64,
    coverage: Option<&Coverage>,
) -> Result<ReviewedOnce> {
    let http = HttpClient::new()?;
    let models = models::find(&http).await?;
    let spending = Arc::new(RunBudget::new(max_usd));
    let budget = Arc::clone(&spending) as Arc<dyn Budget>;
    let crew = models.crew(&http, &budget, max_usd);
    let result = Box::pin(review_once(repo, &crew, number, info, run_id, coverage)).await;
    // Also after a failure, because it was spent all the same.
    println!("The models cost ${:.2} at most.", spending.most_usd());
    result
}

fn read_coverage(path: &Path) -> Result<Coverage> {
    let size = std::fs::metadata(path)
        .with_context(|| format!("there is no coverage report at {path:?}"))?
        .len();
    ensure!(
        size <= MAX_COVERAGE_BYTES,
        "the coverage report {path:?} is over 50 MB"
    );
    let text = std::fs::read(path).with_context(|| format!("could not read {path:?}"))?;
    Coverage::read(&String::from_utf8_lossy(&text)).with_context(|| {
        format!("{path:?} is no coverage report in the format LCOV, Cobertura, JaCoCo or Go")
    })
}

fn nothing(why: &str) -> String {
    format!("Nothing was posted: {why}.")
}

/// Decides from what GitHub says now, because the event can be old.
async fn reason_to_stop(
    event: &Event,
    info: &PullRequestInfo,
    repo: &RepoClient,
) -> Result<Option<&'static str>> {
    if !info.is_open {
        return Ok(Some("the pull request is closed"));
    }
    if info.is_draft {
        return Ok(Some("the pull request is a draft"));
    }
    let author = info.author.as_ref();
    let reason = match event {
        Event::Ignored(why) => Some(*why),
        Event::Asked { by, .. } => {
            let may_ask = repo.can_write(by).await?;
            (!may_ask).then_some("only people with write access can ask for a review")
        }
        Event::Changed { head_sha, .. } if *head_sha != info.head_sha => {
            Some("there is a newer commit, which has a run of its own")
        }
        Event::Changed { .. } if author.is_some_and(|author| author.is_bot) => Some(
            "a bot opened the pull request. Someone with write access can ask for a review with a \
             comment that says /review",
        ),
        Event::Changed { .. } => {
            let is_trusted = match author {
                Some(author) => repo.can_write(&author.login).await?,
                None => false,
            };
            (!is_trusted).then_some(
                "the author has no write access. Someone who has can ask for a review with a \
                 comment that says /review",
            )
        }
    };
    Ok(reason)
}

/// Keeps a text from ending the command that a workflow reads from a line of its log.
fn escaped(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_stays_on_its_line() {
        assert_eq!(
            escaped("100%\r\n::stop-commands::x"),
            "100%25%0D%0A::stop-commands::x"
        );
    }
}
