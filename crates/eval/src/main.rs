use std::num::NonZeroUsize;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, Parser, Subcommand};
use knightsaber::models::{ModelArgs, ModelChoice};
use knightsaber_engine::{DocChecks, ReviewOptions};
use knightsaber_eval::manifest::Manifest;
use knightsaber_eval::prices::StepPrices;
use knightsaber_eval::results::{HitId, RunDir, Settings, Verdict};
use knightsaber_eval::run::{Limits, Progress, Setup, Source, Steps, preview, run};
use knightsaber_eval::score::score;
use knightsaber_llm::Price;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    version,
    about = "Measures the reviewer on past changes with known bugs"
)]
struct Cli {
    #[arg(long, global = true, default_value = "eval/data/manifest.json")]
    manifest: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check that every commit, file and line in the manifest exists.
    Check {
        #[arg(long)]
        repo: PathBuf,
    },
    /// Review the cases. Run it again with the same folder to continue.
    Run(RunArgs),
    /// Report what a run found.
    Score {
        #[command(flatten)]
        results: ResultsArg,
        /// Lines a finding may be away from the expected ones and still be a possible hit.
        #[arg(long, default_value_t = 5)]
        near: u32,
    },
    /// Confirm or reject that a finding is the expected bug.
    Judge {
        #[command(flatten)]
        results: ResultsArg,
        /// The id that `score` prints, as case/bug/finding.
        hit: HitId,
        verdict: Verdict,
    },
}

#[derive(Args)]
struct ResultsArg {
    /// Folder of one run.
    #[arg(long, default_value = "eval/results/latest")]
    results: PathBuf,
}

#[derive(Args)]
struct RunArgs {
    #[arg(long)]
    repo: PathBuf,
    #[command(flatten)]
    models: ModelArgs,
    /// Only check and sort what the finders of these earlier runs reported, taken together.
    #[arg(long, value_name = "RESULTS")]
    found_in: Vec<PathBuf>,
    #[command(flatten)]
    results: ResultsArg,
    /// File with review instructions, as the repository owner would give them.
    #[arg(long)]
    instructions: Option<PathBuf>,
    #[arg(long, default_value = "2")]
    parallel: NonZeroUsize,
    /// Most cases to start in this call.
    #[arg(long, default_value_t = usize::MAX, hide_default_value = true)]
    max_cases: usize,
    /// Spending limit for the whole results folder.
    #[arg(long, required_unless_present = "dry_run")]
    max_usd: Option<f64>,
    /// Set aside for each model call before a case starts, and charged when its price is unknown.
    #[arg(long, default_value_t = 1.0)]
    call_usd: f64,
    /// Also show the finder who uses what a change alters.
    #[arg(long, conflicts_with = "found_in")]
    callers: bool,
    /// Also let the verifier ask for more code when a finding is unclear.
    #[arg(long)]
    lookups: bool,
    /// Also weigh all findings against the change, so that only likely fixes are reported.
    #[arg(long)]
    weigh: bool,
    /// Read no more of a large repository than the server does.
    #[arg(long)]
    as_server: bool,
    /// Show what would be sent, without calling a model.
    #[arg(long)]
    dry_run: bool,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let manifest = Manifest::load(&cli.manifest)?;
    match cli.command {
        Command::Check { repo } => {
            let problems = manifest.check(&repo).await;
            for problem in &problems {
                println!("{problem}");
            }
            ensure!(problems.is_empty(), "{} problems found", problems.len());
            println!("all {} cases are valid", manifest.cases.len());
        }
        Command::Run(args) if args.dry_run => print_preview(&manifest, &args).await?,
        Command::Run(args) => println!("{}", run_reviews(&manifest, args).await?),
        Command::Score { results, near } => {
            print!("{}", score(&manifest, &RunDir::new(results.results), near)?);
        }
        Command::Judge {
            results,
            hit,
            verdict,
        } => RunDir::new(results.results).judge(&manifest, &hit, verdict)?,
    }
    Ok(())
}

