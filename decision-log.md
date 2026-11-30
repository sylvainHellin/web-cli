# Decision log

## 2026-10-21 - Jina Reader runs keyless, and the CLI waits out its 20 requests a minute
Why: a paid key moves rate limiting and billing to the key, so every fetch would bill tokens and the free keyless allowance would go unused; 20 requests a minute covers agent sessions once a 429 waits and retries instead of failing.
Rejected: topping up the key ($50 for 1 billion tokens); keyless first with the key only after a 429.
Source: chat with Sylvain, 2026-10-21.
Status: accepted

## 2026-10-28 - Every Jina fetch bypasses Jina's cache
Why: Jina's cache served the old text of an edited TYPO3 page a day after the change, while the raw GET and a browser showed the new one; an agent checking its own edit needs the live page.
Rejected: a `--fresh` flag, which leaves the stale default in place and relies on the caller knowing the page changed.
Source: chat with Sylvain, 2026-10-28.
Status: accepted

## 2026-11-06 - An Exa fetch appends the page's links from a raw GET
Why: Exa `/contents` returns plain text, so when Jina failed on the BMF Kaufpreisaufteilung page (503) the fetch lost the .xlsx download link and only the `--raw` HTML showed it; Exa's own `extras.links` returned one wrong link for that page.
Rejected: Exa `extras.links` (incomplete); a `--links` flag (leaves the default silently lossy); a local HTML-to-markdown crate for the raw path (a new dependency for a narrower gap).
Source: chat with Sylvain, 2026-11-06.
Status: accepted

## 2026-11-11 - A hash-routed URL gets a stderr warning, and the fetch still runs
Why: `web fetch` of the OGC iDays agenda (`#/agenda?day=1`, Zoho Backstage) silently returned the home page, since the route after `#` never reaches the server; the agenda only came out through the agent browser.
Rejected: failing the command (the base page is sometimes what the caller wants); stripping the fragment silently (the current behaviour).
Source: chat with Sylvain, 2026-11-11.
Status: accepted

## 2026-11-30 - Parallel is the default provider for search and fetch
Why: in Sylvain's comparison Parallel's Search API matched the quality of Amp's built-in search, which runs on it, at 5 USD per 1000 basic searches and 1 USD per 1000 extracted pages, inside Parallel's 5 USD monthly free allowance at about 550 searches and 1270 fetches a month.
Rejected: keeping Brave first (lower result quality for agent queries); dropping Exa and Brave (Exa stays for German local queries, euro prices and papers, Brave as the fallback).
Source: chat with Sylvain, 2026-11-30.
Status: accepted
