use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fs;
use std::io::{IsTerminal, Read};
use std::path::Path;
use std::time::{Duration, Instant};

use crate::config::Config;
use crate::http;
use crate::output;

const RUNS_URL: &str = "https://api.parallel.ai/v1/tasks/runs";
/// Seconds each blocking result call waits server-side before a 408, which
/// is when progress goes to stderr.
const WAIT_SECS: u64 = 180;
/// Longest the command waits for one run: ultra8x runs take up to 2 hours,
/// plus queue time.
const MAX_WAIT: Duration = Duration::from_secs(3 * 3600);

/// Deep research on the Parallel Task API: create a run with a text output
/// schema (a markdown report), then block on its result endpoint until it
/// completes. `result` skips the creation and waits for an existing run;
/// `no_wait` prints the run ID and returns.
pub fn run(
    brief: Option<&str>,
    file: Option<&Path>,
    processor: &str,
    no_wait: bool,
    result: Option<&str>,
    json: bool,
) -> Result<()> {
    let cfg = Config::load()?;
    let key = cfg.parallel_api_key.as_deref().context(
        "Parallel not configured. Add parallelApiKey to ~/.config/web-cli/config.json \
         or set PARALLEL_API_KEY.",
    )?;

    let run_id = match result {
        Some(id) => id.to_string(),
        None => {
            let stdin = std::io::stdin();
            let is_tty = stdin.is_terminal();
            let brief = read_brief(brief, file, stdin.lock(), is_tty)?;
            let run = create_run(&brief, processor, key)?;
            let id = run["run_id"]
                .as_str()
                .with_context(|| format!("Parallel returned no run_id: {run}"))?
                .to_string();
            if no_wait {
                if json {
                    println!("{}", serde_json::to_string_pretty(&run)?);
                } else {
                    println!("{id}");
                }
                eprintln!(
                    "[web research] Started on {processor}; fetch the report with `web research --result {id}`."
                );
                return Ok(());
            }
            eprintln!(
                "[web research] Started {id} on {processor}; if interrupted, resume with `web research --result {id}`."
            );
            id
        }
    };

    let body = wait_for_result(&run_id, key)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&body)?);
        return Ok(());
    }
    let md = report_markdown(&body)?;
    output::emit_or_save(
        &md,
        &format!("research-{run_id}"),
        cfg.defaults.save_threshold,
    )
}

/// POST /v1/tasks/runs: returns the run object (status `queued`) at once.
fn create_run(brief: &str, processor: &str, key: &str) -> Result<Value> {
    let client = http::client(60)?;
    let resp = client
        .post(RUNS_URL)
        .header("x-api-key", key)
        .json(&research_payload(brief, processor))
        .send()
        .context("Parallel request failed")?;
    let status = resp.status();
    let body: Value = resp.json().context("Failed to parse Parallel response")?;
    if !status.is_success() {
        bail!("Parallel returned status {status}: {body}");
    }
    Ok(body)
}

/// GET /v1/tasks/runs/{id}/result blocks until the run completes or
/// `timeout` passes (408, run still active); a 404 means the run failed or
/// does not exist, which the run object then tells apart.
fn wait_for_result(run_id: &str, key: &str) -> Result<Value> {
    let client = http::client(WAIT_SECS + 60)?;
    let started = Instant::now();
    eprintln!(
        "[web research] Waiting for {run_id}; progress every {} min.",
        WAIT_SECS / 60
    );
    loop {
        let resp = client
            .get(format!("{RUNS_URL}/{run_id}/result?timeout={WAIT_SECS}"))
            .header("x-api-key", key)
            .send()
            .context("Parallel request failed")?;
        let status = resp.status();
        let body: Value = resp.json().context("Failed to parse Parallel response")?;
        match status.as_u16() {
            200..=299 => {
                let mins = started.elapsed().as_secs() / 60;
                eprintln!("[web research] {run_id} completed after {mins} min of waiting.");
                return Ok(body);
            }
            408 => {}
            404 => bail!(
                "{}",
                run_failure(run_id, &retrieve_run(&client, run_id, key)?)
            ),
            _ => bail!("Parallel returned status {status}: {body}"),
        }

        let run = retrieve_run(&client, run_id, key)?;
        let state = run["status"].as_str().unwrap_or("unknown");
        if matches!(state, "failed" | "cancelled" | "cancelling") {
            bail!("{}", run_failure(run_id, &run));
        }
        let mins = started.elapsed().as_secs() / 60;
        if started.elapsed() > MAX_WAIT {
            bail!(
                "{run_id} still {state} after {mins} min; fetch it later with `web research --result {run_id}`"
            );
        }
        eprintln!("[web research] {run_id} {state}, {mins} min elapsed...");
    }
}

