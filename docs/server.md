# Your own server

How to run, configure and maintain a server. The [README](../README.md#set-up-your-own-server) has the short way.

Free for everyone. Each server makes a GitHub App of its own, so no code and no key goes through anybody else. You need Docker with Compose and a key for at least one model provider. The provider bills you for the models.

## 1. Start it

```sh
mkdir knightsaber && cd knightsaber
curl -fsSL --remote-name-all https://github.com/punk-raven/knightsaber/releases/latest/download/{compose.yaml,setup.sh}
sh setup.sh
docker compose up -d --wait
```

This downloads the image `ghcr.io/punk-raven/knightsaber`, for x64 and arm64. The script makes a `.env` with random passwords and never changes a value that is already there. Keep both files in this folder, and run every `docker compose` command below there. The panel is then at `http://localhost:8080`, and only this machine can reach it. `PORT` in `.env` changes the port.

GitHub cannot send events to `localhost`. The server looks for new pull requests once an hour, and "Review a pull request" in the panel starts a review at once. [With an https address](#on-a-server-or-a-hosting-service), reviews start by themselves right away.

## 2. Sign in and follow the setup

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

1. Download the [logo](../crates/ui/assets/brand/icon-512x512.png).
2. In the settings of the App on GitHub, find Display information. Press "Upload a logo", choose the file, then press "Set new avatar".
3. Enter `#fbe806` as the badge background color. The field appears after the upload.

The account that owns the App is allowed by itself. Add others under Settings > GitHub. Everything from accounts that are not allowed is ignored and costs nothing.

Home shows how things stand with GitHub. While the App is installed nowhere, it has the button Connect GitHub, which leads to the installation and back. After that, the button has the name of your account and opens the list of repositories: choose one to see only its numbers and reviews, or add more. The amount spent today is always that of all repositories.

## 3. Try it silently, then go live

A new server is in Silent mode: it saves reviews and posts nothing. Open a few pull requests. Under Reviews in the panel, choose View review and mark the findings as useful, trivial or wrong. The panel adds the marks up for each finder model, and they never leave the server. Logs shows every question to a model with its tokens, time and cost, but never code or prompt text. When you like what you see, switch to Live under Settings.

## Settings

Put these into `.env`, then run `docker compose up -d`. [.env.example](../.env.example) lists all of them. Values from there win over what was entered in the setup, except for keys of model providers: a key that is saved in the panel wins over the one in `.env`, so replace a saved key under Settings > Providers.

| Setting | Meaning | Default |
|---|---|---|
| `ADMIN_PASSWORD` | For the panel, at least 16 characters. The server does not start with one that is easy to guess, such as `password12345678`. Changing it signs everyone out | Required. `setup.sh` makes one |
| `KNIGHTSABER_SECRET_KEY` | Encrypts the GitHub App and the API keys that are saved in the panel. At least 32 characters. Keep a copy, because they cannot be read without it | `setup.sh` makes one. Without it nothing secret can be saved in the panel |
| `POSTGRES_PASSWORD` | Only for Docker. Letters and digits | Required there. `setup.sh` makes one |
| `DATABASE_URL` | Postgres 18, if possible with [pgvector](#postgres-with-pgvector). `compose.yaml` sets it | Required |
| `PUBLIC_URL` | The https address of this server, such as `https://reviews.example.com`, without a path. The pictures in comments then come from this server, and otherwise from this project on GitHub | The address from the setup, if you entered one |
| `TRUSTED_PROXIES` | Addresses or networks of your HTTPS proxy, such as `172.16.0.0/12`. Only these may say in `X-Forwarded-For` who is calling. Set it behind a proxy, or everyone shares one limit for failed sign-ins | None. Docker's networks in `compose.yaml` |
| `GITHUB_CLIENT_ID`, `GITHUB_WEBHOOK_SECRET`, `GITHUB_PRIVATE_KEY_PATH` | [An App from the environment](#an-app-from-the-environment). Set all of them or none | None. The setup makes an App |
| `ALLOWED_ACCOUNTS` | GitHub users and organizations to work for, with commas in between, besides those allowed in the panel. Change it when an account is renamed | None. Required with an App from the environment |
| `OPENROUTER_API_KEY` and [others](providers.md#model-providers) | Keys of model providers, if you do not want to save them in the panel | None |
| `OPENROUTER_URL` and others | Another address for a provider, such as that of a [proxy](providers.md#model-providers) | The address of the provider |
| `OWN_SERVER_URL`, `OWN_SERVER_API_KEY`, `OWN_SERVER_KEY_HEADER` | [Your own server](providers.md#your-own-servers), its key, and the header for the key if that is not `Authorization: Bearer`. More servers can be added in the panel | None |
| `GITHUB_API_URL`, `GITHUB_WEB_URL` | Where GitHub is, for programs and in a browser | `https://api.github.com`, `https://github.com` |
| `PRICE_CATALOG_URL` | Prices for providers that do not tell theirs. Asked once a day, and again within minutes when it fails. Leave it empty to do without | `https://models.dev/api.json` |
| `REVIEW_BOTS` | `true` also reviews pull requests of bots like Dependabot and Renovate without being asked | `false` |
| `FIRST_START_REVIEWS` | How many open pull requests the first search of an account reviews, newest first. It finds only those that changed after the App was installed | `5` |
| `PARALLEL_REVIEWS` | Reviews at the same time | `8` |
| `REVIEW_RETENTION_DAYS` | Reviews of a pull request are deleted once it has had none for this long | `180` |
| `DATABASE_CONNECTIONS` | | `20` |
| `KNIGHTSABER_VERSION` | Only for Docker. The version of the image, such as `0.1.0`. `latest-scanners` or `0.1.0-scanners` also has the programs that check [code patterns and setup files](security-checks.md) | `latest` |
| `OPENGREP_PATH`, `TRIVY_PATH` | Where these programs are, without Docker | `/usr/local/bin/opengrep`, `/usr/local/bin/trivy` |
| `LISTEN_ADDR` | | `0.0.0.0:8080` in the image, else `127.0.0.1:8080` |

The server reports its health at `/health`.

It sends pages, styles and scripts compressed with gzip, so a proxy in front does not have to.

With an address, GitHub loads the pictures in comments from `/art/v1/`. That folder needs no sign-in and holds only those pictures, so a proxy that limits who can reach the server has to let it through, like `/webhooks/github`. Comments that are already posted need the pictures too, so keep the address working. Previews of proofs come from `/proof-preview/` and need the same, once you allow them. Changing the address changes the comments written from then on and posts no finding again.

## Who can open the panel

One password protects the panel, so keep the random one from `setup.sh`. Without signing in, a visitor only reaches the sign-in page, `/health`, the webhook, which takes only what GitHub signed, the pictures in comments, and previews of proofs once you allow them. That also holds for a new server that nobody has set up yet. Search engines are told to stay away.

After five wrong passwords, an address has to wait, longer each time, up to 15 minutes. Other addresses can still sign in, and who is signed in stays so. Restarting the server ends all waits. A sign-in lasts 12 hours.

## An App from the environment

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
| Repository permissions, read and write | Actions, Checks, Contents, Issues, Pull requests, Workflows |
| Repository permissions, read only | Metadata |
| Events | Pull request, Issue comment, Pull request review comment |
| Where can it be installed | Only on this account, unless you serve several |

"Issue comment" lets people ask for a review with a comment. Without it everything else works, and such comments are noticed within an hour. "Pull request review comment" does the same for [replies to findings](reviews.md#reply-to-a-finding), and Settings says so when it is missing. An App that already has the permissions above needs only the events added, and nobody has to approve that.

Reviews need only Checks, Issues and Pull requests with write access, and Contents and Metadata with read access. The rest is for [proofs](proofs.md), and an App without it works for everything else:

- **Actions: Read and write** starts a proof.
- **Contents and Workflows: Read and write** let the button under Proofs > Set up open a pull request with the files. Untick "Add the files for proofs" in the setup to leave them out. Contents is then read only, and [a command](proofs.md#the-setup-pull-request) brings the files.

The server asks GitHub for no more than each task needs: a review can only read code, whatever the App may do. Still, whoever takes over your server or the key of the App could use all of it in every repository that the App is installed on.

## Backup and upgrade

Everything worth keeping is in Postgres, except for `.env` and a key file. A backup of the database holds the GitHub App and saved API keys only in encrypted form, so keep `KNIGHTSABER_SECRET_KEY` somewhere else.

```sh
docker compose exec -T postgres pg_dump -U reviewer -Fc reviewer > reviewer.dump
docker compose pull && docker compose up -d --wait
```

Make the backup before every upgrade. If `KNIGHTSABER_VERSION` names a version, change it first. Keep the ending `-scanners` if it has one, such as `0.2.2-scanners`, because the image without it has no programs for [code patterns and setup files](security-checks.md). The server updates its tables when it starts, and older versions cannot read newer tables. Going back means restoring the backup. A restart hands unfinished reviews to the next start.

To restore, load the backup into an empty database:

```sh
docker compose stop server
docker compose exec -T postgres dropdb -U reviewer --force reviewer
docker compose exec -T postgres createdb -U reviewer reviewer
docker compose exec -T postgres pg_restore -U reviewer -d reviewer < reviewer.dump
docker compose up -d --wait
```

## Postgres with pgvector

Only the [search by meaning](knowledge.md#search-by-meaning) needs pgvector. Everything else works with any Postgres 18.

The `compose.yaml` of the current release starts `ghcr.io/punk-raven/knightsaber:postgres-18`, which is `postgres:18-alpine` with pgvector. If yours still names `postgres:18-alpine`, make a backup, change that line and run `docker compose up -d --wait`. The data stays as it is, and you can go back the same way.

Do not use the image `pgvector/pgvector` with existing data. It has another system below it, which sorts text differently, so Postgres can miss rows without an error.

On a hosting service, pgvector has to be available, and the user in `DATABASE_URL` has to be allowed to run `CREATE EXTENSION vector`. If it is not, run that once as an admin of the database. The server then finds it by itself.

## On a server or a hosting service

With an https address, GitHub tells the server about a new pull request at once. The panel needs https too: over plain http, nobody can sign in except at `localhost`.

- **Your own machine or a virtual one.** The port is open to that machine alone. Put your HTTPS proxy or tunnel in front of `http://127.0.0.1:8080`, and enter its address in the setup. If the App already exists, set `PUBLIC_URL` instead, then follow the steps under Settings > GitHub to switch on the webhook of the App.
- **A service that runs containers.** Start the image `ghcr.io/punk-raven/knightsaber` with a Postgres 18 database. Set `ADMIN_PASSWORD`, `KNIGHTSABER_SECRET_KEY`, `DATABASE_URL`, `PUBLIC_URL` and `TRUSTED_PROXIES`, and send traffic to port 8080. Run one copy of it that never sleeps.

## Build the image yourself

In a copy of the repository, run `deploy/setup.sh` and put this line into `deploy/.env`. `docker compose up -d --wait` in `deploy` then builds the images of the server and of Postgres, which takes some minutes. `SCANNERS=yes` adds the programs that check code patterns and setup files.

```sh
COMPOSE_FILE=compose.yaml:compose.build.yaml
```
