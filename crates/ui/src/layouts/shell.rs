use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::Brand;
use crate::components::{Button, ButtonSize, ButtonType, ButtonVariant};
use crate::icons::{MOON, SUN};

#[derive(Debug, Clone, Copy)]
pub struct NavLink {
    pub href: &'static str,
    pub label: &'static str,
    pub icon: &'static str,
    pub is_current: bool,
}

/// The frame of every page for someone who is signed in.
#[derive(Debug)]
pub struct Shell<'a, S, C> {
    pub links: &'a [NavLink],
    pub is_live: bool,
    /// Where the form of the button "Sign out" is sent.
    pub sign_out: &'static str,
    /// One line above the page.
    pub strip: S,
    pub content: C,
}

impl<L: DataLoader, S: WebRenderSync<L>, C: WebRenderSync<L>> WebRenderSync<L> for Shell<'_, S, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let (mode, state) = if self.is_live {
            ("Live mode", "live")
        } else {
            ("Silent mode", "silent")
        };
        html_sync! {
            <div class="pb-shell">
                <header class="pb-topbar">
                    <a href="/">{Brand}</a>
                    <div class="pb-topbar-end">
                        <span class="pb-mode" data-mode={state}>{mode}</span>
                        {Button {
                            variant: Some(ButtonVariant::Ghost),
                            size: Some(ButtonSize::Sm),
                            class: Some("pb-theme"),
                            children: Some(ThemeLabel),
                            ..Button::default()
                        }}
                        <form method="post" action={self.sign_out}>
                            {Button {
                                button_type: ButtonType::Submit,
                                variant: Some(ButtonVariant::Ghost),
                                size: Some(ButtonSize::Sm),
                                children: Some("Sign out"),
                                ..Button::default()
                            }}
                        </form>
                    </div>
                </header>
                {self.strip}
                <div class="pb-workspace">
                    <aside class="pb-side">
                        <p>"Admin panel"</p>
                        <nav aria-label="Admin panel">
                            {for link in self.links {
                                let current = link.is_current.then_some("page");
                                html_sync! {
                                    <a href={link.href} aria-current={current}>
                                        {StaticRaw(link.icon)}
                                        {link.label}
                                    </a>
                                }.render(cx)?;
                            }}
                        </nav>
                    </aside>
                    <main class="pb-main">{self.content}</main>
                </div>
            </div>
        }
        .render(cx)
    }
}

/// What the button that switches between light and dark says.
#[derive(Debug, Default)]
struct ThemeLabel;

impl<L: DataLoader> WebRenderSync<L> for ThemeLabel {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            {StaticRaw(SUN)}
            {StaticRaw(MOON)}
            <span class="pb-sr">"Switch between light and dark"</span>
        }
        .render(cx)
    }
}
