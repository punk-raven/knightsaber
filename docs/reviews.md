# Reviews

What knightsaber posts, when a review starts, and how to answer it.

## What it posts

One summary comment per pull request, updated on every push:

- a score from 1 to 5 with the merge risk, and a verdict in one or two sentences
- a table of what changed in which files, and what to look at first
- the findings by type, with links to their inline comments. Architecture findings are explained here, because they rarely belong to one line
- the files that were not reviewed, and why
- one line when the change makes code [harder to follow](#harder-to-follow), adds one more copy of a function, switches off a check of another tool, or leaves code that nothing uses
- one prompt that hands all findings to a coding agent

Large changes are read in parts. A file stays together with its test and with the changed files that it imports, where they fit into one part. Imports are known in Python, TypeScript, JavaScript, Go, Rust and Java.

Each part is first searched for bugs. [The guides that are on](knowledge.md#rule-packs) are compared with it in requests of their own, at the same time, because a model that gets many rules at once [follows fewer of them](https://arxiv.org/abs/2507.11538).

A second model then tries to disprove each finding, and has to quote code for that. A comment that the pull request itself adds only says what its author believes, so it disproves nothing.

Every other finding worth a comment is posted on its line, with a one-click fix where that is safe and a prompt for a coding agent. When the code that a finding quotes stands at other lines than the model said, the comment goes to the quoted code.

A finding has a severity (must fix, should fix or suggestion) and one type: functional correctness, security, access and privacy, data integrity, concurrency, reliability, performance, architecture, API contract, maintainability, tests or documentation. What the shown code does not prove is marked with "📡 Please check".

While the sorting step compares the findings with each other, one more question to the same model looks at them together with the change: which ones say the same, and how likely a maintainer would fix each one before merging, from 0 to 100. From 40 on, a finding becomes a comment, the likeliest first. Below that, it is left out, and the panel says why. Three kinds do not depend on it: what must stop the merge, confirmed serious harm, and what breaks a rule of yours or was asked for by a custom prompt. When this question fails, the sorting step decides alone and the review says so. You can switch it off as "Weigh the findings" under Prompts. Reviews then cost less, and more findings are reported that nobody fixes.

"Must fix" is only for what should stop a merge. When the check and the sorting step agree on that, one more question to a model covers all such findings of the review: who sets the problem off, what it harms, what limits it, and which lines prove it. Plain code then decides. A finding is "must fix" when normal use or somebody without the rights sets it off, it does serious harm to the product, nothing shown limits it, and the quoted lines are real. Wrong money, access or stored data also counts when it takes unlucky timing. Everything else becomes "should fix" and stays an inline comment. The panel says why in one line. Findings of custom prompts, of the scanners and of the check of rules and comments keep their own rules. When this question fails, the labels stay as they were and the review says so.

The score is not a model's opinion. It follows [a fixed rule](../crates/server/src/score.rs) from the open findings, so the same findings always score the same. A review that did not cover everything never scores above 3. Findings of earlier pushes stay in the summary, and count, until their code changes.

## Files that are left out

No model reviews these files. [The full list](../crates/core/src/filter.rs) is short.

- **Only counted in the summary.** Lock files, data, snapshot files, source maps, images, minified CSS and deleted files.
- **Named in the summary and in the panel.** Files that can hold code that runs: those in `node_modules`, `vendor`, `dist`, `build`, `.next` and `__snapshots__`, and `*.min.js`. Up to five files are named. When there are more, each folder is one line with a count, and at most five lines are shown. They do not lower the score. Look at them yourself, because anyone can put code there.

When a pull request changes nothing else, no comment is posted. The check says "Nothing to review" and why, and the panel names the files with code. The Action writes them to its log.

Generated code is reviewed like any other. The author of a pull request chooses the names and writes the comments, so neither `user.pb.go` nor "DO NOT EDIT" at the top of a file proves that a tool wrote it. If you trust such files, put them on your own list.

Under Settings > Reviews, "Files to leave out" takes your own list. It counts for all repositories, from the next review on.

- **How to write it.** One folder or pattern on each line, such as `gen/**`, `*.pb.go`, `*_pb2.py` or `docs`. A line that begins with `!` makes an exception. At most 100 lines with 200 characters each.
- **What people see.** The summary and the panel name these files and say that your list is the reason. They do not lower the score.
- **What still looks at them.** The checks for secrets, packages, code patterns and setup files. The text of such a file can also still be shown as code around another change.
- **Earlier findings.** What a model found in such a file leaves the summary with the next review.

When every changed file is on the list, there is no review, as with a pull request that only changes a lock file. The [Action](action.md) and the command line have no panel, so only the built-in list counts there.

## Who gets a review

Pull requests of people with write access, and of everyone GitHub shows as an owner, member or collaborator, are reviewed at once. Anyone else could spend your money, so their pull requests wait until someone with write access writes a comment with `/review` on a line of its own. That covers the current commit. The next one waits again.

GitHub decides who is who: the server asks its API, and never trusts what a pull request says. Bots count as strangers unless `REVIEW_BOTS` is on.

When the newest commit is already reviewed as a whole, `/review` gets a short answer that says so. It also repeats a review that failed, and starts one for a pull request that was open before the server was. In the panel, "Review a pull request" under Reviews starts one too: choose the repository and enter the number.

## When reviews start

A review starts when a pull request is opened, reopened, pushed to or marked as ready, and when its base branch changes. At startup and every hour, the server also looks for open pull requests whose event was lost. It only considers those that changed since the App was installed, or since it last looked. When it looks at a repository for the first time, or again after more than a day without it, it takes `/review` and `/prove` only from comments of the last day. Replies to findings are found the same way, never older than a day.

### Automatic or manual

Settings > Automation sets reviews and proofs to Automatic or Manual, each on its own. Reviews are Automatic at first and proofs are Manual. The line at the top of every page in the panel says what is set and how to start one.

While reviews are Manual, no event and no search starts one. An open pull request is listed under Reviews, costs nothing and gets no check on GitHub. Its review starts when someone with write access comments `/review`, or when you press "Start review" in the panel. The search still finds a `/review` whose event was lost. The next push waits again, but a push during a review that was started moves it on to the new commit. What was queued before the switch is still reviewed.

After you switch back to Automatic, everything from before goes on waiting, so that it is not all reviewed at once. A new push or `/review` starts it.

### Later reviews

After a push, only files that changed are read again. A finding stays on the list while its code is there, and is not posted twice. The sorting step also gets what earlier reviews of the pull request found, and leaves out what says the same in other words. That counts for findings that are still open, for those that people decided about in a reply or marked as wrong or trivial in the panel, and for those that a review left out. One with such a mark also leaves the summary with the next review. What was left out can be reported again once its own lines change, or when you mark it as useful.

A later review looks at the lines that changed since the last one, and at what they affect. A new finding that has nothing to do with them is only reported when it must stop the merge: the second check confirmed serious harm, and the sorting step would not let it merge. It is still told when the last look makes it "should fix". The panel lists the others under what was left out, and the summary counts them as less important.

A review that reaches its spending limit does not read every file. The summary and the panel say how many it left out. `/review` or "Review again" goes on with them, with a new limit for that review, and the next push gets them read too. For a large pull request, a higher limit under Settings > Spending makes that rarer. A single review reads at most 200 parts of about 24,000 characters.

A file counts as all new when the last review did not read it, when its old version is no longer on GitHub, or when the pull request now goes to another branch. After a rebase, what came into a file from the base branch counts as changed too. A review that someone asks for with `/review` or "Review again" follows the same rules. Secrets and packages have their own checks, which these rules do not touch.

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

"won't fix", and a finding that was dropped because it was wrong, also count in later pull requests of the same repository. The panel then lists the finding under what was left out, for example with "Set aside in #12 by kim." This has limits, so that an old decision hides nothing new:

- Pull request #12 must be merged.
- The lines and the function or class around them must be the same. Functions are known in Python, TypeScript and JavaScript. Elsewhere, and outside of functions, the whole file must be the same.
- It ends after 180 days, or when the reviews of #12 are deleted.
- A "must fix", confirmed serious harm and a security finding are always reported.
- Decisions from before this version count only in their own pull request.

To undo it, press "Bring it back" on the review of #12.

- **Who gets an answer.** Only people with write access. Everybody else is told so once in a conversation. Bots never get an answer, and people who talk to each other are left alone until somebody replies to knightsaber or names it.
- **Three modes.** Settings > Reviews has Off, Silent and Live. Silent is the start: the panel shows below each finding what would have been answered, and nothing is posted or changed. While reviews are silent, answers are too. "Try an answer" below a finding does the same with a text that you write there.
- **What it never does.** It does not approve, merge, or close a conversation. A leaked secret stays on the list whatever anybody writes, and only the package check itself can tell that a package is fixed. A comment cannot change rules, prompts, settings or scores in any other way.
- **When it stops.** After 5 answers of a model in one conversation, or $0.50 a day for a pull request, a person decides. "won't fix" and "reopen" cost nothing and always work.
- **Suggested knowledge.** When people give the same reason in two pull requests of a repository, it appears as "Suggested" on the page Knowledge. So does what somebody with write access writes after [`/remember`](knowledge.md#asked-for-in-a-pull-request), and, when you switch it on, what people repeat in [their own review comments](knowledge.md#learned-from-review-comments). Reviews use it only after you press Add.

Only findings with a comment of their own on a line can be answered, not those that are only in the summary.

## Harder to follow

Code costs more when a reader has to keep more possibilities in mind. A review compares each changed Python, TypeScript, JavaScript, Go, Rust and Java file with its old version. When a function goes over one of the limits below that it did not cross before, or a new function is over it, the summary has one line such as:

> **Harder to follow:** `Cart.total` in `shop/cart.py` (complexity 18, was 12; nesting 4, was 3).

It names the worst three, and the page of the review in the panel up to ten, also in silent mode. It only informs: there is no comment on a line, and neither the score nor the check changes. No model is asked, so it costs nothing.

The limits were tried on up to 120 recent changes in each of ten open source projects, 851 together. 16 of 100 changes got the line: 40 in Excalidraw, 17 in Prometheus, and at most 15 in the others. Without the second limit it would be 14 of 100.

A function that is over the first limit already is told again when it also goes over the second one.

| Number | Limit | Second limit | What it counts |
|---|---|---|---|
| Complexity | 15 | 25 | Each break in the straight flow, see below |
| Nesting | 3 | 5 | The most structures inside each other |
| Parameters | 5 | 8 | What a call can give, without `self`, `cls` and `this`. `*args` and an object that is taken apart are one each |
| Longest block | 15 | 25 | Statements directly in one block, or in one `case`. A statement counts once, whatever its number of lines |

How complexity is counted:

- `if`, a loop, `catch` or `except`, `a ? b : c` and a whole `switch` or `match` are one point each, and one more for each structure around them.
- `else`, `else if` and `elif` are one point, however deep they are. An `else if` is not nested deeper than its `if`.
- A run of the same `and` or `or` is one point. `a and b or c` has two runs.
- A comprehension is a loop. Each further `for` in it, each `if` in it, and an `if` behind a `case` are one point.
- In Go, an `if err != nil` that only returns counts nothing, because every call that can fail has one.
- A jump to a label is one point. `try`, `finally`, `with`, `??` and an early `return` are none.
- A function without a name, such as a lambda or a callback, counts for the function around it and is one level of nesting. A function with a name is measured by itself, also inside of another one or of a class.

What does not count: a new layout, a function or file that only has another name or place, tests, generated files, and code outside of functions with a name. What cannot be compared is left out: a file that the review could not download, one above 512 KB, a function with syntax errors, and one of several with the same name when their number changed. The line stays after a push until its file changes.

When a change brings in code that cannot be read, the summary names the file under "Not read fully". The models still review it.

### One more copy

When a change adds a function and at least two others are built the same, the summary names it and links to the others. Names and fixed values may differ, as long as they differ in the same way everywhere. Short functions, tests and generated code do not count. In the same 851 changes, 11 got this line.

### Checks switched off

When a change adds a mark that keeps another tool quiet, such as `# noqa`, `eslint-disable`, `@ts-ignore`, `//nolint` or `@SuppressWarnings`, the summary lists it, so that somebody decides about it. A mark that only moved does not count. 20 of the 851 changes got this line.

### Code that nothing uses

When a change adds a function or class in Python, TypeScript or JavaScript that no other code in the repository names, the summary says so. It does the same for older code when the change takes away the last place that named it. Any mention counts as a use, also in a text or a comment. Left out is what a framework can find without its name: methods, classes with a base class, anything with a decorator or `export default`, tests, and files in folders such as `pages`, `routes` or `migrations`. Of a library that others install, it can name something that only they use. When the repository is too large to be read as a whole, nothing is said, and nothing about TypeScript and JavaScript when files can use it that the review does not read: Svelte, Vue, Astro and HTML files, and plain JavaScript unless "Look at callers" is on. In 198 changes of open source projects, 2 got this line, about 4 functions that really had no use.

### New lines that no test ran

Only the [GitHub Action](action.md#which-lines-the-tests-ran) can say this so far, because it needs the report of your tests.

Like "Harder to follow", all of these only inform and cost nothing.

### Hints for the bug search

Some things are no finding by themselves, but good to know while looking for bugs. The search is told about them in at most 1,000 characters for each kind, which come out of the room for the code around the change.

- **Signatures.** A changed signature in Python, TypeScript or JavaScript lets a call go wrong in a new way: parameters of the same plain type next to each other, a parameter that is only true or false, or a check of a plain value that returns no checked value.
- **Promises.** The change touches code below a comment that begins with `invariant:`, `decision:`, `assumption:` or `tradeoff:`, or removes the comment and keeps the code. Write such comments where a later change could break something without anybody noticing.
- **Copies that were left alone.** A function was changed, and another one that was built the same was not. This is off until you switch on "Look for copies" under Settings > Reviews, because no test has shown yet that it finds more bugs. It costs no extra call.

## The ticket of a pull request

"Check the ticket" under Settings > Reviews is off at first, because it costs one more model call for a change. When it is on, a review compares the change with the GitHub issues that the pull request closes. The summary then has a line such as "Ticket #12: 3 done, 1 missing, 1 cannot be told", with the list folded below, and the panel shows the same. It only informs: it makes no inline comments and changes neither the score nor the check.

- **Which issues.** Those that GitHub links to the pull request, or else those that the description names with a word such as `Closes #12`. At most 3, and only issues of the same repository. An issue of another repository is never read, because more people may see the pull request than that issue. Other ticket systems are not supported.
- **What is read.** The title and the text of the issue, without its comments, up to 8,000 characters. Known forms of keys and passwords are taken out.
- **What counts.** "Done" needs changed lines that show it, and the program looks these lines up. "Missing" needs words of the issue that ask for it, and only counts when the whole change was shown. What the pull request leaves for later is listed as that. Everything else is "Cannot be told".

A new push compares again only when the issue, the pull request or the prompt has changed. When something goes wrong, the review goes on without it, and the panel says why. The server keeps the title of the issue and the list together with the review.

## Review instructions

Put `.knightsaber/instructions.md` in a repository to say what to look at hardest, up to 16 KB of text. It is read from the base branch, so a pull request cannot change how it is reviewed.

## Look up unclear findings

A second model checks every finding against the code around it. When that code is not enough, the finding is unclear, and a small one is left out. "Look up unclear findings" under Settings > Reviews lets that model ask for more: it can read a file of the repository, or search all files for a name. Then it decides again.

It is off at first, because it costs up to two more model calls for each part of a change, and because no test has shown yet that it finds more bugs. The calls count for the spending limits.

- **What it can see.** Code, configuration and Markdown files of the commit under review. It asks for at most 5 things for each check, and gets 8,000 characters. Known forms of keys and passwords are taken out, and files made to hold secrets are not read.
- **What it cannot do.** It runs nothing, opens no address and sees no other repository or commit. A finding is still refuted only by lines that stand in the code.
- **When something goes wrong,** what the model said before counts. When code and configuration are over 32 MB together, it only sees what a review reads anyway: Python and TypeScript, JavaScript with "Look at callers", and Go, Rust or Java when the pull request changes a file in that language.

## Who uses the changed code

"Look at callers" under Settings > Reviews is off at first, because no test has shown yet that it finds more bugs. When it is on, the bug search also sees who uses what a pull request changes, renames or removes, also as a subclass or under another name. It reads Python, TypeScript, JavaScript, Go, Rust and Java with [tree-sitter](https://tree-sitter.github.io) and follows imports, so that something else with the same name is left out. It never runs any code and calls no model.

The places share the room of the other code around the change, so a review gets no more than 4,000 characters of them for each part of the change. A repository above 32 MB is read a second time, and only the files that define what the change uses or that mention the changed names are kept. A file above 512 KB, or one that cannot be read, is left out. After 10 seconds or 24 MB of parsed code the review goes on with what was found.

In Go, Rust and Java, the types in the code decide which method is meant. This also holds for the definitions of what a change uses, which every review looks up. When it is not clear what a name means, it is left out: for example a method of a value whose type the code does not say, one that is called through an interface, or a function that exists once for each system. Imports are followed with the names in `go.mod` and `Cargo.toml`, and with the `package` line in Java. Folders such as `vendor`, `build` and `generated`, and files that say that a program wrote them, are left out.

What it cannot see: values in a database, settings and data files, addresses of pages, messages between programs, and code that is only reached over two or more steps.
