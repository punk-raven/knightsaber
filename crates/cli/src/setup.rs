//! Opens the pull request that prepares a repository for proofs, with the access of whoever runs it.

use anyhow::{Context, Result, ensure};
use clap::Args;
use knightsaber_github::{GitHubError, Proposed, RepoClient, RepoName};
use knightsaber_proof::open_setup;
use secrecy::SecretString;
use tokio::process::Command;

#[derive(Args)]
pub struct SetupArgs {
    /// The repository on GitHub, such as acme/web.
    repo: RepoName,
    #[arg(long, env, default_value = "https://api.github.com")]
    github_api_url: String,
    /// A token that may write code, pull requests and workflows. Without one, the GitHub CLI is
    /// asked for yours.
    #[arg(long, env, hide_env_values = true)]
    github_token: Option<SecretString>,
}

/// Returns what to tell the person.
pub async fn run(args: SetupArgs) -> Result<String> {
    let token = match args.github_token {
        Some(token) => token,
        None => own_token().await?,
    };
    let repo = RepoClient::with_token(args.github_api_url, token, args.repo).await?;
    let proposed = match open_setup(&repo).await {
        Err(error @ GitHubError::Rejected { .. }) if error.is_refusal() => {
            return Err(error).context(
                "GitHub refused it. You need write access to the repository, and your token needs \
                 the scope for workflows. `gh auth refresh -s workflow` adds it",
            );
        }
        result => result?,
    };
    Ok(match proposed {
        Proposed::Opened(pull) => {
            format!(
                "Opened {}\nCheck .knightsaber/PROOF.md there before you merge it.",
                pull.url
            )
        }
        Proposed::StillOpen(pull) => {
            format!("An earlier pull request is still open: {}", pull.url)
        }
        Proposed::NothingToDo => "Everything is there and up to date.".to_owned(),
        Proposed::EmptyRepository => {
            "The repository is empty. Push a first commit, then try again.".to_owned()
        }
    })
}

async fn own_token() -> Result<SecretString> {
    const HELP: &str = "no access to GitHub. Set GITHUB_TOKEN, or sign in with `gh auth login`";
    let asked = Command::new("gh").args(["auth", "token"]).output().await;
    let output = asked.context(HELP)?;
    ensure!(output.status.success(), HELP);
    let token = String::from_utf8(output.stdout).context(HELP)?;
    ensure!(!token.trim().is_empty(), HELP);
    Ok(token.trim().into())
}
