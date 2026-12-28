//! How a change compares with the issues that it closes, as the page of a review shows it.

use knightsaber_ui::parts::CodeText;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::on_github::OnGitHub;
use super::words;
use crate::tickets::{self, TicketCheck};

pub(super) struct TicketBox<'a> {
    pub check: &'a TicketCheck,
    pub repo: &'a str,
    pub on_github: &'a OnGitHub,
}

impl<L: DataLoader> WebRenderSync<L> for TicketBox<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            check,
            repo,
            on_github,
        } = self;
        if let Some(problem) = &check.problem {
            return html_sync! {
                <section class="rv-box">
                    <h2>"Ticket"</h2>
                    <p class="rv-text">"Not compared with the change, because " {problem.as_str()} "."</p>
                </section>
            }
            .render(cx);
        }
        for ticket in &check.tickets {
            let title = words::name(&ticket.title);
            let url = on_github.issue(repo, ticket.number);
            html_sync! {
                <section class="rv-box">
                    <h2>{tickets::headline(ticket)}</h2>
                    <a class="rv-back" href={url} rel="noreferrer">{&*title}</a>
                    <ul>
                        {for requirement in &ticket.requirements {
                            let text = words::prose(&requirement.text);
                            let reason = words::prose(&requirement.reason);
                            let place = tickets::place(requirement);
                            let place = place.as_deref().map(words::name);
                            html_sync! {
                                <li>
                                    <b>{tickets::standing(requirement.standing)}</b> " · "
                                    {CodeText(&text)}
                                    {place.as_ref().map(|place| html_sync! {
                                        " " <code class="pb-code">{&**place}</code>
                                    })}
                                    {(!reason.is_empty()).then(|| html_sync! {
                                        <br /> {CodeText(&reason)}
                                    })}
                                </li>
                            }.render(cx)?;
                        }}
                    </ul>
                </section>
            }
            .render(cx)?;
        }
        Ok(())
    }
}
