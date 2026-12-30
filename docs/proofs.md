# Proofs

Comment `/prove` or `prove it` on a line of its own to see whether a pull request does what it says. Only people with write access can ask, and never for a fork. "Start a proof" on the page of a review in the panel does the same. Proofs can also [start by themselves](#proofs-that-start-by-themselves).

1. The server reads the pull request and plans a few tests: what the change claims, and existing flows near it that must still work.
2. It starts a workflow in your repository. That starts the old version and the new one, does the same steps in both in a browser, and records them. What fails is tried up to three times.
3. The server compares what was seen, and reports it in one comment: what is proven, what failed, what got worse and what could not be checked. The videos are in the panel under Proofs > Results.

A test can also look into a text file that the app lets people download, such as CSV or JSON, up to 5 MB. Excel and PDF files cannot be read. Files for proofs from before this have to be [updated](#the-setup-pull-request) first.

A program decides from the recorded evidence. A claim counts as proven only when it was missing in the old version twice and there in the new one, and when a second model, which sees only the claim and the evidence, has no doubt. A result only informs and never blocks a merge.

A new push stops the running proof and starts over. A proof ends at its time limit, 30 minutes at first, or at its spending limit, $2 at first, which counts for the day and for the provider too. Both are under Settings > Proofs and rules. The time limit can be 10 to 120 minutes, is the same for all repositories, and applies to the next proof, not to one that has started. 5 minutes of it are kept for preparing and uploading, and both versions are built and tried in the rest, so a slow build needs a higher limit. Time spent waiting for a runner does not count. Files that were copied into a repository earlier follow the setting as well. [Update the files](#the-setup-pull-request) so that a new version that was not ready in time counts as not checked, and not as broken, and so that a page that hangs only spoils its own test. A recording over 16 MB is left out, and its test then counts as not checked. Recordings are deleted after 30 days, or earlier when all of them together take more than 2 GB.

## Set it up

1. An App from the setup may already start proofs. If yours is older or made by hand, give it the repository permission "Actions: Read and write", and approve it for the account that installed it. No further event is needed.
2. Let a pull request bring the files, in one of the two ways [below](#the-setup-pull-request). You can also copy [`proof-runner/.github`](../proof-runner/.github) and [`proof-runner/.knightsaber`](../proof-runner/.knightsaber) into the repository yourself, both on the default branch.
3. Fill in `.knightsaber/PROOF.md` there: what the app does, and how it starts. Use test data only. Then merge.

| Field | Meaning |
|---|---|
| `start` | The command that starts the app. Required |
| `address` | Where it then answers, on `127.0.0.1` or `localhost` with a port. Required |
| `install` | What has to run before, such as `npm ci` |
| `stop` | What stops it, when ending its processes is not enough |
| `ready`, `ready_seconds` | The path that answers once the app is ready, and how long that may take |
| `env` | Settings for the app. Everyone who can read the repository can read them |
| `sign_in` | The steps that sign a test user in, see [the example](../examples/proof-shop/.knightsaber/PROOF.md) |
| `needs_docker` | `true` lets the app use Docker. That gives it full power over the runner, so its result shows less, and says so |

These files always come from the default branch, so a pull request cannot change how it is tried. It gets no secret of the repository. [The threat model](../proof-runner/THREATS.md) says what is protected how, and what is left.

The workflow runs on Blacksmith where a workflow of the repository already does, and on GitHub's runners elsewhere. When no Blacksmith runner takes the job within 3 minutes, it moves to GitHub. The panel can fix one of them.

In Silent mode nothing is posted, and results are only in the panel. In Live mode, comments show pictures of the proof only when "Show previews in comments" is on under Settings > Proofs and rules and the server knows its public address, from the setup or from `PUBLIC_URL`. Whoever has the secret link of a preview can then see it. Videos always need the sign-in.

## The setup pull request

It adds the workflow and the program that it runs. A repository without `PROOF.md` also gets a first version, with commands and an address guessed from `package.json`, so check them. Without a `package.json` that says how the app starts, `start` is empty, and no proof runs until you fill it in. Later, the same way brings only what is out of date, and leaves your `PROOF.md` alone. An open setup pull request is never changed, and nothing is merged for you.

- **With a command.** `knightsaber setup-proofs acme/web` uses your own access: `GITHUB_TOKEN` if it is set, or your sign-in in the GitHub CLI. That needs the scope for workflows, which `gh auth refresh -s workflow` adds. Install the command with `cargo install --locked --path crates/cli` in a copy of this repository. For GitHub Enterprise Server, set `GITHUB_API_URL`.
- **With a button.** In the panel, open Proofs > Set up and choose the repository. The App needs the permissions "Contents: Read and write" and "Workflows: Read and write" for it. An App from the setup has them unless you unticked "Add the files for proofs". For any other, add them on GitHub and accept them for the account that installed it.

Reviews and proofs never use these two permissions. The server asks GitHub for that access only when someone presses the button, for the one repository, and ends it right after. Still, whoever takes over your server or the key of the App could then change code in every repository that the App is installed on. The command does without them.

## Proofs that start by themselves

Set proofs to Automatic under Settings > Automation. They are Manual at first, because each proof costs money and minutes of your runner. Choose the repositories, or leave the field empty for all. A proof then starts when all of this is true:

- The pull request is open, not a draft and not from a fork, and a person with write access opened it. Bots do not count.
- `.knightsaber/PROOF.md` and the workflow are on the default branch and can be used.
- Code that runs has changed, not only documents, tests, lock files, comments, CI or images.
- The review of the newest commit has ended well, and nobody has pushed for 5 minutes.

A commit is proven by itself only once, a pull request at most 3 times, and all repositories together at most 10 times a day, counted in UTC. You can change the limit of a day. `/prove` always works and does not count. All other limits apply as usual. A push stops a proof that started by itself, and the new commit has to meet the same conditions. Reviews from before you switched it on, or before you changed the repositories, start nothing. While [reviews are Manual](reviews.md#automatic-or-manual), a proof follows a review that someone has started.

When a proof cannot start, nothing is written on the pull request. Proofs > Results in the panel shows why for the newest commit. The comment with a result says that the proof started by itself.

## Your own proofs

On the page Proofs you can write down what has to work every time: a name, the repositories and the files it is about if not all, what to try, and what must happen, such as "Pay with an expired card" and "A message says that the card has expired". When a proof starts for a pull request that changes matching files, a model turns your words into steps, and they run together with the rest, in the same workflow run and within the same limits. Your proof holds when the new version does what must happen. If it does not, the comment says whether it still worked in the old version.

A repository can have 20 of them, with those for all repositories, and at most 5 run in one proof. The comment names those that did not get their turn, and they come first the next time. The page shows the last result of each, for every repository on its own. They never block a merge. When they cannot be planned, the rest of the proof goes on without them.
