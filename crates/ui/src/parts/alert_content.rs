use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::{ALERT_DIALOG_ANATOMY, ALERT_DIALOG_RECIPE};

/// The `content` of Proa's `AlertDialog`. Use it instead of `AlertDialogContent`, which in Proa
/// 0.4.5 does not close its overlay: the dialog lands inside `aria-hidden`, and the rest of the
/// page lands inside the dialog's parents.
#[derive(Debug, Clone, Copy, Default)]
pub struct AlertContent<C = ()> {
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for AlertContent<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = ALERT_DIALOG_ANATOMY.scope();
        html_sync! {
            <div
                data-dialog-portal
                data-scope={scope}
                data-part="portal"
                data-slot="alert-dialog-portal"
            >
                <div
                    data-dialog-overlay
                    data-scope={scope}
                    data-part="overlay"
                    data-slot="alert-dialog-overlay"
                    class={ALERT_DIALOG_RECIPE.overlay}
                    aria-hidden="true"
                ></div>
                <div
                    data-dialog-content
                    data-scope={scope}
                    data-part="content"
                    data-slot="alert-dialog-content"
                    class={ALERT_DIALOG_RECIPE.content}
                    role="alertdialog"
                    aria-modal="true"
                    tabindex="-1"
                >
                    {self.children}
                </div>
            </div>
        }
        .render(cx)
    }
}
