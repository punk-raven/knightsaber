# Benchmarks

How well knightsaber finds bugs, what a review costs and how long it takes. Measured from 29 to 31 December 2026, shortly before version 0.2.0. These are our own measurements, not entries on an official leaderboard.

- **Precision** says how many of the reported findings are on the benchmark's list of known issues.
- **Recall** says how many of the known issues were found.
- **F1** balances the two.

## Which models to choose

Choose them under Prompts in the panel. **Find** searches for bugs, **Verify** checks each finding, and **Sort** and **Weigh the findings** decide what is reported. When weighing is off, the model of Find also sorts.

| You want | Find | Verify | Sort, Weigh the findings | F1 | Precision | Recall | Cost per review | Time per review |
|---|---|---|---|---:|---:|---:|---:|---:|
| The best result | Gemini 4 Hydrogen | Claude Haiku 5.5 | Claude Sonnet 5.6 | 52.8% | 51.2% | 54.4% | ≤ $0.41 | 3 min 17 s |
| The best result without Claude | Gemini 4 Hydrogen | GPT-6 Luna | Qwen4-Max | 52.6% | 47.9% | 58.2% | ≤ $0.40 | 3 min 35 s |
| A middle way, one key | Claude Sonnet 5.6 | Claude Haiku 5.5 | Claude Sonnet 5.6 | 47.4% | 44.0% | 51.3% | ≤ $0.28 | 1 min 09 s |
| The lowest price and time | Claude Sonnet 5.6 | Claude Haiku 5.5 | Claude Sonnet 5.6, weighing off | 41.4% | 34.8% | 51.3% | $0.20 | 44 s |

