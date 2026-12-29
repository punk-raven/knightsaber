//! Reads every route from the source and calls it like a stranger, so that a new one cannot be open
//! by mistake.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use axum::body::Body;
use axum::http::header::{LOCATION, SET_COOKIE};
use axum::http::{Method, Request, StatusCode};
use knightsaber_server::{AllowedAccounts, Mode};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::support::{serve, serve_with};

/// What anyone may call. Whoever adds a route here opens it to the internet.
const PUBLIC: [&str; 6] = [
    "/health",
    "/webhooks/github",
    "/sign-in",
    "/sign-out",
    "/art/{*path}",
    "/proof-preview/{token}/{name}",
];
/// These add one route for each file that is built into the program.
const BUILT_IN: [&str; 2] = ["art.rs: &path", "admin/mod.rs: asset.path()"];

struct Source {
    name: String,
    text: String,
}

/// The files of the server without their tests.
fn sources(folder: &Path, root: &Path, found: &mut Vec<Source>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, root, found);
        } else if path.extension().is_some_and(|kind| kind == "rs") {
            let text = fs::read_to_string(&path).unwrap();
            found.push(Source {
                name: path.strip_prefix(root).unwrap().display().to_string(),
                text: without_tests(&text),
            });
        }
    }
}

/// Leaves out every test module with its code. One in a file of its own is only named here, and code
/// of the server follows.
fn without_tests(text: &str) -> String {
    let mut parts = text.split("#[cfg(test)]\nmod ");
    let mut code = parts.next().unwrap().to_owned();
    for part in parts {
        let end = if part.lines().next().unwrap().ends_with(';') {
            ";\n"
        } else {
            "\n}\n"
        };
        code += part.split_once(end).unwrap().1;
    }
    code
}

#[test]
fn code_below_a_test_module_is_read_too() {
    let text = "a();\n#[cfg(test)]\nmod tests;\n\nfn b() {\n    c();\n}\n\n#[cfg(test)]\nmod more {\n    \
                fn d() {\n    }\n}\ne();\n";
    let code = "a();\n\nfn b() {\n    c();\n}\n\ne();\n";
    assert_eq!(without_tests(text), code);
}

/// The address behind the name of a constant or behind `Section::Name.page()`.
fn address_of(expression: &str, here: &Source, all: &[Source]) -> Option<String> {
    let literal = |text: &str, start: &str| {
        let (_, rest) = text.split_once(start)?;
        Some(rest.split_once('"')?.0.to_owned())
    };
    if let Some(section) = expression
        .strip_prefix("Section::")
        .and_then(|rest| rest.strip_suffix(".page()"))
    {
        return literal(&here.text, &format!("Self::{section} => \"/"))
            .map(|rest| format!("/{rest}"));
    }
    let mut parts = expression.rsplit("::");
    let definition = format!("const {}: &str = \"", parts.next()?);
    let file = parts.next().map(|module| format!("/{module}.rs"));
    let in_module = all.iter().filter(|source| {
        file.as_ref()
            .is_some_and(|file| source.name.ends_with(file))
    });
    let mut places = in_module.chain([here]).chain(all);
    // Another file can use the same name for something else.
    places.find_map(|source| {
        literal(&source.text, &definition).filter(|address| address.starts_with('/'))
    })
}

/// Every address that the source names in a call of `route`.
fn routes() -> BTreeSet<String> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut all = Vec::new();
    sources(&root, &root, &mut all);
    let mut routes = BTreeSet::new();
    for source in &all {
        // This test would not see what these add.
        for hidden in [
            ".route_service(",
            ".nest(",
            ".nest_service(",
            ".fallback(",
            ".fallback_service(",
        ] {
            assert!(!source.text.contains(hidden), "{} {hidden}", source.name);
        }
        for call in source.text.split(".route(").skip(1) {
            let first = call.split_once(',').unwrap().0.trim();
            let known = format!("{}: {first}", source.name);
            if BUILT_IN.contains(&known.as_str()) {
                continue;
            }
            let address = match first.strip_prefix('"') {
                Some(literal) => literal.strip_suffix('"').map(str::to_owned),
                None => address_of(first, source, &all),
            };
            let address = address.unwrap_or_else(|| panic!("cannot read the route {known}"));
            assert!(address.starts_with('/'), "{known} was read as {address}");
            routes.insert(address);
        }
    }
    routes
}

