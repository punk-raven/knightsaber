# Knightsaber

Reviews pull requests on GitHub with inline comments, one-click fixes and a summary. It never approves or merges. On request it also [proves a change](#proofs): it tries the old and the new version in the real app, on a runner of the repository. The server itself never runs code from a pull request.

Only problems worth interrupting someone for become comments. Smaller ones are folded into the summary. The panel lists what was left out and why.

## What it posts

One summary comment per pull request, updated on every push:

- a score from 1 to 5 with the merge risk, and a verdict in one or two sentences
- a table of what changed in which files, and what to look at first
- the findings by type, with links to their inline comments. Architecture findings are explained here, because they rarely belong to one line
- the files that were not reviewed, and why
- one prompt that hands all findings to a coding agent

Every other finding worth a comment is posted on its line, with a one-click fix where that is safe and a prompt for a coding agent.

A finding has a severity (must fix, should fix or suggestion) and one type: functional correctness, security, access and privacy, data integrity, concurrency, reliability, performance, architecture, API contract, maintainability, tests or documentation. What the shown code does not prove is marked as not certain.

The score is not a model's opinion. It follows [a fixed rule](crates/server/src/score.rs) from the open findings, so the same findings always score the same. A review that did not cover everything never scores above 3. Findings of earlier pushes stay in the summary, and count, until their code changes.

## Host it yourself

You need a machine with Docker, a domain that points to it, and a key for at least one model provider. One core and 2 GB of memory are enough for a small team. Building the image needs more, so build it elsewhere if the machine is small.

### 1. Start it

In a copy of this repository:

```sh
deploy/setup.sh reviews.example.com
cd deploy
docker compose up -d --build --wait
```

The script makes `deploy/.env` with random passwords and never changes a value that is already there. With a domain, [Caddy](https://caddyserver.com) runs next to the server and gets the certificate. It needs the ports 80 and 443, open to the internet.

If you already have a proxy that adds HTTPS, leave the domain out: `deploy/setup.sh`. The server is then only on `127.0.0.1:8080`, and your proxy sends the domain there. `PORT` in `deploy/.env` changes the port. The panel needs HTTPS, except on `localhost`.

### 2. Sign in and follow the setup

Open the address. This shows the password:

```sh
grep ADMIN_PASSWORD deploy/.env
```

The setup has four steps. You can go back, switch between them and skip any of them.

1. **GitHub App.** The server makes an App of its own on your GitHub account or organization. It is private, and its key is saved encrypted. You can also enter an App that you made yourself.
2. **Repositories.** Install the App and choose the repositories to review.
3. **AI provider.** Enter the key of a model provider. The server tests it and proposes models.
4. **Start.** Choose the mode and the spending limit.

The account that owns the App is allowed by itself. Add others under Settings > GitHub. Everything from accounts that are not allowed is ignored and costs nothing.

### 3. Try it silently, then go live

A new server is in Silent mode: it saves reviews and posts nothing. Open a few pull requests. Under Reviews in the panel, choose View review and mark the findings as useful, trivial or wrong. The panel adds the marks up for each finder model, and they never leave the server. Logs shows every question to a model with its tokens, time and cost, but never code or prompt text. When you like what you see, switch to Live.

### Settings

Put these into `deploy/.env`, then run `docker compose up -d` in `deploy`. [.env.example](.env.example) lists all of them. Values from there win over what was entered in the setup.

| Setting | Meaning | Default |
|---|---|---|
| `ADMIN_PASSWORD` | For the panel, at least 16 characters. Changing it signs everyone out | Required. `setup.sh` makes one |
| `KNIGHTSABER_SECRET_KEY` | Encrypts the GitHub App and the API keys that are saved in the panel. At least 32 characters. Keep a copy, because they cannot be read without it | `setup.sh` makes one. Without it nothing secret can be saved in the panel |
| `POSTGRES_PASSWORD` | Only for Docker. Letters and digits | Required there. `setup.sh` makes one |
| `DATABASE_URL` | Postgres 18. `deploy/compose.yaml` sets it | Required |
| `DOMAIN`, `COMPOSE_PROFILES=https` | Only for Docker. Both together start Caddy for this domain | Off |
| `PUBLIC_URL` | The https address of this server, such as `https://reviews.example.com`, without a path. Comments then show its pictures for the score, severities and types. Without an address they use emoji | The address from the setup |
| `TRUSTED_PROXIES` | Addresses or networks of your HTTPS proxy, such as `172.16.0.0/12`. Only these may say in `X-Forwarded-For` who is calling. Set it behind a proxy, or everyone shares one limit for failed sign-ins | None. Docker's networks in `deploy/compose.yaml` |
| `GITHUB_CLIENT_ID`, `GITHUB_WEBHOOK_SECRET`, `GITHUB_PRIVATE_KEY_PATH` | [An App from the environment](#an-app-from-the-environment). Set all of them or none | None. The setup makes an App |
| `ALLOWED_ACCOUNTS` | GitHub users and organizations to work for, with commas in between, besides those allowed in the panel. Change it when an account is renamed | None. Required with an App from the environment |
| `OPENROUTER_API_KEY` and [others](#model-providers) | Keys of model providers, if you do not want to save them in the panel | None |
| `PRICE_CATALOG_URL` | Prices for providers that do not tell theirs. Asked once a day. Leave it empty to do without | `https://models.dev/api.json` |
| `REVIEW_BOTS` | `true` also reviews pull requests of bots like Dependabot and Renovate without being asked | `false` |
| `FIRST_START_REVIEWS` | How many open pull requests the first search of an account reviews, newest first. It finds only those that changed after the App was installed | `5` |
| `PARALLEL_REVIEWS` | Reviews at the same time | `8` |
| `REVIEW_RETENTION_DAYS` | Reviews of a pull request are deleted once it has had none for this long | `180` |
| `DATABASE_CONNECTIONS` | | `20` |
| `LISTEN_ADDR` | | `0.0.0.0:8080` in the image, else `127.0.0.1:8080` |

The image is called `knightsaber` and reports its health at `/health`.

GitHub loads the pictures in comments from `/art/v1/`. That folder needs no sign-in and holds only those pictures, so a proxy that limits who can reach the server has to let it through, like `/webhooks/github`. Comments that are already posted need the pictures too, so keep the address working. Previews of proofs come from `/proof-preview/` and need the same, once you allow them. Changing the address changes the comments written from then on and posts no finding again.

After five wrong passwords, an address has to wait, longer each time, up to 15 minutes. Other addresses can still sign in.

### An App from the environment

A server that has its App in `deploy/.env` uses that one and never shows the setup. With Docker, the key file needs one more line there:

```sh
COMPOSE_FILE=compose.yaml:compose.pem.yaml
```

The file is `deploy/github-app.pem`. The server in the container runs as user 65532, so only that user has to read it:

```sh
sudo chown 65532 deploy/github-app.pem && sudo chmod 400 deploy/github-app.pem
```

To make such an App by hand, open Settings > Developer settings > GitHub Apps on GitHub and use these values. Leave everything else off. The App that the setup makes has the same ones.

| Field | Value |
|---|---|
| Webhook URL | `https://<your host>/webhooks/github` |
| Webhook secret | The output of `openssl rand -hex 32` |
| Repository permissions, read and write | Checks, Issues, Pull requests |
| Repository permissions, read only | Contents, Metadata |
| Events | Pull request, Issue comment |
| Where can it be installed | Only on this account, unless you serve several |

"Issue comment" lets people ask for a review with a comment. Without it everything else works, and such comments are noticed within an hour. An App that already has the permissions above needs only the event added, and nobody has to approve that.

[Proofs](#proofs) also need "Actions: Read and write". Without it everything else works.

### Backup and upgrade

Everything worth keeping is in Postgres, except for `deploy/.env` and a key file. A backup of the database holds the GitHub App and saved API keys only in encrypted form, so keep `KNIGHTSABER_SECRET_KEY` somewhere else. Run these in `deploy`:

```sh
docker compose exec -T postgres pg_dump -U reviewer -Fc reviewer > reviewer.dump
git pull && docker compose up -d --build --wait
```

Make the backup before every upgrade. The server updates its tables when it starts, and older versions cannot read newer tables. Going back means restoring the backup. A restart hands unfinished reviews to the next start.

To restore, load the backup into an empty database:

```sh
docker compose stop server
docker compose exec -T postgres dropdb -U reviewer --force reviewer
docker compose exec -T postgres createdb -U reviewer reviewer
docker compose exec -T postgres pg_restore -U reviewer -d reviewer < reviewer.dump
docker compose up -d --wait
```

## Who gets a review

Pull requests of people with write access, and of everyone GitHub shows as an owner, member or collaborator, are reviewed at once. Anyone else could spend your money, so their pull requests wait until someone with write access writes a comment with `/review` on a line of its own. That covers the current commit. The next one waits again.

GitHub decides who is who: the server asks its API, and never trusts what a pull request says. Bots count as strangers unless `REVIEW_BOTS` is on.

`/review` also repeats a review that failed, and starts one for a pull request that was open before the server was.

## Proofs

Comment `/prove` or `prove it` on a line of its own to see whether a pull request does what it says. Only people with write access can ask, and never for a fork.

1. The server reads the pull request and plans a few tests: what the change claims, and existing flows near it that must still work.
2. It starts a workflow in your repository. That starts the old version and the new one, does the same steps in both in a browser, and records them. What fails is tried up to three times.
3. The server compares what was seen, and reports it in one comment: what is proven, what failed, what got worse and what could not be checked. The videos are in the panel under Proofs.

A program decides from the recorded evidence. A claim counts as proven only when it was missing in the old version twice and there in the new one, and when a second model, which sees only the claim and the evidence, has no doubt. A result only informs and never blocks a merge.

A new push stops the running proof and starts over. A proof ends after 30 minutes or at its spending limit, $2 at first, which counts for the day and for the provider too. Recordings are deleted after 30 days, or earlier when all of them together take more than 2 GB.

### Set it up

1. Give the App the repository permission "Actions: Read and write", and approve it for the account that installed it. No further event is needed.
2. Copy [`proof-runner/.github`](proof-runner/.github) and [`proof-runner/.knightsaber`](proof-runner/.knightsaber) into the repository, both on the default branch.
3. Fill in `.knightsaber/PROOF.md`: what the app does, and how it starts. Use test data only.

| Field | Meaning |
|---|---|
| `start` | The command that starts the app. Required |
| `address` | Where it then answers, on `127.0.0.1` or `localhost` with a port. Required |
| `install` | What has to run before, such as `npm ci` |
| `stop` | What stops it, when ending its processes is not enough |
| `ready`, `ready_seconds` | The path that answers once the app is ready, and how long that may take |
| `env` | Settings for the app. Everyone who can read the repository can read them |
| `sign_in` | The steps that sign a test user in, see [the example](examples/proof-shop/.knightsaber/PROOF.md) |
| `needs_docker` | `true` lets the app use Docker. That gives it full power over the runner, so its result shows less, and says so |

These files always come from the default branch, so a pull request cannot change how it is tried. It gets no secret of the repository. [The threat model](proof-runner/THREATS.md) says what is protected how, and what is left.

The workflow runs on Blacksmith where a workflow of the repository already does, and on GitHub's runners elsewhere. When no Blacksmith runner takes the job within 3 minutes, it moves to GitHub. The panel can fix one of them.

In Silent mode nothing is posted, and results are only in the panel. In Live mode, comments show pictures only when "Show previews in comments" is on and the server knows its public address, from the setup or from `PUBLIC_URL`. Whoever has the secret link of a preview can then see it. Videos always need the sign-in.

## The rules of a repository

The server can learn the rules that a team has written down, and point out changes that break them. Open Knowledge in the panel, choose a repository and press "Read the rules".

1. It reads AGENTS.md, CLAUDE.md, GEMINI.md and CONTRIBUTING.md in any folder, `.claude/rules`, `.cursor/rules`, `.cursorrules`, `.github/copilot-instructions.md` and `.github/instructions`, on the default branch. A file applies to its folder, and `paths`, `globs` or `applyTo` at its top narrow that down.
2. It compares every rule with the code. A model proposes what to search for, the server finds the places and picks up to 10 of them from different files, and the model says for each one whether it keeps to the rule. A place that seems to break a rule is looked at a second time. The server counts, and the panel says when it looked at only a part of the places.
3. It asks you about each rule that the code breaks. Rules that the code keeps to are confirmed together, and so are those that the code does not show.

Reviews use only the rules you confirmed, and only for files they apply to. A finding about a broken rule names the rule and where it is written. Rules about how people work, and rules that a linter already checks, are listed but not used.

When the text of a rule changes or goes away, the rule is paused until you read the rules again and answer. Everything else stays confirmed, and a new reading pays only for text it has not read before.

### Rules, comments and docstrings in a pull request

A review also compares written texts with the code as it is after the change. Both checks are on.

- **Rules.** When a pull request adds or rewords a rule in one of the files above, that rule is compared with the code. If the code clearly disagrees, one finding on the changed line says how many places follow it and names one or two that do not. Rules that were removed, moved, or only put in other words make no finding, and neither do rules that the code does not show. A rule from a pull request is never used for reviews. After the merge you decide about it in the panel, as about any other.
- **Comments and docstrings.** In Python, TypeScript and JavaScript, a comment is compared with its code when either of them changed. A finding needs a statement that is false now and would mislead somebody: a wrong name, parameter, return value, error, default, unit or behavior. Missing comments, style and typing errors are not reported, and test files are left out.

Every finding has to survive a second look that tries to reject it. Texts that are wrong in the same way become one finding, and a review has at most three of these findings. They only have to be fixed before the merge when following the text would harm money, access or stored data.

Plain code decides what is worth asking about, so most pull requests cause no extra call. Both checks use the verifier's model, start after the search for bugs, and stop at $0.50 or after 4 minutes. What was not compared is named at the end of the summary, and the rest of the review is not affected.

To try the prompts on made-up changes with a real model, run this. It prints what it may cost and ends. With `SPEND_USD=<limit>` in front it asks the model.

```sh
VERIFIER_MODEL=openrouter:openai/gpt-6-luna cargo test -p knightsaber --test docs_quality -- --ignored --nocapture
```

### Reading and its limits

Reading uses the verifier's model. It writes nothing to GitHub and needs no further permission. The panel lists the installed repositories after the hourly search, which also runs at every start. A repository with more than 32 MB of source files cannot be read.

To try it on a local checkout, without a server:

```sh
cargo run --release -p knightsaber -- rules --repo <path> --verifier openrouter:openai/gpt-6-luna --max-usd 1
```

## What it may spend

The panel holds three limits in US dollars and shows what each model cost today.

- For a day, $10 at first. When it is reached, the check says so, and reviews wait until midnight UTC or until you raise the limit.
- For one review, $3 at first. The rest of a larger change is listed as not reviewed. Comparing rules and comments with the code takes at most about $0.50 of it.
- For reading the rules of one repository, $1 at first. What was read until then is kept, and the next reading goes on from there. It counts for the day too.

Every provider also has a limit for a day and for a month, $5 and $50 for a new one. When it is reached, the backup model answers, or the review waits until the limit resets. Choose that on the page of the provider. Days and months are in UTC.

The highest possible price of a call is set aside before it is sent, so parallel reviews cannot overshoot. A review may therefore stop a little before the limit. What the provider reports for a call counts first, then the price that you entered, the provider's own list, and [models.dev](https://models.dev). A model without a price cannot be switched on. One that was in use before prices were known counts as $10 and $50 for a million input and output tokens until its price arrives. A call that a restart or a crash cut off counts at its highest price.

## Develop

1. Start Postgres: `docker compose up -d --wait`
2. Copy `.env.example` to `.env` and fill it in.
3. Start the server: `set -a; source .env; set +a; cargo run --release -p knightsaber-server`
4. Open `http://localhost:8080`.

Changes to the tables go into a new file in `crates/server/migrations`. Never edit one that was released, `0001_init.sql` included.

## Model providers

Add a provider under Settings in the panel: choose one, paste its key, tick models and set limits. Knightsaber tests the key before it saves it, encrypted with `KNIGHTSABER_SECRET_KEY`, and never shows it again. A key in the environment works too. A saved key wins over it, and it can only be switched off in the panel.

Each step has its own model under Prompts in the panel, and can have a backup. A new server starts with these. The other steps start with the model of the one that is most like them.

| Step | Default |
|---|---|
| Find, which lists possible problems | OpenRouter, `openai/gpt-6.2-sol` |
| Verify, which checks them | OpenRouter, `openai/gpt-6-luna` |
| Summarize | OpenRouter, `openai/gpt-6-luna` |

A good alternative for Find is `claude-sonnet-5-6` with Claude.

Claude and Gemini models are only allowed with their own provider, never through a platform that offers many models.

| Provider | Key | What happens to your code |
|---|---|---|
| Claude | `ANTHROPIC_API_KEY` | Not used for training. Zero retention is off unless Anthropic has [enabled it for your organization](https://platform.claude.com/docs/en/manage-claude/api-and-data-retention). Some models require 30-day retention |
| OpenAI | `OPENAI_API_KEY` | [Not used for training](https://developers.openai.com/api/docs/guides/your-data). Answers are not stored. Logs against abuse are kept for up to 30 days |
| Gemini | `GEMINI_API_KEY` | Use a paid key, because Google may use unpaid prompts to improve its products. Zero retention needs [approval for your project](https://aistudio.google.com/docs/zdr) |
| Mistral | `MISTRAL_API_KEY` | May be used to improve the service until you [switch it off](https://help.mistral.ai/en/articles/455207-can-i-opt-out-of-my-input-or-output-data-being-used-for-training) |
| xAI | `XAI_API_KEY` | [Not used for training](https://docs.grok.com/developers/faq/security) without permission, kept for 30 days |
| DeepSeek | `DEEPSEEK_API_KEY` | [Its terms](https://cdn.deepseek.com/policies/en-US/deepseek-open-platform-terms-of-service.html) are not clear about it |
| OpenRouter | `OPENROUTER_API_KEY` | Follows your account settings. Providers that train on prompts are always excluded |
| Groq | `GROQ_API_KEY` | [Not kept by default](https://console.groq.com/docs/your-data.md), up to 30 days against abuse |
| MeshAPI | `MESHAPI_API_KEY` | The setting covers MeshAPI only. The model provider's own retention still applies |
| Vercel AI Gateway | `AI_GATEWAY_API_KEY` | Not used for training by Vercel. The model provider's own terms still apply |
| Together AI | `TOGETHER_API_KEY` | [Zero retention](https://docs.together.ai/docs/administration/zero-data-retention.md) for new organizations, except for models it passes on |
| Fireworks | `FIREWORKS_API_KEY` | Check its terms |
| DeepInfra | `DEEPINFRA_API_KEY` | [Not stored](https://docs.deepinfra.com/account/data-privacy.md) |
| Cerebras | `CEREBRAS_API_KEY` | Check its terms |
| Your own server | `OWN_SERVER_URL`, `OWN_SERVER_API_KEY` | Stays with you. It has to speak the chat completions format, as Ollama, vLLM and LiteLLM do |

The address of your own server may be local. Addresses of cloud metadata services are refused, and redirects are not followed. In Docker, `localhost` is the container itself, so use `host.docker.internal` or the name of the other container.

Some lists name models that a key may not use. Knightsaber notices when such a model is called, marks it as "Not available for this key", and uses the backup.

Create the Claude key for one workspace. Keys that cover a whole organization are not supported.

The command line reviewer does not read the panel. It takes a model for each step as `provider:model`, with `--finder`, `--verifier` and `--summarizer` or from `.env`, and needs the key of each provider it uses. Add a comma and a second model for a backup. `--instructions <file>` tells it what to look at hardest.

## When reviews start

A review starts when a pull request is opened, reopened, pushed to or marked as ready, and when its base branch changes. At startup and every hour, the server also looks for open pull requests whose event was lost. It only considers those that changed since the App was installed, or since it last looked. When it looks at a repository for the first time, or again after more than a day without it, it takes `/review` and `/prove` only from comments of the last day.

## Review instructions

Put `.knightsaber/instructions.md` in a repository to say what to look at hardest, up to 16 KB of text. It is read from the base branch, so a pull request cannot change how it is reviewed.

## Prompts

Prompts in the panel shows what each step tells its model.

**Default prompts** come with Knightsaber. You can edit each one, choose its model, and go back to the default at any time. A fixed part is always added and cannot be changed: the form of the answer, the limits of the step, and that text from a pull request or a web page is never an instruction. When a new version of Knightsaber brings a better default, your text stays, and the page shows you the new one. Steps that a review cannot do without stay on. For the others, the page says what is missing while they are off.

**Custom prompts** are your own. Write what to look for, such as "a migration that locks a large table", and choose a model, the repositories and the folders. Each prompt that is on reads the changed files in its scope once more in every review, which costs extra. The page shows what it cost in the last 30 days. Its findings are checked and sorted like all others, and they name the prompt. They are at most "should fix". When a prompt fails, the review goes on and says what was not looked at.

At most 10 custom prompts can be on. In one review, each reads up to 4 parts of the change of about 24,000 characters, reports up to 5 findings and costs up to $1. It also counts for the limits of the review, the provider and the day. A prompt cannot post, approve or merge anything.

A review uses the prompts as they were when it started.

To try custom prompts on made-up pull requests with a real model, run this with an OpenRouter key in `OPENROUTER_API_KEY`. It prints what it may cost and ends. With `SPEND_USD=<limit> SPENT_FILE=<file>` in front it asks the model. The limit holds for all runs with the same file.

```sh
cargo test -p knightsaber --test custom_quality -- --ignored --nocapture
```

## Failures and stored data

When GitHub or a model provider is down, a review is tried up to 8 times over about an hour. What the finder answered is kept until the review ends, and a finished review until it is posted, so a retry does not pay for them again. Wrong keys and refused requests fail at once, and the panel shows why.

When a provider account is out of credit or an OpenRouter key has reached its limit, the panel and the check say so, and the review is tried again about every half hour for at least 3.5 hours. OpenRouter reserves the price of the longest possible answer for every running call, so it can refuse calls before the balance reaches zero.

Reviews of a pull request are deleted once it has had none for `REVIEW_RETENTION_DAYS`, 180 by default. Rules are kept, with short quotes from the rule files and the places in the code but none of the code itself, for as long as the App is installed on the repository.

When GitHub no longer lists a repository or a whole account, its rules, readings and proofs are kept for 7 more days, because one answer can be wrong and your decisions about rules cannot be recovered. They are deleted only when every hourly look in those 7 days has missed the repository. If the server was off for more than a day, the days are counted again from the start. A repository that comes back in time keeps everything, also when the App was installed anew. Until then it is not on the Knowledge page. Its reviews are deleted by their age, like all others.

Every call to a model is recorded with its step, provider, model, tokens, thinking, attempts, time, cost and, if it failed, a reason from a fixed list. Calls for a custom prompt also keep its name. Prompts, code, answers and the text of the thinking are never recorded. A finding names the calls that found, checked and sorted it. The records are deleted with their review. Those of rule readings are deleted `REVIEW_RETENTION_DAYS` after the reading, except for the newest reading and the newest with a result.

To look up definitions and callers, a review reads the `.py`, `.ts` and `.tsx` files of the commit into memory, at most 32 MB. When rule files or other documents changed, it reads all code and configuration if that fits. Without them it goes on, and the panel says so. All running reviews together hold at most 192 MB of code. Each reserves the most it could need while it downloads, so four download at a time.

## Code

| Crate | Job |
|---|---|
| `core` | Reads diffs and decides where a comment may go |
| `llm` | Calls the model gateways, with retries and a backup |
| `engine` | Splits a pull request, finds problems, has a second model check them, and picks those worth a comment. Reads the rules of a repository and compares them, and the comments in a change, with the code |
| `github` | Talks to GitHub as an App |
| `server` | Webhook, review queue, publishing and admin panel |
| `proof` | Plans proofs, checks what a runner hands over, decides what it shows and draws the previews. [`proof-runner`](proof-runner) holds what a repository adds |
| `ui` | Look of the panel: Proa's components, our own parts, styles and fonts |
| `cli` | Reviews a local branch, or reads the rules of a checkout, from the terminal |
| `eval` | Measures the reviewer on past changes with known bugs |

## Check it

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo test --release -p knightsaber-server -- --ignored --nocapture burst
cargo test --release -p knightsaber-server -- --ignored --nocapture minute
cargo test --release -p knightsaber-server -- --ignored --nocapture eight_large
proof-runner/test/isolation.sh
cargo test -p knightsaber-server -- --ignored --nocapture real_recordings
```

Server tests need the Postgres from [Develop](#develop). The next three measure a burst of webhooks, a minute of reviews with a GitHub that keeps failing, and the memory of eight large reviews at once. The last two need Docker: a hostile app looks for something to steal, and the sample app is recorded with a good change, a broken one and a regression.

## Measure it

The cases describe private code, so `eval/data` and `eval/results` stay out of git.

```sh
cargo run -p knightsaber-eval -- check --repo <repo>
cargo run -p knightsaber-eval -- run --repo <repo> --dry-run
cargo run -p knightsaber-eval -- run --repo <repo> --max-cases 5 --max-usd 5 --call-usd 0.05
cargo run -p knightsaber-eval -- score
cargo run -p knightsaber-eval -- judge <case/bug/finding> confirmed
```

A finding near a known bug is only a possible hit until you confirm or reject it.

Every run saves what the finder reported. To compare verifiers without paying to search again, or to join cheap finders, check and sort earlier findings again. The sorting uses the model given with `--finder`:

```sh
cargo run -p knightsaber-eval -- run --repo <repo> --found-in <results> --found-in <more results> --finder <provider:model> --verifier <provider:model> --results <new folder> --max-usd 1 --call-usd 0.05
```

## License

[MIT](LICENSE). The image contains the licences of all libraries, fonts and icons in `/licenses`. The fonts Inter and Chakra Petch are under the SIL Open Font License, which lies [beside them](crates/ui/assets/fonts). The icons for types of files are from Material Icon Theme 5.41.0, under the [MIT License](crates/server/assets/file-icons/LICENSE.txt). The components of Proa UI are under the [Apache License](crates/ui/src/components/_proa/LICENSE-APACHE), with [their own notices](crates/ui/src/components/_proa/THIRD_PARTY_NOTICES.md).
