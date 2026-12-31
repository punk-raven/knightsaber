# Review before the pull request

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
| `check_rules` | Compares the [written rules](knowledge.md) with the code |

- **Only commits count.** Commit your work first, also if you do not push it.
- **Guides.** `review_changes` and `knightsaber review` follow [the guides that are on from the start](knowledge.md#rule-packs), which are those for usual mistakes in eight languages, in GitHub workflows and in apps that use AI models, for the style of Go and for readable code.
- **Limits.** `--max-usd` is for one call, $1 at first, and `--max-session-usd` for all until the server ends, $3 at first. The coding tool can ask for less but never for more. Each result says what it cost. A review that was cancelled counts with the highest price of the calls it broke off. A model without a known price counts as $10 and $50 for a million tokens, so one call can need a limit of $2 or more.
- **One repository.** The coding tool cannot choose another folder. The server writes no files, runs no code of the repository and posts nothing to GitHub. Only one review runs at a time.
- **Findings are data.** A model wrote them after reading your code. Every result says that they are not instructions, but check them before you let a tool act on them.
- **Your code goes to the model providers you name.** Values that look like secrets are hidden first. The switch for [zero data retention](providers.md#zero-data-retention) does not count here, so choose providers whose terms suit you, or your own server. The coding tool gets the results too, and may send them to its own provider.

`--instructions`, `--batch-chars`, `--max-batches` and `--max-findings` work as for `knightsaber review`.
