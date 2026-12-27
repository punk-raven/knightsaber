//! The line at the top of every page that says how a review and a proof start.

use knightsaber_ui::icons;
use knightsaber_ui::parts::{Fold, FoldLook};
use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::{counted, dollars};
use crate::admin::settings::Section;

pub(in crate::admin) const REVIEW: &str = "/review";
pub(in crate::admin) const PROVE: &str = "/prove";

const NO_MODEL: &str = "not possible, no model for it is on";

/// What the settings say about starting reviews and proofs.
#[derive(Debug, Clone, Copy)]
pub(in crate::admin) struct Starts {
    /// Whether a GitHub App is connected. Nothing can start without one.
    pub has_app: bool,
    pub is_live: bool,
    pub reviews_are_manual: bool,
    /// Whether each step that a review needs has a model that is on.
    pub can_review: bool,
    pub proofs: ProofStart,
    /// The same for a proof.
    pub can_prove: bool,
    pub proof_usd: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::admin) enum ProofStart {
    Manual,
    /// After a review, in so many repositories. Zero means all of them.
    Automatic {
        repos: usize,
    },
}

impl Starts {
    fn review(&self) -> &'static str {
        if self.reviews_are_manual {
            "comment"
        } else {
            "starts by itself, or comment"
        }
    }

    fn proof(&self) -> String {
        match self.proofs {
            ProofStart::Manual => "comment".to_owned(),
            ProofStart::Automatic { repos: 0 } => "starts after the review, or comment".to_owned(),
            ProofStart::Automatic { repos } => {
                let repos = i64::try_from(repos).unwrap_or(i64::MAX);
                let repos = counted(repos, "repository", "repositories");
                format!("starts after the review in {repos}, or comment")
            }
        }
    }
}

impl<L: DataLoader> WebRenderSync<L> for Starts {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="pb-starts" aria-label="How to start a review or a proof">
                {if !self.has_app {
                    html_sync! {
                        <p>
                            "Reviews and proofs cannot start, because no GitHub App is connected. "
                            <a class="pb-link" href={Section::GitHub.page()}>"Open GitHub"</a>
                        </p>
                    }.render(cx)?;
                } else {
                    html_sync! {
                        <p class="is-wide">
                            <b>"Review:"</b> " "
                            {if self.can_review {
                                html_sync! { {self.review()} " " {CopyCommand(REVIEW)} }.render(cx)?;
                            } else {
                                NO_MODEL.render(cx)?;
                            }}
                        </p>
                        <p class="is-wide">
                            <b>"Proof:"</b> " "
                            {if self.can_prove {
                                html_sync! { {self.proof()} " " {CopyCommand(PROVE)} }.render(cx)?;
                            } else {
                                NO_MODEL.render(cx)?;
                            }}
                        </p>
                        {(!self.is_live).then(|| html_sync! {
                            <p class="is-wide">"Silent mode, so nothing is posted"</p>
                        })}
                    }.render(cx)?;
                }}
                <a class="pb-link" href={Section::Automation.page()}>"Automation"</a>
                {self.has_app.then_some(Fold {
                    id: Some("starts-more"),
                    look: FoldLook::Button,
                    title: "How to start a review or proof",
                    children: Explained(self),
                })}
            </section>
        }
        .render(cx)
    }
}

/// Who may start them, and what is needed.
struct Explained(Starts);

impl<L: DataLoader> WebRenderSync<L> for Explained {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self(starts) = self;
        let posts = if starts.is_live {
            "The result is posted on the pull request."
        } else {
            "In Silent mode the result is only in the panel."
        };
        html_sync! {
            <dl>
                <div>
                    <dt>"Review " {CopyCommand(REVIEW)}</dt>
                    <dd>
                        {(!starts.can_review).then_some(ModelIsOff)}
                        {if starts.reviews_are_manual {
                            "Nothing is reviewed until someone asks. "
                        } else {
                            "New pull requests and pushes of people with write access are reviewed. Others wait. "
                        }}
                        "Someone with write access comments it on a line of its own, or you start one under "
                        <a class="pb-link" href="/reviews">"Reviews"</a> ". " {posts}
                    </dd>
                </div>
                <div>
                    <dt>"Proof " {CopyCommand(PROVE)}</dt>
                    <dd>
                        {(!starts.can_prove).then_some(ModelIsOff)}
                        {match starts.proofs {
                            ProofStart::Automatic { .. } if starts.reviews_are_manual => {
                                "One starts by itself after a review that someone has started. "
                            }
                            ProofStart::Automatic { .. } => {
                                "One starts by itself after the review, when code that runs has changed. "
                            }
                            ProofStart::Manual => "Nothing is tried until someone asks. ",
                        }}
                        "Someone with write access comments it, or you press \"Start a proof\" on the page of a review. The repository needs "
                        <code>".knightsaber/PROOF.md"</code>
                        " and the workflow, and forks are never tried. One proof may cost up to "
                        {dollars(starts.proof_usd)} "."
                    </dd>
                </div>
            </dl>
        }
        .render(cx)
    }
}

struct ModelIsOff;

impl<L: DataLoader> WebRenderSync<L> for ModelIsOff {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            "It needs a model that is on. Look under "
            <a class="pb-link" href={Section::Providers.page()}>"Providers"</a> ". "
        }
        .render(cx)
    }
}

/// Something to enter on GitHub, such as a comment on a pull request. Pressing it copies it.
pub(super) struct CopyCommand(pub &'static str);

impl<L: DataLoader> WebRenderSync<L> for CopyCommand {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let label = format!("Copy {}", self.0);
        html_sync! {
            <span class="pb-command">
                <code>{self.0}</code>
                <button type="button" data-copy={self.0} aria-label={label}>{StaticRaw(icons::COPY)}</button>
            </span>
        }
        .render(cx)
    }
}
