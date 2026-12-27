//! Switching off or removing what prompts use, and what they get instead.

use axum::http::StatusCode;
use axum::http::header::LOCATION;
use knightsaber_llm::{CallStep, GatewayKind};
use knightsaber_server::{ModelChoice, Settings, StepModels};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::admin::{form, text};
use crate::agent_setup::{number, open, seen};
use crate::providers::{Panel, between, encoded};

const LIST: &str = "/settings/providers";
const MESH: &str = "/settings/mesh_api";
const ROUTER: &str = "/settings/open_router";
const ROUTER_ON: &str = "SELECT count(*) FROM providers WHERE id = 'open_router' AND is_on";
const MESH_ON: &str = "SELECT count(*) FROM providers WHERE id = 'mesh_api' AND is_on";
const FREE_ON: &str = "SELECT count(*) FROM provider_models WHERE id = 'acme/free' AND is_on";

fn models(first: (GatewayKind, &str), backup: Option<(GatewayKind, &str)>) -> StepModels {
    let choice = |(kind, model)| ModelChoice::new(kind, model).unwrap();
    StepModels::try_from((choice(first), backup.map(choice))).unwrap()
}

fn mesh(model: &str) -> StepModels {
    models((GatewayKind::MeshApi, model), None)
}

fn router(model: &str) -> StepModels {
    models((GatewayKind::OpenRouter, model), None)
}

/// Every step uses MeshAPI, and OpenRouter has two models that can take over.
async fn panel(pool: PgPool) -> Panel {
    let panel = open(pool).await;
    panel.add_open_router().await;
    panel
        .send(&format!("{ROUTER}/model"), "on=acme%2Ffree")
        .await;
    run(
        &panel,
        "INSERT INTO provider_models (provider, id, name, is_on, listed_price)
         SELECT 'mesh_api', id, name, true, jsonb_build_object('input', 1, 'output', usd)
         FROM (VALUES ('reviewer', 'Reviewer', 8), ('verifier', 'Verifier', 1),
                      ('summarizer', 'Summarizer', 1)) AS known (id, name, usd)
         ON CONFLICT (provider, id) DO UPDATE
         SET name = excluded.name, listed_price = excluded.listed_price, is_on = true",
    )
    .await;
    panel
}

async fn run(panel: &Panel, query: &'static str) {
    sqlx::raw_sql(query).execute(&panel.pool).await.unwrap();
}

async fn change(panel: &Panel, change: impl FnOnce(&mut Settings)) {
    let mut settings = panel.settings().load().await.unwrap();
    change(&mut settings);
    panel.settings().save(&settings).await.unwrap();
}

/// Presses a switch and returns the address of the dialog.
async fn asked(panel: &Panel, url: &str, body: &str) -> String {
    let question = panel.send(url, body).await;
    assert!(question.starts_with(&format!("{url}?")), "{question}");
    question
}

