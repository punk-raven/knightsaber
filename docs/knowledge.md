# Knowledge

The server can learn the rules that a team has written down, and point out changes that break them. Open Knowledge in the panel, choose a repository and press "Read the rules".

1. It reads AGENTS.md, CLAUDE.md, GEMINI.md and CONTRIBUTING.md in any folder, `.claude/rules`, `.cursor/rules`, `.cursorrules`, `.github/copilot-instructions.md` and `.github/instructions`, on the default branch. A file applies to its folder, and `paths`, `globs` or `applyTo` at its top narrow that down.
2. It compares every rule with the code. A model proposes what to search for, the server finds the places and picks up to 10 of them from different files, and the model says for each one whether it keeps to the rule. A place that seems to break a rule is looked at a second time. The server counts, and the panel says when it looked at only a part of the places.
3. It asks you about each rule that the code breaks. Rules that the code keeps to are confirmed together, and so are those that the code does not show.

Reviews use only the rules you confirmed, and only for files they apply to. A finding about a broken rule names the rule and where it is written. Rules about how people work, and rules that a linter already checks, are listed but not used.

When the text of a rule changes or goes away, the rule is paused until you read the rules again and answer. Everything else stays confirmed, and a new reading pays only for text it has not read before.

### Why a rule exists

When the rule file itself says why a rule exists, or shows a bad or a good example, the server keeps one of each: a reason of up to 300 characters and examples of up to 400. The page of the rule shows them before you confirm it. They have to stand in the file word for word, so a model cannot invent them, and one that disappears from the file is no longer used. The rule itself stays confirmed.

Reviews get them with the rule, so that a finding can say why the rule exists. All reasons and examples of one request take up at most 6,000 characters, reasons first. What does not fit is left out, but never the rule.

Rules that were read by an older version stay confirmed and work as before, without a reason. The same holds for a reason that you add later in a paragraph of its own. Both are picked up when the text of the rule itself changes, and you are then asked about the rule again.

### Long rule files

A rule file can have up to 160 KB, and all of a repository together up to 400 KB. A long one is read in parts that end at its headings where possible. No part cuts a code example, unless that is longer than 24,000 characters, and each one is shown the headings that it stands under. The spending limit of a reading stays as it is. When it ends a reading early, the next one goes on with the parts that are missing.

## Rule files of other repositories

A repository can also use a guide that lives somewhere else, such as the style guide of a language or one for your whole organization. Choose the repository on the page Knowledge, press "Add a rule file of another repository" and enter its address:

```
https://github.com/owner/repository/blob/main/docs/guide.md
```

- **The version is fixed.** The server turns the branch or tag into the commit that it is at that moment, and stores that commit and the text. When the branch moves, nothing changes. "Look for a newer version" asks GitHub and says whether the text is another one. It is only read when you press "Read the newer version". An address with a commit is fine too, as long as the default branch has it. Newer versions are then looked for on the default branch.
- **Adding costs nothing.** "Read the rules" reads it with the other files, compares its rules with your code and asks you about each one. No rule of it is used before you confirm it.
- **It is for all files, or for those you choose** when you add it. If you choose none, `paths`, `globs` or `applyTo` at its top count, as in your own files. To change them later, remove the guide and add it again. Other files that it imports are not read.
- **Your own rules come first.** When there is no room for all rules in a request, those of a guide are left out before those from your files. Reviews are told that a rule of your own counts more when both are about the same thing. That is an instruction to the model, not a guarantee.
- **Findings name it**, as `owner/repository:docs/guide.md:12`.
- **Reviews never ask for it.** If the other repository disappears, the rules you confirmed stay, and you see that it is gone when you look for a newer version. Removing the guide deletes its rules, also the confirmed ones.

A repository can use up to 5 of them. Only Markdown and text files on the GitHub that the server is connected to can be added.

### Who can see a private guide

The other repository has to be public, or belong to the same account and have the App installed. For any other, the server says the same as for one that does not exist.

Whoever runs the server has the key of the App, and can read every repository that it is installed on anyway. People who read the reviews of your repository may not. The text of a guide is never shown to them, but findings show the rules that you confirmed, with their reasons and examples. So a private guide can only be used in a private repository, and its page says who will see its rules. Before each review with such a rule, the server asks GitHub whether the repository is still private. If it is not, or if GitHub does not answer, the review goes on without the rules of private guides.

