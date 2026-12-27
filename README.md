<img src="crates/ui/assets/brand/logo.svg" width="96" height="96" alt="" />

# knightsaber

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

"Must fix" is only for what should stop a merge. When the check and the sorting step agree on that, one more question to a model covers all such findings of the review: who sets the problem off, what it harms, what limits it, and which lines prove it. Plain code then decides. A finding is "must fix" when normal use or somebody without the rights sets it off, it does serious harm to the product, nothing shown limits it, and the quoted lines are real. Wrong money, access or stored data also counts when it takes unlucky timing. Everything else becomes "should fix" and stays an inline comment. The panel says why in one line. Findings of custom prompts, of the scanners and of the check of rules and comments keep their own rules. When this question fails, the labels stay as they were and the review says so.

The score is not a model's opinion. It follows [a fixed rule](crates/server/src/score.rs) from the open findings, so the same findings always score the same. A review that did not cover everything never scores above 3. Findings of earlier pushes stay in the summary, and count, until their code changes.

## Reply to a finding

Write below a finding, as you would to a colleague. knightsaber reads the newest code and answers in the same conversation.

| You write | What happens |
|---|---|
| A question | It explains the finding. The finding stays |
| Why the finding is wrong | It looks again. The finding is dropped only when lines of the code prove it and a second look agrees. The score goes up |
| "fixed" | It checks the newest commit |
| "won't fix" | The finding is set aside with your name. The score stays, because the risk does |
| "reopen" | The finding counts again |

What was decided does not come up again in the same pull request while the code of the finding stays the same. The summary comment and the panel list what was set aside, and "Bring it back" in the panel undoes it.

- **Who gets an answer.** Only people with write access. Everybody else is told so once in a conversation. Bots never get an answer, and people who talk to each other are left alone until somebody replies to knightsaber or names it.
- **Three modes.** Settings > Reviews has Off, Silent and Live. Silent is the start: the panel shows below each finding what would have been answered, and nothing is posted or changed. While reviews are silent, answers are too. "Try an answer" below a finding does the same with a text that you write there.
- **What it never does.** It does not approve, merge, or close a conversation. A leaked secret stays on the list whatever anybody writes, and only the package check itself can tell that a package is fixed. A comment cannot change rules, prompts, settings or scores in any other way.
- **When it stops.** After 5 answers of a model in one conversation, or $0.50 a day for a pull request, a person decides. "won't fix" and "reopen" cost nothing and always work.
- **Suggested knowledge.** When people give the same reason in two pull requests of a repository, it appears as "Suggested" on the page Knowledge. Reviews use it only after you press Add.

Only findings with a comment of their own on a line can be answered, not those that are only in the summary.

## Use it as a GitHub Action

Any repository can have its pull requests reviewed in a workflow of its own, without a server and without a database. This works from the first release on. Until then there is no program to download, and the action says so.

