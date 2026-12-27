//! Pages with a list on the left and what was chosen from it on the right.

use std::borrow::Cow;

use knightsaber_ui::assets::Asset;
use knightsaber_ui::components::{
    Badge, BadgeVariant, Button, ButtonColor, ButtonType, ButtonVariant,
};
use knightsaber_ui::parts::{
    ActionButton, ButtonLink, Checkbox, Overlay, SwitchButton, ValueGroup, ValueOption, ValueSelect,
};
use proa::{DataLoader, WebContext, WebRenderSync, WriteError, html_sync};

use super::provider_parts::{Note, quiet_button};
use super::settings::PageAlert;
use crate::admin::notice::{Done, Refusal};

pub(in crate::admin) static COLUMNS_CSS: Asset = Asset::new(
    "/assets/columns.css",
    "text/css",
    include_bytes!("../../../assets/columns.css"),
);

/// The frame of such a page.
pub(super) struct Columns<A, D> {
    pub title: &'static str,
    /// The buttons next to the title.
    pub actions: A,
    pub alerts: Vec<String>,
    /// Name, address, and whether it is the current one.
    pub tabs: Vec<(&'static str, String, bool)>,
    pub select: Option<RepoSelect>,
    /// Names the list, so that the script knows it again on the next page.
    pub list_id: &'static str,
    pub list: List,
    pub detail: D,
    /// A question lies above the page.
    pub is_covered: bool,
}

impl<L: DataLoader, A: WebRenderSync<L>, D: WebRenderSync<L>> WebRenderSync<L> for Columns<A, D> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            title,
            actions,
            alerts,
            tabs,
            select,
            list_id,
            list,
            detail,
            is_covered,
        } = self;
        html_sync! {
            <link rel="stylesheet" href={COLUMNS_CSS.url()} />
            <div class="tc-page" inert={is_covered}>
                <header class="tc-head">
                    <div class="tc-title">
                        <h1 class="pb-title">{title}</h1>
                        <div class="tc-actions">{actions}</div>
                    </div>
                    {if !tabs.is_empty() {
                        html_sync! {
                            <div class="tc-bar">
                                <nav class="tc-tabs" aria-label={title}>
                                    {for (name, href, is_current) in tabs {
                                        let current = is_current.then_some("page");
                                        html_sync! { <a href={href} aria-current={current}>{name}</a> }
                                            .render(cx)?;
                                    }}
                                </nav>
                                {select}
                            </div>
                        }.render(cx)?;
                    }}
                </header>
                {for text in &alerts { PageAlert { text, is_error: false }.render(cx)?; }}
                <div class="tc-columns" data-slim={list.is_menu.then_some("true")}>
                    <section class="tc-list" id="list" aria-label="List" data-list={list_id} data-swap>
                        {list}
                    </section>
                    <section class="tc-detail" id="detail" aria-label="Chosen">{detail}</section>
                </div>
            </div>
        }
        .render(cx)
    }
}

/// Chooses the repository that all tabs show.
pub(super) struct RepoSelect {
    /// Each with its number in the address, and an empty one for all of them.
    pub options: Vec<(String, String)>,
    pub current: String,
    /// The page that shows the choice.
    pub action: String,
    /// The filter that stays.
    pub show: Option<&'static str>,
}

impl<L: DataLoader> WebRenderSync<L> for RepoSelect {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            options,
            current,
            action,
            show,
        } = self;
        let options: Vec<ValueOption<'_>> = options
            .iter()
            .map(|(value, label)| ValueOption {
                value,
                label,
                disabled: false,
            })
            .collect();
        let groups = [ValueGroup {
            label: None,
            options: &options,
        }];
        html_sync! {
                   <form class="tc-choose" method="get" action={action} data-auto>
                       {ValueSelect {
                           id: Some("repo"),
                           name: Some("repo"),
                           groups: &groups,
                           value: Some(&current),
                           aria_label: Some("Repository"),
                           ..ValueSelect::default()
                       }}
                       {if let Some(show) = show {
        html_sync! { <input type="hidden" name="show" value={show} /> }.render(cx)?;
        }}
                       <div class="pb-no-script">{quiet_button("Show")}</div>
                   </form>
               }
        .render(cx)
    }
}

