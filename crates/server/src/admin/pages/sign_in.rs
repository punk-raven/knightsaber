use knightsaber_ui::components::{Button, ButtonType, Card, Field, FieldError, FieldLabel};
use knightsaber_ui::layouts::{Brand, Document};
use knightsaber_ui::parts::{TextField, TextKind};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::SCRIPT;
use crate::admin::proofs::ProofLink;

/// The page of the only form that works without signing in.
pub(in crate::admin) fn html(
    problem: Option<&str>,
    next: Option<&ProofLink>,
) -> Result<String, WriteError> {
    Document {
        title: "Sign in",
        refresh_seconds: None,
        script: &SCRIPT,
        content: SignIn { problem, next },
    }
    .into_html()
}

struct SignIn<'a> {
    problem: Option<&'a str>,
    next: Option<&'a ProofLink>,
}

impl<L: DataLoader> WebRenderSync<L> for SignIn<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let problem = self.problem;
        let next = self.next.map(ToString::to_string);
        html_sync! {
            <main class="pb-sign-in">
                {Card {
                    children: Some(html_sync! {
                        {Brand}
                        <h1 class="pb-heading">"Sign in"</h1>
                        <form method="post" action="/sign-in">
                            {if let Some(next) = next {
                                html_sync! { <input type="hidden" name="next" value={next} /> }
                                    .render(cx)?;
                            }}
                            {Field {
                                invalid: problem.is_some(),
                                children: Some(html_sync! {
                                    {FieldLabel {
                                        for_id: Some("password"),
                                        children: Some("Password"),
                                        ..FieldLabel::default()
                                    }}
                                    {TextField {
                                        kind: TextKind::Password,
                                        id: Some("password"),
                                        name: Some("password"),
                                        required: true,
                                        invalid: problem.is_some(),
                                        described_by: problem.map(|_| "sign-in-error"),
                                        ..TextField::default()
                                    }}
                                    <div id="sign-in-error">
                                        {problem.map(|problem| FieldError {
                                            children: Some(problem),
                                            ..FieldError::default()
                                        })}
                                    </div>
                                }),
                                ..Field::default()
                            }}
                            {Button {
                                button_type: ButtonType::Submit,
                                children: Some("Sign in"),
                                ..Button::default()
                            }}
                        </form>
                    }),
                    ..Card::default()
                }}
            </main>
        }
        .render(cx)
    }
}
