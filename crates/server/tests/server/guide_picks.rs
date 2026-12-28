//! The page Guides, from a tick next to a rule to the text of a prompt.

use axum::http::StatusCode;
use axum::http::header::LOCATION;
use knightsaber_engine::knowledge::PACKS;
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::form;
use crate::knowledge::Panel;

const GUIDES: &str = "/agent-setup/guides";
const LINE: &str = "Break lines that are much longer than 99 characters.";
const NUMBER: &str = "Give a number whose meaning the code around it does not show a name";

async fn pick(panel: &Panel, url: &str, body: &str) -> (StatusCode, String) {
    let request = form(url, &panel.cookie, "same-origin", body);
    let response = panel.site.router.clone().oneshot(request).await.unwrap();
    let to = response.headers().get(LOCATION);
    let to = to.map_or("", |to| to.to_str().unwrap()).to_owned();
    (response.status(), to)
}

/// What stands in the editor of a prompt.
fn editor(html: &str) -> &str {
    let editor = html.split("name=\"text\"").nth(1).unwrap();
    editor.split("</textarea>").next().unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_page_shows_every_rule_and_what_is_on(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let (status, html) = panel.get(GUIDES).await;
    assert_eq!(status, StatusCode::OK);
    for rule in PACKS.iter().flat_map(|pack| pack.rules) {
        let field = format!("name=\"{}\"", rule.id);
        assert_eq!(html.matches(&field).count(), 1, "{}", rule.id);
    }
    assert_eq!(html.matches("Every review follows them.").count(), 10);
    assert_eq!(html.matches("Off, so no review follows them.").count(), 8);
    for source in [
        "https://github.com/uber-go/guide/blob/master/style.md",
        "https://www.sqlstyle.guide/",
        "https://google.github.io/styleguide/pyguide.html",
        "https://errorprone.info/bugpattern/EqualsHashCode",
        "https://www.shellcheck.net/wiki/SC2164",
    ] {
        assert!(html.contains(source), "{source}");
    }

    let back = format!("switch=on&back={GUIDES}");
    let to = panel.post("packs/rust-style/switch", &back).await;
    assert!(to.starts_with(GUIDES), "{to}");
    let (_, html) = panel.get(GUIDES).await;
    assert_eq!(html.matches("Every review follows them.").count(), 11);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn picked_rules_stand_in_the_chosen_prompt_and_count_once_it_is_saved(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let picked = "go-style%2Flong-line=on&readable%2Fmagic-number=on";

    let (status, page) = pick(&panel, GUIDES, &format!("{picked}&target=new")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(page.starts_with("/agent-setup/prompts/new?add="), "{page}");
    let (_, html) = panel.get(page.trim_end_matches("#detail")).await;
    let text = editor(&html);
    assert!(text.contains(LINE) && text.contains(NUMBER), "{text}");
    assert!(!text.contains("[Write here what to look for]"), "{text}");
    assert!(html.contains("data-guard=\"unsaved\"") && html.contains("They count once you save."));

    let (_, page) = pick(&panel, GUIDES, &format!("{picked}&target=find")).await;
    assert!(
        page.starts_with("/agent-setup/prompts/steps/find?add="),
        "{page}"
    );
    let (_, html) = panel.get(page.trim_end_matches("#detail")).await;
    let text = editor(&html);
    assert!(
        text.contains("You are a senior engineer") && text.contains(LINE),
        "{text}"
    );
    // Nothing is stored by looking at it.
    let (_, html) = panel.get("/agent-setup/prompts/steps/find").await;
    assert!(!editor(&html).contains(LINE) && html.contains("data-guard=\"saved\""));

    // For one repository it becomes a version of its own.
    let here = format!("{GUIDES}?repo=9");
    let (_, page) = pick(&panel, &here, &format!("{picked}&target=verify")).await;
    let version = "/agent-setup/prompts/steps/verify/version?repo=9&add=";
    assert!(page.starts_with(version), "{page}");
    let (_, html) = panel.get(page.trim_end_matches("#detail")).await;
    assert!(editor(&html).contains(LINE) && html.contains("Only for acme/web"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn nothing_to_add_and_unknown_prompts_are_refused(pool: PgPool) {
    let panel = Panel::start(pool).await;
    let picked = "go-style%2Flong-line=on";
    for body in [
        "target=new",
        "made-up%2Frule=on&target=new",
        &format!("{picked}&target=custom-77"),
        &format!("{picked}&target=sort"),
        picked,
    ] {
        let (status, _) = pick(&panel, GUIDES, body).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    let request = form(GUIDES, "", "same-origin", picked);
    let anonymous = panel.site.router.clone().oneshot(request).await.unwrap();
    assert_eq!(anonymous.headers()[LOCATION], "/sign-in");
    // An address can say anything.
    let (_, html) = panel
        .get("/agent-setup/prompts/steps/find?add=made-up,%3Cscript%3E")
        .await;
    assert!(html.contains("data-guard=\"saved\""));
}
