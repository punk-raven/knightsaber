//! Several servers of the operator side by side, and what only they have in the panel.

use knightsaber_llm::{CallStep, GatewayKind, OwnServer};
use knightsaber_server::{App, EnvKeys, Mode, ModelChoice, StepModels};
use serde_json::{Value, json};
use sqlx::PgPool;
use wiremock::matchers::{body_partial_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::admin::{open_page, send_form, sign_in};
use crate::onboarding::without_app;
use crate::providers::{Panel, encoded};
use crate::support::{TestServer, change, completion, found, made_up, models, summary};

fn own(number: u32) -> GatewayKind {
    GatewayKind::OwnServer(OwnServer::new(number).unwrap())
}

/// A server that lists one model, and answers every question with `content`.
async fn model_server(model: &str, content: &Value) -> MockServer {
    let server = MockServer::start().await;
    lists(&server, model).await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .respond_with(completion(content))
        .mount(&server)
        .await;
    server
}

async fn lists(server: &MockServer, model: &str) {
    let models = json!({"object": "list", "data": [{"id": model}]});
    Mock::given(method("GET"))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(models))
        .mount(server)
        .await;
}

/// How many questions the models of a server got.
async fn questions(server: &MockServer) -> usize {
    let requests = server.received_requests().await.unwrap();
    let requests = requests.iter();
    requests
        .filter(|request| request.url.path() == "/chat/completions")
        .count()
}

fn no_keys(app: &mut App, _: &str) {
    app.env_keys = EnvKeys::default();
}

