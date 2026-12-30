# Threat model for proofs

A proof runs the code of a pull request. Whoever wrote that code may want to steal a key, plant something for later runs, or get a "proven" that is not true. This page lists what could go wrong, what stops it, and what is left.

## Who is trusted

| Part | Trusted |
|---|---|
| The knightsaber server, its database and its keys | Yes |
| The default branch of the repository: the workflow, `.knightsaber/PROOF.md` and `.knightsaber/runner` | Yes |
| An admin of the panel, who writes own proofs | Yes. Their words are only turned into steps, never into code |
| People with write access, who may ask for a proof | Yes, to spend runner minutes |
| The text, the code and the pages of a pull request | No |
| Everything that comes back from the runner | No |
| What a model answers | No |

## What can go wrong

| Threat | What stops it | Tested in |
|---|---|---|
| A pull request changes the workflow, the runner program or `PROOF.md` | The server starts the workflow on the default branch and reads `PROOF.md` at the commit that the workflow ran from. A run of any other commit, branch, event or file is cancelled and not believed | `crates/server/tests/server/proofs.rs` |
| Code from a fork runs with the rights of the repository | The server compares the repositories of both branches and refuses forks before anything starts | same |
| A stranger spends minutes or money | Only people with write access can ask. GitHub's API decides who that is | same |
| The code steals a key | There is none. The job's token can only read the code and is not left on the disk. The order holds only test data. The server's keys never leave the server | `proof-runner/test/isolation.sh` |
| The code plants something for later runs | Every job gets a new machine. `cache-mode: none` gives the job no access to the shared cache, and automatic caching in `setup-node` is off | `crates/proof/tests/workflow.rs` |
| The code writes its own results | The app runs as another user, who cannot read the order, the one-time value or the results, and is stopped before the upload | `proof-runner/test/isolation.sh` |
| Results of another run are passed off as this one | The result has to name the one-time value, the run and both commits, and has to come from the run that the server started | `crates/proof` |
| A hostile archive: odd paths, links, thousands of files, a zip bomb, huge files | Only names that the plan expects are accepted, every size is counted while it is unpacked, and nothing is written to a disk | `crates/proof` |
| A fake picture, or a script in an SVG or HTML file | A picture has to be a PNG of the exact size. The server decodes it and only ever serves what it encoded itself. No SVG or HTML is accepted | `crates/proof` |
| A hostile video | It has to begin like WebM, is served only after signing in, with a fixed type and a policy that runs nothing. The server never decodes it | `crates/proof`, server tests |
| A downloaded file does harm | The runner never opens it as anything but text, up to 5 MB. The server gets up to 8,000 characters of it, treats them like the text of a page and stores no file | `proof-runner/test/files.sh`, `crates/proof` |
| Text from a page or a log breaks out of the comment or the dashboard | Control characters are removed, lengths are limited, and all text is escaped where it is shown | same |
| Text tells a model to say "proven" | A model can only take a "proven" away. The program needs matching evidence from both versions first | `crates/proof` |
| A model writes a dangerous test | A test is a list of fixed steps, not code. It can only open paths of the app | `crates/proof` |
| A pull request changes what an own proof tries, or makes it look passed | The model plans own proofs in a call of its own, without the title and the description of the pull request. The name and what must happen always come from the panel, and the program compares the evidence. The code of the pull request is still in that call, for names and labels, so it could lead to a weaker check | `crates/proof`, server tests |
| The old version still answers when the new one is tried | All processes of the app are stopped, and the port has to be free, before the next version starts | runner |
| A recording leaks through a guessed link | Preview links hold 256 random bits, are off by default, and only show two pictures. The video needs a sign-in | server tests |

## What is left

- The checks of an own proof are worded by a model that has seen the changed code. A second model compares what the page showed with what must happen, and can only take a "proven" away.
- The app decides what its own pages show. Code that recognises the test can behave well only for it. A proof therefore never approves, merges or blocks anything.
- With `"needs_docker": true` the app can take over the runner, and with it the results. The dashboard and the comment say so.
- The page is opened in a browser on the runner. A page that breaks out of the browser reaches the user that writes the results. It finds no key there.
- The code can use the network of the runner, as in every other workflow.
- Blacksmith has a cache of its own. Its documentation does not say whether it follows `cache-mode`. The app never gets the token that is needed to write to it, unless `needs_docker` is on.
