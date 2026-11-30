# web-cli

Self-contained CLI for LLM-friendly web access: a single Rust binary (`web`) over
managed search and fetch APIs, driven by the `web` skill in
`~/dotfiles/pi/.config/pi/skills/web/`. No local browser, no MCP, no node
dependency in the binary.

## Install

```bash
cargo install --path .   # installs `web` to ~/.cargo/bin
```

## Subcommands

| Command | What it does | Providers (primary -> fallback) |
| ------- | ------------ | ------------------------------- |
| `web fetch <url>` | URL to clean markdown | Parallel extract -> Jina Reader -> Exa contents -> raw GET |
| `web search <query>` | Ranked list of links | Parallel -> Brave -> Exa (Firecrawl opt-in) |
| `web answer <query>` | Sourced answer + citations | Exa `/answer` -> Perplexity Sonar |
| `web research <brief>` | Deep research report with sources | Parallel Task API |
| `web crawl <url>` | Crawl a site to markdown | Firecrawl v2 |
| `web crawl <url> --map` | List discovered URLs | Firecrawl v2 |
| `web crawl <url> --depth N` | Depth-limited crawl | Firecrawl v2 |

`--json` on any command for structured output. See `web <cmd> --help`.

### Fetch chain

`web fetch` runs Parallel `/v1/extract` first when a `parallelApiKey` is set, then
Jina Reader, then Exa `/contents`, then a plain GET for static pages that no reader
handles. Without the key the chain starts at Jina.

