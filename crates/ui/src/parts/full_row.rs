use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use crate::components::TABLE_ANATOMY;

/// A row of Proa's `Table` with one cell across all columns, which Proa's `TableCell` cannot be.
#[derive(Debug, Clone, Copy)]
pub struct FullRow<C> {
    pub columns: u32,
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for FullRow<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let scope = TABLE_ANATOMY.scope();
        html_sync! {
            <tr data-table-row data-full data-scope={scope} data-part="row" data-slot="table-row">
                <td
                    data-table-cell
                    data-scope={scope}
                    data-part="cell"
                    data-slot="table-cell"
                    colspan={self.columns}
                >
                    {self.children}
                </td>
            </tr>
        }
        .render(cx)
    }
}