/// GET /v1/tasks/runs/{id}: the run object with its status and error.
fn retrieve_run(client: &reqwest::blocking::Client, run_id: &str, key: &str) -> Result<Value> {
    let resp = client
        .get(format!("{RUNS_URL}/{run_id}"))
        .header("x-api-key", key)
        .send()
        .context("Parallel request failed")?;
    let status = resp.status();
    let body: Value = resp.json().context("Failed to parse Parallel response")?;
    if !status.is_success() {
        bail!("Parallel returned status {status}: {body}");
    }
    Ok(body)
}

/// POST /v1/tasks/runs body. A text output schema makes the run a markdown
/// report with inline citations; without it pro and ultra default to an
/// auto JSON schema.
fn research_payload(brief: &str, processor: &str) -> Value {
    json!({
        "input": brief,
        "processor": processor,
        "task_spec": { "output_schema": { "type": "text" } },
    })
}

/// The brief from the argument, else the file, else piped stdin; trimmed,
/// and an error when it is missing or empty.
fn read_brief(
    arg: Option<&str>,
    file: Option<&Path>,
    mut stdin: impl Read,
    stdin_is_tty: bool,
) -> Result<String> {
    let brief = if let Some(a) = arg {
        a.to_string()
    } else if let Some(p) = file {
        fs::read_to_string(p)
            .with_context(|| format!("Failed to read the brief from {}", p.display()))?
    } else if !stdin_is_tty {
        let mut s = String::new();
        stdin
            .read_to_string(&mut s)
            .context("Failed to read the brief from stdin")?;
        s
    } else {
        bail!("No research brief: pass it as an argument, with --file <path>, or on stdin.");
    };
    let brief = brief.trim();
    if brief.is_empty() {
        bail!("The research brief is empty.");
    }
    Ok(brief.to_string())
}

/// Result body to markdown: the report (a JSON output goes in a code block),
/// then under `## Sources` every cited URL the report does not already carry,
/// once each, in basis order. A text report lists its main references itself;
/// the basis holds every site the run visited.
/// Response: { run: {..}, output: { type, content, basis: [ { citations: [ { title, url } ] } ] } }
fn report_markdown(body: &Value) -> Result<String> {
    let output = &body["output"];
    let mut md = match &output["content"] {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        other => format!("```json\n{}\n```", serde_json::to_string_pretty(other)?),
    };
    if md.is_empty() {
        bail!(
            "Parallel returned an empty report for run {}",
            body["run"]["run_id"].as_str().unwrap_or("?")
        );
    }

    let mut seen = HashSet::new();
    let sources: Vec<(String, &str)> = output["basis"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|b| b["citations"].as_array().into_iter().flatten())
        .filter_map(|c| {
            let url = c["url"].as_str().filter(|u| !u.is_empty())?;
            let title = c["title"].as_str().unwrap_or("").replace(['[', ']'], "");
            (seen.insert(url) && !md.contains(url)).then_some((title, url))
        })
        .collect();
    if !sources.is_empty() {
        md.push_str("\n\n## Sources\n\n");
        for (i, (title, url)) in sources.iter().enumerate() {
            if title.trim().is_empty() {
                md.push_str(&format!("{}. <{url}>\n", i + 1));
            } else {
                md.push_str(&format!("{}. [{}]({url})\n", i + 1, title.trim()));
            }
        }
    }
    Ok(md)
}