/// Everything in the left column.
#[derive(Default)]
pub(in crate::admin) struct List {
    pub filters: Vec<Filter>,
    /// How things stand, in a few words.
    pub status: String,
    pub groups: Vec<Group>,
    /// What stands here instead of rows.
    pub empty: &'static str,
    /// Leads to more rows.
    pub more: Vec<(&'static str, String)>,
    /// The page that a switch comes back to.
    pub here: String,
    /// Only names, and so few that they are always in sight.
    pub is_menu: bool,
}

pub(in crate::admin) struct Filter {
    pub name: &'static str,
    pub count: Option<usize>,
    pub href: String,
    pub is_current: bool,
}

#[derive(Default)]
pub(in crate::admin) struct Group {
    pub title: &'static str,
    pub rows: Vec<Row>,
    /// Decides about all ticked rows at once.
    pub bulk: Option<Bulk>,
}

pub(in crate::admin) struct Bulk {
    pub action: &'static str,
    pub repo: i64,
    pub hint: &'static str,
    /// Name, value and text of each button.
    pub buttons: &'static [(&'static str, &'static str, &'static str)],
}

#[derive(Default)]
pub(in crate::admin) struct Row {
    pub href: String,
    pub name: String,
    /// For which repositories it is, in a word or two.
    pub mark: String,
    pub about: String,
    pub tag: Option<(BadgeVariant, &'static str)>,
    pub switch: Option<RowSwitch>,
    /// The name of a box to tick, where there are any.
    pub tick: Option<String>,
    pub is_current: bool,
}

pub(in crate::admin) struct RowSwitch {
    pub action: String,
    pub is_on: bool,
    pub is_fixed: bool,
}

impl<L: DataLoader> WebRenderSync<L> for List {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            filters,
            status,
            groups,
            empty,
            more,
            here,
            is_menu,
        } = self;
        let has_rows = groups.iter().any(|group| !group.rows.is_empty());
        html_sync! {
            {if !filters.is_empty() {
                html_sync! {
                    <nav class="tc-filters" aria-label="Show">
                        {for Filter { name, count, href, is_current } in filters {
                            let current = is_current.then_some("true");
                            html_sync! {
                                <a class="pb-cut" href={href} aria-current={current}>
                                    {name}
                                    {count.map(|count| format!(" {count}"))}
                                </a>
                            }.render(cx)?;
                        }}
                    </nav>
                }.render(cx)?;
            }}
            {(!status.is_empty()).then(|| html_sync! { <p class="tc-status" role="status">{status}</p> })}
            {for group in groups { GroupRows { group, here: &here, is_menu }.render(cx)?; }}
            {(!has_rows).then(|| html_sync! { <p class="tc-status">{empty}</p> })}
            {if !more.is_empty() {
                html_sync! {
                    <p class="tc-more">
                        {for (name, href) in more {
                            html_sync! { <a class="pb-link" href={href}>{name}</a> }.render(cx)?;
                        }}
                    </p>
                }.render(cx)?;
            }}
        }
        .render(cx)
    }
}

struct GroupRows<'a> {
    group: Group,
    here: &'a str,
    is_menu: bool,
}

impl<L: DataLoader> WebRenderSync<L> for GroupRows<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            group: Group { title, rows, bulk },
            here,
            is_menu,
        } = self;
        if rows.is_empty() {
            return Ok(());
        }
        let label = (!title.is_empty()).then_some(title);
        let list = html_sync! {
            <ul class="tc-rows" aria-label={label}>
                {for row in rows { ListRow { row, here, is_menu }.render(cx)?; }}
            </ul>
        };
        html_sync! {
            {if let Some(title) = label {
                html_sync! { <h2 class="tc-group">{title}</h2> }.render(cx)?;
            }}
            {if let Some(Bulk { action, repo, hint, buttons }) = bulk {
                html_sync! {
                    <form method="post" action={action}>
                        <input type="hidden" name="repo" value={repo} />
                        <input type="hidden" name="back" value={here} />
                        {list}
                        <p class="tc-status">{hint}</p>
                        <div class="pb-answers tc-bulk">
                            {for (name, value, text) in buttons {
                                ActionButton::new(name, value, *text).render(cx)?;
                            }}
                        </div>
                    </form>
                }.render(cx)?;
            } else {
                list.render(cx)?;
            }}
        }
        .render(cx)
    }
}

struct ListRow<'a> {
    row: Row,
    here: &'a str,
    is_menu: bool,
}

