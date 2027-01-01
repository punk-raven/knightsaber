<p align="center">
  <img src="crates/ui/assets/brand/logo.svg" width="96" height="96" alt="" />
</p>

<h1 align="center">
  <img src="crates/ui/assets/brand/wordmark.png" width="480" alt="knightsaber" />
</h1>

knightsaber reviews pull requests on GitHub. It comments on the lines that need attention, offers one-click fixes, and sums up each change with a score. You run it yourself, with your own GitHub App and the AI provider you choose.

- **Reviews** find bugs, security holes, access problems and missing tests. A second model checks each finding before anyone sees it.
- **Proofs** open the old and the new version of your app in a browser and record whether the change does what it says.
- **Answers** let you reply to a finding like to a colleague: ask why, disagree, or set it aside.
- **Knowledge** makes reviews follow the rules of your team, from files like `AGENTS.md`, from a guide in another repository or written in the panel. [Built-in guides](docs/knowledge.md#rule-packs) add usual mistakes in eight languages, GitHub workflows and apps that use AI models. It can also remember what merged pull requests changed.
- **Security checks** look for leaked secrets, vulnerable packages, insecure code, packages that do not exist, insecure setup files and shortcuts such as skipped tests, without a model.

It never approves, merges or closes anything, and the server never runs code from a pull request.

## Choose how to run it

| | [Your own server](#set-up-your-own-server) | [GitHub Action](#set-up-the-github-action) |
|---|---|---|
| Best for | A team or several repositories | Trying it on one repository |
| You need | Docker and a key of an AI provider | A key of an AI provider |
| Reviews with summary, line comments and fixes | Yes | Yes |
| Admin panel, answers to replies, proofs, rules of your team, security checks | Yes | No |
| Later pushes | Reads only what changed | Reads the whole PR again |

Both are free. Your AI provider bills you for the models.

## Set up your own server

You need Docker with Compose, a GitHub account, and a key of one [AI provider](#ai-providers).

**1. Start it**

```sh
mkdir knightsaber && cd knightsaber
curl -fsSL --remote-name-all https://github.com/punk-raven/knightsaber/releases/latest/download/{compose.yaml,setup.sh}
sh setup.sh
docker compose up -d --wait
```

`setup.sh` writes random passwords into a file named `.env`. Keep that file, and keep a copy of `KNIGHTSABER_SECRET_KEY` from it somewhere safe: saved keys cannot be read without it.

**2. Sign in**

Open `http://localhost:8080`. This shows your password:

```sh
grep ADMIN_PASSWORD .env
```

**3. Follow the four steps of the setup**

1. **GitHub App.** Enter your organization, or choose your own account, and press Create. The server makes a private App named `knightsaber-<organization>`, or `knightsaber-<account>` without an organization. Leave the address empty when you run it on your own computer. The page then shows how to add the logo.
2. **Repositories.** Install the App and choose the repositories to review.
3. **AI provider.** Paste your key. The server tests it and proposes models.
4. **Start.** Choose Silent or Live, and how much a day may cost.

**4. Get your first review**

In the panel, open Reviews, choose a repository, enter the number of a pull request and press "Start review".

In **Silent** mode, reviews appear only in the panel, so you can judge them first. In **Live** mode, they are posted on GitHub. You can switch at any time under Settings.

### Let reviews start by themselves

GitHub cannot reach `localhost`, so a server without a public address looks for new pull requests at startup and once an hour. With an https address, reviews start right after each push. Put your HTTPS proxy or tunnel in front of port 8080 and enter the address in the setup. [The server guide](docs/server.md#on-a-server-or-a-hosting-service) covers this, hosting services, all settings, backups and upgrades.

### Upgrade

[Back up the database first](docs/server.md#backup-and-upgrade), because an older version cannot read the tables of a newer one. Then run `docker compose pull && docker compose up -d --wait`. If `KNIGHTSABER_VERSION` in `.env` names a version, change it first, and keep the ending `-scanners` if it has one, such as `0.2.2-scanners`. Without it the checks for [code patterns and setup files](docs/security-checks.md) say "Not installed".

## Set up the GitHub Action

**1.** Save the key of your AI provider as a secret of the repository, under Settings > Secrets and variables > Actions.

**2.** Add `.github/workflows/knightsaber.yml` on the default branch. If you use another provider, replace `OPENROUTER_API_KEY` with [the name of its key](#ai-providers).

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
      - uses: punk-raven/knightsaber@v0.2.1
        env:
          OPENROUTER_API_KEY: ${{ secrets.OPENROUTER_API_KEY }}
```

**3.** Open a pull request. The review appears as a summary and comments on lines.

One run costs at most $3. `max-usd` changes that. [The guide to the Action](docs/action.md) covers choosing models, forks, and comments under the name of your own App.

## Use it on a pull request

Anyone with write access can use these in a comment, each on a line of its own:

| Write | What happens |
|---|---|
| `/review` | Reviews the newest commit, if it has no review yet or the last one failed. Goes on with a review that stopped at a limit. Pull requests of people without write access wait for this |
| `/prove` | Starts a [proof](#proofs). Only with your own server |

Below a finding, with your own server and answers set to Live:

| Reply | What happens |
|---|---|
| A question | It explains the finding |
| Why the finding is wrong | It looks again, and drops the finding when the code proves you right |
| `fixed` | It checks the newest commit |
| `won't fix` | It sets the finding aside, with your name |
| `reopen` | The finding counts again |

### What a review contains

- A score from 1 to 5, which follows a [fixed rule](crates/server/src/score.rs) and is not a model's opinion
- What changed in which files, and what to look at first
- Findings marked as must fix, should fix or suggestion, on their lines, with a one-click fix where that is safe
- A prompt that hands the findings to your coding agent
- What was not reviewed, and why

Smaller findings are folded into the summary. The panel also lists what was left out, with the reason.

[More about reviews](docs/reviews.md): who gets one, when they start, later pushes, answers and the ticket check.

## Make it fit your team

Everything here is in the panel. Prompts, proofs and knowledge can be for all repositories or only for some.

| Page | What you do there |
|---|---|
| Reviews | Read reviews and diffs, start one, mark findings as useful, trivial or wrong |
| [Prompts](docs/prompts.md) | Read and change what each step tells its model, choose models, add checks of your own |
| [Proofs](docs/proofs.md) | See results and videos, and write down what has to work every time |
| [Knowledge](docs/knowledge.md) | Let it read your rule files, confirm the rules, and add your own |
| Logs | See the tokens, time and cost of every call to a model |
| Settings | Silent or Live, automatic or manual, checks, spending limits, providers and GitHub accounts |

To tell reviews what to look at hardest, you can also put `.knightsaber/instructions.md` into a repository. This works with the Action too.

### Proofs

A proof needs a few files in the repository:

1. An App from the setup already has the permissions. If yours is older, give it the repository permission "Actions: Read and write" on GitHub, and approve it for the account that installed it. The button in the next step also needs "Contents" and "Workflows".
2. In the panel, open Proofs > Set up, choose the repository and press "Open the pull request". Or [use the command](docs/proofs.md#the-setup-pull-request).
3. In `.knightsaber/PROOF.md` there, write what the app does and how it starts. [This example](examples/proof-shop/.knightsaber/PROOF.md) shows how.
4. Comment `/prove` on a pull request.

It runs in GitHub Actions of that repository. [More about proofs](docs/proofs.md).

### Security checks

The checks for secrets and shortcuts are on from the start. Switch on the others under Settings > Reviews. The checks for code patterns and setup files need two more programs, which come with a larger image. Put this into `.env` and run `docker compose up -d --wait`:

```sh
KNIGHTSABER_VERSION=latest-scanners
```

[More about the security checks](docs/security-checks.md).

## AI providers

Add a key in the panel under Settings > Providers, or set it in the environment. The Action takes it from the environment. Providers that offer the same model [share the work](docs/providers.md#the-same-model-at-several-providers), and another one steps in when one is out of credit.

| Provider | Name of the key |
|---|---|
| Claude | `ANTHROPIC_API_KEY` |
| OpenAI | `OPENAI_API_KEY` |
| Gemini | `GEMINI_API_KEY` |
| Mistral | `MISTRAL_API_KEY` |
| xAI | `XAI_API_KEY` |
| DeepSeek | `DEEPSEEK_API_KEY` |
| OpenRouter | `OPENROUTER_API_KEY` |
| Groq | `GROQ_API_KEY` |
| MeshAPI | `MESHAPI_API_KEY` |
| Vercel AI Gateway | `AI_GATEWAY_API_KEY` |
| Together AI | `TOGETHER_API_KEY` |
| Fireworks | `FIREWORKS_API_KEY` |
| DeepInfra | `DEEPINFRA_API_KEY` |
| Cerebras | `CEREBRAS_API_KEY` |
| [Your own servers](docs/providers.md#your-own-servers), such as Ollama, LM Studio, vLLM, llama.cpp or LiteLLM | `OWN_SERVER_URL`, `OWN_SERVER_API_KEY` |

[What each provider does with your code](docs/providers.md), and how to use only those that promise not to keep it.

### What it costs

The price depends on the models, the size of the change and the guides that are on, which are compared with it in calls of their own. The server never spends more than your limits, which start at $10 a day, $5 a day for a provider added in the panel, $3 for a review and $2 for a proof. [More about spending limits](docs/providers.md#what-it-may-spend).

## Benchmarks

On the [offline benchmark of Code Review Bench](https://codereview.withmartian.com/?mode=offline), 50 public pull requests with 158 known issues ([source](https://github.com/withmartian/code-review-benchmark)), these setups worked best. Precision is the share of findings that are on the list of known issues, recall the share of known issues that were found, and F1 balances the two. Choose the models under Prompts in the panel.

| You want | Find | Verify | Sort, Weigh the findings | F1 | Precision | Recall | Cost per review | Time per review |
|---|---|---|---|---:|---:|---:|---:|---:|
| The best result | Gemini 4 Hydrogen | Claude Haiku 5.5 | Claude Sonnet 5.6 | 52.8% | 51.2% | 54.4% | ≤ $0.41 | 3 min 17 s |
| The best result without Claude | Gemini 4 Hydrogen | GPT-6 Luna | Qwen4-Max | 52.6% | 47.9% | 58.2% | ≤ $0.40 | 3 min 35 s |
| A middle way, one key | Claude Sonnet 5.6 | Claude Haiku 5.5 | Claude Sonnet 5.6 | 47.4% | 44.0% | 51.3% | ≤ $0.28 | 1 min 09 s |
| The lowest price and time | Claude Sonnet 5.6 | Claude Haiku 5.5 | Claude Sonnet 5.6, weighing off | 41.4% | 34.8% | 51.3% | $0.20 | 44 s |

We measured this ourselves in December 2026. From January 2027, the setups with Gemini cost up to about $0.12 more, because Google raises a price. The best setup would be in place 7 among 21 other tools, whose F1 goes from 14.1% to 65.8%. The site opens on its online tracker, which scores other pull requests in another way, so its numbers cannot be compared with these. [All benchmarks](BENCHMARKS.md) has the comparison, every setup we tried, a second benchmark with another order, and the limits of these numbers.

## Your code and your data

- Your server talks to GitHub and to the AI providers you choose. The code of a change goes to those providers, and known forms of keys and passwords are taken out first.
- The package check sends the names and versions of new packages to the public database [OSV](https://osv.dev). The check for package names, off at first too, asks npm, PyPI and crates.io whether a new package exists. Names that you list as private are never sent.
- The key of the App and your API keys are saved encrypted. Reviews are deleted after 180 days without a new one.

[What is stored, and for how long](docs/data.md).

## How it works

1. A model reads the change and the code around it, and lists possible problems.
2. A second model checks each one against the code. What it cannot confirm is dropped or marked with "📡 Please check".
3. A last step sorts the rest, compares it with the change once more, and keeps only what somebody is likely to fix.
4. Beside that, the security checks run without a model. No model can drop what they find.
5. The server posts the summary, the comments and the score.

knightsaber is one program written in Rust, with a Postgres database. The code is in [`crates`](crates), split by job, and the [development guide](docs/development.md) explains each part.

| Guide | What it covers |
|---|---|
| [Server](docs/server.md) | Settings, hosting, the GitHub App, backup and upgrade |
| [Action](docs/action.md) | Inputs, forks, models, your own App |
| [Reviews](docs/reviews.md) | What is posted, when reviews start, answers, ticket check |
| [Prompts](docs/prompts.md) | Default and custom prompts |
| [Proofs](docs/proofs.md) | How a proof decides, automatic proofs, your own proofs |
| [Knowledge](docs/knowledge.md) | Written and unwritten rules, your own knowledge, rule packs and style guides, merged pull requests |
| [Security checks](docs/security-checks.md) | What each check finds, and its limits |
| [Providers and spending](docs/providers.md) | Models, data retention, limits |
| [Stored data](docs/data.md) | Failures, retries, what is kept |
| [Coding tools](docs/coding-tools.md) | Review a local change through MCP, before the pull request |
| [Benchmarks](BENCHMARKS.md) | Scores, cost and time of each setup, and other tools |
| [Development](docs/development.md) | Build, test, measure and release |

## Develop

[Development](docs/development.md#develop) explains how to build, start and test it.

Want to help? The [contribution guide](CONTRIBUTING.md) explains how to report a bug and how to send a change.

## License

[MIT](LICENSE). The image contains the licences of all libraries, fonts and icons in `/licenses`. The fonts Inter and Chakra Petch are under the SIL Open Font License, which lies [beside them](crates/ui/assets/fonts). The icons for types of files are from Material Icon Theme 5.41.0, under the [MIT License](crates/server/assets/file-icons/LICENSE.txt). The components of Proa UI are under the [Apache License](crates/ui/src/components/_proa/LICENSE-APACHE), with [their own notices](crates/ui/src/components/_proa/THIRD_PARTY_NOTICES.md). An image whose version ends in `-scanners`, or that was built with `SCANNERS=yes`, also has Opengrep under the LGPL 2.1 and Trivy under the Apache License, unchanged and as programs of their own.