/// The value that a dropdown shows at first.
fn chosen(page: &str, name: &str) -> String {
    let field = between(page, &format!(r#"name="{name}""#), "</select>");
    let options = field.split("<option").skip(1);
    let chosen = options
        .filter(|option| option.split('>').next().unwrap().contains(" selected"))
        .collect::<Vec<_>>();
    assert_eq!(chosen.len(), 1, "{field}");
    between(chosen[0], r#"value=""#, "\"").to_owned()
}

/// What a dropdown offers, as people see it.
fn offered(page: &str, name: &str) -> Vec<String> {
    let field = between(page, &format!(r#"name="{name}""#), "</select>");
    let field = field.replace("<!-- -->", "");
    let options = field.split("<option").skip(1);
    options
        .map(|option| {
            let text = option.split_once('>').unwrap().1;
            text.split("</option").next().unwrap().trim().to_owned()
        })
        .collect()
}

async fn stored(panel: &Panel, query: &'static str) -> String {
    sqlx::query_scalar(query)
        .fetch_one(&panel.pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn what_nobody_uses_goes_without_a_question(pool: PgPool) {
    let panel = panel(pool).await;
    let switch = format!("{ROUTER}/switch");
    for back in ["", "&back=%2Fsettings%2Fproviders%3Fmodels%3Dopen_router"] {
        let page = if back.is_empty() {
            format!("{ROUTER}?done=saved")
        } else {
            format!("{LIST}?models=open_router&done=saved")
        };
        let off = panel.send(&switch, &format!("switch=off{back}")).await;
        assert_eq!(off, page);
        assert_eq!(number(&panel, ROUTER_ON).await, 0);
        let on = panel.send(&switch, &format!("switch=on{back}")).await;
        assert_eq!(on, page);
        assert_eq!(number(&panel, ROUTER_ON).await, 1);
    }
    let model = panel
        .send(&format!("{ROUTER}/model"), "off=acme%2Ffree&q=fr&only=on")
        .await;
    assert_eq!(model, format!("{ROUTER}?q=fr&only=on&done=saved"));
    // There is nothing to ask, so an old address of the dialog leads back.
    for url in [&switch, &format!("{ROUTER}/model?off=acme%2Fcoder")] {
        assert_eq!(panel.leads(url).await, ROUTER);
    }
    let gone = panel.send(&format!("{ROUTER}/remove"), "").await;
    assert_eq!(gone, format!("{LIST}?done=removed"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_used_provider_goes_off_after_one_press_and_everything_has_a_new_model(pool: PgPool) {
    let panel = panel(pool).await;
    // One of them is off and must not come back with a model that is gone.
    run(
        &panel,
        r#"INSERT INTO custom_prompts (name, text, models, is_on) VALUES
               ('Forms <i>', 'Look.', '[["mesh_api", "verifier"], null]', true),
               ('Asleep', 'Look.', '[["mesh_api", "verifier"], null]', false);
           INSERT INTO repo_prompts (repo_id, installation_id, step, models, is_on)
           VALUES (9, 5, 'find', '[["mesh_api", "reviewer"], ["open_router", "acme/free"]]', true)"#,
    )
    .await;
    change(&panel, |settings| {
        settings.verifier = models(
            (GatewayKind::MeshApi, "verifier"),
            Some((GatewayKind::OpenRouter, "acme/free")),
        );
    })
    .await;
    let switch = format!("{MESH}/switch");
    let back = "back=%2Fsettings%2Fproviders%3Fmodels%3Dmesh_api";
    let question = asked(&panel, &switch, &format!("switch=off&{back}")).await;
    assert_eq!(number(&panel, MESH_ON).await, 1, "asking changes nothing");

    let page = panel.page(&question).await;
    for expected in [
        "Use this model instead",
        "Find for acme/web",
        "Forms &lt;i",
        ">Custom<",
        ">Default<",
        "Free Small, because most of them have it as their backup.",
        r#"role="dialog""#,
        r#"href="/settings/providers?models=mesh_api""#,
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    let plain = page.replace("<!-- -->", "");
    assert!(plain.contains("Reviewer, first model"), "{plain}");
    assert!(!page.contains("Asleep"));
    let models = offered(&page, "replacement");
    assert_eq!(models.len(), 2, "{models:?}");
    assert!(models.iter().all(|model| model.ends_with(" - OpenRouter")));
    let common = chosen(&page, "replacement");
    assert_eq!(common, "open_router acme/free");

    let body = format!(
        "switch=off&{back}&seen={}&replacement={}&for-step-find=&for-custom-1=",
        seen(&page),
        encoded(&common)
    );
    let done = panel.send(&switch, &body).await;
    assert_eq!(done, format!("{LIST}?models=mesh_api&done=replaced"));
    assert_eq!(number(&panel, MESH_ON).await, 0);
    let settings = panel.settings().load().await.unwrap();
    for step in CallStep::ALL {
        assert_eq!(*settings.models(*step), router("acme/free"), "{step:?}");
    }
    let left = "SELECT count(*) FROM (SELECT models FROM custom_prompts
                    UNION ALL SELECT models FROM repo_prompts) AS own
                WHERE models <> '[[\"open_router\", \"acme/free\"], null]'";
    assert_eq!(number(&panel, left).await, 0);
    let after = panel.page(&done).await;
    assert!(after.contains("Switched off."), "{after}");
    assert!(!after.contains("cannot run"), "{after}");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_backup_is_replaced_or_dropped_and_never_the_same_as_the_first_model(pool: PgPool) {
    let panel = panel(pool).await;
    let with_backup = models(
        (GatewayKind::OpenRouter, "acme/coder"),
        Some((GatewayKind::MeshApi, "reviewer")),
    );
    change(&panel, |settings| {
        for step in [CallStep::Find, CallStep::Verify, CallStep::Summarize] {
            settings.share_models(step, router("acme/coder"));
        }
        for step in [CallStep::Find, CallStep::Sort, CallStep::Verify] {
            settings.models.insert(step, with_backup.clone());
        }
    })
    .await;
    let switch = format!("{MESH}/switch");
    let question = asked(&panel, &switch, "switch=off").await;
    let page = panel.page(&question).await;
    let plain = page.replace("<!-- -->", "");
    assert!(plain.contains("3 prompts use a model from MeshAPI."));
    assert!(plain.contains("Reviewer, backup") && !plain.contains("first model<"));
    // Reviewer costs 8, Coder 10 and the other one nothing.
    assert_eq!(chosen(&page, "replacement"), "open_router acme/coder");
    assert!(plain.contains("its price is closest to Reviewer."));
    assert!(offered(&page, "for-step-find").contains(&"No backup".to_owned()));
    let body = format!(
        "switch=off&seen={}&replacement=open_router+acme%2Fcoder&for-step-sort=none\
         &for-step-verify=open_router+acme%2Ffree",
        seen(&page)
    );
    panel.send(&switch, &body).await;
    let settings = panel.settings().load().await.unwrap();
    assert_eq!(*settings.models(CallStep::Find), router("acme/coder"));
    assert_eq!(*settings.models(CallStep::Sort), router("acme/coder"));
    let other = models(
        (GatewayKind::OpenRouter, "acme/coder"),
        Some((GatewayKind::OpenRouter, "acme/free")),
    );
    assert_eq!(*settings.models(CallStep::Verify), other);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_single_model_is_replaced_by_one_of_the_same_provider_too(pool: PgPool) {
    let panel = panel(pool).await;
    let switch = format!("{MESH}/model");
    let question = asked(&panel, &switch, "off=reviewer&q=rev&only=on").await;
    let page = panel.page(&question).await;
    assert!(
        page.replace("<!-- -->", "")
            .contains("Switch off Reviewer?")
    );
    assert!(page.contains("/settings/mesh_api?q=rev&amp;only=on"));
    let models = offered(&page, "replacement");
    assert_eq!(models.len(), 4, "{models:?}");
    assert!(!models.iter().any(|model| model.starts_with("Reviewer")));
    let back = encoded(&format!("{MESH}?q=rev&only=on"));
    let body = format!(
        "off=reviewer&back={back}&seen={}&replacement=mesh_api+verifier\
         &for-step-sort=open_router+acme%2Fcoder",
        seen(&page)
    );
    let done = panel.send(&switch, &body).await;
    assert_eq!(done, format!("{MESH}?q=rev&only=on&done=replaced"));
    let settings = panel.settings().load().await.unwrap();
    assert_eq!(*settings.models(CallStep::Find), mesh("verifier"));
    assert_eq!(*settings.models(CallStep::Sort), router("acme/coder"));
    assert_eq!(*settings.models(CallStep::Summarize), mesh("summarizer"));
    let off = "SELECT count(*) FROM provider_models WHERE provider = 'mesh_api' AND NOT is_on";
    assert_eq!(number(&panel, off).await, 1);
    assert_eq!(number(&panel, MESH_ON).await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_provider_is_removed_together_with_its_place_in_the_prompts(pool: PgPool) {
    let panel = panel(pool).await;
    change(&panel, |settings| {
        settings.models.insert(CallStep::Find, router("acme/coder"));
    })
    .await;
    let remove = format!("{ROUTER}/remove");
    // A form from an older page asks as well.
    asked(&panel, &remove, "").await;
    let page = panel.page(&remove).await;
    assert!(page.contains("The key is deleted."));
    assert!(page.contains(&format!(r#"href="{ROUTER}""#)));
    let body = format!("seen={}&replacement=mesh_api+verifier", seen(&page));
    let gone = panel.send(&remove, &body).await;
    assert_eq!(gone, format!("{LIST}?done=removed"));
    let settings = panel.settings().load().await.unwrap();
    assert_eq!(*settings.models(CallStep::Find), mesh("verifier"));
    let left = "SELECT count(*) FROM providers WHERE id = 'open_router'";
    assert_eq!(number(&panel, left).await, 0);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn without_a_replacement_the_dialog_warns_and_the_prompts_stay_as_they_are(pool: PgPool) {
    let panel = open(pool).await;
    let before = panel.settings().load().await.unwrap();
    let switch = format!("{MESH}/switch");
    let question = asked(&panel, &switch, "switch=off").await;
    let page = panel.page(&question).await;
    for expected in [
        "No other model can take over.",
        "19 prompts cannot run then, and a review that needs one of them fails.",
        r#"href="/settings/add""#,
        "Switch off anyway",
    ] {
        assert!(page.contains(expected), "{expected}: {page}");
    }
    assert!(!page.contains(r#"name="replacement""#));
    let body = format!("switch=off&seen={}", seen(&page));
    panel.refused(&switch, &body).await;
    assert_eq!(number(&panel, MESH_ON).await, 1);
    let done = panel.send(&switch, &format!("{body}&sure=yes")).await;
    assert_eq!(done, format!("{MESH}?done=saved"));
    assert_eq!(number(&panel, MESH_ON).await, 0);
    assert_eq!(panel.settings().load().await.unwrap(), before);

    // Being sure counts only while there is really nothing else.
    panel.send(&switch, "switch=on").await;
    panel.add_open_router().await;
    let page = panel.refused(&switch, &format!("{body}&sure=yes")).await;
    assert!(page.contains("Choose a model.") && page.contains(r#"name="replacement""#));
    assert_eq!(number(&panel, MESH_ON).await, 1);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_backup_of_a_few_prompts_is_not_proposed_for_all(pool: PgPool) {
    let panel = panel(pool).await;
    change(&panel, |settings| {
        let with_backup = models(
            (GatewayKind::MeshApi, "reviewer"),
            Some((GatewayKind::OpenRouter, "acme/free")),
        );
        settings.models.insert(CallStep::Find, with_backup);
    })
    .await;
    let switch = format!("{MESH}/switch");
    let page = panel.page(&switch).await;
    assert_eq!(chosen(&page, "replacement"), "open_router acme/coder");
    assert!(page.contains("because its price is closest to Reviewer."));

    run(
        &panel,
        "UPDATE provider_models SET listed_price = NULL WHERE provider = 'mesh_api'",
    )
    .await;
    let page = panel.page(&switch).await;
    assert_eq!(chosen(&page, "replacement"), "open_router acme/coder");
    assert!(page.contains("because of its price."));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn only_models_that_can_run_are_offered(pool: PgPool) {
    let panel = panel(pool).await;
    let question = format!("{MESH}/switch");
    for (change, undo) in [
        (
            "UPDATE provider_models SET is_refused = true WHERE id = 'acme/free'",
            "UPDATE provider_models SET is_refused = false",
        ),
        (
            "UPDATE provider_models SET is_on = false WHERE id = 'acme/free'",
            "UPDATE provider_models SET is_on = true WHERE id = 'acme/free'",
        ),
        (
            "UPDATE provider_models SET listed_price = NULL WHERE id = 'acme/free'",
            "SELECT 1",
        ),
    ] {
        run(&panel, change).await;
        let models = offered(&panel.page(&question).await, "replacement");
        assert_eq!(models.len(), 1, "{change}: {models:?}");
        run(&panel, undo).await;
    }
    for change in [
        "UPDATE providers SET problem = 'key_refused' WHERE id = 'open_router'",
        "UPDATE providers SET problem = NULL, is_on = false WHERE id = 'open_router'",
        // The stand-in does not say which models it can call without keeping data.
        r#"UPDATE providers SET is_on = true WHERE id = 'open_router';
           UPDATE settings SET data = data || '{"zero_retention": {"is_on": true}}'"#,
    ] {
        run(&panel, change).await;
        let page = panel.page(&question).await;
        assert!(page.contains("No other model can take over."), "{change}");
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_form_that_is_old_or_forged_changes_nothing(pool: PgPool) {
    let panel = panel(pool).await;
    let switch = format!("{MESH}/switch");
    let page = panel.page(&switch).await;
    let state = seen(&page);
    let before = panel.settings().load().await.unwrap();
    let gone = "This model cannot be used any more.";
    for (fields, reason) in [
        ("replacement=mesh_api+verifier", gone),
        ("replacement=open_router+acme%2Fnew", gone),
        ("replacement=open_router+anthropic%2Fclaude-x", gone),
        ("replacement=x%22%3E%3Cb%3E", gone),
        ("replacement=", "Choose a model."),
        ("sure=yes", "Choose a model."),
        (
            "replacement=open_router+acme%2Fcoder&for-step-find=mesh_api+reviewer",
            gone,
        ),
        // It would have no model at all.
        (
            "replacement=open_router+acme%2Fcoder&for-step-find=none",
            gone,
        ),
    ] {
        let body = format!("switch=off&seen={state}&{fields}");
        let page = panel.refused(&switch, &body).await;
        assert!(page.contains(reason), "{fields}: {page}");
        assert!(page.contains(r#"role="dialog""#) && !page.contains("<b>\">"));
    }
    let good = format!("switch=off&seen={state}&replacement=open_router+acme%2Ffree");
    for body in ["", "switch=x"] {
        let request = form(&switch, &panel.cookie, "same-origin", body);
        let answer = panel.router.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{body}");
    }
    let foreign = form(&switch, &panel.cookie, "cross-site", &good);
    let foreign = panel.router.clone().oneshot(foreign).await.unwrap();
    assert_eq!(foreign.status(), StatusCode::FORBIDDEN);
    let stranger = form(&switch, "", "same-origin", &good);
    let stranger = panel.router.clone().oneshot(stranger).await.unwrap();
    assert_eq!(stranger.headers()[LOCATION], "/sign-in");

    // The model went off after the dialog was shown. What else was chosen stays.
    run(
        &panel,
        "UPDATE provider_models SET is_on = false WHERE id = 'acme/free'",
    )
    .await;
    let own = format!("{good}&for-step-sort=open_router+acme%2Fcoder");
    let page = panel.refused(&switch, &own).await;
    assert!(page.contains(gone));
    assert_eq!(chosen(&page, "replacement"), "open_router acme/coder");
    assert_eq!(chosen(&page, "for-step-sort"), "open_router acme/coder");
    assert_eq!(number(&panel, FREE_ON).await, 0);
    assert_eq!(panel.settings().load().await.unwrap(), before);
    assert_eq!(number(&panel, MESH_ON).await, 1);

    // Someone gave a prompt another model meanwhile.
    change(&panel, |settings| {
        settings.models.insert(CallStep::Find, router("acme/coder"));
    })
    .await;
    let late = format!("switch=off&seen={state}&replacement=open_router+acme%2Fcoder");
    let page = panel.refused(&switch, &late).await;
    assert!(page.contains("Someone changed the settings meanwhile."));
    assert_eq!(number(&panel, MESH_ON).await, 1);
    let again = late.replace(&state, &seen(&page));
    panel.send(&switch, &again).await;
    assert_eq!(number(&panel, MESH_ON).await, 0);

    // The way back never leaves the panel.
    let page = panel
        .send(
            &format!("{MESH}/switch"),
            "switch=on&back=https%3A%2F%2Fevil.example%2Fsettings%2Fproviders",
        )
        .await;
    assert_eq!(page, format!("{MESH}?done=saved"));
}

/// Two admins switch off each other's replacement at the same time.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn two_providers_that_replace_each_other_never_both_go(pool: PgPool) {
    let panel = panel(pool).await;
    change(&panel, |settings| {
        settings.models.insert(CallStep::Find, router("acme/coder"));
    })
    .await;
    let press = async |url: &str, replacement: &str| {
        let page = panel.page(url).await;
        let body = format!("switch=off&seen={}&replacement={replacement}", seen(&page));
        let request = form(url, &panel.cookie, "same-origin", &body);
        let answer = panel.router.clone().oneshot(request).await.unwrap();
        (answer.status(), text(answer).await)
    };
    let (mesh, router) = tokio::join!(
        press("/settings/mesh_api/switch", "open_router+acme%2Fcoder"),
        press("/settings/open_router/switch", "mesh_api+verifier"),
    );
    let done = [&mesh, &router]
        .iter()
        .filter(|(status, _)| *status == StatusCode::SEE_OTHER)
        .count();
    assert_eq!(done, 1, "{} {}", mesh.1, router.1);
    let on = "SELECT count(*) FROM providers WHERE is_on";
    assert_eq!(number(&panel, on).await, 1);
    let kind = stored(&panel, "SELECT id FROM providers WHERE is_on").await;
    let settings = panel.settings().load().await.unwrap();
    for step in CallStep::ALL {
        let used = settings.models(*step).first().provider();
        assert_eq!(used.id(), kind, "{step:?}");
    }
}