Parallel bills 1 USD per 1000 URLs and returns the full page as markdown, followed
by a `## Links on the page` section with the page links its text does not already
carry. It reads the live page unless its cached copy is under 10 minutes old
(`max_age_seconds: 600`, the API's minimum), for the same reason Jina's cache is
bypassed. Any Parallel error, including a page it could not read, falls through to
Jina.

`--objective "<goal>"` asks Parallel for only the excerpts relevant to that goal
instead of the whole page, which keeps a long page out of the agent's context:

```bash
web fetch https://example.com/fees --objective "Find the 2027 registration fee and deadline"
```

The rest of the chain ignores `--objective` and returns the whole page; without a
Parallel key the command says so on stderr.

A `jinaApiKey` raises Jina's limit from
20 requests a minute to 500 against a free allowance of 10 million tokens; without
one the command still works and says on stderr that it is on the keyless path. Exa
`/contents` bills about 1 USD per 1000 pages.

Exa returns the page text without its links, so an Exa answer ends with a
`## Links on the page` section built from a raw GET of the same page (absolute URLs,
one per target, at most 300). On a page whose answer is a download (a form, a
spreadsheet) the link would otherwise be lost. A failed raw GET leaves the Exa text
as it is and says so on stderr.

When Jina refuses a configured key with 401, 402 or 403 (invalid, out of credit,
forbidden), the command prints one warning on stderr and retries once on the keyless
path.
A failed retry falls through to Exa as before.

On the keyless path a 429 waits and retries up to three times, for the server's
`Retry-After` (capped at 30 s) or 3, 6 and 12 s, before falling through to Exa.
A burst of parallel fetches therefore slows down instead of spending Exa calls.

Jina answers 200 even when the target page is a bot wall or an error, and flags it
in its header block (`Warning: Target URL returned error 403`, or a CAPTCHA
warning). The command treats that as a Jina failure and moves on to Exa and the raw
GET, which fail in turn on the same wall, so a blocked page exits non-zero instead
of printing the block page.

A raw GET that answers with a non-2xx status fails the command and prints the
status. An error page returned as if it were content is the failure mode this
chain exists to avoid.

A single-page app on hash routing (`https://site/app#/agenda`) keeps its route
after `#`, which the browser never sends to the server, so every provider returns
the app's base page.
The command still prints it, after a warning on stderr that names the cause; the
route itself needs the agent browser.

`--raw` skips the readers and returns the response body verbatim.
The raw GET, whether forced by `--raw` or reached as the last resort, detects binary
bodies (PDF, Office files, images) from their leading bytes and the `Content-Type`
header.
A binary body is saved untouched to a typed file under `$TMPDIR/web-cli/` and never
printed:

```text
[Binary content not printed; convert it with `doc parse <path>`.]
Saved: /tmp/web-cli/example-com-report-pdf-1791906497.pdf
Content-Type: application/pdf
Bytes: 3455156
```

With `--json` the same case returns metadata and no `content` key:

```json
{"url": "...", "provider": "raw", "binary": true, "path": "...", "content_type": "application/pdf", "bytes": 3455156}
```

`doc parse <path>` turns the saved file into markdown.
The raw GET reads at most 100 MB and fails above that; download larger files with
`curl`.
`fetchBackbone` picks which of Jina and Exa comes first after Parallel, `"jina"`
(default) or `"exa"`.

### Search providers

`web search` runs on Parallel when a `parallelApiKey` is set, then Brave, then Exa:
each provider with a key is tried in turn when the one before it fails or finds
nothing. Without a Parallel key the order is Brave, then Exa.

Parallel Search runs in `basic` mode at 5 USD per 1000 requests for up to 10
results (1 USD per 1000 results beyond that), and Parallel's 5 USD of free usage a
month covers it together with the fetches at agent volume. It takes short keyword
queries plus an optional natural-language objective and answers with excerpts from
each page, which become the result snippets:

```bash
web search "Parallel extract API pricing" \
  --query "parallel.ai extract cost" \
  --objective "Find the current per-URL price of Parallel's Extract API"
```

The positional query is the first keyword query; `--query` adds another angle or
alias (repeatable, at most five in all), and `--objective` describes what the search
is for; Parallel advises against repeating the same text in the objective and a
query. Brave and Exa search on the positional query alone and ignore the other two
flags.

Exa stays the better pick for German local queries, euro prices and papers; Brave
bills 5 USD per 1000 requests on its prepaid Search plan with 5 USD of free credits
a month, and a card is required since the standalone free tier was retired in
February 2026.
`--provider parallel|brave|exa|firecrawl` pins one provider explicitly, which is
also how they get compared head to head.

Firecrawl is deliberately opt-in: it bills 2 credits per 10 results against a free
tier of roughly 1000 credits a month and 5 requests a minute, so it is a considered
choice rather than an automatic one. It answers with Firecrawl's search highlights,
query-relevant passages lifted from the page body that replace the usual one-line
description.

```bash
web search "firecrawl v2 search highlights" --provider firecrawl -n 5
```

Exa and Firecrawl return snippets that run to thousands of chars per result (Exa's
highlights reach ~25k chars over 5 results), so every result is capped at 500 chars
in the shared output path. `--max-snippet <chars>` raises or lowers that budget and
`--max-snippet 0` disables it for a verbose read.

```bash
web search "rust clap derive tutorial" -n 3 --max-snippet 0
```

### Research

`web research` runs a deep research brief on Parallel's Task API and prints a
markdown report with inline citations and its own reference list. A `## Sources`
section follows with the cited URLs the report does not already carry, once each.
The brief comes from the argument, `--file <path>`, or piped stdin; Parallel
advises keeping it under 15,000 characters.

```bash
web research "Which short-throw 4K projectors under 2500 EUR are sold in Germany in late 2026?"
web research --file brief.md --processor ultra
```

A run takes minutes. The command creates the run, prints its ID on stderr, and
blocks on Parallel's result endpoint, reporting the run's status on stderr every
three minutes until the report arrives (it gives up after three hours). Only the
report goes to stdout, and a report over `saveThreshold` chars is saved under
`$TMPDIR/web-cli/` like a long fetch.

For a background run, `--no-wait` prints the run ID and exits, and
`--result <run_id>` waits for that run and prints its report; fetching a result
again costs nothing, so an interrupted wait resumes the same way. `--json` prints
Parallel's raw result object (with `--no-wait`, the run object).

`--processor` picks the depth, billed per completed run (failed runs are free):

| Processor | USD per run | Typical time |
| --------- | ----------- | ------------ |
| `lite` | 0.005 | 10 s - 2 min |
| `base` | 0.01 | 15 s - 3 min |
| `core` | 0.025 | 1 - 5 min |
| `core2x` | 0.05 | 1 - 10 min |
| `pro` (default) | 0.10 | 2 - 10 min |
| `ultra` | 0.30 | 3 - 25 min |
| `ultra2x` / `ultra4x` / `ultra8x` | 0.60 / 1.20 / 2.40 | 5 min - 2 h |

Prices are from <https://docs.parallel.ai/getting-started/pricing>. `pro` is the
default because Parallel's deep research guide names the `pro` and `ultra` families
as the ones tuned for it, and `pro` is the cheaper of the two. `lite` and `base` suit
a quick factual brief.

### Crawl

Every crawl mode runs on Firecrawl v2 against a free tier of roughly 1000 credits a
month. Without `firecrawlApiKey` the command fails and names the missing key.
`--map` lists discovered URLs without fetching content, `--depth N` limits crawl
depth from the root, and `--limit N` caps the page count (default 20). A plain crawl
polls the async job until it completes, then concatenates the markdown.

## Config

`~/.config/web-cli/config.json`, camelCase keys, mode 600. The matching
upper-snake-case environment variables (`PARALLEL_API_KEY`, `EXA_API_KEY`,
`FIRECRAWL_API_KEY`, `BRAVE_API_KEY`, `PERPLEXITY_API_KEY`, `JINA_API_KEY`) override
the file values.

```json
{
  "parallelApiKey": "...",
  "exaApiKey": "...",
  "firecrawlApiKey": "...",
  "braveApiKey": "...",
  "perplexityApiKey": "...",
  "jinaApiKey": "...",
  "defaults": {
    "answerProvider": "exa",
    "perplexityModel": "sonar",
    "searchResults": 8,
    "saveThreshold": 30000,
    "fetchBackbone": "jina",
    "crawlBackbone": "firecrawl"
  }
}
```

`fetch` works with no key at all on Jina's keyless path, and `parallelApiKey` puts
Parallel in front of it. `search` needs `parallelApiKey`, `braveApiKey` or
`exaApiKey`, `crawl` needs `firecrawlApiKey`, `answer` needs `exaApiKey` or
`perplexityApiKey`, and `research` needs `parallelApiKey`. The Parallel key comes
from <https://platform.parallel.ai>.

## Design notes

- Stateful logged-in browser sessions are out of scope for this tool by design; a
  browser hop in front of the providers cost a launch on every fetch and turned a
  failed launch into an indistinguishable "page not found".
- Output over `saveThreshold` chars is written to `$TMPDIR/web-cli/` and the path is
  printed, so an agent reads slices instead of flooding its context.
- Config path honours `$XDG_CONFIG_HOME` then `~/.config` (not the macOS Application
  Support dir the `directories` crate defaults to).