On [AACR-Bench](#aacr-bench) the order is different. The first setup comes last there, but the sample is small.

Google raises the price of Gemini 3.8 Flash on 1 January 2027. The setups that search with Gemini then cost up to about $0.12 more for each review.

## Compared with other tools

The [offline benchmark of Code Review Bench](https://codereview.withmartian.com/?mode=offline) has 50 public pull requests with 158 known issues, [published on GitHub](https://github.com/withmartian/code-review-benchmark). The precision and recall of the other tools are the published ones, judged by Claude Opus 4.5. The site shows F2 by default, so we calculated F1 from these two. A place in brackets is the one that a knightsaber setup would have.

| Place | Tool | Models | F1 | Precision | Recall | Cost per review | Time per review |
|---:|---|---|---:|---:|---:|---:|---:|
| 1 | Qodo Extended | not published | 65.8% | 67.1% | 64.6% | not published | 6 min 21 s |
| 2 | Cubic v2 | not published | 63.6% | 61.5% | 65.8% | no price per review | 8 min 10 s |
| 3 | Augment | GPT-5.2 | 62.2% | 59.5% | 65.2% | no price per review | 4 min 48 s |
| 4 | Qodo v2 | GPT-5.2, Gemini 2.5 Pro, Claude Haiku 4.5 | 58.5% | 55.4% | 62.0% | About $1.55 | 5 min 40 s |
| 5 | Macroscope | Claude Opus 4.5 | 54.2% | 61.1% | 48.7% | $0.76 | 18 min 51 s |
| 6 | GitLab Duo Code Review | Claude Sonnet 4.5 | 53.0% | 53.5% | 52.5% | $0.25 | not measurable |
| (7) | **knightsaber: Gemini searches, Claude weighs** | Gemini 4 Hydrogen, Claude Sonnet 5.6, Claude Haiku 5.5 | 52.8% | 51.2% | 54.4% | ≤ $0.41 | 3 min 17 s |
| (7) | **knightsaber: Gemini searches, Qwen weighs** | Gemini 4 Hydrogen, Qwen4-Max, GPT-6 Luna | 52.6% | 47.9% | 58.2% | ≤ $0.40 | 3 min 35 s |
| 7 | Devin | not published | 51.6% | 69.1% | 41.1% | not published | not measurable |
| 8 | Cursor Bugbot | a mix | 51.4% | 56.9% | 46.8% | $1.00 to $1.50 | 7 min 52 s |
| 9 | Greptile v4 | not published | 51.1% | 50.9% | 51.3% | $1.00 | 4 min 58 s |
| 10 | Gemini | Gemini 2.5 | 49.7% | 45.3% | 55.1% | not published | 2 min 02 s |
| 11 | GitHub Copilot | GPT-5.2, others | 48.7% | 38.5% | 66.5% | About $1.50 | 4 min 55 s |
| (12) | **knightsaber: Claude searches and weighs** | Claude Sonnet 5.6, Claude Haiku 5.5 | 47.4% | 44.0% | 51.3% | ≤ $0.28 | 1 min 09 s |
| 12 | Claude Code (CLI) | Claude | 47.2% | 46.3% | 48.1% | $15 to $25 | 20 min 39 s |
| 13 | Sourcery | GPT, Claude | 47.0% | 41.0% | 55.1% | no price per review | 3 min 32 s |
| 14 | Kodus | not published | 46.7% | 59.2% | 38.6% | model cost only | 4 min 48 s |
| 15 | Baz | GPT-5 Codex, Claude Sonnet 4.5 | 46.5% | 61.5% | 37.3% | $0.60 to $1.00 | 4 min 43 s |
| (16) | **knightsaber: Gemini searches, no weighing** | Gemini 4 Hydrogen, Gemini 3.8 Flash | 45.9% | 39.4% | 55.1% | $0.45 | 2 min 54 s |
| 16 | CodeRabbit | GPT-5.2 Codex, Claude Opus 4.5, Claude Sonnet 4.5 | 42.2% | 32.6% | 59.5% | $1.00 | 7 min 57 s |
| (17) | **knightsaber: Claude searches, no weighing** | Claude Sonnet 5.6, Claude Haiku 5.5 | 41.4% | 34.8% | 51.3% | $0.20 | 44 s |
| 17 | Gitar | Claude, several sizes | 41.3% | 38.3% | 44.9% | no price per review | 4 min 14 s |
| 18 | CodeAnt | not published | 40.6% | 40.1% | 41.1% | no price per review | 6 min 58 s |
| 19 | Claude Code | Claude Opus likely 4.5, Claude Sonnet likely 4.5, Claude Haiku likely 4.5 | 40.4% | 43.2% | 38.0% | model cost only | not measurable |
| 20 | KG (Kilo Code) | not published | 24.5% | 54.3% | 15.8% | model cost only | 2 min 52 s |
| 21 | Graphite | Claude | 14.1% | 100.0% | 7.6% | no price per review | not measurable |

- **Cost.** List prices of 30 December 2026 for the other tools, and the measured cost of the models for knightsaber. "≤" marks an upper limit.
- **Time.** Half of the reviews were faster. For the other tools it was [measured on the public pull requests](#review-times-of-the-other-tools) and includes waiting in their queue. knightsaber ran in a test program without a queue, download or posting, so a real review takes longer.
- **Models.** What the makers [stated around the time of the run](#models-and-prices-of-the-other-tools).
- **Online tracker.** The site opens on its online tracker, not on this benchmark. The tracker scores the comments that tools post on live pull requests in open source repositories, by how developers react to them. Its scores are higher and cannot be compared with these. knightsaber has no score there, because it does not post on those repositories.

### More scores

F2 counts a missed bug more than a wrong finding. The strict list has only bugs, security, concurrency, data and API issues (139). The full list adds style and speculative issues (173).

| Tool or setup | F1 | Precision | Recall | F2 | F1, strict list | F1, full list |
|---|---:|---:|---:|---:|---:|---:|
| Qodo Extended | 65.8% | 67.1% | 64.6% | 65.1% | 65.5% | 64.4% |
| Cubic v2 | 63.6% | 61.5% | 65.8% | 64.9% | 61.7% | 62.4% |
| Augment | 62.2% | 59.5% | 65.2% | 64.0% | 60.7% | 61.5% |
| Qodo v2 | 58.5% | 55.4% | 62.0% | 60.6% | 58.0% | 57.6% |
| Macroscope | 54.2% | 61.1% | 48.7% | 50.8% | 56.5% | 53.5% |
| GitLab Duo Code Review | 53.0% | 53.5% | 52.5% | 52.7% | 52.4% | 54.2% |
| **knightsaber: Gemini searches, Claude weighs** | 52.8% | 51.2% | 54.4% | 53.8% | 51.7% | 51.7% |
| **knightsaber: Gemini searches, Qwen weighs** | 52.6% | 47.9% | 58.2% | 55.8% | 51.6% | 52.0% |
| Devin | 51.6% | 69.1% | 41.1% | 44.8% | 52.6% | 50.4% |
| Cursor Bugbot | 51.4% | 56.9% | 46.8% | 48.6% | 51.7% | 50.8% |
| Greptile v4 | 51.1% | 50.9% | 51.3% | 51.2% | 51.4% | 52.4% |
| Gemini | 49.7% | 45.3% | 55.1% | 52.8% | 49.4% | 50.9% |
| GitHub Copilot | 48.7% | 38.5% | 66.5% | 58.0% | 46.5% | 50.4% |
| **knightsaber: Claude searches and weighs** | 47.4% | 44.0% | 51.3% | 49.6% | 46.3% | 46.7% |
| Claude Code (CLI) | 47.2% | 46.3% | 48.1% | 47.7% | 47.1% | 48.7% |
| Sourcery | 47.0% | 41.0% | 55.1% | 51.5% | 45.6% | 48.3% |
| Kodus | 46.7% | 59.2% | 38.6% | 41.5% | 47.3% | 44.8% |
| Baz | 46.5% | 61.5% | 37.3% | 40.5% | 48.9% | 45.6% |
| **knightsaber: Gemini searches, no weighing** | 45.9% | 39.4% | 55.1% | 51.0% | 46.6% | 45.7% |
| **knightsaber: Gemini searches, GPT weighs** | 45.8% | 36.8% | 60.8% | 53.8% | 45.3% | 45.7% |
| **knightsaber: Claude searches, Qwen weighs** | 44.6% | 38.4% | 53.2% | 49.4% | 43.9% | 44.1% |
| **knightsaber: Qwen searches, Claude weighs** | 43.0% | 37.0% | 51.3% | 47.6% | 41.3% | 43.7% |
| CodeRabbit | 42.2% | 32.6% | 59.5% | 51.1% | 41.4% | 43.8% |
| **knightsaber: Claude searches, GPT weighs** | 41.5% | 31.5% | 60.8% | 51.2% | 40.7% | 41.8% |
| **knightsaber: Claude searches, no weighing** | 41.4% | 34.8% | 51.3% | 46.8% | 41.0% | 41.1% |
| Gitar | 41.3% | 38.3% | 44.9% | 43.4% | 40.0% | 40.5% |
| CodeAnt | 40.6% | 40.1% | 41.1% | 40.9% | 41.6% | 40.2% |
| Claude Code | 40.4% | 43.2% | 38.0% | 38.9% | 40.3% | 41.5% |
| **knightsaber: Qwen searches, GPT weighs** | 38.6% | 27.5% | 65.2% | 51.1% | 36.9% | 39.9% |
| **knightsaber: Three searches, GPT weighs** | 35.9% | 25.0% | 63.9% | 48.7% | 34.8% | 36.1% |
| **knightsaber: GPT Luna searches, Claude weighs** | 34.3% | 63.8% | 23.4% | 26.8% | 35.9% | 32.8% |
| KG (Kilo Code) | 24.5% | 54.3% | 15.8% | 18.4% | 26.1% | 23.6% |
| Graphite | 14.1% | 100.0% | 7.6% | 9.3% | 14.7% | 13.0% |

## All setups of knightsaber

On all 50 pull requests of Code Review Bench.

| Rank | Find | Verify | Weigh the findings | F1 | Precision | Recall | Known issues found | Not on the list | Cost per review | Time per review | Tokens per review |
|---:|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 1 | Gemini 4 Hydrogen | Claude Haiku 5.5 | Claude Sonnet 5.6 | 52.8% | 51.2% | 54.4% | 86 of 158 | 82 | ≤ $0.41 | 3 min 17 s | ≤ 205,000 |
| 2 | Gemini 4 Hydrogen | GPT-6 Luna | Qwen4-Max | 52.6% | 47.9% | 58.2% | 92 of 158 | 100 | ≤ $0.40 | 3 min 35 s | ≤ 185,000 |
| 3 | Claude Sonnet 5.6 | Claude Haiku 5.5 | Claude Sonnet 5.6 | 47.4% | 44.0% | 51.3% | 81 of 158 | 103 | ≤ $0.28 | 1 min 09 s | ≤ 197,000 |
| 4 | Gemini 4 Hydrogen | Gemini 3.8 Flash | off | 45.9% | 39.4% | 55.1% | 87 of 158 | 134 | $0.45 | 2 min 54 s | 139,000 |
| 5 | Gemini 4 Hydrogen | GPT-6 Luna | GPT-6.2 Sol | 45.8% | 36.8% | 60.8% | 96 of 158 | 165 | ≤ $0.38 | 3 min 11 s | ≤ 179,000 |
| 6 | Claude Sonnet 5.6 | GPT-6 Luna | Qwen4-Max | 44.6% | 38.4% | 53.2% | 84 of 158 | 135 | ≤ $0.28 | 1 min 24 s | ≤ 175,000 |
| 7 | Qwen4-Max | Claude Haiku 5.5 | Claude Sonnet 5.6 | 43.0% | 37.0% | 51.3% | 81 of 158 | 138 | ≤ $0.39 | 3 min 52 s | ≤ 205,000 |
| 8 | Claude Sonnet 5.6 | GPT-6 Luna | GPT-6.2 Sol | 41.5% | 31.5% | 60.8% | 96 of 158 | 209 | ≤ $0.25 | 59 s | ≤ 168,000 |
| 9 | Claude Sonnet 5.6 | Claude Haiku 5.5 | off | 41.4% | 34.8% | 51.3% | 81 of 158 | 152 | $0.20 | 44 s | 125,000 |
| 10 | Qwen4-Max | Claude Haiku 5.5 | GPT-6.2 Sol | 38.6% | 27.5% | 65.2% | 103 of 158 | 272 | ≤ $0.35 | 3 min 51 s | ≤ 193,000 |
| 11 | Gemini 4 Hydrogen, Claude Sonnet 5.6 and Qwen4-Max | GPT-6 Luna | GPT-6.2 Sol | 35.9% | 25.0% | 63.9% | 101 of 158 | 303 | ≤ $0.87 | 4 min 25 s | ≤ 438,000 |
| 12 | GPT-6 Luna | Claude Haiku 5.5 | Claude Sonnet 5.6 | 34.3% | 63.8% | 23.4% | 37 of 158 | 21 | ≤ $0.07 | 24 s | ≤ 105,000 |

The first two are practically equal. GPT-6.2 Sol keeps more real bugs than the others when it weighs, but also far more findings that are not on the list. Three searches cost the most and did not raise F1.

### What did not help

Each change was compared with the best setup on the same pull requests, up to 26 of the 50. Small differences can be chance.

| What was tested | Models | PRs | F1 | Against the best setup | Precision | Recall | Cost per review | Time per review |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Best setup, for comparison | Gemini 4 Hydrogen, Claude Sonnet 5.6, Claude Haiku 5.5 | 26 | 53.7% | - | 54.1% | 53.3% | ≤ $0.37 | 3 min 14 s |
| Claude searches once and weighs | Claude Sonnet 5.6, Claude Haiku 5.5 | 26 | 50.7% | -3.0 | 50.7% | 50.7% | ≤ $0.25 | 1 min 05 s |
| New rules for sorting | Gemini 4 Hydrogen, Claude Sonnet 5.6, Claude Haiku 5.5 | 26 | 50.0% | -3.7 | 52.2% | 48.0% | ≤ $0.37 | 3 min 13 s |
| "Look at callers" on | Gemini 4 Hydrogen, Claude Sonnet 5.6, Claude Haiku 5.5 | 21 | 50.4% | -4.1 | 49.2% | 51.7% | ≤ $0.57 | 2 min 32 s |
| "Look up unclear findings" on | Gemini 4 Hydrogen, Claude Sonnet 5.6, Claude Haiku 5.5 | 26 | 49.3% | -4.4 | 50.7% | 48.0% | ≤ $0.37 | 3 min 21 s |
| Claude and Gemini search, Claude weighs | Claude Sonnet 5.6, Gemini 4 Hydrogen, Claude Haiku 5.5 | 26 | 49.1% | -4.6 | 46.4% | 52.0% | ≤ $0.38 | not measured |
| Claude searches twice and weighs | Claude Sonnet 5.6, Claude Haiku 5.5 | 26 | 48.8% | -4.9 | 45.9% | 52.0% | ≤ $0.33 | not measured |
| Claude Sonnet checks and may read more code | Gemini 4 Hydrogen, Claude Sonnet 5.6 | 26 | 48.5% | -5.2 | 54.1% | 44.0% | ≤ $0.53 | 3 min 20 s |
| New search questions and sorting rules | Gemini 4 Hydrogen, Claude Sonnet 5.6, Claude Haiku 5.5 | 25 | 50.7% | -5.4 | 50.7% | 50.7% | $0.53 | 2 min 40 s |
| Claude Sonnet checks instead of Haiku | Gemini 4 Hydrogen, Claude Sonnet 5.6 | 26 | 47.9% | -5.8 | 50.7% | 45.3% | ≤ $0.45 | 3 min 13 s |
| GPT searches, Claude weighs | GPT-6.2 Sol, Claude Sonnet 5.6, Claude Haiku 5.5 | 26 | 40.9% | -12.8 | 34.9% | 49.3% | ≤ $0.29 | 1 min 43 s |
| GPT searches and weighs | GPT-6.2 Sol, GPT-6 Luna | 26 | 36.7% | -17.0 | 25.5% | 65.3% | ≤ $0.20 | 1 min 31 s |
| GPT searches and sorts, new sorting rules | GPT-6.2 Sol, GPT-6 Luna | 26 | 32.7% | -21.0 | 22.5% | 60.0% | ≤ $0.20 | 1 min 37 s |
| GPT searches and weighs, everything new | GPT-6.2 Sol, GPT-6 Luna | 26 | 32.0% | -21.7 | 22.0% | 58.7% | ≤ $0.19 | 1 min 35 s |

## AACR-Bench

[AACR-Bench](https://github.com/alibaba/aacr-bench) has 148 public pull requests with 863 known review comments. Times are averages.

The scores of [Open Code Review](https://github.com/alibaba/open-code-review) are the published ones, on all 148. Most rows of knightsaber cover a random sample, and the judges may differ, so this only shows a direction. knightsaber used far fewer tokens and found less.

| Tool | Models | PRs | F1 | Precision | Recall | Cost per review | Time per review | Tokens per review |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| Open Code Review, low effort | Qwen3.8 Flash | 148 | 36.2% | 31.7% | 42.3% | not published | 5 min 54 s | 1,258,000 |
| Open Code Review, low effort | Claude Opus 5 | 148 | 35.1% | 30.7% | 40.9% | not published | 10 min 51 s | 967,000 |
| Open Code Review | Qwen3.8 Flash | 148 | 33.8% | 24.6% | 54.1% | not published | 11 min 57 s | 2,515,000 |
| Open Code Review, low effort | Qwen4-Max | 148 | 33.6% | 34.9% | 32.3% | not published | 4 min 28 s | 626,000 |
| **knightsaber**, with small findings (not in the product) | Qwen4-Max, GPT-6 Luna | 29 | 28.6% | 25.1% | 33.1% | $0.12 | 3 min 36 s | 71,000 |
| Open Code Review | GPT-6.1 Sol | 148 | 23.4% | 26.7% | 20.9% | not published | 20 min 40 s | 883,000 |
| **knightsaber**, with small findings (not in the product) | GPT-6.2 Sol, GPT-6 Luna | 29 | 22.8% | 20.1% | 26.2% | $0.07 | 55 s | 48,000 |
| **knightsaber** | Qwen4-Max, GPT-6 Luna | 27 | 20.7% | 26.0% | 17.1% | $0.12 | 3 min 40 s | 70,000 |
| **knightsaber** | GPT-6.2 Sol, GPT-6 Luna | 148 | 19.2% | 20.8% | 17.8% | $0.08 | 57 s | 54,000 |
| **knightsaber** | Gemini 4 Hydrogen, Gemini 3.8 Flash | 27 | 18.2% | 34.6% | 12.3% | $0.25 | 1 min 57 s | 77,000 |
| **knightsaber** | Qwen3.8 Flash, GPT-6 Luna | 27 | 17.7% | 31.5% | 12.3% | about $0.12 | 14 min 28 s | 72,000 |
| **knightsaber** | Claude Sonnet 5.6, Claude Haiku 5.5 | 27 | 16.8% | 30.4% | 11.6% | $0.10 | 35 s | 64,000 |
| **knightsaber** | GPT-6.2 Sol, GPT-6 Luna | 27 | 15.2% | 16.1% | 14.4% | $0.07 | 56 s | 47,000 |

These seven setups ran on the same 27 pull requests. The ranges overlap a lot, so the order is only a direction.

| Rank | Find | Verify | Weigh the findings | F1 | 95% range | Precision | Recall | Cost per review | Time per review | Tokens per review |
|---:|---|---|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | Qwen4-Max | GPT-6 Luna | off | 20.7% | 14 to 28 | 26.0% | 17.1% | $0.12 | 3 min 40 s | 70,000 |
| 2 | Gemini 4 Hydrogen | Gemini 3.8 Flash | off | 18.2% | 9 to 27 | 34.6% | 12.3% | $0.25 | 1 min 57 s | 77,000 |
| 3 | Qwen3.8 Flash | GPT-6 Luna | off | 17.7% | 11 to 26 | 31.5% | 12.3% | about $0.12 | 14 min 28 s | 72,000 |
| 4 | Claude Sonnet 5.6 | Claude Haiku 5.5 | off | 16.8% | 8 to 26 | 30.4% | 11.6% | $0.10 | 35 s | 64,000 |
| 5 | Claude Sonnet 5.6 | Claude Haiku 5.5 | Claude Sonnet 5.6 | 15.8% | 8 to 24 | 28.6% | 11.0% | ≤ $0.15 | ≤ 51 s | ≤ 99,000 |
| 6 | GPT-6.2 Sol | GPT-6 Luna | off | 15.2% | 9 to 22 | 16.1% | 14.4% | $0.07 | 56 s | 47,000 |
| 7 | Gemini 4 Hydrogen | Claude Haiku 5.5 | Claude Sonnet 5.6 | 14.4% | 8 to 22 | 29.2% | 9.6% | ≤ $0.30 | ≤ 2 min 11 s | ≤ 112,000 |

## How to read these numbers

- **One run for each setup.** A few points can be chance. With other pull requests of the same kind, the best setup would likely land between 44% and 61% F1 on Code Review Bench.
- **Newer models.** Where the makers of other tools name a version, it is older than the models used here. Part of knightsaber's score comes from that.
- **Our own script.** It uses the question and the counting method of Code Review Bench, but not its program, which also splits general comments and merges duplicates.
- **Judges.** Claude Opus 4.5 judged Code Review Bench. In setups with GPT or Qwen and in some tests, GPT-6 Luna judged findings that Opus had not judged before. The two agreed in 256 of 263 cases. Claude Sonnet 5.5 judged AACR-Bench, except for the run on all 148, which GPT-6 Luna judged.
- **Not on the list does not mean wrong.** Claude compared the 82 such findings of the best setup with the code and called 57 of them real. No person has confirmed that, and other tools would probably gain from the same check.
- **Upper limits.** Runs with "≤" reused a stored search, so some checks count twice. The cost of Gemini is worked out from its list price in December 2026.

To measure it on your own code, see [Measure it](docs/development.md#measure-it).

## Review times of the other tools

From the request to the finished review, on the public pull requests of Code Review Bench. The start of a review cannot be seen for the tools that are missing here.

| Tool | Middle value | Middle half | Reviews measured | Counted from |
|---|---:|---:|---:|---|
| Gemini | 2 min 02 s | 1 min 30 s to 3 min 45 s | 50 of 50 | comment that asks for the review |
| KG (Kilo Code) | 2 min 52 s | 1 min 47 s to 3 min 38 s | 48 of 50 | reopened |
| Sourcery | 3 min 32 s | 2 min 48 s to 4 min 06 s | 50 of 50 | comment that asks for the review |
| Gitar | 4 min 14 s | 3 min 22 s to 5 min 24 s | 46 of 50 | comment that asks for the review |
| Baz | 4 min 43 s | 3 min 33 s to 6 min 37 s | 46 of 50 | comment that asks for the review |
| Augment | 4 min 48 s | 3 min 57 s to 5 min 54 s | 50 of 50 | comment that asks for the review |
| Kodus | 4 min 48 s | 3 min 43 s to 6 min 09 s | 36 of 50 | comment that asks for the review |
| GitHub Copilot | 4 min 55 s | 3 min 47 s to 6 min 05 s | 48 of 50 | review requested |
| Greptile v4 | 4 min 58 s | 3 min 48 s to 5 min 43 s | 50 of 50 | comment that asks for the review |
| Qodo v2 | 5 min 40 s | 4 min 31 s to 6 min 46 s | 50 of 50 | comment that asks for the review |
| Qodo Extended | 6 min 21 s | 4 min 52 s to 7 min 24 s | 50 of 50 | comment that asks for the review |
| CodeAnt | 6 min 58 s | 6 min 11 s to 8 min 49 s | 43 of 50 | comment that asks for the review |
| Cursor Bugbot | 7 min 52 s | 5 min 59 s to 9 min 51 s | 49 of 50 | comment that asks for the review |
| CodeRabbit | 7 min 57 s | 5 min 38 s to 10 min 18 s | 47 of 50 | comment that asks for the review |
| Cubic v2 | 8 min 10 s | 6 min 54 s to 8 min 53 s | 50 of 50 | comment that asks for the review |
| Macroscope | 18 min 51 s | 16 min 21 s to 21 min 53 s | 45 of 50 | comment that asks for the review |
| Claude Code (CLI) | 20 min 39 s | 16 min 23 s to 26 min 26 s | 46 of 50 | marked ready for review |

## Models and prices of the other tools

The benchmark does not name the models. These are statements of the makers from around the time of the run, and list prices of 30 December 2026.

| Tool | Ran on | Models | Where the models come from | Price of a review |
|---|---|---|---|---|
| Qodo Extended | 29 Mar 2026 | not published | Several agents, models not named, [Qodo](https://www.qodo.ai/blog/qodo-ranked-1-ai-code-review-tool-in-martians-code-review-benchmark) | Not published. Average over all review depths: about $1.55. Extended is the deepest, so likely more, [Qodo](https://www.qodo.ai/pricing/) |
| Cubic v2 | 13 Mar 2026 | not published | Several providers, not named, [Cubic](https://docs.cubic.dev/) | No price per review. $40 per developer a month for 40,000 reviewed lines, [Cubic](https://www.cubic.dev/pricing) |
| Augment | 22 Jan 2026 | GPT-5.2 | Named in December 2025, [Augment](https://www.augmentcode.com/blog/why-gpt-5-2-is-our-model-of-choice-for-augment-code-review) | No price per review. Price of the model plus 40%. Plans from $20 a month per team, [Augment](https://www.augmentcode.com/pricing) |
| Qodo v2 | 27 Feb 2026 | GPT-5.2, Gemini 2.5 Pro, Claude Haiku 4.5 | Its defaults since December 2025, [Qodo](https://www.qodo.ai/blog/qodos-default-reviewers-why-we-picked-gpt-5-2-gemini-2-5-pro-and-claude-haiku-4-5) | About $1.55. Average over all review depths, [Qodo](https://www.qodo.ai/pricing/) |
| Macroscope | 9 Mar 2026 | Claude Opus 4.5 | The only model since 12 December 2025, [Macroscope](https://blog.macroscope.com/blog/opus-4.5-code-review). A later change before the run is possible | $0.76. Average of the default mode, $0.55 in the Budget mode, [Macroscope](https://macroscope.com/pricing) |
| GitLab Duo Code Review | 23 Apr 2026 | Claude Sonnet 4.5 | The default at that time, according to a later issue, [GitLab](https://gitlab.com/gitlab-org/gitlab/-/work_items/614057) | $0.25. Lite, the default. Standard depends on the model, [GitLab](https://docs.gitlab.com/subscriptions/gitlab_credits/) |
| Devin | 2 Mar 2026 | not published | Only "state-of-the-art AI", [Cognition](https://cognition.ai/blog/devin-review) | Not published. Uses credits, amount per review not stated, [Devin](https://docs.devin.ai/work-with-devin/devin-review) |
| Cursor Bugbot | 22 Jan 2026 | a mix | Version 11 of Bugbot, models not named, [Cursor](https://cursor.com/blog/building-bugbot). Its own model came later, in [June 2026](https://cursor.com/blog/bugbot-updates-june-2026) | $1.00 to $1.50. Average, [Cursor](https://cursor.com/bugbot) |
| Greptile v4 | 5 Apr 2026 | not published | The post on v4 names no model, [Greptile](https://www.greptile.com/blog/greptile-v4) | $1.00. Base. Lite $0.25, Plus $3, Apex $10, [Greptile](https://www.greptile.com/pricing) |
| Gemini | 22 Apr 2026 | Gemini 2.5 | Named in July 2025, no newer statement found, [Google](https://cloud.google.com/blog/products/ai-machine-learning/gemini-code-assist-and-github-ai-code-reviews) | Not published. The GitHub version is a preview, its page lists no price, [Google](https://developers.google.com/gemini-code-assist/docs/review-github-code) |
| GitHub Copilot | 24 Jun 2026 | GPT-5.2, others | GPT-5.2 was in use for reviews on [5 June 2026](https://github.blog/changelog/2026-06-05-gpt-5-2-and-gpt-5-2-codex-deprecated), as part of a [mix of models](https://docs.github.com/en/copilot/concepts/agents/code-review) | About $1.50. Balanced. Lite about $0.25, Max about $10, plus GitHub Actions minutes, [GitHub](https://docs.github.com/en/copilot/concepts/agents/code-review) |
| Claude Code (CLI) | 10 Mar 2026 | Claude | Anthropic picks the models and does not name them, [Claude Code](https://code.claude.com/docs/en/code-review) | $15 to $25. Average in October 2026, as [quoted by Cubic](https://www.cubic.dev/blog/claude-code-review), a competitor. [Anthropic](https://code.claude.com/docs/en/code-review-costs) now gives no average. The comments in the benchmark look like this managed service, despite the name CLI |
| Sourcery | 7 Mar 2026 | GPT, Claude | Only the providers OpenAI and Anthropic are named, [Sourcery](https://docs.sourcery.ai/trust/llm-providers/) | No price per review. $30 per developer a month for 40,000 reviewed lines, [Sourcery](https://www.sourcery.ai/pricing) |
| Kodus | 12 Mar 2026 | not published | The user chooses the model. Kodus [suggests Claude Sonnet](https://kodus.io/byo-llm-code-review/) | Model cost only. About $0.85 with Claude Sonnet, $0.05 to $6.68 with others, plus $10 per developer a month, [Kodus](https://kodus.io/pricing/) |
| Baz | 22 Jan 2026 | GPT-5 Codex, Claude Sonnet 4.5 | Named in October 2025, as recorded by [Agentic Index](https://agenticindex.io/vendors/baz). In March 2026, [Baz](https://baz.ai/resources/research/the-anatomy-of-code-review-accuracy) named Claude Opus 4.6 and Codex 5.3 | $0.60 to $1.00. $30 per developer a month with 50 reviews, then $1 each, [Baz](https://baz.ai/pricing) |
| CodeRabbit | 22 Jan 2026 | GPT-5.2 Codex, Claude Opus 4.5, Claude Sonnet 4.5 | Named as examples of a mix in January 2026, [CodeRabbit](https://www.coderabbit.ai/blog/coderabbit-ai-code-reviews-now-support-nvidia-nemotron) | $1.00. Essentials. Advanced $3, [CodeRabbit](https://www.coderabbit.ai/pricing) |
| Gitar | 21 Apr 2026 | Claude, several sizes | Named in February 2026, [Gitar](https://gitar.hashnode.dev/we-switched-to-a-5x-cheaper-llm-our-costs-went-up) | No price per review. $25 per user a month, no limit per pull request, [Gitar](https://gitar.ai/pricing) |
| CodeAnt | 25 Mar 2026 | not published | Nothing found | No price per review. $30 per developer a month, any number of reviews, [CodeAnt](https://www.codeant.ai/pricing) |
| Claude Code | 27 Jan 2026 | Claude Opus likely 4.5, Claude Sonnet likely 4.5, Claude Haiku likely 4.5 | The comments look like those of the code-review plugin, which [names these three](https://github.com/anthropics/claude-code/blob/fd8f3801b931151def2e6f4d00b6aecd29f2fb3e/plugins/code-review/commands/code-review.md). The versions are the ones current at that time | Model cost only. A free plugin, you pay for the tokens. No average published |
| KG (Kilo Code) | 2 Feb 2026 | not published | This is Kilo Code, as its comments show. The user chooses the model, [Kilo](https://blog.kilo.ai/p/martians-independent-benchmark-tested) | Model cost only. Plus $0.33 per hour of computing time, [Kilo](https://kilo.ai/pricing) |
| Graphite | 23 Jan 2026 | Claude | Named without a current version, [Anthropic](https://claude.com/customers/graphite) | No price per review. $40 per user a month with unlimited AI reviews, [Graphite](https://graphite.com/pricing) |
