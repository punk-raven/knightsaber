//! The markup of our own parts, also with hostile text.

use knightsaber_ui::parts::{
    ActionButton, AlertContent, ButtonLink, Checkbox, ChoiceOption, Combobox, ComboboxOption,
    EmptyState, Fold, FoldLook, FolderSearch, NumberField, PromptEditor, StatTile, TextArea,
    TextField, TraceSpan, TraceTimeline, TwoPartChoice, ValueGroup, ValueOption, ValueSelect,
};
use proa::render_to_string;

const HOSTILE: &str = r#""><script>alert('x')</script></textarea><img src=x onerror="a()">&"#;

/// Every place that takes text gets `HOSTILE`. The markup must have as many tags as with plain
/// text, so none of it became an element or an attribute.
fn assert_escaped(hostile: &str, plain: &str) {
    for tag in ["<script", "<img"] {
        assert!(!hostile.contains(tag), "{tag} got through: {hostile}");
    }
    // Outside of a tag a quote is only text.
    let quotes_in_tags = |html: &str| {
        let tags = html.split('<').filter_map(|tag| tag.split_once('>'));
        tags.map(|(tag, _)| tag.matches('"').count()).sum::<usize>()
    };
    assert_eq!(quotes_in_tags(hostile), quotes_in_tags(plain), "{hostile}");
    let tags = |html: &str| html.matches(['<', '>']).count();
    assert_eq!(tags(hostile), tags(plain), "{hostile}");
    assert!(
        hostile.contains("&lt;script&gt;") || hostile.contains("&quot;"),
        "{hostile}"
    );
}