/// One line for a run that ended without a result: its status and, when
/// Parallel gives one, the error message.
fn run_failure(run_id: &str, run: &Value) -> String {
    let status = run["status"].as_str().unwrap_or("failed");
    match run["error"]["message"].as_str() {
        Some(m) => format!("Parallel run {run_id} {status}: {m}"),
        None => format!("Parallel run {run_id} {status}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn payload_asks_for_a_markdown_report_on_the_processor() {
        assert_eq!(
            research_payload("Which projectors?", "pro"),
            json!({
                "input": "Which projectors?",
                "processor": "pro",
                "task_spec": { "output_schema": { "type": "text" } },
            })
        );
    }

    #[test]
    fn brief_comes_from_the_argument_then_the_file_then_stdin() {
        let empty: &[u8] = b"";
        assert_eq!(read_brief(Some(" arg "), None, empty, true).unwrap(), "arg");

        let path =
            std::env::temp_dir().join(format!("web-research-brief-{}.md", std::process::id()));
        std::fs::write(&path, "from file\n").unwrap();
        let from_file = read_brief(None, Some(&path), empty, true);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(from_file.unwrap(), "from file");

        assert_eq!(
            read_brief(None, None, &b"piped\n"[..], false).unwrap(),
            "piped"
        );
    }

    #[test]
    fn missing_or_empty_brief_is_an_error() {
        let err = read_brief(None, None, &b""[..], true)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--file"), "{err}");
        let err = read_brief(None, None, &b"  \n"[..], false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("empty"), "{err}");
    }

    /// Shape from the /v1/tasks/runs/{run_id}/result OpenAPI schema
    /// (TaskRunResult with a TaskRunTextOutput, docs.parallel.ai).
    fn result_fixture() -> Value {
        json!({
            "run": {
                "run_id": "trun_9907962f83aa4d9d98fd7f4bf745d654",
                "interaction_id": "trun_9907962f83aa4d9d98fd7f4bf745d654",
                "status": "completed",
                "is_active": false,
                "processor": "pro",
                "created_at": "2026-11-30T10:00:00Z",
                "modified_at": "2026-11-30T10:04:00Z"
            },
            "output": {
                "type": "text",
                "content": "# Projectors\n\nThe XGIMI Horizon S Max sells for 1899 EUR [1].",
                "basis": [{
                    "field": "output",
                    "reasoning": "Prices from retailer pages.",
                    "citations": [
                        { "title": "XGIMI [Horizon] S Max", "url": "https://de.xgimi.com/s-max", "excerpts": ["1899 EUR"] },
                        { "title": null, "url": "https://www.idealo.de/p/1" },
                        { "title": "Duplicate", "url": "https://de.xgimi.com/s-max" }
                    ],
                    "confidence": null
                }]
            }
        })
    }

    #[test]
    fn report_ends_with_its_deduplicated_sources() {
        let md = report_markdown(&result_fixture()).unwrap();
        assert_eq!(
            md,
            "# Projectors\n\nThe XGIMI Horizon S Max sells for 1899 EUR [1].\
             \n\n## Sources\n\n\
             1. [XGIMI Horizon S Max](https://de.xgimi.com/s-max)\n\
             2. <https://www.idealo.de/p/1>\n"
        );
    }

    #[test]
    fn sources_skip_the_urls_the_report_already_cites() {
        let mut body = result_fixture();
        body["output"]["content"] =
            json!("Report [1].\n\n## References\n\n1. *XGIMI*. https://de.xgimi.com/s-max\n");
        let md = report_markdown(&body).unwrap();
        assert!(
            md.ends_with("## Sources\n\n1. <https://www.idealo.de/p/1>\n"),
            "{md}"
        );

        body["output"]["content"] =
            json!("Report.\n\nhttps://de.xgimi.com/s-max\nhttps://www.idealo.de/p/1");
        let md = report_markdown(&body).unwrap();
        assert!(!md.contains("## Sources"), "{md}");
    }

    #[test]
    fn report_without_citations_has_no_sources_section() {
        let mut body = result_fixture();
        body["output"]["basis"] = json!([]);
        let md = report_markdown(&body).unwrap();
        assert!(!md.contains("## Sources"), "{md}");
    }

    #[test]
    fn json_output_is_printed_as_a_json_block() {
        let mut body = result_fixture();
        body["output"]["type"] = json!("json");
        body["output"]["content"] = json!({ "gdp": "$3.1 trillion (2023)" });
        let md = report_markdown(&body).unwrap();
        assert!(
            md.starts_with("```json\n{\n  \"gdp\": \"$3.1 trillion (2023)\"\n}\n```"),
            "{md}"
        );
    }

    #[test]
    fn empty_report_is_an_error() {
        let mut body = result_fixture();
        body["output"]["content"] = json!("  ");
        assert!(report_markdown(&body).is_err());
        body["output"] = json!(null);
        assert!(report_markdown(&body).is_err());
    }

    #[test]
    fn failed_run_names_the_status_and_the_error() {
        let run = json!({
            "run_id": "trun_1",
            "status": "failed",
            "is_active": false,
            "processor": "lite",
            "error": { "ref_id": "x", "message": "Input too long" }
        });
        assert_eq!(
            run_failure("trun_1", &run),
            "Parallel run trun_1 failed: Input too long"
        );
        let run = json!({ "run_id": "trun_1", "status": "cancelled", "error": null });
        assert_eq!(run_failure("trun_1", &run), "Parallel run trun_1 cancelled");
    }
}
