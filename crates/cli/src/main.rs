use std::fmt::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use knightsaber::budget::{RunBudget, dollars};
use knightsaber::mcp::{self, McpArgs};
use knightsaber::models::{ModelArgs, VerifierArgs};
use knightsaber::rules::{one_line, printable};
use knightsaber::setup::{self, SetupArgs};
use knightsaber::{ReviewSettings, git, rules};
use knightsaber_core::filter::ReviewFilter;
use knightsaber_core::placement::Placement;
use knightsaber_engine::{FinderMemory, GuideGap, NotReviewed, Review, plan, review, skipped_code};
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(version, about = "Reviews pull requests")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Review a change in a local repository and print the result.
    Review(ReviewArgs),
    /// Read the written rules of a local repository and print how its code compares with them.
    Rules(RulesArgs),
    /// Look for rules that the code of a local repository keeps to although nobody wrote them down.
    Unwritten(RulesArgs),
    /// Let a coding tool ask for reviews, over the Model Context Protocol on standard input and
    /// output.
    Mcp(McpArgs),
    /// Open a pull request with the files that a repository on GitHub needs for proofs, or that are
    /// out of date there.
    SetupProofs(SetupArgs),
}

#[derive(Args)]
struct RulesArgs {
    /// What is committed there is read.
    #[arg(long, default_value = ".")]
    repo: PathBuf,
    #[command(flatten)]
    model: VerifierArgs,
    /// The most that all calls together may cost. Leaves a part when it is reached.
    #[arg(long, default_value_t = 1.0, value_parser = dollars)]
    max_usd: f64,
}

#[derive(Args)]
struct ReviewArgs {
    #[arg(long, default_value = ".")]
    repo: PathBuf,
    #[arg(long)]
    base: String,
    #[arg(long, default_value = "HEAD")]
    head: String,
    #[command(flatten)]
    models: ModelArgs,
    #[command(flatten)]
    settings: ReviewSettings,
    /// Show what would be sent, without calling a model.
    #[arg(long)]
    dry_run: bool,
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // It can quote a path or the answer of a provider.
            eprintln!("Error: {}", printable(&format!("{error:?}")));
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    match Cli::parse().command {
        Command::Review(args) => run_review(args).await,
        Command::Rules(args) => {
            let model = args.model.connect()?;
            let budget = Arc::new(RunBudget::new(args.max_usd));
            print!("{}", rules::read(&args.repo, model, budget).await?);
            Ok(())
        }
        Command::Unwritten(args) => {
            let model = args.model.connect()?;
            let found = rules::find_unwritten(&args.repo, model, args.max_usd).await?;
            print!("{found}");
            Ok(())
        }
        Command::Mcp(args) => mcp::serve(args).await,
        Command::SetupProofs(args) => {
            println!("{}", printable(&setup::run(args).await?));
            Ok(())
        }
    }
}

async fn run_review(args: ReviewArgs) -> Result<()> {
    let filter = ReviewFilter::new(&[])?;
    let pull_request = git::load(&args.repo, &args.base, &args.head, &filter, false).await?;
    if args.dry_run {
        let settings = &args.settings;
        let plan = plan(
            &pull_request.files,
            settings.batch_chars,
            settings.max_batches,
        );
        println!(
            "files={} batches={} chars={} not_reviewed={}",
            pull_request.files.len(),
            plan.batches.len(),
            plan.batches
                .iter()
                .map(|batch| batch.text.len())
                .sum::<usize>(),
            plan.not_reviewed.len()
        );
        return Ok(());
    }
    // First, because without any other file there is no review.
    for place in skipped_code(&pull_request.skipped) {
        let path = place.path.escape_debug();
        println!("Not reviewed: {path} ({})\n", place.reason);
    }
    let options = args.settings.options()?;
    let crew = args.models.connect()?;
    let result = review(&crew, &options, &pull_request, &FinderMemory::default()).await?;
    print!("{}", printable(&describe_review(&result)));
    Ok(())
}

fn describe_review(review: &Review) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "{}\n", review.summary.overview);
    for group in &review.summary.walkthrough {
        let _ = writeln!(text, "- {}: {}", group.label, group.summary);
    }
    let comments = review.findings.iter().map(|placed| (placed, ""));
    let minor = review.minor.iter().map(|placed| (placed, "minor, "));
    for (placed, note) in comments.chain(minor) {
        let finding = &placed.finding;
        let place = match placed.placement {
            Placement::Inline { .. } => "inline",
            Placement::Summary => "summary",
        };
        let _ = writeln!(
            text,
            "\n[{}, {}{}] {}:{}-{} ({note}{place})\n{}\n{}\n{}",
            finding.severity,
            finding.category,
            if placed.uncertain {
                ", not certain"
            } else {
                ""
            },
            one_line(&finding.path),
            finding.start_line,
            finding.end_line,
            finding.title,
            finding.explanation,
            finding.example
        );
    }
    for skipped in &review.not_reviewed {
        let _ = writeln!(
            text,
            "\nNot reviewed: {} ({})",
            one_line(&skipped.path),
            skipped.reason
        );
    }
    for NotReviewed { path, reason } in &review.unchecked {
        let path = one_line(path);
        let _ = writeln!(text, "\nNot compared with the code: {path} ({reason})");
    }
    for GuideGap { files, reason } in &review.guide_gaps {
        let _ = writeln!(
            text,
            "\nNot compared with the guides: {files} files ({reason})"
        );
    }
    let _ = writeln!(
        text,
        "\nfindings={} minor={} dropped={} ungrounded={} over_limit={} cost_usd={:.4} unpriced_calls={}",
        review.findings.len(),
        review.minor.len(),
        review.dropped.len(),
        review.ungrounded,
        review.over_limit(),
        review.usage.cost_usd,
        review.usage.unpriced_calls
    );
    text
}