impl<L: DataLoader> WebRenderSync<L> for ListRow<'_> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Row {
            href,
            name,
            mark,
            about,
            tag,
            switch,
            tick,
            is_current,
        } = self.row;
        let is_off = switch.as_ref().is_some_and(|switch| !switch.is_on);
        // On a phone a long list is above what was chosen.
        let href = if self.is_menu {
            href
        } else {
            format!("{href}#detail")
        };
        html_sync! {
            <li
                class="tc-row"
                data-current={is_current.then_some("true")}
                data-off={is_off.then_some("true")}
                data-lead={(switch.is_some() || tick.is_some()).then_some("true")}
            >
                {if let Some(RowSwitch { action, is_on, is_fixed }) = switch {
                    html_sync! {
                        <form method="post" action={action} data-inplace="parts">
                            <input type="hidden" name="back" value={self.here} />
                            {SwitchButton {
                                is_on,
                                form: None,
                                name: "switch",
                                value: if is_on { "off" } else { "on" },
                                aria_label: &name,
                                disabled: is_fixed,
                            }}
                        </form>
                    }.render(cx)?;
                } else if let Some(tick) = tick {
                    Checkbox {
                        name: &tick,
                        checked: true,
                        children: html_sync! { <span class="pb-sr">{name.as_str()}</span> },
                    }.render(cx)?;
                }}
                <a href={href} aria-current={is_current.then_some("true")} title={name.as_str()}>
                    {name.as_str()}
                </a>
                {tag.map(|(variant, text)| tag_of(variant, text))}
                {(!about.is_empty()).then(|| html_sync! {
                    <small>
                        {(!mark.is_empty()).then(|| html_sync! { <span class="tc-mark">{mark}</span> })}
                        {about}
                    </small>
                })}
            </li>
        }
        .render(cx)
    }
}

pub(super) fn tag_of(variant: BadgeVariant, text: &'static str) -> Badge<&'static str> {
    Badge {
        variant,
        children: Some(text),
        ..Badge::default()
    }
}

/// The title of what was chosen. It stays in sight.
pub(super) struct DetailHead<'a, C> {
    pub title: &'a str,
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for DetailHead<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <header class="tc-detail-head">
                <h2>{self.title}</h2>
                {self.children}
            </header>
        }
        .render(cx)
    }
}

/// A box with a small title.
pub(super) struct SmallBox<C> {
    pub title: &'static str,
    pub children: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for SmallBox<C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <section class="tc-box pb-cut">
                <h3>{self.title}</h3>
                {self.children}
            </section>
        }
        .render(cx)
    }
}

/// One line with a name, what it means, and the control for it.
pub(super) struct Setting<'a, C> {
    pub name: &'a str,
    pub about: &'a str,
    pub control: C,
}

impl<L: DataLoader, C: WebRenderSync<L>> WebRenderSync<L> for Setting<'_, C> {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        html_sync! {
            <div class="tc-setting">
                <div>
                    <b>{self.name}</b>
                    <p>{self.about}</p>
                </div>
                {self.control}
            </div>
        }
        .render(cx)
    }
}

/// A question before something is lost or costs money.
pub(in crate::admin) struct Question {
    pub title: String,
    pub text: Cow<'static, str>,
    /// Something is lost.
    pub is_danger: bool,
    /// The button that does it.
    pub button: &'static str,
    pub action: String,
    pub back: String,
    /// What else the form has to send.
    pub fields: Vec<(&'static str, String)>,
}

const QUESTION_TITLE: &str = "question-title";

impl<L: DataLoader> WebRenderSync<L> for Question {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        let Self {
            title,
            text,
            is_danger,
            button,
            action,
            back,
            fields,
        } = self;
        Overlay {
            labelled_by: QUESTION_TITLE,
            is_danger,
            children: html_sync! {
                <header class="pb-dialog-head"><h2 id={QUESTION_TITLE}>{title}</h2></header>
                <div class="pb-dialog-body"><p class="pb-lead">{&*text}</p></div>
                <form class="pb-dialog-foot" method="post" action={action}>
                    {for (name, value) in fields {
                        html_sync! { <input type="hidden" name={name} value={value} /> }.render(cx)?;
                    }}
                    <span class="pb-space"></span>
                    <span data-close>{quiet_link(&back, "Cancel")}</span>
                    {Button {
                        button_type: ButtonType::Submit,
                        color: is_danger.then_some(ButtonColor::Destructive),
                        variant: Some(ButtonVariant::Solid),
                        children: Some(button),
                        ..Button::default()
                    }}
                </form>
            },
        }
        .render(cx)
    }
}

/// What came of the last form.
#[derive(Default)]
pub(in crate::admin) struct Told {
    pub done: Option<Done>,
    pub refusal: Option<Refusal>,
}

impl<L: DataLoader> WebRenderSync<L> for Told {
    fn render(self, cx: &mut WebContext<L>) -> Result<(), WriteError> {
        Note {
            done: self.done,
            refusal: self.refusal.as_ref(),
        }
        .render(cx)
    }
}

pub(super) fn quiet_link<'a>(href: &'a str, text: &'static str) -> ButtonLink<'a, &'static str> {
    ButtonLink {
        href,
        color: Some(ButtonColor::Secondary),
        variant: Some(ButtonVariant::Outline),
        children: text,
        ..ButtonLink::default()
    }
}

pub(super) fn save_button() -> Button<&'static str> {
    Button {
        button_type: ButtonType::Submit,
        children: Some("Save"),
        ..Button::default()
    }
}