/// The cases are about bugs and not about labels, and their results have to stay comparable with
/// earlier ones.
fn options(args: &RunArgs) -> Result<ReviewOptions> {
    Ok(ReviewOptions {
        instructions: knightsaber::read_instructions(args.instructions.as_deref())?,
        shows_callers: args.callers,
        looks_up: args.lookups,
        docs: DocChecks {
            rules: false,
            comments: false,
        },
        weighs_findings: args.weigh,
        doubt_must_fix: false,
        ..ReviewOptions::default()
    })
}

async fn print_preview(manifest: &Manifest, args: &RunArgs) -> Result<()> {
    let source = Source {
        repo: &args.repo,
        as_server: args.as_server,
    };
    let previews = preview(source, manifest, &options(args)?, args.max_cases).await?;
    for preview in &previews {
        println!("{preview}");
    }
    println!(
        "cases={} calls={} code_chars={} bugs_left_out={} finder_chars={} needs_outside={} \
         outside_shown={}",
        previews.len(),
        previews.iter().map(|p| p.calls).sum::<u32>(),
        previews.iter().map(|p| p.code_chars).sum::<usize>(),
        previews.iter().map(|p| p.bugs_left_out).sum::<usize>(),
        previews.iter().map(|p| p.finder_chars).sum::<usize>(),
        previews.iter().map(|p| p.needs_outside).sum::<usize>(),
        previews.iter().map(|p| p.outside_shown).sum::<usize>()
    );
    Ok(())
}

async fn run_reviews(manifest: &Manifest, args: RunArgs) -> Result<Progress> {
    let options = options(&args)?;
    let limits = Limits {
        parallel: args.parallel,
        max_cases: args.max_cases,
        max_usd: args.max_usd.context("set --max-usd")?,
        call_usd: args.call_usd,
    };
    let source = Source {
        repo: &args.repo,
        as_server: args.as_server,
    };
    let results = RunDir::new(args.results.results);
    let settings = |finder: String, verifier: &ModelChoice, summarizer: String| Settings {
        finder,
        verifier: verifier.to_string(),
        summarizer,
        batch_chars: options.batch_chars,
        max_batches: options.max_batches,
        max_findings: options.max_findings,
        instructions: options.instructions.clone(),
        shows_callers: options.shows_callers,
        looks_up: options.looks_up,
        weighs_findings: options.weighs_findings,
        as_server: args.as_server,
    };
    let finder = only_model(&args.models.finder)?;
    let verifier = only_model(&args.models.verifier)?;
    let mut prices = StepPrices {
        finder: Price::of(&finder.model),
        verifier: Price::of(&verifier.model),
        ..StepPrices::default()
    };

    if !args.found_in.is_empty() {
        let names: Vec<_> = args
            .found_in
            .iter()
            .map(|run| run.display().to_string())
            .collect();
        let searched = format!("{}, sorted by {finder}", names.join(" + "));
        results.start(&settings(searched, verifier, "none".into()))?;
        let crew = args.models.connect_without_summary()?;
        let found_in: Vec<_> = args.found_in.into_iter().map(RunDir::new).collect();
        let steps = Steps::Recheck {
            crew: &crew,
            found_in: &found_in,
        };
        let setup = Setup { steps, prices };
        return run(source, manifest, setup, &options, limits, &results).await;
    }

    let summarizer = only_model(&args.models.summarizer)?;
    prices.summarizer = Price::of(&summarizer.model);
    results.start(&settings(
        finder.to_string(),
        verifier,
        summarizer.to_string(),
    ))?;
    let crew = args.models.connect()?;
    let steps = Steps::All(&crew);
    let setup = Setup { steps, prices };
    run(source, manifest, setup, &options, limits, &results).await
}

/// A backup would mix the results and prices of two models.
fn only_model(choices: &[ModelChoice]) -> Result<&ModelChoice> {
    match choices {
        [choice] => Ok(choice),
        _ => bail!("a measurement needs exactly one model per step"),
    }
}