## Your own knowledge

"Add knowledge" on the same page is for what stands in no file. A **rule** makes reviews report code that breaks it, and the finding names your rule. **Background** is something that reviews should know, such as "Invoices are sent by an old service that cannot be changed". They report nothing for it.

A rule can also have a reason, a bad example and a good example, with the same lengths as [those from files](#why-a-rule-exists). All three are optional.

Each entry has a short title and up to 500 characters, is for all repositories or for those you choose, and can be limited to folders or files. It counts from the next review on, and only when a changed file matches. At most 20 can be on for a repository, with those for all repositories, so that they leave room for the code. Reading the rule files again never changes them. They are lines in a list of their own and never change a prompt, and nothing in a pull request can pass as one of them.

When you add a suggestion, the page names up to three entries of yours that share words with it, so that nothing is there twice. Each entry shows when a review last looked at one of its files. "Clean up" appears when there is something to look at again: entries that no review has used for 90 days, those whose files have matched nothing in any repository for a week, and [rules that are mostly rejected](#numbers-for-each-rule). The files are compared once a day. Nothing is switched off or deleted because of it.

## Rule packs

A rule pack is a list of 10 or more rules for one language or kind of file. The packs come with knightsaber. There are two kinds:

- **Usual mistakes** make software behave wrongly.
- **Style guides** say how code should be written, so that people can read and change it. Code that breaks one still works.

All packs of usual mistakes are on from the start, and so are Go style and Readable code. The other style guides are off until you switch them on, on the page Guides or Knowledge, because each team has its own style. A pack is on for all repositories. A server whose settings already name its packs keeps them.

| Usual mistakes (all on) | Reports, for example | Does not report | Files | Based on |
|---|---|---|---|---|
| Go | A goroutine that nothing stops, a shared slice or map, an ignored error, 24 hours used as "next day" | Names, order of imports, line length, grouping, speed outside of code that runs very often | `*.go` without tests | [Uber Go Style Guide](https://github.com/uber-go/guide/blob/master/style.md) |
| SQL and migrations | A missing tenant or "deleted" filter that similar queries have, a change that locks a large table, a column removed while running code still reads it | Upper or lower case of keywords, formatting, small lookup tables | `*.sql` and folders for migrations. SQL inside other code is not covered | [Squawk](https://squawkhq.com/docs/rules), [PostgreSQL](https://www.postgresql.org/docs/current/), [strong_migrations](https://github.com/ankane/strong_migrations), [OWASP](https://cheatsheetseries.owasp.org/) |
| GitHub workflows | The text of a title or branch inside `run`, code of a fork that runs with secrets, a token with more rights than needed | Names of steps, order of keys | `.github/workflows` and `action.yml` | [GitHub](https://docs.github.com/en/actions/reference/security/secure-use), [zizmor](https://docs.zizmor.sh/audits/) |
| Apps with AI models | An answer of a model that is run as code, text from outside in the system prompt, a tool without a check of rights, a loop without an end | The wording of a prompt, the choice of a model | Python, TypeScript, JavaScript, Go, Rust and Java files without tests, when new code has to do with a model | [OWASP](https://genai.owasp.org/llm-top-10/) |
| TypeScript and React | A promise that nobody waits for, an effect that uses an old value or never cleans up, outside data cast to a type, state changed in place | Missing memoization, `any` in tests, style of components | TypeScript and JavaScript files without tests | [typescript-eslint](https://typescript-eslint.io/rules/), [React](https://react.dev/reference/react), [MDN](https://developer.mozilla.org/en-US/docs/Web/JavaScript) |
| Python | A mutable default, a blocking call in async code, an exception that is swallowed, times with and without a zone compared | Missing type hints and docstrings, line length | `*.py` without tests | [Python](https://docs.python.org/3/), [Ruff](https://docs.astral.sh/ruff/rules/) |
| Rust | A lock held across an await, work lost when a future is dropped, `unwrap` on outside data, a number cut by `as` | An extra clone outside of code that runs very often, `unwrap` in tests | `*.rs` without tests, benches and examples | [Tokio](https://docs.rs/tokio/latest/tokio/), [Rust](https://doc.rust-lang.org/), [Clippy](https://rust-lang.github.io/rust-clippy/master/) |
| Java | Numbers and strings compared with `==`, a lock or connection that stays open after an exception, an error of a background task that nobody sees | Names, missing Javadoc, `==` between enums | `*.java` without tests | [Error Prone](https://errorprone.info/bugpatterns), [SEI CERT](https://cmu-sei.github.io/secure-coding-standards/sei-cert-oracle-coding-standard-for-java/rules/) |
| Shell | A variable without quotes, a `cd` that can fail before files are deleted, a file that is read and written at once, `set -e` that does not count | How a script is written as long as it works | `*.sh` and `*.bash` | [ShellCheck](https://www.shellcheck.net/wiki/), [Google](https://google.github.io/styleguide/shellguide.html) |

| Style guide | Rules | Follows | Files |
|---|---|---|---|
| **Go style** (on) | 39 | [Uber Go Style Guide](https://github.com/uber-go/guide/blob/master/style.md) | `*.go` |
| **Readable code** (on) | 11 | [Energy State Analyzer](https://github.com/cardamomcode/energy-state-analyzer/blob/main/docs/detectors/README.md) | Files with code, without tests |
| SQL style | 21 | [Simon Holywell](https://www.sqlstyle.guide/) and [GitLab](https://handbook.gitlab.com/handbook/enterprise-data/platform/sql-style-guide/) | `*.sql` |
| Python style | 23 | [Google](https://google.github.io/styleguide/pyguide.html) | `*.py` |
| TypeScript style | 26 | [Google](https://google.github.io/styleguide/tsguide.html) | TypeScript files |
| Java style | 15 | [Google](https://google.github.io/styleguide/javaguide.html) | `*.java` |
| Shell style | 11 | [Google](https://google.github.io/styleguide/shellguide.html) | `*.sh` and `*.bash` |
| Go style by Google | 29 | [Google](https://google.github.io/styleguide/go/), without what Go style already has | `*.go` |
| Rust style | 29 | [Google](https://google.github.io/styleguide/rust/) | `*.rs` |
| JavaScript style | 31 | [Google](https://google.github.io/styleguide/jsguide.html), which no longer updates it and recommends TypeScript | JavaScript files |

All rules are in our own words. Where a pack has several sources, each rule links to the page it comes from. They leave out what a formatter does by itself and, where the two SQL guides or the two Go guides contradict each other, that point.

- **Your own rules come first.** Packs are added to them and have a room of their own, so they never push one out. Where your rules, instructions or background say otherwise, the review is told to follow yours.
- **Guides are asked about apart from the bugs.** The search for bugs never sees them, so more guides do not make it worse. Each request has at most 20 rules, because models follow [fewer of them](https://arxiv.org/abs/2507.11538) when they get more.
- **Only what matters for the change is sent.** A request gets the rules of a pack only together with files that it is for. A rule that only certain code can break, such as one about imports, stays out when no added line has such code. Rules for which nothing so simple tells always go along.
- **For eight rules of Readable code, a parser finds the places first.** These are numbers and texts without a name, parameters that are only true or false, chains of `else if` on one value, an action hidden behind `and` or `or`, missing early returns, checks whose result is lost, and interfaces that are awkward to use. The model only judges these places. Where there is none, the rule is not asked about, and a finding elsewhere is left out.
- **A break of a style guide has to be proven.** It is only told when the change added the line, the second check confirms it, and that check quotes the code that proves it. When the check is not sure or fails, nothing is told. It is a suggestion at most, unless it also is a bug.
- **A finding names its rule**, such as `go/ignored-error`, and you can answer and mark it like any other. These names stay the same in later versions.
- **A single rule can be off.** Open it from the page of its pack and press "Stop using". The others go on.
- **They cost extra calls**, to the model that checks findings and not to the one that searches for bugs, because it usually costs much less. On the server you can choose another one for "Check the guides" on the page Prompts. Each part of a change takes one more call to a model for up to 20 rules that apply, and one more to check what was found, if anything. Without a rule that applies, there is none. A request has the reasons of its rules and the examples of usual mistakes. When several packs are for the same request, some examples are left out. The check of a finding gets only the reason and the examples of the rule that it names.
- **The bugs come first.** Guides can use at most about half of the limit for a review. When a call fails or there is no money left, the review goes on and says how many files were not compared with the guides.

A finding of a pack can stop a merge only for [the same reasons](reviews.md) as any other. The Action, the command line and coding tools follow the packs that are on from the start. You cannot choose others there.

**What the packs find.** One run in December 2026 on small samples with planted mistakes, with `openai/gpt-6.2-sol` as finder and `openai/gpt-6-luna` as verifier, named the rule for 83 of 99 usual mistakes and 141 of 235 points of style. 16 reports had no planted mistake behind them. The samples were written for these rules, and how often a pack is wrong on real code was not measured. [Development](development.md#measure-the-rule-packs) says how to repeat this.

### Pick rules for a prompt

The page Guides shows all packs with their rules, reasons, examples and sources. Tick the rules that you want, choose a new or existing custom prompt or one of the default prompts Find and Verify, and press "Add to prompt". You then see that prompt with the rules in its text, and nothing counts before you save it. A rule that the text already has is not added twice.

A pack that is on needs none of this. Picking is for a prompt of your own that looks for a few rules only, with its own model, folders and repositories, or for rules that a default prompt should stress. Add a rule about style to both Find and Verify, because Verify otherwise drops it as a matter of taste.

## Numbers for each rule

The page of a rule says what became of its findings in the last 90 days, and the list shows the same in short. This counts rules from files, your own rules and those of packs.

- **Fired**: different findings that reviews showed, each counted once for a pull request, however often it was reviewed again.
- **Fixed**: findings that a later push resolved. When a push only removes code, this is noticed with the next review that reads something.
- **Rejected**: findings that somebody called wrong, trivial or "won't fix", in a reply or in the panel. A reply that says "wrong" counts when the second look agreed. What was rejected never counts as fixed.

"won't fix" counts like "wrong". Such a finding may be true, but the team decided that it is not worth a change, and a rule with many of them makes noise too. The page says how many there were of each, so that you can tell a false rule from one that nobody follows.

A rule is suggested under "Clean up" when at least 5 of its findings were rejected, and at least three times as many as were fixed. **Nothing is switched off by itself.** Press "Stop using" on its page, or "Keep this rule". After that, and after you switch a rule on again, only findings from then on count for the suggestion, so it comes back after 5 more were rejected at the earliest.

- A rule from a file is counted in its own repository, and keeps its numbers as long as its text stays the same. Your own rules and those of packs are counted in all repositories together.
- When you change the words of your own rule, its numbers begin again.
- Findings from before this version are not counted, because they do not say which rule they are about.
- The numbers come from the stored reviews. When those [are deleted](data.md), their numbers go too.

## Asked for in a pull request

Anybody with write access can write `/remember` and a sentence in a pull request:

```
/remember Prices are stored as whole cents.
```

It appears as "Suggested" with their name. Reviews use it only after an admin presses Add. A comment has room for 5 such lines, and lines from people without write access do nothing. A suggestion that was added or dismissed does not come back.

## Learned from review comments

knightsaber can also learn from the comments that people write on each other's code. It is off until you switch on "Learn from review comments" under Settings > Memory, because it costs money and sends these comments to a model.

After a pull request is merged, also one that knightsaber did not review, the server reads the comments on its code:

1. **Only from people with write access**, and only from the time since you switched it on. Comments of bots, and everything below a comment that a bot or knightsaber wrote, are left out. Replies to findings are [learned from](reviews.md) where they are answered.
2. **Only what can be a rule.** Very short comments, praise, comments that only ask something and suggested changes without a sentence are left out without a model. Most pull requests then cost nothing.
3. **One question for each pull request.** A model gets at most 30 comments, 12,000 characters together, with the names of their files and what was learned before. It gets no code and no names of people. It answers with at most 3 general sentences, and each has to quote a comment.

The same point in two merged pull requests appears as "Suggested", with links to both. Reviews use it only after an admin presses Add. A suggestion that was added or dismissed does not come back.

This uses the verifier's model unless you choose another for "Learn from comments" on the page Prompts. It counts for the limits of the day and of the provider, and [zero data retention](providers.md) holds for it too. When a limit is reached, it waits for up to 3 days. When GitHub or the model fails, it is tried up to 5 times. After that, the comments of this pull request are skipped. Reviews and merges never wait for it.

## Merged pull requests

The server can remember what merged pull requests changed. It is still being tested, so it is off until you switch it on under Settings > Memory.

When a pull request that knightsaber has reviewed is merged, the summary of its last review is kept, with the names and versions of the changed files. No code is kept. Later reviews are told about at most five of them, 3,000 characters together. They have to be about the same files, share two words with the title and description, or mean something similar, and be merged into the same branch of the same repository.

- **It can only add findings.** The search for bugs sees them, as something to know. The steps that check, drop and sort findings do not.
- **Old ones are recognized.** Before each review, the server compares the files with the branch as it is now. When one has changed since, the entry is marked as possibly outdated and comes after the others. When all of them are gone, or the change was reverted with the button on GitHub, it is forgotten.
- **Being used changes nothing.** The newest merge comes first, always with its date. Each is forgotten 180 days after its merge, and a repository keeps at most the newest 1,000.
- **You can forget any.** "Merged changes" on the page Knowledge lists them with their source and last use. Forgetting deletes the text and keeps only the number, so that it does not come back. The page of a review names the ones it was told about.

Pull requests that nobody reviewed are not remembered, and neither are those merged before you switched it on.

### Search by meaning

Without more, "Store money as integers" does not find "Prices are whole cents". With a model for embeddings, it can. Choose one in the same place. The list has models of OpenAI, Mistral, OpenRouter and Vercel, and any other that one of your [providers](providers.md#models-for-the-search-by-meaning) has works by its name.

It needs a Postgres with pgvector, which the image in `compose.yaml` [has](server.md#postgres-with-pgvector). Without pgvector, or when the model does not answer within 3 seconds, files and words are still compared.

How similar two texts have to be is a first guess and was not measured yet. It fits the models of OpenAI best. Others can find too much or too little.

## Unwritten rules

"Find unwritten rules" on the same page looks for rules that the code of a repository clearly follows although nobody wrote them down, such as "Every route checks access through `require_access`". It never runs by itself, and it says what it costs before it begins.

1. A model reads a part of the code without its comments and proposes at most 8 rules about access, payments, stored data, background jobs and errors. Rules about format and names, and rules that are known already, are left out.
2. The server searches the whole repository, without tests, and counts the places that follow each rule and those that do not. A rule needs at least 5 places in 3 files that follow it, and at least 8 for every one that does not.
3. In a second look, a model sees every place that does not follow a rule and a few that do, without being told which is which, and tries to reject the rule. What is unclear is not shown.

At most 5 rules per search appear under "Suggested", with the numbers, examples and the exceptions, each with a link to its line. Reviews use a rule only after you press Add, which makes it an entry of your own knowledge for that repository. A rule that you dismiss does not come back. A search that is cancelled, or stops at its limit before the second look, suggests nothing that was not checked.

## Rules, comments and docstrings in a pull request

A review also compares written texts with the code as it is after the change. Both checks are on.

- **Rules.** When a pull request adds or rewords a rule in one of the files above, that rule is compared with the code. If the code clearly disagrees, one finding on the changed line says how many places follow it and names one or two that do not. Rules that were removed, moved, or only put in other words make no finding, and neither do rules that the code does not show. A rule from a pull request is never used for reviews. After the merge you decide about it in the panel, as about any other.
- **Comments and docstrings.** In Python, TypeScript and JavaScript, a comment is compared with its code when either of them changed. A finding needs a statement that is false now and would mislead somebody: a wrong name, parameter, return value, error, default, unit or behavior. Missing comments, style and typing errors are not reported, and test files are left out.

Every finding has to survive a second look that tries to reject it. Texts that are wrong in the same way become one finding, and a review has at most three of these findings. They only have to be fixed before the merge when following the text would harm money, access or stored data.

Plain code decides what is worth asking about, so most pull requests cause no extra call. Both checks use the verifier's model, start after the search for bugs, and stop at $0.50 or after 4 minutes. What was not compared is named at the end of the summary, and the rest of the review is not affected.

## Reading and its limits

Reading uses the verifier's model. It writes nothing to GitHub and needs no further permission. The panel lists the installed repositories after the hourly search, which also runs at every start. A repository with more than 32 MB of source files cannot be read.

To try it on a local checkout, without a server:

```sh
cargo run --release -p knightsaber -- rules --repo <path> --verifier openrouter:openai/gpt-6-luna --max-usd 1
cargo run --release -p knightsaber -- unwritten --repo <path> --verifier openrouter:openai/gpt-6-luna --max-usd 0.5
```

The second command looks for unwritten rules. It also prints what was rejected, and why.
