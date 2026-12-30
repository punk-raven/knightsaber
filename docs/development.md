# Development

## Develop

1. Start Postgres: `docker compose up -d --wait`. The first time, this builds an image with pgvector
2. Copy `.env.example` to `.env` and fill it in.
3. Start the server: `set -a; source .env; set +a; cargo run --release -p knightsaber-server`
4. Open `http://localhost:8080`.

Changes to the tables go into a new file in `crates/server/migrations`. Never edit one that was released, `0001_init.sql` included.

## Code

| Crate | Job |
|---|---|
| `core` | Reads diffs and decides where a comment may go |
| `llm` | Calls the model gateways, with retries and a backup |
| `engine` | Splits a pull request, finds problems, has a second model check them, and picks those worth a comment. Answers replies to findings. Reads the rules of a repository and compares them, and the comments in a change, with the code. Finds rules that nobody wrote down |
| `github` | Talks to GitHub as an App, or with a token |
| `scan` | Looks for leaked secrets, packages with known security holes, insecure code and insecure setup files, without a model |
| `server` | Webhook, review queue, publishing and admin panel |
| `proof` | Plans proofs, checks what a runner hands over, decides what it shows and draws the previews. [`proof-runner`](../proof-runner) holds what a repository adds |
| `ui` | Look of the panel: Proa's components, our own parts, styles and fonts |
| `action` | Reviews one pull request inside a GitHub workflow, with the code of the server. [`action.yml`](../action.yml) downloads and starts it |
| `cli` | Reviews a local branch, or reads the rules of a checkout or looks for unwritten ones, from the terminal or for a coding tool |
| `eval` | Measures the reviewer on past changes with known bugs |

## Check it

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --release -p knightsaber-server -- --ignored --nocapture burst
cargo test --release -p knightsaber-server -- --ignored --nocapture minute
cargo test --release -p knightsaber-server -- --ignored --nocapture eight_large
proof-runner/test/isolation.sh
proof-runner/test/endless.sh
proof-runner/test/tab.sh
proof-runner/test/files.sh
cargo test -p knightsaber-server -- --ignored --nocapture real_recordings
```

Server tests need the Postgres from [Develop](#develop). The next three measure a burst of webhooks, a minute of reviews with a GitHub that keeps failing, and the memory of eight large reviews at once. The last five need Docker: a hostile app looks for something to steal, pages hang without spoiling the rest of the proof, an app keeps its sign-in in the browser tab only, an app lets people download files, and the sample app is recorded with a good change, a broken one and a regression.

`proof-runner/test/videos.sh` needs Docker too. It tries a page with large recordings several times and looks at which recording is kept.

## Make a release

The version in `Cargo.toml` and the tag have to be the same, because [the action](action.md) finds its program through that version.

1. Set the version in `Cargo.toml`, run `cargo check`, and merge both changed files.
2. Push a tag such as `v0.1.0` for that commit. [A workflow](../.github/workflows/release.yml) builds the programs for Linux and the images of the server and of Postgres, and creates the release with the checksums and the files that start a server.
3. For people who write `@v1`, move that tag to the same commit once the release is there.

The first release needs two more steps, which only an owner of the repository can do on GitHub:

- **Image.** GitHub keeps a new image private. Open the package `knightsaber`, then Package settings > Change visibility > Public.
- **Marketplace.** Edit the release, tick "Publish this Action to the GitHub Marketplace", accept the agreement, and choose the category Code review. Later releases need the tick again.

## Measure it

The cases describe private code, so `eval/data` and `eval/results` stay out of git.

```sh
cargo run -p knightsaber-eval -- check --repo <repo>
cargo run -p knightsaber-eval -- run --repo <repo> --dry-run
cargo run -p knightsaber-eval -- run --repo <repo> --max-cases 5 --max-usd 5 --call-usd 0.05
cargo run -p knightsaber-eval -- score
cargo run -p knightsaber-eval -- judge <case/bug/finding> confirmed
```

`--callers` switches "Look at callers" on, and `--lookups` does the same for "Look up unclear findings". `--weigh` adds the step "Weigh the findings", which the server has on. `--as-server` reads no more of a large repository than the server does. With `--dry-run` both show for free how many of the bugs that need code from outside the change come with that code:

```sh
cargo run -p knightsaber-eval -- --manifest <cases> run --repo <folder> --dry-run --as-server --callers
```

When you stop a run, the cases under way count towards `--max-usd` with all that was set aside for them. The next run tries them again.

A finding near a known bug is only a possible hit until you confirm or reject it.

Every run saves what the finder reported. To compare verifiers without paying to search again, or to join cheap finders, check and sort earlier findings again. The sorting uses the model given with `--finder`:

```sh
cargo run -p knightsaber-eval -- run --repo <repo> --found-in <results> --found-in <more results> --finder <provider:model> --verifier <provider:model> --results <new folder> --max-usd 1 --call-usd 0.05
```

### Measure the rule packs

`crates/eval/tests/packs` has two files for each [rule pack](knowledge.md#rule-packs): one with a planted mistake for every rule, and one that does similar things right. This reviews all of them with real models, prints what was found, missed or reported without a reason, and stops at $3. It needs the key of each provider in the environment, such as `OPENROUTER_API_KEY`:

```sh
FINDER_MODEL=<provider:model> VERIFIER_MODEL=<provider:model> SUMMARIZER_MODEL=<provider:model> \
  cargo test -p knightsaber-eval --test packs -- --ignored --nocapture
```

The samples are small and were written for these rules, so a good result here does not prove that a pack is quiet on real code.
