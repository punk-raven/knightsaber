use super::{Pack, PackRule, PackSource};

pub(super) static PACK: Pack = Pack {
    key: "rust",
    name: "Rust",
    files: &["*.rs", "!tests/", "!benches/", "!examples/", "!build.rs"],
    not_reported: "an extra clone outside of code that runs very often, and unwrap or expect in tests, \
                   also in a test module of the same file, or where the lines before prove that it \
                   cannot fail.",
    sources: &[
        PackSource {
            name: "Tokio",
            url: "https://docs.rs/tokio/latest/tokio/",
        },
        PackSource {
            name: "Rust",
            url: "https://doc.rust-lang.org/",
        },
        PackSource {
            name: "Clippy",
            url: "https://rust-lang.github.io/rust-clippy/master/",
        },
    ],
    is_style: false,
    is_on_by_default: true,
    rules: &[
        PackRule {
            id: "rust/lock-across-await",
            text: "Release a lock before an await that does not need it. Never hold a guard of std::sync or parking_lot across one.",
            reason: "Everybody else waits for as long as the awaited work takes, and with a blocking lock the threads of the runtime can all wait for each other.",
            bad: "let mut cache = self.cache.lock().await;\nlet user = fetch(id).await?;\ncache.insert(id, user);",
            good: "let user = fetch(id).await?;\nself.cache.lock().await.insert(id, user);",
            needs: &[],
            source: Some("https://docs.rs/tokio/latest/tokio/sync/struct.Mutex.html"),
        },
        PackRule {
            id: "rust/lost-on-cancel",
            text: "Do not keep half-done work only inside a future that select!, a timeout or a closed connection can drop at an await.",
            reason: "A dropped future stops at its last await, so what it had already read or taken from a queue is gone and later steps never run.",
            bad: "tokio::select! {\n    _ = socket.read_exact(&mut frame) => handle(&frame),\n    _ = tick.tick() => ping().await,\n} // in a loop",
            good: "tokio::select! {\n    Some(frame) = frames.recv() => handle(&frame), // a task of its own reads them\n    _ = tick.tick() => ping().await,\n}",
            needs: &[],
            source: Some(
                "https://docs.rs/tokio/latest/tokio/macro.select.html#cancellation-safety",
            ),
        },
        PackRule {
            id: "rust/unwrap-on-outside-data",
            text: "Return an error for data from outside that can be missing or wrong. Do not use unwrap, expect or an index on it.",
            reason: "One bad request, file or answer causes a panic, which ends the task or the whole program.",
            bad: "let port: u16 = env::var(\"PORT\").unwrap().parse().unwrap();\nlet first = body[0];",
            good: "let port: u16 = env::var(\"PORT\")?.parse()?;\nlet first = body.first().ok_or(Error::Empty)?;",
            needs: &["unwrap", "expect", "["],
            source: Some("https://doc.rust-lang.org/book/ch09-03-to-panic-or-not-to-panic.html"),
        },
        PackRule {
            id: "rust/cut-number",
            text: "Convert a number that may not fit with try_from, not with as.",
            reason: "as silently drops the upper bits or the sign, so a large length or a negative amount becomes another number.",
            bad: "let length = body.len() as u16;",
            good: "let length = u16::try_from(body.len())?;",
            needs: &[" as "],
            source: Some(
                "https://rust-lang.github.io/rust-clippy/master/index.html#cast_possible_truncation",
            ),
        },
        PackRule {
            id: "rust/unchecked-arithmetic",
            text: "Use checked or saturating arithmetic on sizes, amounts and offsets that come from outside.",
            reason: "A usual release build wraps around without an error, so a huge value becomes a small one and passes a later check.",
            bad: "if offset + length > buffer.len() {\n    return Err(Error::TooLong);\n}",
            good: "let end = offset.checked_add(length).ok_or(Error::TooLong)?;\nif end > buffer.len() {\n    return Err(Error::TooLong);\n}",
            needs: &[],
            source: Some(
                "https://doc.rust-lang.org/reference/expressions/operator-expr.html#overflow",
            ),
        },
        PackRule {
            id: "rust/blocking-in-async",
            text: "Do not block in async code with std::thread::sleep, std::fs on slow files, a blocking client or long calculations. Use the async version or spawn_blocking.",
            reason: "It holds a thread of the runtime, so other tasks on it stand still, and a few such calls stop the whole server.",
            bad: "async fn retry() {\n    std::thread::sleep(Duration::from_secs(5));\n}",
            good: "async fn retry() {\n    tokio::time::sleep(Duration::from_secs(5)).await;\n}",
            needs: &[],
            source: Some(
                "https://docs.rs/tokio/latest/tokio/task/index.html#blocking-and-yielding",
            ),
        },
        PackRule {
            id: "rust/ignored-result",
            text: "Handle the error of work that matters. Do not drop it with let _ =, .ok() or unwrap_or_default().",
            reason: "Nobody learns that a write or a message failed, or an error looks like an empty but valid value.",
            bad: "let _ = store.save(&order).await;",
            good: "store.save(&order).await?;",
            needs: &[],
            source: Some("https://doc.rust-lang.org/std/result/index.html#results-must-be-used"),
        },
        PackRule {
            id: "rust/dropped-guard",
            text: "Bind a guard to a name such as _guard for as long as it is needed, not to _ alone.",
            reason: "let _ = drops the value at once, so the lock is released, the span ends or the temporary folder is deleted before the work begins.",
            bad: "let _ = self.running.lock().await;\nrun().await;",
            good: "let _guard = self.running.lock().await;\nrun().await;",
            needs: &["_ ="],
            source: Some(
                "https://rust-lang.github.io/rust-clippy/master/index.html#let_underscore_lock",
            ),
        },
        PackRule {
            id: "rust/cut-inside-character",
            text: "Do not cut a text from outside at a fixed number of bytes with &text[..n] or truncate. Look for the end of a character first.",
            reason: "A position in the middle of a character, such as an umlaut or an emoji, causes a panic.",
            bad: "let short = &title[..80.min(title.len())];",
            good: "let short: String = title.chars().take(80).collect();",
            needs: &["..", "truncate", "split"],
            source: Some("https://doc.rust-lang.org/book/ch08-02-strings.html#slicing-strings"),
        },
        PackRule {
            id: "rust/detached-task",
            text: "Keep the handle of a spawned task and look at its result, or let the task report its own errors, when its work matters.",
            reason: "Without the handle an error or a panic in the task is seen by nobody, and a shutdown ends the task in the middle.",
            bad: "tokio::spawn(async move { export(orders).await });",
            good: "let export = tokio::spawn(async move { export(orders).await });\nexport.await??;",
            needs: &["spawn"],
            source: Some("https://docs.rs/tokio/latest/tokio/task/struct.JoinHandle.html"),
        },
    ],
};