fn nothing_yet(app: &mut App, url: &str) {
    without_app(app);
    no_keys(app, url);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn two_servers_with_the_same_model_answer_different_steps_and_are_told_apart(pool: PgPool) {
    let laptop = model_server("coder", &found(json!([]))).await;
    let cloud = model_server("coder", &summary()).await;
    let server = TestServer::start(pool, Mode::Silent).await;
    let cookie = sign_in(&server.router).await;
    let send = async |url: &str, body: &str| send_form(&server.router, &cookie, url, body).await;
    let page = async |url: &str| open_page(&server.router, &cookie, url).await;

    for (kind, name, outside, number) in [
        ("ollama", "Laptop", &laptop, 2),
        ("custom", "Team GPU", &cloud, 3),
    ] {
        let form = format!("name={name}&address={}", encoded(&outside.uri()));
        let next = send(&format!("/settings/add/{kind}"), &form).await;
        assert_eq!(next, format!("/settings/add/own_server_{number}/models"));
        // Without a price it counts as free, so that it can be used at once.
        assert!(page(&next).await.contains("Counts as free"));
        send(&next, "model=coder").await;
        let limits = format!("/settings/add/own_server_{number}/limits");
        send(&limits, "day=5&month=50").await;
    }
    let step = page("/agent-setup/prompts/steps/find").await;
    for (name, value) in [
        ("Laptop", "own_server_2 coder"),
        ("Team GPU", "own_server_3 coder"),
    ] {
        assert!(step.contains(name) && step.contains(value), "{step}");
    }
    change(&server.pool, |settings| {
        for (step, number) in [
            (CallStep::Find, 2),
            (CallStep::Verify, 3),
            (CallStep::Summarize, 3),
        ] {
            settings.share_models(step, models(own(number), "coder"));
        }
    })
    .await;

    server
        .pull_request("aaa", &[("a.py", "blob", "total = 1")])
        .await;
    server.push("aaa").await;
    assert_eq!(server.outcome("aaa").await, "saved");
    assert!(questions(&laptop).await > 0 && questions(&cloud).await > 0);

    let calls: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT step, gateway FROM model_calls WHERE step IN ('find', 'summarize')
         ORDER BY step",
    )
    .fetch_all(&server.pool)
    .await
    .unwrap();
    let expected = [("find", "own_server_2"), ("summarize", "own_server_3")];
    let expected = expected.map(|(step, server)| (step.to_owned(), server.to_owned()));
    assert_eq!(calls, expected);
    let review: i64 = sqlx::query_scalar("SELECT id FROM reviews")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    let reviewed = format!("/reviews/{review}");
    for url in ["/settings/spending", "/settings/providers", &reviewed] {
        let page = page(url).await;
        assert!(page.contains("Laptop"), "{url}");
        assert!(page.contains("Team GPU"), "{url}");
    }

    // The log names the server in the row of each call, not only in the details of one.
    let log = page(&format!("/logs/review/{review}")).await;
    for row in ["coder at Laptop", "coder at Team GPU"] {
        assert!(log.contains(row), "{row}");
    }

    // The history still has the name after the server is gone, and its number stays taken.
    change(&server.pool, |settings| {
        settings.share_models(CallStep::Find, models(own(3), "coder"));
    })
    .await;
    send("/settings/own_server_2/remove", "").await;
    assert!(page("/settings/spending").await.contains("Laptop"));
    assert!(!page("/settings/providers").await.contains("Laptop"));
    // So has everything that still wants to use it.
    change(&server.pool, |settings| {
        let choice = |number| ModelChoice::new(own(number), "coder").unwrap();
        let lost = StepModels::try_from((choice(2), None)).unwrap();
        settings.share_models(CallStep::Find, lost);
        let backup = StepModels::try_from((choice(3), Some(choice(2)))).unwrap();
        settings.share_models(CallStep::Summarize, backup);
    })
    .await;
    let home = page("/").await;
    assert!(home.contains("Laptop has no API key"), "{home}");
    let step = page("/agent-setup/prompts/steps/summarize").await;
    assert!(step.contains("coder at Laptop (not available)"), "{step}");
    let form = format!("name=Laptop&address={}", encoded(&laptop.uri()));
    let next = send("/settings/add/ollama", &form).await;
    assert_eq!(next, "/settings/add/own_server_4/models");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_review_moves_to_another_provider_with_the_same_model(pool: PgPool) {
    let groq = MockServer::start().await;
    let no_credit = Mock::given(path("/chat/completions"))
        .respond_with(ResponseTemplate::new(402))
        .mount_as_scoped(&groq)
        .await;
    let server = TestServer::start(pool, Mode::Silent).await;
    server.model_answers("vendor/coder", found(json!([]))).await;
    server.model_answers("summarizer", summary()).await;
    sqlx::query(
        "INSERT INTO providers (id, address, is_saved, day_usd, month_usd)
         VALUES ('groq', $1, true, 5, 50)",
    )
    .bind(groq.uri())
    .execute(&server.pool)
    .await
    .unwrap();
    sqlx::raw_sql(
        r#"INSERT INTO provider_models (provider, id, name, is_on, own_price) VALUES
           ('groq', 'coder', 'Coder', true, '{"input": 1, "output": 2}'),
           ('mesh_api', 'vendor/coder', 'Coder', true, '{"input": 1, "output": 2}')"#,
    )
    .execute(&server.pool)
    .await
    .unwrap();
    change(&server.pool, |settings| {
        settings.share_models(CallStep::Find, models(GatewayKind::Groq, "coder"));
    })
    .await;
    let review = async |commit: &str| {
        let line = format!("total = '{commit}'");
        server
            .pull_request(commit, &[("a.py", commit, &line)])
            .await;
        server.push(commit).await;
        assert_eq!(server.outcome(commit).await, "saved");
        let asked = server.sent("POST", "/chat/completions").await;
        let through_mesh = asked.iter().filter(|one| one["model"] == "vendor/coder");
        (questions(&groq).await, through_mesh.count())
    };

    let (refused, first) = review("aaa").await;
    assert!(refused > 0 && first > 0);
    // Now it is known that one has no credit, so nobody asks it.
    let (still, second) = review("bbb").await;
    assert_eq!(still, refused);
    assert!(second > first);

    // Its credit is back, and the other one has less of its limit left.
    drop(no_credit);
    Mock::given(path("/chat/completions"))
        .respond_with(completion(&found(json!([]))))
        .mount(&groq)
        .await;
    sqlx::raw_sql(
        "UPDATE providers SET problem = NULL WHERE id = 'groq';
         INSERT INTO spending (day, gateway, model, usd, estimated_usd)
             VALUES (utc_today(), 'mesh_api', 'other', 1, 0)",
    )
    .execute(&server.pool)
    .await
    .unwrap();
    let (_, third) = review("ccc").await;
    assert_eq!(third, second);
    let answered = questions(&groq).await;
    assert!(answered > refused);

    // Now the chosen one has less left, so the other one gets the next review.
    sqlx::query(
        "INSERT INTO spending (day, gateway, model, usd, estimated_usd)
         VALUES (utc_today(), 'groq', 'other', 3, 0)",
    )
    .execute(&server.pool)
    .await
    .unwrap();
    let (unchanged, fourth) = review("ddd").await;
    assert_eq!(unchanged, answered);
    assert!(fourth > third);
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_server_of_the_environment_keeps_its_place_and_can_get_a_name(pool: PgPool) {
    let outside = model_server("coder", &json!({})).await;
    let address = outside.uri();
    let panel = Panel::open_with(pool, |app, _| {
        let read = |name: &str| (name == "OWN_SERVER_URL").then(|| address.clone());
        app.env_keys = EnvKeys::read(read).unwrap();
    })
    .await;
    let url = "/settings/own_server";
    let page = panel.page(url).await;
    assert!(page.contains("Your own server") && page.contains("From .env"));
    panel.send(&format!("{url}/name"), "name=Basement").await;
    assert!(panel.page(url).await.contains("Basement"));

    let form = format!("name=Laptop&address={}", encoded(&outside.uri()));
    let next = panel.send("/settings/add/lm_studio", &form).await;
    assert_eq!(next, "/settings/add/own_server_2/models");
    let refused = panel.refused(&format!("{url}/name"), "name=laptop").await;
    assert!(refused.contains("Another provider has this name"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_key_can_go_in_another_header_and_never_to_another_address(pool: PgPool) {
    let key = made_up();
    let azure = MockServer::start().await;
    Mock::given(header("api-key", key.as_str()))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "object": "list", "data": [{"id": "deployed"}],
        })))
        .mount(&azure)
        .await;
    let panel = Panel::open_with(pool, no_keys).await;
    let add = "/settings/add/custom";
    let form = |header: &str| {
        let address = encoded(&azure.uri());
        format!("name=Azure&address={address}&key={key}&header={header}&models=")
    };
    for (header, reason) in [
        ("Host", "This header has another job"),
        ("Transfer-Encoding", "This header has another job"),
        ("Content-Type", "This header has another job"),
        ("api+key%3A", "Enter only the name of the header"),
    ] {
        let page = panel.refused(add, &form(header)).await;
        assert!(page.contains(reason), "{header}: {page}");
        assert!(!page.contains(&key), "{header}");
    }
    assert!(azure.received_requests().await.unwrap().is_empty());

    panel.send(add, &form("Api-Key")).await;
    let url = "/settings/own_server_2";
    let page = panel.page(url).await;
    assert!(page.contains("deployed") && page.contains("api-key"));
    assert!(!page.contains(&key));
    for request in azure.received_requests().await.unwrap() {
        assert!(!request.headers.contains_key("authorization"));
    }

    // Another header keeps the key that is there, and another address does not get it.
    let same = format!("address={}&header=x-api-key", encoded(&azure.uri()));
    Mock::given(header("x-api-key", key.as_str()))
        .and(path("/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": []})))
        .mount(&azure)
        .await;
    panel.send(&format!("{url}/key"), &same).await;
    let other = MockServer::start().await;
    lists(&other, "deployed").await;
    let moved = format!("address={}&header=x-api-key", encoded(&other.uri()));
    panel.send(&format!("{url}/key"), &moved).await;
    for request in other.received_requests().await.unwrap() {
        assert!(!request.headers.contains_key("x-api-key"));
    }
    assert!(panel.page(url).await.contains("No key"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_server_without_a_list_is_added_with_models_entered_by_hand(pool: PgPool) {
    let outside = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/chat/completions"))
        .and(body_partial_json(json!({"model": "deployed"})))
        .respond_with(completion(&json!({"is_ready": true})))
        .mount(&outside)
        .await;
    let panel = Panel::open_with(pool, no_keys).await;
    let add = "/settings/add/custom";
    let form = |models: &str| {
        let address = encoded(&outside.uri());
        format!("name=Cloud&address={address}&models={}", encoded(models))
    };
    let page = panel.refused(add, &form("")).await;
    assert!(page.contains("gave no list of models"), "{page}");
    let page = panel.refused(add, &form("deployed\nmisspelled")).await;
    assert!(page.contains("The test of misspelled failed"), "{page}");
    // What was typed is still there.
    assert!(page.contains("deployed\nmisspelled") && page.contains("Cloud"));
    assert!(page.contains("If it needs a key, enter it again."));
    let page = panel.refused(add, &form("claude-sonnet-5-6")).await;
    assert!(page.contains("only allowed with the provider Claude"));

    let next = panel.send(add, &form("deployed")).await;
    assert_eq!(next, "/settings/add/own_server_2/models");
    panel.send(&next, "model=deployed").await;
    let url = "/settings/own_server_2";
    let page = panel.page(url).await;
    assert!(page.contains("By hand") && page.contains("Server answered, just now"));
    let settings = panel.settings().load().await.unwrap();
    let first = settings.models(CallStep::Find).first();
    assert_eq!((first.provider(), first.model()), (own(2), "deployed"));

    // A test asks the model again, and an update of the list neither asks nor loses it.
    let before = questions(&outside).await;
    panel.send(&format!("{url}/test"), "").await;
    assert_eq!(questions(&outside).await, before + 1);
    let page = panel.refused(&format!("{url}/refresh"), "").await;
    assert!(page.contains("gave no list of models") && page.contains("By hand"));
    assert_eq!(questions(&outside).await, before + 1);

    // Once there is a list, it counts together with what was entered.
    lists(&outside, "listed").await;
    panel.send(&format!("{url}/refresh"), "").await;
    let page = panel.page(url).await;
    assert!(page.contains("listed") && !page.contains("Not listed any more"));
    panel.send(&format!("{url}/by-hand"), "models=").await;
    // A prompt uses it, so it does not vanish.
    assert!(panel.page(url).await.contains("Not listed any more"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn an_address_that_is_not_allowed_is_refused_for_every_server(pool: PgPool) {
    let panel = Panel::open_with(pool, no_keys).await;
    let metadata = encoded("http://169.254.169.254/v1");
    for kind in ["ollama", "custom"] {
        let form = format!("name=Laptop&address={metadata}");
        let page = panel.refused(&format!("/settings/add/{kind}"), &form).await;
        assert!(page.contains("is not allowed"), "{kind}: {page}");
    }
    let good = model_server("coder", &json!({})).await;
    let form = format!("name=Laptop&address={}", encoded(&good.uri()));
    panel.send("/settings/add/ollama", &form).await;
    let form = format!("address={metadata}");
    let page = panel.refused("/settings/own_server_2/key", &form).await;
    assert!(page.contains("is not allowed"), "{page}");

    // It does not follow a server that sends it somewhere else either.
    let sly = MockServer::start().await;
    // One of its own, because the server asks the good one now and then.
    let elsewhere = model_server("coder", &json!({})).await;
    let away = format!("{}/models", elsewhere.uri());
    Mock::given(path("/models"))
        .respond_with(ResponseTemplate::new(302).insert_header("location", away.as_str()))
        .mount(&sly)
        .await;
    let form = format!("name=Sly&address={}", encoded(&sly.uri()));
    panel.refused("/settings/add/custom", &form).await;
    assert!(!sly.received_requests().await.unwrap().is_empty());
    assert!(elsewhere.received_requests().await.unwrap().is_empty());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM own_servers")
        .fetch_one(&panel.pool)
        .await
        .unwrap();
    assert_eq!(count, 1, "only one that works gets a number");
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn known_servers_are_offered_with_their_usual_address(pool: PgPool) {
    let panel = Panel::open_with(pool, nothing_yet).await;
    let known = [
        ("ollama", "Ollama", "http://localhost:11434/v1"),
        ("lm_studio", "LM Studio", "http://localhost:1234/v1"),
        ("vllm", "vLLM", "http://localhost:8000/v1"),
        ("llama_cpp", "llama.cpp", "http://localhost:9931/v1"),
        ("litellm", "LiteLLM", "http://localhost:4000"),
        ("custom", "Custom", ""),
    ];
    let choices = panel.page("/settings/add").await;
    let setup = panel.page("/setup/provider").await;
    for (id, name, address) in known {
        assert!(choices.contains(&format!(r#"href="/settings/add/{id}""#)));
        assert!(setup.contains(&format!("/setup/provider?p={id}")));
        assert!(choices.contains(name) && setup.contains(name));
        for url in [
            format!("/settings/add/{id}"),
            format!("/setup/provider?p={id}"),
        ] {
            let page = panel.page(&url).await;
            assert!(page.contains(&format!(r#"value="{address}""#)), "{url}");
            assert_eq!(page.contains(r#"name="header""#), id == "custom", "{url}");
        }
    }
    let found = panel.page("/settings/add?q=ollama").await;
    assert!(found.contains("/settings/add/ollama") && !found.contains("/settings/add/groq"));
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn the_setup_connects_a_known_server_once(pool: PgPool) {
    let laptop = model_server("coder", &json!({})).await;
    let panel = Panel::open_with(pool, nothing_yet).await;
    let step = "/setup/provider";
    let address = encoded(&laptop.uri());
    let form = |provider: &str| format!("provider={provider}&key=&name=Laptop&address={address}");
    let next = panel.send(step, &form("ollama")).await;
    assert_eq!(next, "/setup/provider?p=own_server_2");
    let page = panel.page(&next).await;
    assert!(page.contains("Laptop") && page.contains("coder"), "{page}");
    let next = panel.send(step, &form("own_server_2")).await;
    assert_eq!(next, "/setup/start");
    assert!(panel.page(&next).await.contains("Laptop"));
}
