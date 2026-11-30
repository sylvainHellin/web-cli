use anyhow::{bail, Context, Result};
use serde_json::json;

use crate::config::Config;
use crate::content::{self, Body};
use crate::http;
use crate::links;
use crate::output;

/// Fetch a URL and return clean markdown.
///
/// Chain: Parallel /extract (when `parallelApiKey` is set) -> Jina Reader ->
/// Exa /contents -> raw HTTP GET.
/// `fetchBackbone` picks which of Jina and Exa comes first ("jina" or "exa").
/// `objective` makes Parallel return only the excerpts relevant to it; the
/// rest of the chain ignores it and returns the whole page.
/// A raw GET that answers non-2xx fails the command: a 404
/// reported as page content is worse than no answer at all.
/// Exa's text carries no links, so an Exa answer gets the page's anchors
/// appended from a raw GET.
/// A URL with a client-side route after `#` gets a warning first: every
/// provider fetches the app's base page, not the route.
pub fn run(url: &str, raw: bool, objective: Option<&str>, json: bool) -> Result<()> {
    let cfg = Config::load()?;

    if content::hash_route(url) {
        eprintln!(
            "[web fetch] The URL routes after '#', which never reaches the server: the content \
             below is the site's base page, not that route. Read the route in the agent browser."
        );
    }

    if raw {
        let (body, _) = raw_fetch(url)?;
        return emit(url, &body, "raw", json, cfg.defaults.save_threshold);
    }

    let backbone = cfg.defaults.fetch_backbone.as_str();
    if !matches!(backbone, "jina" | "exa") {
        eprintln!("[web fetch] Unknown fetchBackbone '{backbone}', using jina.");
    }
    if objective.is_some() && cfg.parallel_api_key.is_none() {
        eprintln!("[web fetch] --objective needs parallelApiKey; returning the whole page.");
    }

    for provider in fetch_order(backbone, cfg.parallel_api_key.is_some()) {
        let attempt = match provider {
            "parallel" => match cfg.parallel_api_key.as_deref() {
                Some(key) => parallel_extract(url, objective, key),
                None => continue,
            },
            "jina" => {
                if cfg.jina_api_key.is_none() {
                    eprintln!(
                        "[web fetch] No jinaApiKey configured; the keyless Jina Reader path is \
                         rate limited to 20 requests/minute."
                    );
                }
                jina_fetch(url, cfg.jina_api_key.as_deref())
            }
            "exa" => match cfg.exa_api_key.as_deref() {
                Some(key) => exa_contents(url, key),
                None => {
                    eprintln!("[web fetch] No exaApiKey configured, skipping Exa.");
                    continue;
                }
            },
            _ => continue,
        };

        match attempt {
            Ok(md) if !md.trim().is_empty() => {
                let md = if provider == "exa" { with_page_links(url, md) } else { md };
                return emit(url, &Body::Text(md), provider, json, cfg.defaults.save_threshold);
            }
            Ok(_) => eprintln!("[web fetch] {provider} returned empty content, falling through..."),
            Err(e) => eprintln!("[web fetch] {provider} failed ({e}), falling through..."),
        }
    }

    // Last resort: a raw GET, for static pages the readers choke on.
    let (body, _) = raw_fetch(url).context("All fetch providers failed")?;
    emit(url, &body, "raw", json, cfg.defaults.save_threshold)
}

/// Append the page's anchors to Exa's text, which has none: on a page whose
/// answer is a download (a form, a spreadsheet), the link is the content.
/// A raw GET that fails or returns no HTML anchors leaves the text as it is.
fn with_page_links(url: &str, md: String) -> String {
    match raw_fetch(url) {
        Ok((Body::Text(html), final_url)) => {
            md + &links::links_section(&links::html_links(&html, &final_url))
        }
        Ok(_) => md,
        Err(e) => {
            eprintln!("[web fetch] Exa text carries no links, and the raw GET for them failed ({e}).");
            md
        }
    }
}

