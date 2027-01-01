# GitHub Action

Any repository can have its pull requests reviewed in a workflow of its own, without a server and without a database.

[Set it up](../README.md#set-up-the-github-action) with a key of a [model provider](providers.md#model-providers) and one workflow file.

It writes one summary comment, which later runs update, and comments on lines. Do not add a checkout step. The action reads everything from GitHub and never runs code of the pull request.

| Input | Default | What it is |
|---|---|---|
| `github-token` | The token of the workflow | Reads the pull request and writes the comments |
| `max-usd` | `3` | The most that the models may cost in one run, in US dollars |
| `coverage-report` | None | A file that says [which lines the tests ran](#which-lines-the-tests-ran) |

- **Models.** With the key of one provider and nothing else, knightsaber picks the models from what that provider offers. To choose them yourself, set `FINDER_MODEL`, `VERIFIER_MODEL` and `SUMMARIZER_MODEL` under `env`, each as `provider:model`. With the keys of several providers you have to choose. [Your own server](providers.md#your-own-servers) always needs all three, as `own_server:model`, with its address in `OWN_SERVER_URL`. The action knows only one.
- **Permissions.** `contents: read` to read the code, and `pull-requests: write` to comment. Nothing else.
- **Who gets a review.** Pull requests of people with write access. For everybody else and for bots, someone with write access writes `/review` on a line of its own in a comment. Drafts are left alone.
- **Forks.** GitHub gives a `pull_request` run from a fork no secrets, so nothing happens there and the run stays green. `/review` works there too. If people with write access use forks, you can replace `pull_request` with `pull_request_target`, which has the secrets. Then never add a step to this workflow that checks out or runs the code of the pull request.
- **Runners.** Linux on x64 or arm64. The program comes from the release of the version you use, and its checksum is checked before it runs.
- **When something fails.** When the key is missing, a model fails or the limit is reached too early, the run turns red and says why.

## Which lines the tests ran

Give the action the report of your coverage tool, and the summary names the new lines that no test ran. It reads LCOV, Cobertura, JaCoCo and the profile of `go test -coverprofile`. Run the tests in a job of their own without secrets, because they run the code of the pull request, and hand the file over as an artifact:

```yaml
    needs: tests
    if: ${{ !cancelled() }}
    steps:
      - uses: actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2
        continue-on-error: true
        with:
          name: coverage
      - uses: punk-raven/knightsaber@v0.2.2
        with:
          coverage-report: lcov.info
```

The report has to be about the commit that is reviewed. It only informs: nothing else in the review changes. When the file is missing or cannot be read, the run says so and reviews without it. The code of the pull request writes the report, so it can be wrong on purpose. A file is left out when its path in the report fits more than one place.

## Comment under the name of your own App

The comments come from `github-actions`. To see your own name and picture there, [create a GitHub App](https://github.com/settings/apps/new) without a webhook. Give it "Contents: read", "Pull requests: read and write" and "Checks: read and write", and install it on the repository. Save its client ID as the variable `APP_CLIENT_ID` and a private key as the secret `APP_PRIVATE_KEY`. Then use these steps:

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
      - uses: punk-raven/knightsaber@v0.2.2
        with:
          github-token: ${{ steps.app.outputs.token || github.token }}
        env:
          OPENROUTER_API_KEY: ${{ secrets.OPENROUTER_API_KEY }}
```

The pull request then also gets a check with the name and logo of your App, next to the one that GitHub adds for every workflow. Without the permission for checks, everything else works the same.

Do not change the name later in the life of a pull request: knightsaber only trusts comments of the account it writes with, so it would start a second summary.

## What the server does and the action does not

- There is no panel. Settings are those of a new server, and `.knightsaber/instructions.md` [counts here too](reviews.md#review-instructions). You cannot name files to leave out. Only [the built-in list](reviews.md#files-that-are-left-out) counts.
- Nothing is remembered between runs beyond the comments on the pull request. Every push reads the whole pull request again and costs the same again. A finding that has a comment gets no second one, as long as the model quotes the same code for it.
- Replies to findings get no answer. There are no proofs, no rules or knowledge of a repository besides [the guides that are on from the start](knowledge.md#rule-packs), and no checks for secrets, packages and insecure code.