#[test]
fn a_saved_choice_that_is_gone_stays_selected() {
    let groups = [ValueGroup {
        label: Some("OpenRouter"),
        options: &[ValueOption {
            value: "a",
            label: "A",
            disabled: false,
        }],
    }];
    let html = render_to_string(ValueSelect {
        groups: &groups,
        value: Some("retired"),
        ..ValueSelect::default()
    });
    assert_eq!(html.matches(" selected").count(), 1, "{html}");
    assert!(html.contains(r#"value="retired""#), "{html}");
    assert!(html.contains("retired (gone)"), "{html}");
    assert!(html.contains(r#"<optgroup label="OpenRouter">"#), "{html}");
}

#[test]
fn a_leading_line_break_survives_the_text_area() {
    let html = render_to_string(TextArea {
        value: "\nx",
        ..TextArea::default()
    });
    assert!(html.contains(">\n\nx</textarea>"), "{html}");
}

#[test]
fn selects_and_fields_escape() {
    let select = |text: &str| {
        render_to_string(ValueSelect {
            id: Some(text),
            name: Some(text),
            groups: &[ValueGroup {
                label: Some(text),
                options: &[ValueOption {
                    value: text,
                    label: text,
                    disabled: false,
                }],
            }],
            value: Some("gone"),
            placeholder: Some(text),
            aria_label: Some(text),
            described_by: Some(text),
            ..ValueSelect::default()
        })
    };
    assert_escaped(&select(HOSTILE), &select("x"));
    let gone = |text: &str| {
        render_to_string(ValueSelect {
            value: Some(text),
            ..ValueSelect::default()
        })
    };
    assert_escaped(&gone(HOSTILE), &gone("x"));
    let field = |text: &str| {
        render_to_string(TextField {
            id: Some(text),
            name: Some(text),
            value: Some(text),
            placeholder: Some(text),
            aria_label: Some(text),
            described_by: Some(text),
            ..TextField::default()
        })
    };
    assert_escaped(&field(HOSTILE), &field("x"));
    let area = |text: &str| {
        render_to_string(PromptEditor {
            id: text,
            name: text,
            label: text,
            value: text,
            preview_url: text,
            described_by: Some(text),
            invalid: false,
        })
    };
    assert_escaped(&area(HOSTILE), &area("x"));
    let number = |text: &str| {
        render_to_string(NumberField {
            id: text,
            name: text,
            value: text,
            unit: text,
            suffix: Some(text),
            described_by: Some(text),
            ..NumberField::default()
        })
    };
    assert_escaped(&number(HOSTILE), &number("x"));
}

#[test]
fn a_combobox_escapes_and_works_as_a_plain_dropdown() {
    let combobox = |text: &str| {
        render_to_string(Combobox {
            id: text,
            name: text,
            options: &[
                ComboboxOption {
                    value: "",
                    label: "None",
                    note: None,
                },
                ComboboxOption {
                    value: text,
                    label: text,
                    note: Some(text),
                },
            ],
            value: text,
            empty: text,
            aria_label: Some(text),
            described_by: Some(text),
            ..Combobox::default()
        })
    };
    assert_escaped(&combobox(HOSTILE), &combobox("x"));
    let plain = combobox("x");
    assert!(plain.contains(">None</option>"), "{plain}");
    assert!(plain.contains(">x - x</option>"), "{plain}");
    assert_eq!(plain.matches(" selected").count(), 1, "{plain}");
}

#[test]
fn folder_search_and_choices_escape() {
    let search = |text: &str| {
        render_to_string(FolderSearch {
            id: text,
            name: text,
            picked: &[text],
            folders: &[text],
            placeholder: text,
            described_by: Some(text),
            ..FolderSearch::default()
        })
    };
    assert_escaped(&search(HOSTILE), &search("x"));
    let choice = |text: &str| {
        render_to_string(TwoPartChoice {
            name: text,
            label: text,
            value: "none",
            options: [ChoiceOption {
                value: text,
                label: text,
                marked: true,
            }; 2],
            disabled: false,
        })
    };
    assert_escaped(&choice(HOSTILE), &choice("x"));
}

#[test]
fn surfaces_escape() {
    let empty = |text: &str| {
        render_to_string(EmptyState::<()> {
            title: text,
            description: text,
            action: None,
        })
    };
    assert_escaped(&empty(HOSTILE), &empty("x"));
    let tile = |text: &str| {
        render_to_string(StatTile {
            label: text,
            value: text,
            ..StatTile::default()
        })
    };
    assert_escaped(&tile(HOSTILE), &tile("x"));
    let timeline = |text: &str| {
        render_to_string(TraceTimeline {
            label: text,
            spans: &[TraceSpan {
                name: text,
                ..TraceSpan::default()
            }],
        })
    };
    assert_escaped(&timeline(HOSTILE), &timeline("x"));
    let link = |text: &str| {
        render_to_string(ButtonLink {
            href: text,
            aria_label: Some(text),
            children: text.to_owned(),
            ..ButtonLink::default()
        })
    };
    assert_escaped(&link(HOSTILE), &link("x"));
    let button = |text: &str| render_to_string(ActionButton::new(text, text, text.to_owned()));
    assert_escaped(&button(HOSTILE), &button("x"));
    let checkbox = |text: &str| {
        render_to_string(Checkbox {
            name: text,
            checked: true,
            children: text.to_owned(),
        })
    };
    assert_escaped(&checkbox(HOSTILE), &checkbox("x"));
    let fold = |text: &str| {
        render_to_string(Fold {
            id: Some(text),
            look: FoldLook::Box,
            title: text.to_owned(),
            children: text.to_owned(),
        })
    };
    assert_escaped(&fold(HOSTILE), &fold("x"));
}

#[test]
fn a_number_field_gives_the_browser_its_limits() {
    let html = render_to_string(NumberField {
        min: 0.5,
        max: 10_000.0,
        required: true,
        ..NumberField::default()
    });
    for part in [r#"min="0.5""#, r#"max="10000""#, " required"] {
        assert!(html.contains(part), "{part}: {html}");
    }
}

#[test]
fn a_form_sends_every_picked_folder() {
    let html = render_to_string(FolderSearch {
        name: "folders",
        picked: &["src/db/**", "src/**/*.sql"],
        folders: &["src/api/**"],
        ..FolderSearch::default()
    });
    assert!(
        html.contains(r#"name="folders" value="src/db/**""#),
        "{html}"
    );
    assert!(
        html.contains(r#"name="folders" value="src/**/*.sql""#),
        "{html}"
    );
    assert!(html.contains(r#"aria-label="Remove src/db/**""#), "{html}");
}

#[test]
fn timeline_needs_no_style_attribute() {
    let html = render_to_string(TraceTimeline {
        label: "Steps",
        spans: &[
            TraceSpan {
                name: "Find",
                start_ms: 0,
                duration_ms: 74_000,
                ..TraceSpan::default()
            },
            TraceSpan {
                name: "Sort",
                start_ms: 74_000,
                duration_ms: 26_000,
                ..TraceSpan::default()
            },
        ],
    });
    assert!(
        html.contains(r#"x="74.0%""#) && html.contains(r#"width="26.0%""#),
        "{html}"
    );
    assert!(html.contains("1 min 14 s"), "{html}");
    assert!(!html.contains("style="), "{html}");
}

#[test]
fn an_invalid_field_says_so() {
    let field = render_to_string(TextField {
        invalid: true,
        ..TextField::default()
    });
    let area = render_to_string(TextArea {
        invalid: true,
        ..TextArea::default()
    });
    for html in [field, area] {
        assert!(html.contains(r#"aria-invalid="true""#), "{html}");
    }
}

#[test]
fn an_alert_dialog_is_outside_of_its_overlay() {
    let html = render_to_string(AlertContent {
        children: "Delete?",
    });
    assert!(
        html.contains(r#"aria-hidden="true"></div><div data-dialog-content"#),
        "{html}"
    );
    assert_eq!(
        html.matches("<div").count(),
        html.matches("</div>").count(),
        "{html}"
    );
}