1. Save the key of a [model provider](#model-providers) as a secret of the repository, under Settings > Secrets and variables > Actions.
2. Put this into `.github/workflows/knightsaber.yml` on the default branch. Replace `OPENROUTER_API_KEY` with the name of your key:

```yaml
name: knightsaber

on:
  pull_request:
    types: [opened, reopened, ready_for_review, synchronize]
  issue_comment:
    types: [created]

permissions:
  contents: read
  pull-requests: write

# A new push stops the review of the last one.
concurrency:
  group: knightsaber-${{ github.event.pull_request.number || github.run_id }}
  cancel-in-progress: true

jobs:
  review:
    if: >-
      github.event_name != 'issue_comment' ||
      (github.event.issue.pull_request && contains(github.event.comment.body, '/review'))
    runs-on: ubuntu-latest
    timeout-minutes: 30
    steps:
      - uses: punk-raven/knightsaber@v0.1.0
        env:
          OPENROUTER_API_KEY: ${{ secrets.OPENROUTER_API_KEY }}
```

It writes one summary comment, which later runs update, and comments on lines. Do not add a checkout step. The action reads everything from GitHub and never runs code of the pull request.

| Input | Default | What it is |
|---|---|---|
| `github-token` | The token of the workflow | Reads the pull request and writes the comments |
| `max-usd` | `3` | The most that the models may cost in one run, in US dollars |

- **Models.** With the key of one provider and nothing else, knightsaber picks the models from what that provider offers. To choose them yourself, set `FINDER_MODEL`, `VERIFIER_MODEL` and `SUMMARIZER_MODEL` under `env`, each as `provider:model`. With the keys of several providers you have to choose. Your own server always needs all three.
- **Permissions.** `contents: read` to read the code, and `pull-requests: write` to comment. Nothing else.
- **Who gets a review.** Pull requests of people with write access. For everybody else and for bots, someone with write access writes `/review` on a line of its own in a comment. Drafts are left alone.
- **Forks.** GitHub gives a `pull_request` run from a fork no secrets, so nothing happens there and the run stays green. `/review` works there too. If people with write access use forks, you can replace `pull_request` with `pull_request_target`, which has the secrets. Then never add a step to this workflow that checks out or runs the code of the pull request.
- **Runners.** Linux on x64 or arm64. The program comes from the release of the version you use, and its checksum is checked before it runs.
- **When something fails.** When the key is missing, a model fails or the limit is reached too early, the run turns red and says why.

### Comment under the name of your own App

The comments come from `github-actions`. To see your own name and picture there, [create a GitHub App](https://github.com/settings/apps/new) without a webhook. Give it "Contents: read" and "Pull requests: read and write", and install it on the repository. Save its client ID as the variable `APP_CLIENT_ID` and a private key as the secret `APP_PRIVATE_KEY`. Then use these steps:

```yaml
    steps:
      - uses: actions/create-github-app-token@acaece7d8da19e4b5d04e168913c70a76932682e # v3.5.0
        id: app
        # Runs from a fork or of Dependabot have no secrets, and get no review either.
        if: >-
          github.event_name != 'pull_request' ||
          (github.event.pull_request.head.repo.full_name == github.repository && github.actor != 'dependabot[bot]')
        with:
          client-id: ${{ vars.APP_CLIENT_ID }}
          private-key: ${{ secrets.APP_PRIVATE_KEY }}
      - uses: punk-raven/knightsaber@v0.1.0
        with:
          github-token: ${{ steps.app.outputs.token || github.token }}
        env:
          OPENROUTER_API_KEY: ${{ secrets.OPENROUTER_API_KEY }}
```

Do not change the name later in the life of a pull request: knightsaber only trusts comments of the account it writes with, so it would start a second summary.

### What the server does and the action does not

- There is no panel. Settings are those of a new server, and `.knightsaber/instructions.md` [counts here too](#review-instructions).
- Nothing is remembered between runs beyond the comments on the pull request. Every push reads the whole pull request again and costs the same again. A finding that has a comment gets no second one, as long as the model quotes the same code for it.
- Replies to findings get no answer. There are no proofs, no rules or knowledge of a repository, and no checks for secrets, packages and insecure code.

## Run your own server

Free for everyone. Each server makes a GitHub App of its own, so no code and no key goes through anybody else. You need Docker with Compose and a key for at least one model provider. The provider bills you for the models.

### 1. Start it

```sh
mkdir knightsaber && cd knightsaber
curl -fsSL --remote-name-all https://github.com/punk-raven/knightsaber/releases/latest/download/{compose.yaml,setup.sh}
sh setup.sh
docker compose up -d --wait
```

This downloads the image `ghcr.io/punk-raven/knightsaber`, for x64 and arm64. The script makes a `.env` with random passwords and never changes a value that is already there. Keep both files in this folder, and run every `docker compose` command below there. The panel is then at `http://localhost:8080`, and only this machine can reach it. `PORT` in `.env` changes the port.

GitHub cannot send events to `localhost`. The server looks for new pull requests once an hour, and "Review a pull request" in the panel starts a review at once. [With an https address](#on-a-server-or-a-hosting-service), reviews start by themselves right away.

### 2. Sign in and follow the setup

Open the address. This shows the password:

```sh
grep ADMIN_PASSWORD .env
```

The setup has four steps. You can go back, switch between them and skip any of them.

1. **GitHub App.** The server makes an App of its own on your GitHub account or organization, with its name, description and permissions. It is private, and its key is saved encrypted. Leave the address empty if the server has no public one. You can also enter an App that you made yourself. If GitHub asks you to confirm it is you, come back to the setup afterwards and press Create again. Do not fill in an empty form on GitHub.
2. **Repositories.** Install the App and choose the repositories to review.
3. **AI provider.** Enter the key of a model provider. The server tests it and proposes models.
4. **Start.** Choose the mode and the spending limit.

The App is called `knightsaber-` and the name of your organization, such as `knightsaber-acme`. Without an organization, it has the name of your own account. You can change that on GitHub. Its logo is the one thing that GitHub takes only from you. The setup leads you through it once the App exists, and Settings > GitHub has the same steps:

1. Download the [logo](crates/ui/assets/brand/icon-512x512.png).
2. In the settings of the App on GitHub, find Display information. Press "Upload a logo", choose the file, then press "Set new avatar".
3. Enter `#fbe806` as the badge background color. The field appears after the upload.

The account that owns the App is allowed by itself. Add others under Settings > GitHub. Everything from accounts that are not allowed is ignored and costs nothing.

Home shows how things stand with GitHub. While the App is installed nowhere, it has the button Connect GitHub, which leads to the installation and back. After that, the button has the name of your account and opens the list of repositories: choose one to see only its numbers and reviews, or add more. The amount spent today is always that of all repositories.

### 3. Try it silently, then go live

A new server is in Silent mode: it saves reviews and posts nothing. Open a few pull requests. Under Reviews in the panel, choose View review and mark the findings as useful, trivial or wrong. The panel adds the marks up for each finder model, and they never leave the server. Logs shows every question to a model with its tokens, time and cost, but never code or prompt text. When you like what you see, switch to Live under Settings.

### Settings

Put these into `.env`, then run `docker compose up -d`. [.env.example](.env.example) lists all of them. Values from there win over what was entered in the setup.

| Setting | Meaning | Default |
|---|---|---|
| `ADMIN_PASSWORD` | For the panel, at least 16 characters. The server does not start with one that is easy to guess, such as `password12345678`. Changing it signs everyone out | Required. `setup.sh` makes one |
| `KNIGHTSABER_SECRET_KEY` | Encrypts the GitHub App and the API keys that are saved in the panel. At least 32 characters. Keep a copy, because they cannot be read without it | `setup.sh` makes one. Without it nothing secret can be saved in the panel |
| `POSTGRES_PASSWORD` | Only for Docker. Letters and digits | Required there. `setup.sh` makes one |
| `DATABASE_URL` | Postgres 18. `compose.yaml` sets it | Required |
| `PUBLIC_URL` | The https address of this server, such as `https://reviews.example.com`, without a path. Comments then show its pictures for the score, severities and types. Without an address they use emoji | The address from the setup, if you entered one |
| `TRUSTED_PROXIES` | Addresses or networks of your HTTPS proxy, such as `172.16.0.0/12`. Only these may say in `X-Forwarded-For` who is calling. Set it behind a proxy, or everyone shares one limit for failed sign-ins | None. Docker's networks in `compose.yaml` |
| `GITHUB_CLIENT_ID`, `GITHUB_WEBHOOK_SECRET`, `GITHUB_PRIVATE_KEY_PATH` | [An App from the environment](#an-app-from-the-environment). Set all of them or none | None. The setup makes an App |
| `ALLOWED_ACCOUNTS` | GitHub users and organizations to work for, with commas in between, besides those allowed in the panel. Change it when an account is renamed | None. Required with an App from the environment |
| `OPENROUTER_API_KEY` and [others](#model-providers) | Keys of model providers, if you do not want to save them in the panel | None |
| `PRICE_CATALOG_URL` | Prices for providers that do not tell theirs. Asked once a day, and again within minutes when it fails. Leave it empty to do without | `https://models.dev/api.json` |
| `REVIEW_BOTS` | `true` also reviews pull requests of bots like Dependabot and Renovate without being asked | `false` |
| `FIRST_START_REVIEWS` | How many open pull requests the first search of an account reviews, newest first. It finds only those that changed after the App was installed | `5` |
| `PARALLEL_REVIEWS` | Reviews at the same time | `8` |
| `REVIEW_RETENTION_DAYS` | Reviews of a pull request are deleted once it has had none for this long | `180` |
| `DATABASE_CONNECTIONS` | | `20` |
| `KNIGHTSABER_VERSION` | Only for Docker. The version of the image, such as `0.1.0`. `latest-scanners` or `0.1.0-scanners` also has the programs that check [code patterns and setup files](#the-scanners) | `latest` |
| `OPENGREP_PATH`, `TRIVY_PATH` | Where these programs are, without Docker | `/usr/local/bin/opengrep`, `/usr/local/bin/trivy` |
| `LISTEN_ADDR` | | `0.0.0.0:8080` in the image, else `127.0.0.1:8080` |

The server reports its health at `/health`.

GitHub loads the pictures in comments from `/art/v1/`. That folder needs no sign-in and holds only those pictures, so a proxy that limits who can reach the server has to let it through, like `/webhooks/github`. Comments that are already posted need the pictures too, so keep the address working. Previews of proofs come from `/proof-preview/` and need the same, once you allow them. Changing the address changes the comments written from then on and posts no finding again.

### Who can open the panel

One password protects the panel, so keep the random one from `setup.sh`. Without signing in, a visitor only reaches the sign-in page, `/health`, the webhook, which takes only what GitHub signed, the pictures in comments, and previews of proofs once you allow them. That also holds for a new server that nobody has set up yet. Search engines are told to stay away.

After five wrong passwords, an address has to wait, longer each time, up to 15 minutes. Other addresses can still sign in, and who is signed in stays so. Restarting the server ends all waits. A sign-in lasts 12 hours.

### An App from the environment

A server that has its App in `.env` uses that one and never shows the setup. If that App is deleted on GitHub, Home says so: change the three `GITHUB_` settings to those of another App, or remove them to get the setup. With Docker, the key file also needs `compose.pem.yaml` from the [release](https://github.com/punk-raven/knightsaber/releases/latest) next to `compose.yaml`, and one more line in `.env`:

```sh
COMPOSE_FILE=compose.yaml:compose.pem.yaml
```

The key file is `github-app.pem` in the same folder. The server in the container runs as user 65532, so only that user has to read it:

```sh
sudo chown 65532 github-app.pem && sudo chmod 400 github-app.pem
```

To make such an App by hand, open Settings > Developer settings > GitHub Apps on GitHub and use these values. Leave everything else off. The App that the setup makes has the same ones.

| Field | Value |
|---|---|
| Webhook URL | `https://<your host>/webhooks/github` |
| Webhook secret | The output of `openssl rand -hex 32` |
| Setup URL | `https://<your host>/setup/repositories`, with "Redirect on update". It leads back to Home after the App was installed or got other repositories |
| Repository permissions, read and write | Checks, Issues, Pull requests |
| Repository permissions, read only | Contents, Metadata |
| Events | Pull request, Issue comment, Pull request review comment |
| Where can it be installed | Only on this account, unless you serve several |

"Issue comment" lets people ask for a review with a comment. Without it everything else works, and such comments are noticed within an hour. "Pull request review comment" does the same for [replies to findings](#reply-to-a-finding), and Settings says so when it is missing. An App that already has the permissions above needs only the events added, and nobody has to approve that.

[Proofs](#proofs) also need "Actions: Read and write". Without it everything else works.

### Backup and upgrade

Everything worth keeping is in Postgres, except for `.env` and a key file. A backup of the database holds the GitHub App and saved API keys only in encrypted form, so keep `KNIGHTSABER_SECRET_KEY` somewhere else.

```sh
docker compose exec -T postgres pg_dump -U reviewer -Fc reviewer > reviewer.dump
docker compose pull && docker compose up -d --wait
```

Make the backup before every upgrade. If `KNIGHTSABER_VERSION` names a version, change it first. The server updates its tables when it starts, and older versions cannot read newer tables. Going back means restoring the backup. A restart hands unfinished reviews to the next start.

To restore, load the backup into an empty database:

```sh
docker compose stop server
docker compose exec -T postgres dropdb -U reviewer --force reviewer
docker compose exec -T postgres createdb -U reviewer reviewer
docker compose exec -T postgres pg_restore -U reviewer -d reviewer < reviewer.dump
docker compose up -d --wait
```

### On a server or a hosting service

With an https address, GitHub tells the server about a new pull request at once.

- **Your own machine or a virtual one.** The port is open to that machine alone. Put your HTTPS proxy or tunnel in front of `http://127.0.0.1:8080`, and enter its address in the setup. If the App already exists, set `PUBLIC_URL` instead, then follow the steps under Settings > GitHub to switch on the webhook of the App.
- **A service that runs containers.** Start the image `ghcr.io/punk-raven/knightsaber` with a Postgres 18 database. Set `ADMIN_PASSWORD`, `KNIGHTSABER_SECRET_KEY`, `DATABASE_URL`, `PUBLIC_URL` and `TRUSTED_PROXIES`, and send traffic to port 8080. Run one copy of it that never sleeps.

### Build the image yourself

In a copy of the repository, run `deploy/setup.sh` and put this line into `deploy/.env`. `docker compose up -d --wait` in `deploy` then builds the image, which takes some minutes. `SCANNERS=yes` adds the programs that check code patterns and setup files.

```sh
COMPOSE_FILE=compose.yaml:compose.build.yaml
```

## Who gets a review

Pull requests of people with write access, and of everyone GitHub shows as an owner, member or collaborator, are reviewed at once. Anyone else could spend your money, so their pull requests wait until someone with write access writes a comment with `/review` on a line of its own. That covers the current commit. The next one waits again.

GitHub decides who is who: the server asks its API, and never trusts what a pull request says. Bots count as strangers unless `REVIEW_BOTS` is on.

`/review` also repeats a review that failed, and starts one for a pull request that was open before the server was. In the panel, "Review a pull request" under Reviews starts one too: choose the repository and enter the number.

## Proofs

Comment `/prove` or `prove it` on a line of its own to see whether a pull request does what it says. Only people with write access can ask, and never for a fork. "Start a proof" on the page of a review in the panel does the same. Proofs can also [start by themselves](#proofs-that-start-by-themselves).

1. The server reads the pull request and plans a few tests: what the change claims, and existing flows near it that must still work.
2. It starts a workflow in your repository. That starts the old version and the new one, does the same steps in both in a browser, and records them. What fails is tried up to three times.
3. The server compares what was seen, and reports it in one comment: what is proven, what failed, what got worse and what could not be checked. The videos are in the panel under Proofs > Results.

A program decides from the recorded evidence. A claim counts as proven only when it was missing in the old version twice and there in the new one, and when a second model, which sees only the claim and the evidence, has no doubt. A result only informs and never blocks a merge.

A new push stops the running proof and starts over. A proof ends at its time limit, 30 minutes at first, or at its spending limit, $2 at first, which counts for the day and for the provider too. Both are under Settings > Proofs and rules. The time limit can be 10 to 120 minutes, is the same for all repositories, and applies to the next proof, not to one that has started. 5 minutes of it are kept for preparing and uploading, and both versions are built and tried in the rest, so a slow build needs a higher limit. Time spent waiting for a runner does not count. Files that were copied into a repository earlier follow the setting as well. Copy `.knightsaber/runner/proof.mjs` again so that a new version that was not ready in time counts as not checked, and not as broken. Recordings are deleted after 30 days, or earlier when all of them together take more than 2 GB.

### Proofs that start by themselves

Set proofs to Automatic under Settings > Automation. They are Manual at first, because each proof costs money and minutes of your runner. Choose the repositories, or leave the field empty for all. A proof then starts when all of this is true:

- The pull request is open, not a draft and not from a fork, and a person with write access opened it. Bots do not count.
- `.knightsaber/PROOF.md` and the workflow are on the default branch and can be used.
- Code that runs has changed, not only documents, tests, lock files, comments, CI or images.
- The review of the newest commit has ended well, and nobody has pushed for 5 minutes.

A commit is proven by itself only once, a pull request at most 3 times, and all repositories together at most 10 times a day, counted in UTC. You can change the limit of a day. `/prove` always works and does not count. All other limits apply as usual. A push stops a proof that started by itself, and the new commit has to meet the same conditions. Reviews from before you switched it on, or before you changed the repositories, start nothing. While [reviews are Manual](#automatic-or-manual), a proof follows a review that someone has started.

When a proof cannot start, nothing is written on the pull request. Proofs > Results in the panel shows why for the newest commit. The comment with a result says that the proof started by itself.

### Your own proofs

On the page Proofs you can write down what has to work every time: a name, the repositories and the files it is about if not all, what to try, and what must happen, such as "Pay with an expired card" and "A message says that the card has expired". When a proof starts for a pull request that changes matching files, a model turns your words into steps, and they run together with the rest, in the same workflow run and within the same limits. Your proof holds when the new version does what must happen. If it does not, the comment says whether it still worked in the old version.

A repository can have 20 of them, with those for all repositories, and at most 5 run in one proof. The comment names those that did not get their turn, and they come first the next time. The page shows the last result of each, for every repository on its own. They never block a merge. When they cannot be planned, the rest of the proof goes on without them.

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

In Silent mode nothing is posted, and results are only in the panel. In Live mode, comments show pictures only when "Show previews in comments" is on under Settings > Proofs and rules and the server knows its public address, from the setup or from `PUBLIC_URL`. Whoever has the secret link of a preview can then see it. Videos always need the sign-in.

## The rules of a repository

The server can learn the rules that a team has written down, and point out changes that break them. Open Knowledge in the panel, choose a repository and press "Read the rules".

1. It reads AGENTS.md, CLAUDE.md, GEMINI.md and CONTRIBUTING.md in any folder, `.claude/rules`, `.cursor/rules`, `.cursorrules`, `.github/copilot-instructions.md` and `.github/instructions`, on the default branch. A file applies to its folder, and `paths`, `globs` or `applyTo` at its top narrow that down.
2. It compares every rule with the code. A model proposes what to search for, the server finds the places and picks up to 10 of them from different files, and the model says for each one whether it keeps to the rule. A place that seems to break a rule is looked at a second time. The server counts, and the panel says when it looked at only a part of the places.
3. It asks you about each rule that the code breaks. Rules that the code keeps to are confirmed together, and so are those that the code does not show.

Reviews use only the rules you confirmed, and only for files they apply to. A finding about a broken rule names the rule and where it is written. Rules about how people work, and rules that a linter already checks, are listed but not used.

When the text of a rule changes or goes away, the rule is paused until you read the rules again and answer. Everything else stays confirmed, and a new reading pays only for text it has not read before.

### Your own knowledge

"Add knowledge" on the same page is for what stands in no file. A **rule** makes reviews report code that breaks it, and the finding names your rule. **Background** is something that reviews should know, such as "Invoices are sent by an old service that cannot be changed". They report nothing for it.

Each entry has a short title and up to 500 characters, is for all repositories or for those you choose, and can be limited to folders or files. It counts from the next review on, and only when a changed file matches. At most 20 can be on for a repository, with those for all repositories, so that they leave room for the code. Reading the rule files again never changes them. They are lines in a list of their own and never change a prompt, and nothing in a pull request can pass as one of them.

### Unwritten rules

"Find unwritten rules" on the same page looks for rules that the code of a repository clearly follows although nobody wrote them down, such as "Every route checks access through `require_access`". It never runs by itself, and it says what it costs before it begins.

1. A model reads a part of the code without its comments and proposes at most 8 rules about access, payments, stored data, background jobs and errors. Rules about format and names, and rules that are known already, are left out.
2. The server searches the whole repository, without tests, and counts the places that follow each rule and those that do not. A rule needs at least 5 places in 3 files that follow it, and at least 8 for every one that does not.
3. In a second look, a model sees every place that does not follow a rule and a few that do, without being told which is which, and tries to reject the rule. What is unclear is not shown.

At most 5 rules per search appear under "Suggested", with the numbers, examples and the exceptions, each with a link to its line. Reviews use a rule only after you press Add, which makes it an entry of your own knowledge for that repository. A rule that you dismiss does not come back. A search that is cancelled, or stops at its limit before the second look, suggests nothing that was not checked.

### Rules, comments and docstrings in a pull request

A review also compares written texts with the code as it is after the change. Both checks are on.

- **Rules.** When a pull request adds or rewords a rule in one of the files above, that rule is compared with the code. If the code clearly disagrees, one finding on the changed line says how many places follow it and names one or two that do not. Rules that were removed, moved, or only put in other words make no finding, and neither do rules that the code does not show. A rule from a pull request is never used for reviews. After the merge you decide about it in the panel, as about any other.
- **Comments and docstrings.** In Python, TypeScript and JavaScript, a comment is compared with its code when either of them changed. A finding needs a statement that is false now and would mislead somebody: a wrong name, parameter, return value, error, default, unit or behavior. Missing comments, style and typing errors are not reported, and test files are left out.

Every finding has to survive a second look that tries to reject it. Texts that are wrong in the same way become one finding, and a review has at most three of these findings. They only have to be fixed before the merge when following the text would harm money, access or stored data.

Plain code decides what is worth asking about, so most pull requests cause no extra call. Both checks use the verifier's model, start after the search for bugs, and stop at $0.50 or after 4 minutes. What was not compared is named at the end of the summary, and the rest of the review is not affected.

### The ticket of a pull request

"Check the ticket" under Settings > Reviews is off at first, because it costs one more model call for a change. When it is on, a review compares the change with the GitHub issues that the pull request closes. The summary then has a line such as "Ticket #12: 3 done, 1 missing, 1 cannot be told", with the list folded below, and the panel shows the same. It only informs: it makes no inline comments and changes neither the score nor the check.

- **Which issues.** Those that GitHub links to the pull request, or else those that the description names with a word such as `Closes #12`. At most 3, and only issues of the same repository. An issue of another repository is never read, because more people may see the pull request than that issue. Other ticket systems are not supported.
- **What is read.** The title and the text of the issue, without its comments, up to 8,000 characters. Known forms of keys and passwords are taken out.
- **What counts.** "Done" needs changed lines that show it, and the program looks these lines up. "Missing" needs words of the issue that ask for it, and only counts when the whole change was shown. What the pull request leaves for later is listed as that. Everything else is "Cannot be told".

A new push compares again only when the issue, the pull request or the prompt has changed. When something goes wrong, the review goes on without it, and the panel says why. The server keeps the title of the issue and the list together with the review.

### Reading and its limits

Reading uses the verifier's model. It writes nothing to GitHub and needs no further permission. The panel lists the installed repositories after the hourly search, which also runs at every start. A repository with more than 32 MB of source files cannot be read.

To try it on a local checkout, without a server:

```sh
cargo run --release -p knightsaber -- rules --repo <path> --verifier openrouter:openai/gpt-6-luna --max-usd 1
cargo run --release -p knightsaber -- unwritten --repo <path> --verifier openrouter:openai/gpt-6-luna --max-usd 0.5
```

The second command looks for unwritten rules. It also prints what was rejected, and why.

## Review before the pull request

`knightsaber mcp` lets a coding tool ask for a review of a local change. It speaks the [Model Context Protocol](https://modelcontextprotocol.io) over standard input and output, up to version 2026-07-28. Install it with `cargo install --locked --path crates/cli`, and add it to your tool. Most use a file like this:

```json
{
  "mcpServers": {
    "knightsaber": {
      "command": "knightsaber",
      "args": ["mcp", "--repo", "/path/to/repository", "--max-usd", "1", "--max-session-usd", "3"],
      "env": {
        "FINDER_MODEL": "openrouter:openai/gpt-6.2-sol",
        "VERIFIER_MODEL": "openrouter:openai/gpt-6-luna",
        "SUMMARIZER_MODEL": "openrouter:openai/gpt-6-luna",
        "OPENROUTER_API_KEY": "<your key>"
      }
    }
  }
}
```

Do not commit a file with your key. Many tools can also pass on a variable from your own environment.

| Tool | What it does |
|---|---|
| `list_changes` | Shows which files a review would read, and which it skips and why. Calls no model |
| `review_changes` | Reviews the change between a base, such as `main`, and `HEAD` |
| `check_rules` | Compares the [written rules](#the-rules-of-a-repository) with the code |

- **Only commits count.** Commit your work first, also if you do not push it.
- **Limits.** `--max-usd` is for one call, $1 at first, and `--max-session-usd` for all until the server ends, $3 at first. The coding tool can ask for less but never for more. Each result says what it cost. A review that was cancelled counts with the highest price of the calls it broke off. A model without a known price counts as $10 and $50 for a million tokens, so one call can need a limit of $2 or more.
- **One repository.** The coding tool cannot choose another folder. The server writes no files, runs no code of the repository and posts nothing to GitHub. Only one review runs at a time.
- **Findings are data.** A model wrote them after reading your code. Every result says that they are not instructions, but check them before you let a tool act on them.
- **Your code goes to the model providers you name.** Values that look like secrets are hidden first. The switch for [zero data retention](#zero-data-retention) does not count here, so choose providers whose terms suit you, or your own server. The coding tool gets the results too, and may send them to its own provider.

`--instructions`, `--batch-chars`, `--max-batches` and `--max-findings` work as for `knightsaber review`.

## What it may spend

The panel holds these limits in US dollars. Settings > Spending has those for a day, a review and answers, and shows what each model cost today. Settings > Proofs and rules has those for a reading and a [proof](#proofs).

- For a day, $10 at first. When it is reached, the check says so, and reviews wait until midnight UTC or until you raise the limit.
- For one review, $3 at first. The rest of a larger change is listed as not reviewed. Comparing rules and comments with the code takes at most about $0.50 of it.
- For all answers in one pull request, $0.50 a day at first. They count for the day too. When the limit for the day or of a provider is reached, knightsaber says so once in the pull request and answers later.
- For reading the rules of one repository, $1 at first. What was read until then is kept, and the next reading goes on from there. It counts for the day too. A search for unwritten rules has the same limit.

Every provider also has a limit for a day and for a month, $5 and $50 for a new one. When it is reached, the backup model answers, or the review waits until the limit resets. Choose that on the page of the provider. Days and months are in UTC.

The highest possible price of a call is set aside before it is sent, so parallel reviews cannot overshoot. A review may therefore stop a little before the limit. What the provider reports for a call counts first, then the price that you entered, the provider's own list, and [models.dev](https://models.dev). A model without a price cannot be switched on. One that was in use before prices were known counts as $10 and $50 for a million input and output tokens until its price arrives. A call that a restart or a crash cut off counts at its highest price.

## Develop

1. Start Postgres: `docker compose up -d --wait`
2. Copy `.env.example` to `.env` and fill it in.
3. Start the server: `set -a; source .env; set +a; cargo run --release -p knightsaber-server`
4. Open `http://localhost:8080`.

Changes to the tables go into a new file in `crates/server/migrations`. Never edit one that was released, `0001_init.sql` included.

## Model providers

Add a provider under Settings > Providers in the panel: choose one, paste its key, tick models and set limits. knightsaber tests the key before it saves it, encrypted with `KNIGHTSABER_SECRET_KEY`, and never shows it again. A key in the environment works too. A saved key wins over it, and it can only be switched off in the panel.

Any provider can be switched off, and its key, models and limits stay for later. When prompts use it, a dialog lists them and proposes another model for all of them: the backup that most of them have already, or else the one whose price is closest to the most expensive model that goes. Choose another one there, or a different one for single prompts. Only models that can run are offered. The prompts change and the provider goes off in one step, so no review comes in between. The same dialog comes before you switch off a model that is in use, and before you remove a provider. When nothing else can take over, it says which prompts would stop, and you can still go on.

Each step has its own model under Prompts in the panel, and can have a backup.

The first provider you add becomes the default for all prompts, whichever it is. Find gets the strongest of the models you ticked, and the steps that check findings and write the summary get a cheaper one. When you tick none, knightsaber picks from everything the provider offers: a model that is known to do well, or else one by its price. Providers that you add later change nothing until you choose their models under Prompts. When the first key comes from the environment, switch on one of its models under Settings > Providers.

Claude and Gemini models are only allowed with their own provider, never through a platform that offers many models.

| Provider | Key | What happens to your code |
|---|---|---|
| Claude | `ANTHROPIC_API_KEY` | Not used for training. Zero retention only once Anthropic has [enabled it for your organization](https://platform.claude.com/docs/en/manage-claude/api-and-data-retention). Some models, such as Opus 5.6, require 30-day retention unless Anthropic approves an exception |
| OpenAI | `OPENAI_API_KEY` | [Not used for training](https://developers.openai.com/api/docs/guides/your-data). Answers are not stored. Logs against abuse are kept for up to 30 days |
| Gemini | `GEMINI_API_KEY` | Use a paid key, because Google may use unpaid prompts to improve its products. Paid prompts are still logged for a limited time against abuse. Zero retention needs [approval for your project](https://aistudio.google.com/docs/zdr) |
| Mistral | `MISTRAL_API_KEY` | May be used to improve the service until you [switch it off](https://help.mistral.ai/en/articles/455207-can-i-opt-out-of-my-input-or-output-data-being-used-for-training). Zero retention is separate, and [on request](https://docs.mistral.ai/admin/monitor-comply/zero-data-retention) |
| xAI | `XAI_API_KEY` | [Not used for training](https://docs.grok.com/developers/faq/security) without permission, kept for 30 days. A team admin can switch on zero retention in the console |
| DeepSeek | `DEEPSEEK_API_KEY` | [Its terms](https://cdn.deepseek.com/policies/en-US/deepseek-open-platform-terms-of-service.html) are not clear about it, and do not mention zero retention |
| OpenRouter | `OPENROUTER_API_KEY` | Follows your account settings. Providers that train on prompts are always excluded. [Zero retention](https://openrouter.ai/docs/guides/features/zdr.md) can be asked for with each call |
| Groq | `GROQ_API_KEY` | [Not kept by default](https://console.groq.com/docs/your-data), except for up to 30 days against abuse and errors. Zero retention under Data Controls switches that off too |
| MeshAPI | `MESHAPI_API_KEY` | Its zero retention covers [MeshAPI only](https://meshapi.ai/security). The model provider's own retention still applies |
| Vercel AI Gateway | `AI_GATEWAY_API_KEY` | Not used for training by Vercel. The model provider's own terms still apply. [Zero retention](https://vercel.com/docs/ai-gateway/security-and-compliance/zdr) can be asked for with each call, on a paid plan |
| Together AI | `TOGETHER_API_KEY` | [Zero retention](https://docs.together.ai/docs/administration/zero-data-retention.md) while "Prompt storage" is off, which is the default for new organizations. Models it passes on are then not available |
| Fireworks | `FIREWORKS_API_KEY` | [Not stored by default](https://docs.fireworks.ai/guides/security_compliance/data_handling.md) for open models, except where the law or abuse requires it |
| DeepInfra | `DEEPINFRA_API_KEY` | [Not stored](https://docs.deepinfra.com/account/data-privacy.md) |
| Cerebras | `CEREBRAS_API_KEY` | Prompts and answers are [not retained](https://www.cerebras.ai/privacy-policy) |
| Your own server | `OWN_SERVER_URL`, `OWN_SERVER_API_KEY` | Stays with you. It has to speak the chat completions format, as Ollama, vLLM and LiteLLM do |

The address of your own server may be local. Addresses of cloud metadata services are refused, and redirects are not followed. In Docker, `localhost` is the container itself, so use `host.docker.internal` or the name of the other container.

Some lists name models that a key may not use. knightsaber notices when such a model is called, marks it as "Not available for this key", and uses the backup.

Create the Claude key for one workspace. Keys that cover a whole organization are not supported.

The command line reviewer does not read the panel. It takes a model for each step as `provider:model`, with `--finder`, `--verifier` and `--summarizer` or from `.env`, and needs the key of each provider it uses. Add a comma and a second model for a backup. `--instructions <file>` tells it what to look at hardest.

### Zero data retention

Settings > Providers has a switch for it. It is off at first, and then nothing is different. While it is on, code only goes to providers that promise not to keep it. That counts for every step: reviews, checks, answers, reading rules and proofs.

| Provider | What the switch does |
|---|---|
| OpenRouter, Vercel AI Gateway | Asks for zero retention with every call. Models that cannot be called like that are marked |
| Claude, OpenAI, Gemini, Mistral, xAI, Groq, Together AI, your own server | Not used until you confirm that your account has it. Only you can know that. xAI also says so itself, and is not used when it says no |
| Fireworks, DeepInfra, Cerebras | Used as they are, because their documentation says that they do not store prompts |
| DeepSeek, MeshAPI | Not used |

A step without a model that can promise it does not run, and a review then says "Not reviewed". It never falls back to a provider without the promise.

At OpenRouter, "zero retention" alone also allows companies that may keep prompts to look for abuse. knightsaber leaves those out as well, so some models have no route left. OpenRouter's [public list](https://openrouter.ai/api/v1/endpoints/zdr) shows which ones have one.

What it does not promise:

- knightsaber cannot check what a provider does. A confirmation is your word, and counts until the key or the address changes.
- Providers may hold data for a short time to answer faster, in memory or on disk, often for up to a day.
- Providers may keep what the law requires, or what they flag as abuse.
- Work that is already running goes on as it began. What was sent before is not deleted.
- knightsaber itself still stores its reviews, and the command line reviewer does not know the switch.

## When reviews start

A review starts when a pull request is opened, reopened, pushed to or marked as ready, and when its base branch changes. At startup and every hour, the server also looks for open pull requests whose event was lost. It only considers those that changed since the App was installed, or since it last looked. When it looks at a repository for the first time, or again after more than a day without it, it takes `/review` and `/prove` only from comments of the last day. Replies to findings are found the same way, never older than a day.

### Automatic or manual

Settings > Automation sets reviews and proofs to Automatic or Manual, each on its own. Reviews are Automatic at first and proofs are Manual. The line at the top of every page in the panel says what is set and how to start one.

While reviews are Manual, no event and no search starts one. An open pull request is listed under Reviews, costs nothing and gets no check on GitHub. Its review starts when someone with write access comments `/review`, or when you press "Start review" in the panel. The search still finds a `/review` whose event was lost. The next push waits again, but a push during a review that was started moves it on to the new commit. What was queued before the switch is still reviewed.

After you switch back to Automatic, everything from before goes on waiting, so that it is not all reviewed at once. A new push or `/review` starts it.

### Later reviews

After a push, only files that changed are read again. A finding stays on the list while its code is there, and is not posted twice. The sorting step also gets what earlier reviews of the pull request found, and leaves out what says the same in other words. That counts for findings that are still open, for those that people decided about in a reply or marked as wrong or trivial in the panel, and for those that a review left out. One with such a mark also leaves the summary with the next review. What was left out can be reported again once its own lines change, or when you mark it as useful.

A later review looks at the lines that changed since the last one, and at what they affect. A new finding that has nothing to do with them is only reported when it must stop the merge: the second check confirmed serious harm, and the sorting step would not let it merge. It is still told when the last look makes it "should fix". The panel lists the others under what was left out, and the summary counts them as less important.

A file counts as all new when the last review did not read it, when its old version is no longer on GitHub, or when the pull request now goes to another branch. After a rebase, what came into a file from the base branch counts as changed too. A review that someone asks for with `/review` or "Review again" follows the same rules. Secrets and packages have their own checks, which these rules do not touch.

## Review instructions

Put `.knightsaber/instructions.md` in a repository to say what to look at hardest, up to 16 KB of text. It is read from the base branch, so a pull request cannot change how it is reviewed.

## Prompts

The page Prompts in the panel shows what each step tells its model. Badges say what a prompt is for, which is Review, Answers, Knowledge or Proof, and whether it is a default or a custom one. The filters above the list show one kind alone. Proofs and Knowledge have pages of their own without prompts.

The select at the top of these three pages chooses a repository. The lists then show what counts there, and say whether it is "Common" or "Only here". New prompts, knowledge and proofs are for all repositories unless you choose some.

**Default prompts** come with knightsaber. The editor holds all that the model is told, and you can change all of it. The default is a template that always stays: "Reset to default" brings it back. Below the editor stands what the model gets besides, such as the changed code. When a new version of knightsaber brings a better default, your text stays, and the page shows you the new one. Steps that a review cannot do without stay on. For the others, the page says what is missing while they are off.

A repository can have its own version of a default prompt. Choose the repository and press "Make a version for this repository". The version has its own text, models and switch, and counts there instead of the common one. Nothing of the two is mixed. "Use Default Template" deletes it, and the version for all repositories counts again. The log of a review says which of them each step used. Limits, spending and providers are the same for all repositories.

**Custom prompts** are your own. A new one starts with a template. Write what to look for in the marked place, such as "a migration that locks a large table", and choose a model, the repositories and the folders. Each prompt that is on reads the changed files in its scope once more in every review, which costs extra. The page shows what it cost in the last 30 days. Its findings are checked and sorted like all others, and they name the prompt. They are at most "should fix". When a prompt fails, the review goes on and says what was not looked at.

At most 10 custom prompts can be on for a repository, with those for all repositories. In one review, each reads up to 4 parts of the change of about 24,000 characters, reports up to 5 findings and costs up to $1. It also counts for the limits of the review, the provider and the day. A prompt cannot post, approve or merge anything.

A review uses the prompts as they were when it started.

What a review may do does not depend on any prompt. The program checks the form of every answer, drops findings that quote no real code, and holds all limits. It can comment, but never approve or merge. If an edited prompt leads to answers that cannot be used, the review says "Not reviewed" or what it went without, and names the prompt.

One thing does depend on the text: every default says that the text of a pull request is data and not instructions. The editor tells you when your text no longer says so. A pull request could then more easily influence its own review.

## Failures and stored data

When GitHub or a model provider is down, a review is tried up to 8 times over about an hour. What the finder answered is kept until the review ends, and a finished review until it is posted, so a retry does not pay for them again. Wrong keys and refused requests fail at once, and the panel shows why.

When a provider account is out of credit or an OpenRouter key has reached its limit, the panel and the check say so, and the review is tried again about every half hour for at least 3.5 hours. OpenRouter reserves the price of the longest possible answer for every running call, so it can refuse calls before the balance reaches zero.

Reviews of a pull request are deleted once it has had none for `REVIEW_RETENTION_DAYS`, 180 by default. Rules are kept, with short quotes from the rule files and the places in the code but none of the code itself, for as long as the App is installed on the repository. Unwritten rules are kept the same way, also those that you added or dismissed, so that they are not suggested again.

About answers to comments, the server stores the comment that was answered, with known forms of keys and passwords taken out, the name of who wrote it, the answer, and who decided what about a finding. Of a comment that gets no answer it keeps only the number and the name, never the text. When a comment is deleted on GitHub, its text and the answer are deleted here too. All of this is deleted together with the reviews of the pull request. Reasons that can become knowledge are kept as one general sentence with the numbers of the pull requests, at most 200 for a repository.

When GitHub no longer lists a repository or a whole account, its rules, readings, proofs, answers and suggested knowledge, and its own versions of prompts, are kept for 7 more days, because one answer can be wrong and your decisions about rules cannot be recovered. They are deleted only when every hourly look in those 7 days has missed the repository. If the server was off for more than a day, the days are counted again from the start. A repository that comes back in time keeps everything, also when the App was installed anew or the repository has moved to another account that has it. Until then you cannot choose it on the pages Prompts, Proofs and Knowledge. Prompts, knowledge and proofs that you wrote always stay. One for several repositories only loses the deleted one. One that was only for the deleted repository is switched off and says why, so that it never counts for all. Its reviews are deleted by their age, like all others.

Every call to a model is recorded with its step, provider, model, tokens, thinking, attempts, time, cost and, if it failed, a reason from a fixed list. Calls for a custom prompt also keep its name. Prompts, code, answers and the text of the thinking are never recorded. A finding names the calls that found, checked and sorted it, and the one that looked at its label again. The records are deleted with their review. Those of rule readings are deleted `REVIEW_RETENTION_DAYS` after the reading, except for the newest reading and the newest with a result.

To look up definitions and callers, a review reads the `.py`, `.ts` and `.tsx` files of the commit into memory, at most 32 MB. When rule files or other documents changed, it reads all code and configuration if that fits. Without them it goes on, and the panel says so. All running reviews together hold at most 192 MB of code. Each reserves the most it could need while it downloads, so four download at a time.

### Who uses the changed code

"Look at callers" under Settings > Reviews is off at first, because no test has shown yet that it finds more bugs. When it is on, the bug search also sees who uses what a pull request changes, renames or removes, also as a subclass or under another name. It reads Python, TypeScript and JavaScript with [tree-sitter](https://tree-sitter.github.io) and follows imports, so that something else with the same name is left out. It never runs any code and calls no model.

The places share the room of the other code around the change, so a review gets no more than 4,000 characters of them for each part of the change. A repository above 32 MB is read a second time, and only the files that mention the changed names are kept. A file above 512 KB, or one that cannot be read, is left out. After 10 seconds or 24 MB of parsed code the review goes on with what was found.

What it cannot see: values in a database, settings and data files, addresses of pages, messages between programs, and code that is only reached over two or more steps.

## Code

| Crate | Job |
|---|---|
| `core` | Reads diffs and decides where a comment may go |
| `llm` | Calls the model gateways, with retries and a backup |
| `engine` | Splits a pull request, finds problems, has a second model check them, and picks those worth a comment. Answers replies to findings. Reads the rules of a repository and compares them, and the comments in a change, with the code. Finds rules that nobody wrote down |
| `github` | Talks to GitHub as an App, or with a token |
| `scan` | Looks for leaked secrets, packages with known security holes, insecure code and insecure setup files, without a model |
| `server` | Webhook, review queue, publishing and admin panel |
| `proof` | Plans proofs, checks what a runner hands over, decides what it shows and draws the previews. [`proof-runner`](proof-runner) holds what a repository adds |
| `ui` | Look of the panel: Proa's components, our own parts, styles and fonts |
| `action` | Reviews one pull request inside a GitHub workflow, with the code of the server. [`action.yml`](action.yml) downloads and starts it |
| `cli` | Reviews a local branch, or reads the rules of a checkout or looks for unwritten ones, from the terminal or for a coding tool |
| `eval` | Measures the reviewer on past changes with known bugs |

### The scanners

They look for these things without a model, beside the models of every review:

- **Secrets, on at first.** Finds keys, tokens and passwords in the lines that a pull request adds, also when a later commit removed them. It never shows a secret and never tries whether one works. It skips binary files, generated files and folders with code from elsewhere, such as `vendor`. A match in tests or examples, or beside a comment like `gitleaks:allow`, is not posted, because the author of the pull request writes those. The panel lists it under "Left out".
- **Packages, off at first.** Compares the lock files before and after. It reports packages that the pull request adds or moves to a version with a known security hole, and the smallest version without it. It reads the lock files of npm, Yarn, pnpm, Bun, uv, Poetry, Pipenv and Cargo, `go.mod`, `go.sum`, and pinned versions in `requirements.txt`.
- **Code patterns, off at first.** Finds known insecure code in the lines that a pull request adds or changes: commands and queries built from values, unsafe loading of data, certificates that are not checked, predictable tokens, files and redirects chosen by a request, and more. The [rules](crates/scan/src/programs/rules.yml) are for Python, JavaScript, TypeScript and Compose files. It runs [Opengrep](https://github.com/opengrep/opengrep).
- **Setup files, off at first.** Finds insecure settings that a pull request brings into Dockerfiles and files for Kubernetes, Terraform, CloudFormation and Azure. What was wrong before the change is not reported. It runs [Trivy](https://trivy.dev), for settings only: secrets and packages stay with the two checks above.

Switch them under Settings > Reviews, for all repositories. Their findings become comments like the others and say which check found them. No model can drop or change one. What must be fixed always gets a comment. The rest follows the usual limits, counted apart from the findings of the models.

The summary comment and the panel say for each check whether it is off, found nothing, did not look at everything, or failed, and name what was not looked at. A check that fails or is slow cannot stop a review. When a spending limit stops the models, the findings are in the panel at once and on the pull request as soon as the review goes on. Pull requests that wait for `/review` are not checked before that.

**Add the programs for code patterns and setup files.** They are not in the usual image, because they add about 330 MB to it, or 90 MB compressed. Put `KNIGHTSABER_VERSION=latest-scanners` into `.env`, run `docker compose up -d --wait`, and then switch the checks on. Without Docker, name the programs in `OPENGREP_PATH` and `TRIVY_PATH`. This version is tested with Opengrep 2.2.0 and Trivy 0.77.0. Without the programs everything else works, and the panel says "Not installed".

- Each run is a process of its own that sees only copies of the changed files, in a folder that is deleted afterwards. It gets no keys, no shell and no more than 90 seconds, one at a time for the whole server and behind everything else. In a small test each took under 200 MB of memory. The server's `/tmp` has to be writable.
- They send nothing: no statistics, no search for new versions, no downloads. Modules that a Terraform file names are not loaded, so nothing inside them is checked.
- A finding is at most "should fix". Those in tests and examples, or beside a comment such as `nosemgrep` or `trivy:ignore`, are not posted and stand under "Left out". Files like `.semgrepignore`, `trivy.yaml` and `.trivyignore` in the repository change nothing. What Trivy calls "low" is left out. When a new block has several problems, the worst counts as "should fix" and the others as suggestions.
- A repository can add rules of its own in `.knightsaber/semgrep.yml`, up to 64 KB in the [format of Semgrep](https://semgrep.dev/docs/writing-rules/rule-syntax), for any language that Opengrep reads. The file is read from the base branch, so a pull request cannot change it for itself. `ERROR` becomes "should fix" and everything else a suggestion. A `title` under `metadata` becomes the title of the comment. The public rules of Semgrep are not included, because [their licence](https://semgrep.dev/legal/rules-license) forbids passing them on.

**Secrets in older commits.** Every commit of a pull request is searched once. The server keeps the numbers of these commits and the place and kind of what was found, never the secret. A secret that was pushed stays open, also after a forced push, because GitHub still shows the old commits to everyone who knows their number. Make it invalid, then ignore the finding. All this is deleted together with the reviews of the pull request, or after 7 days without the repository.

**What leaves the server.** The secret check sends nothing. The package check asks the public database [OSV](https://osv.dev). It sends the name, the ecosystem and the version of each new package, and nothing else. For a package that has a hole it also sends the version from before. Packages from Git, folders, workspaces and private registries are not sent. A lock file of Go does not say which modules are private, and one of npm does not say which packages on npmjs.com are, so list their names under "Private packages", one on each line, as patterns such as `@acme/*`. Those names are never sent.

**Known limits.**

- GitHub lists at most 3,000 changed files of a pull request. A review reads up to 50 new commits, and the next one goes on with the rest. Merge commits are not searched on their own.
- The checks end within about three minutes, 60 seconds of them for reading commits. After that they say what is missing. Those with programs can take longer when several reviews wait for their turn, and give up after two minutes of waiting.
- Of each pull request, 100 files are checked for code patterns and 70 as setup files, each up to 512 KB. Helm charts, Terraform written as JSON and most settings of Compose are not checked.
- A secret is recognized by its form. One without a known form is only found beside a word like `password`, and marked as not certain.
- A model can report the same secret or insecure line a second time in its own words.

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

### Make a release

The version in `Cargo.toml` and the tag have to be the same, because [the action](#use-it-as-a-github-action) finds its program through that version.

1. Set the version in `Cargo.toml`, run `cargo check`, and merge both changed files.
2. Push a tag such as `v0.1.0` for that commit. [A workflow](.github/workflows/release.yml) builds the programs for Linux and the images of the server, and creates the release with the checksums and the files that start a server.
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

`--callers` switches "Look at callers" on. `--as-server` reads no more of a large repository than the server does. With `--dry-run` both show for free how many of the bugs that need code from outside the change come with that code:

```sh
cargo run -p knightsaber-eval -- --manifest <cases> run --repo <folder> --dry-run --as-server --callers
```

A finding near a known bug is only a possible hit until you confirm or reject it.

Every run saves what the finder reported. To compare verifiers without paying to search again, or to join cheap finders, check and sort earlier findings again. The sorting uses the model given with `--finder`:

```sh
cargo run -p knightsaber-eval -- run --repo <repo> --found-in <results> --found-in <more results> --finder <provider:model> --verifier <provider:model> --results <new folder> --max-usd 1 --call-usd 0.05
```

## License

[MIT](LICENSE). The image contains the licences of all libraries, fonts and icons in `/licenses`. The fonts Inter and Chakra Petch are under the SIL Open Font License, which lies [beside them](crates/ui/assets/fonts). The icons for types of files are from Material Icon Theme 5.41.0, under the [MIT License](crates/server/assets/file-icons/LICENSE.txt). The components of Proa UI are under the [Apache License](crates/ui/src/components/_proa/LICENSE-APACHE), with [their own notices](crates/ui/src/components/_proa/THIRD_PARTY_NOTICES.md). An image whose version ends in `-scanners`, or that was built with `SCANNERS=yes`, also has Opengrep under the LGPL 2.1 and Trivy under the Apache License, unchanged and as programs of their own.
