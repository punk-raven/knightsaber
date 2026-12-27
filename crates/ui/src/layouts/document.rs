use proa::shared::text::StaticRaw;
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::assets::{
    Asset, CHAKRA_PETCH, FAVICON, FAVICON_16, FAVICON_32, INTER, LOOK_CSS, PARTS_JS, PROA_CSS,
    PROA_JS, THEME_JS, TOUCH_ICON, WEB_MANIFEST,
};
use crate::icons::LOGO;

/// A whole HTML document.
#[derive(Debug)]
pub struct Document<C> {
    pub title: &'static str,
    /// Loads the page again after this many seconds, also without a script.
    pub refresh_seconds: Option<u8>,
    /// The behavior of this server's own pages.
    pub script: &'static Asset,
    pub content: C,
}

impl<C: WebRenderSync> Document<C> {
    pub fn into_html(self) -> Result<String, WriteError> {
        let mut cx = WebContext::new();
        self.render(&mut cx)?;
        Ok(cx.into_output().into_string())
    }
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Document<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let refresh = self.refresh_seconds.map(|seconds| seconds.to_string());
        html_sync! {
            <!DOCTYPE html>
            <html lang="en">
                <head>
                    <meta charset="utf-8" />
                    <meta name="viewport" content="width=device-width, initial-scale=1" />
                    <meta name="color-scheme" content="light dark" />
                    <title>{self.title} " - Knightsaber"</title>
                    <link rel="icon" href={FAVICON.url()} sizes="48x48" />
                    <link rel="icon" href={FAVICON_32.url()} type="image/png" sizes="32x32" />
                    <link rel="icon" href={FAVICON_16.url()} type="image/png" sizes="16x16" />
                    <link rel="apple-touch-icon" href={TOUCH_ICON.url()} />
                    <link rel="manifest" href={WEB_MANIFEST.url()} />
                    <link rel="preload" href={INTER.path()} as="font" type="font/woff2" crossorigin />
                    <link rel="preload" href={CHAKRA_PETCH.path()} as="font" type="font/woff2" crossorigin />
                    // Not deferred: a chosen look has to be known before anything is drawn.
                    <script src={THEME_JS.url()}></script>
                    <link rel="stylesheet" href={PROA_CSS.url()} />
                    <link rel="stylesheet" href={LOOK_CSS.url()} />
                    <script src={PROA_JS.url()} defer></script>
                    <script src={PARTS_JS.url()} defer></script>
                    <script src={self.script.url()} defer></script>
                    {if let Some(seconds) = refresh.as_deref() {
                        html_sync! {
                            <meta http-equiv="refresh" content={seconds} />
                        }.render(cx)?;
                    }}
                </head>
                <body>{self.content}</body>
            </html>
        }
        .render(cx)
    }
}

/// The logo and the name.
#[derive(Debug, Clone, Copy)]
pub struct Brand;

impl<L: DataLoader> WebRenderSync<L> for Brand {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <span class="pb-brand">{StaticRaw(LOGO)} "Knightsaber"</span>
        }
        .render(cx)
    }
}