/// Puts a value into every place of an address that takes one.
fn filled(route: &str) -> String {
    let parts = route.split('/').map(|part| match part {
        "{provider}" => "anthropic",
        "{step}" => "find",
        "{kind}" => "review",
        _ if part.starts_with('{') => "1",
        _ => part,
    });
    parts.collect::<Vec<_>>().join("/")
}

/// `site` is what the browser says about the page that the request comes from.
fn stranger(method: Method, url: &str, site: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(url)
        // A session that nobody has.
        .header("cookie", format!("__Host-session={}", "0".repeat(64)))
        .header("sec-fetch-site", site)
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::empty())
        .unwrap()
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn a_stranger_gets_nowhere_but_to_the_public_routes(pool: PgPool) {
    let routes = routes();
    assert!(routes.len() > 70, "only {} routes were found", routes.len());
    for route in PUBLIC {
        assert!(routes.contains(route), "{route} does not exist any more");
    }
    // Also before anybody has set the server up, when a stranger could take it over.
    let nowhere = "http://127.0.0.1:9";
    let (running, _stop) = serve(pool.clone(), Mode::Live, nowhere).await;
    let (fresh, _stop_fresh) = serve_with(pool, Mode::Silent, nowhere, |app| {
        app.env_app = None;
        app.accounts = AllowedAccounts::default();
    })
    .await;
    let closed = routes.iter().filter(|route| !PUBLIC.contains(&&***route));
    for route in closed {
        let url = filled(route);
        for (name, router) in [("running", &running), ("fresh", &fresh)] {
            for method in [Method::GET, Method::POST, Method::PUT, Method::DELETE] {
                let request = stranger(method.clone(), &url, "same-origin");
                let answer = router.clone().oneshot(request).await.unwrap();
                let to = answer.headers().get(LOCATION);
                let to = to.map(|to| to.to_str().unwrap()).unwrap_or_default();
                assert!(
                    answer.status() == StatusCode::SEE_OTHER && to.starts_with("/sign-in"),
                    "{method} {url} of a {name} server answers {} {to}",
                    answer.status()
                );
                assert!(!answer.headers().contains_key(SET_COOKIE), "{url}");
            }
        }
    }
    for url in ["/nowhere", "/settings/../setup", "/art/../settings"] {
        let answer = running
            .clone()
            .oneshot(stranger(Method::GET, url, "same-origin"))
            .await;
        assert_eq!(answer.unwrap().status(), StatusCode::NOT_FOUND, "{url}");
    }
}

/// This guard comes before the one for the session, so it also shows without a session.
#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn another_site_can_change_nothing(pool: PgPool) {
    let (router, _stop) = serve(pool, Mode::Live, "http://127.0.0.1:9").await;
    let routes = routes();
    let closed = routes.iter().filter(|route| !PUBLIC.contains(&&***route));
    let forms = ["/sign-in", "/sign-out"].map(str::to_owned);
    for url in closed.map(|route| filled(route)).chain(forms) {
        for method in [Method::POST, Method::PUT, Method::DELETE] {
            let request = stranger(method.clone(), &url, "cross-site");
            let answer = router.clone().oneshot(request).await.unwrap();
            assert_eq!(answer.status(), StatusCode::FORBIDDEN, "{method} {url}");
        }
    }
}

#[sqlx::test(migrator = "knightsaber_server::MIGRATIONS")]
async fn nothing_is_for_search_engines(pool: PgPool) {
    let (router, _stop) = serve(pool, Mode::Live, "http://127.0.0.1:9").await;
    for url in ["/", "/sign-in", "/health", "/art/v1/score-1.svg", "/art/no"] {
        let answer = router
            .clone()
            .oneshot(stranger(Method::GET, url, "same-origin"))
            .await;
        let answer = answer.unwrap();
        assert_eq!(
            answer.headers()["x-robots-tag"],
            "noindex, nofollow",
            "{url}"
        );
    }
}
