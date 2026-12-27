//! knightsaber's own parts, next to the unchanged Proa ones in `crate::components`.
//!
//! They follow Proa's documented pattern for own parts: a typed struct, a fixed anatomy of
//! `data-scope` and `data-part` names, and `WebRenderSync`. All text is borrowed, so it can come
//! from the database, and every slot escapes it.

mod action_button;
mod alert_content;
mod amount_stepper;
mod button_link;
mod checkbox;
mod code_text;
mod combobox;
mod dot;
mod empty_state;
mod fold;
mod folder_search;
mod framed_table;
mod full_row;
mod letter_tile;
mod number_field;
mod overlay;
mod prompt_editor;
mod stat_tile;
mod switch_button;
mod text_field;
mod trace_timeline;
mod two_part_choice;
mod value_select;

pub use action_button::ActionButton;
pub use alert_content::AlertContent;
pub use amount_stepper::{AmountStepper, AmountUnit};
pub use button_link::ButtonLink;
pub use checkbox::{CHECKBOX_ANATOMY, Checkbox};
pub use code_text::CodeText;
pub use combobox::{COMBOBOX_ANATOMY, Combobox, ComboboxOption};
pub use dot::Dot;
pub use empty_state::{EMPTY_STATE_ANATOMY, EmptyState};
pub use fold::{FOLD_ANATOMY, Fold, FoldLook};
pub use folder_search::{FOLDER_SEARCH_ANATOMY, FolderSearch};
pub use framed_table::{Column, FramedTable, PhoneLabel};
pub use full_row::FullRow;
pub use letter_tile::{LetterTile, TileTone};
pub use number_field::{NUMBER_FIELD_ANATOMY, NumberField};
pub use overlay::{OVERLAY_ANATOMY, Overlay};
pub use prompt_editor::{PROMPT_EDITOR_ANATOMY, PromptEditor};
pub use stat_tile::{STAT_TILE_ANATOMY, StatTile, StatTone};
pub use switch_button::SwitchButton;
pub use text_field::{TextArea, TextField, TextKind};
pub use trace_timeline::{SpanTone, TRACE_TIMELINE_ANATOMY, TraceSpan, TraceTimeline};
pub use two_part_choice::{ChoiceOption, TWO_PART_CHOICE_ANATOMY, TwoPartChoice};
pub use value_select::{ValueGroup, ValueOption, ValueSelect};

/// Written instead of a boolean attribute that must be absent when it does not apply.
const fn flag(on: bool) -> Option<&'static str> {
    if on { Some("true") } else { None }
}