fn emit(url: &str, body: &Body, provider: &str, json: bool, threshold: usize) -> Result<()> {
    let slug = url
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    match body {
        Body::Text(content) => {
            if json {
                let out = json!({
                    "url": url,
                    "provider": provider,
                    "chars": content.chars().count(),
                    "content": content,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
                Ok(())
            } else {
                output::emit_or_save(content, slug, threshold)
            }
        }
        Body::Binary {
            bytes,
            content_type,
            ext,
        } => {
            let path = output::save_bytes(bytes, slug, ext)?;
            if json {
                let out = json!({
                    "url": url,
                    "provider": provider,
                    "binary": true,
                    "path": path.display().to_string(),
                    "content_type": content_type,
                    "bytes": bytes.len(),
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "[Binary content not printed; convert it with `doc parse <path>`.]\n\
                     Saved: {}\n\
                     Content-Type: {}\n\
                     Bytes: {}",
                    path.display(),
                    content_type.as_deref().unwrap_or("unknown"),
                    bytes.len()
                );
            }
            Ok(())
        }
    }
}

/// Jina Reader: GET https://r.jina.ai/<url>, returns markdown by default.
/// With a key the rate limit rises from 20 to 500 requests a minute. A key the
/// server refuses (401/402/403) gets one keyless retry, with a warning. A 429
/// on the keyless path waits and retries up to three times (3, 6, 12 s or the
/// server's Retry-After) before the chain moves on. A
/// target page Jina flags as an upstream error or CAPTCHA wall is an error, so
/// the chain moves on instead of returning the block page as content.
/// `X-No-Cache` makes Jina read the live page: its cache served a TYPO3 page's
/// old text a day after the edit.
fn jina_fetch(url: &str, api_key: Option<&str>) -> Result<String> {
    let client = http::client(60)?;
    let endpoint = format!("https://r.jina.ai/{url}");
    let send = |key: Option<&str>| -> Result<(reqwest::StatusCode, Option<String>, String)> {
        let mut req = client
            .get(&endpoint)
            .header("X-Return-Format", "markdown")
            .header("X-No-Cache", "true");
        if let Some(key) = key {
            req = req.header("Authorization", format!("Bearer {key}"));
        }
        let resp = req.send().context("Jina request failed")?;
        let status = resp.status();
        let retry_after = resp
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let body = resp.text().context("Failed to read Jina response")?;
        Ok((status, retry_after, body))
    };

    let (mut status, mut retry_after, mut body) = send(api_key)?;
    let mut keyless = api_key.is_none();
    if !keyless && content::jina_key_rejected(status.as_u16()) {
        eprintln!(
            "[web fetch] jinaApiKey rejected ({status}); retried keyless (20 requests/minute)."
        );
        (status, retry_after, body) = send(None)?;
        keyless = true;
    }
    // The keyless limit is 20 requests a minute: wait out a burst here rather
    // than burn an Exa call or hand the rate limit back to the caller.
    let mut attempt = 1;
    while keyless && status == reqwest::StatusCode::TOO_MANY_REQUESTS {
        let Some(delay) = content::jina_retry_delay(attempt, retry_after.as_deref()) else {
            break;
        };
        eprintln!(
            "[web fetch] Jina keyless rate limit hit (20 requests/minute); waiting {} s, retry {attempt}.",
            delay.as_secs()
        );
        std::thread::sleep(delay);
        (status, retry_after, body) = send(None)?;
        attempt += 1;
    }
    if !status.is_success() {
        bail!("Jina returned status {status}");
    }
    if let Some(problem) = content::jina_upstream_problem(&body) {
        bail!("Jina reached a block or error page: {problem}");
    }
    Ok(body)
}

/// Exa /contents: POST with the URL, returns extracted text as markdown.
fn exa_contents(url: &str, api_key: &str) -> Result<String> {
    let client = http::client(60)?;
    let payload = json!({
        "urls": [url],
        "text": true,
    });
    let resp = client
        .post("https://api.exa.ai/contents")
        .header("x-api-key", api_key)
        .json(&payload)
        .send()
        .context("Exa request failed")?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().context("Failed to parse Exa response")?;
    if !status.is_success() {
        bail!("Exa returned status {status}: {body}");
    }
    let text = body["results"]
        .get(0)
        .and_then(|r| r["text"].as_str())
        .unwrap_or("")
        .to_string();
    let title = body["results"]
        .get(0)
        .and_then(|r| r["title"].as_str())
        .unwrap_or("");
    if title.is_empty() {
        Ok(text)
    } else {
        Ok(format!("# {title}\n\n{text}"))
    }
}

/// Raw HTTP GET, returns the response body classified as text or binary, and
/// the final URL after redirects (the base for relative links).
/// Text is decoded per its charset; binary bytes are kept verbatim.
/// Non-2xx is an error, never content: an error page rendered as the answer is
/// the silent degradation this chain exists to avoid.
fn raw_fetch(url: &str) -> Result<(Body, String)> {
    // 120 s leaves room for a body near the cap on a modest connection.
    let client = http::client(120)?;
    let resp = client
        .get(url)
        .header("Accept", "text/html,application/xhtml+xml,text/plain;q=0.9,*/*;q=0.8")
        .send()
        .context("Raw fetch failed")?;
    let status = resp.status();
    let final_url = resp.url().to_string();
    if !status.is_success() {
        bail!("Raw fetch returned status {status} for {final_url}");
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if resp.content_length().is_some_and(|n| n > content::MAX_BODY_BYTES) {
        bail!(content::CAP_MESSAGE);
    }
    let bytes = content::read_capped(resp, content::MAX_BODY_BYTES)?;
    Ok((content::classify(content_type.as_deref(), bytes), final_url))
}

/// Provider order: Parallel first when its key is set, then the
/// `fetchBackbone` order of Jina and Exa (an unknown backbone counts as jina).
fn fetch_order(backbone: &str, parallel: bool) -> Vec<&'static str> {
    let mut order = if parallel { vec!["parallel"] } else { Vec::new() };
    match backbone {
        "exa" => order.extend(["exa", "jina"]),
        _ => order.extend(["jina", "exa"]),
    }
    order
}

/// Parallel /v1/extract: POST with the URL, 1 USD per 1000 URLs. Without an
/// objective it returns the full page as markdown plus the page's links; with
/// one, only the excerpts relevant to it.
fn parallel_extract(url: &str, objective: Option<&str>, api_key: &str) -> Result<String> {
    let client = http::client(60)?;
    let resp = client
        .post("https://api.parallel.ai/v1/extract")
        .header("x-api-key", api_key)
        .json(&parallel_extract_payload(url, objective))
        .send()
        .context("Parallel request failed")?;
    let status = resp.status();
    let body: serde_json::Value = resp.json().context("Failed to parse Parallel response")?;
    if !status.is_success() {
        bail!("Parallel returned status {status}: {body}");
    }
    parse_parallel_extract(&body, objective.is_some())
}

/// Parallel /v1/extract request body. `full_content` and `fetch_policy` must
/// sit inside `advanced_settings`: at the top level they are a 422.
/// `max_age_seconds: 600` (the minimum) reads the live page unless the cached
/// copy is under 10 minutes old, for the same reason Jina's cache is bypassed:
/// an agent checking its own edit needs the current text.
fn parallel_extract_payload(url: &str, objective: Option<&str>) -> serde_json::Value {
    let mut body = json!({
        "urls": [url],
        "advanced_settings": { "fetch_policy": { "max_age_seconds": 600 } },
    });
    match objective {
        Some(o) => body["objective"] = json!(o),
        None => {
            body["advanced_settings"]["full_content"] = json!(true);
            body["advanced_settings"]["links"] = json!(true);
        }
    }
    body
}

/// Parallel /v1/extract response to markdown: the title, then the full page
/// (with the links its text does not already carry) or, for an objective, the
/// excerpts. A page Parallel could not read is an error; a page with no
/// content is empty, so the chain moves on.
/// Response: { results: [ { title, excerpts, full_content, links } ], errors: [ { error_type, http_status_code } ] }
fn parse_parallel_extract(body: &serde_json::Value, objective: bool) -> Result<String> {
    let Some(r) = body["results"].get(0) else {
        let e = &body["errors"][0];
        bail!(
            "Parallel could not extract the page: {} (HTTP {})",
            e["error_type"].as_str().unwrap_or("no result"),
            e["http_status_code"]
        );
    };
    let text = if objective {
        let excerpts: Vec<&str> = r["excerpts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|e| e.as_str())
            .collect();
        excerpts.join("\n\n")
    } else {
        let full = r["full_content"].as_str().unwrap_or("").to_string();
        let missing: Vec<(String, String)> = r["links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|l| l.as_str())
            .filter(|l| !full.contains(l))
            .map(|l| (String::new(), l.to_string()))
            .collect();
        if full.trim().is_empty() {
            full
        } else {
            full + &links::links_section(&missing)
        }
    };
    if text.trim().is_empty() {
        return Ok(String::new());
    }
    match r["title"].as_str() {
        Some(title) if !title.is_empty() => Ok(format!("# {title}\n\n{text}")),
        _ => Ok(text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_without_parallel_key_is_unchanged() {
        assert_eq!(fetch_order("jina", false), ["jina", "exa"]);
        assert_eq!(fetch_order("exa", false), ["exa", "jina"]);
        assert_eq!(fetch_order("bogus", false), ["jina", "exa"]);
    }

    #[test]
    fn order_with_parallel_key_puts_parallel_first() {
        assert_eq!(fetch_order("jina", true), ["parallel", "jina", "exa"]);
        assert_eq!(fetch_order("exa", true), ["parallel", "exa", "jina"]);
    }

    #[test]
    fn full_page_payload_asks_for_full_content_links_and_a_live_read() {
        assert_eq!(
            parallel_extract_payload("https://example.com/a", None),
            json!({
                "urls": ["https://example.com/a"],
                "advanced_settings": {
                    "full_content": true,
                    "links": true,
                    "fetch_policy": { "max_age_seconds": 600 },
                },
            })
        );
    }

    #[test]
    fn objective_payload_asks_for_excerpts_only() {
        assert_eq!(
            parallel_extract_payload("https://example.com/a", Some("Find the deadline")),
            json!({
                "urls": ["https://example.com/a"],
                "objective": "Find the deadline",
                "advanced_settings": {
                    "fetch_policy": { "max_age_seconds": 600 },
                },
            })
        );
    }

    /// Shape from the /v1/extract OpenAPI example (docs.parallel.ai).
    fn extract_fixture() -> serde_json::Value {
        json!({
            "extract_id": "extract_8a911eb27c7a4afaa20d0d9dc98d07c0",
            "results": [{
                "url": "https://www.example.com",
                "title": "Example Title",
                "publish_date": null,
                "excerpts": ["First excerpt.", "Second excerpt."],
                "full_content": "Body text with [about](https://www.example.com/about).",
                "acquired_at": "2026-11-30T00:00:00Z",
                "links": [
                    "https://www.example.com/about",
                    "https://www.example.com/form.xlsx"
                ]
            }],
            "errors": [],
            "warnings": null,
            "usage": [{"name": "sku_extract_excerpts", "count": 1}],
            "session_id": "session_8a911eb27c7a4afaa20d0d9dc98d07c0"
        })
    }

    #[test]
    fn full_content_gets_title_and_only_the_links_it_lacks() {
        let md = parse_parallel_extract(&extract_fixture(), false).unwrap();
        assert!(
            md.starts_with("# Example Title\n\nBody text with [about](https://www.example.com/about)."),
            "{md}"
        );
        assert!(md.contains("## Links on the page"), "{md}");
        assert!(md.contains("- <https://www.example.com/form.xlsx>"), "{md}");
        assert!(!md.contains("- <https://www.example.com/about>"), "{md}");
    }

    #[test]
    fn objective_returns_the_excerpts() {
        let md = parse_parallel_extract(&extract_fixture(), true).unwrap();
        assert_eq!(md, "# Example Title\n\nFirst excerpt.\n\nSecond excerpt.");
    }

    #[test]
    fn empty_content_is_empty_so_the_chain_moves_on() {
        let mut body = extract_fixture();
        body["results"][0]["full_content"] = json!(null);
        assert_eq!(parse_parallel_extract(&body, false).unwrap(), "");
        body["results"][0]["excerpts"] = json!([]);
        assert_eq!(parse_parallel_extract(&body, true).unwrap(), "");
    }

    #[test]
    fn extract_error_is_an_error() {
        let body = json!({
            "extract_id": "extract_8a911eb27c7a4afaa20d0d9dc98d07c0",
            "results": [],
            "errors": [{
                "url": "https://www.example.com",
                "error_type": "fetch_error",
                "http_status_code": 500,
                "content": "Error fetching content from https://www.example.com"
            }],
            "session_id": "session_8a911eb27c7a4afaa20d0d9dc98d07c0"
        });
        let err = parse_parallel_extract(&body, false).unwrap_err().to_string();
        assert!(err.contains("fetch_error"), "{err}");
        assert!(err.contains("500"), "{err}");
    }
}
