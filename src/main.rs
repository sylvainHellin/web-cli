mod commands;
mod config;
mod content;
mod http;
mod links;
mod output;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "web",
    version,
    about = "LLM-friendly web access: fetch pages, search, get sourced answers, crawl sites"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Output structured JSON instead of markdown/plain text
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Fetch a URL and return clean, LLM-ready markdown
    /// (Parallel extract -> Jina Reader -> Exa contents -> raw fetch)
    Fetch {
        /// URL to fetch
        url: String,

        /// Return only the excerpts relevant to this goal instead of the whole
        /// page (Parallel only; the fallbacks return the whole page)
        #[arg(long)]
        objective: Option<String>,

        /// Return the raw body without provider cleaning; binary bodies (PDF, Office,
        /// images) are saved to a file and the path printed
        #[arg(long)]
        raw: bool,
    },

    /// Search the web and return a ranked list of links (Parallel -> Brave -> Exa)
    Search {
        /// Search query: short keywords (3-6 words) work best on Parallel
        query: String,

        /// Natural-language goal of the search, with context (Parallel only)
        #[arg(long)]
        objective: Option<String>,

        /// Extra keyword query for another angle or alias, repeatable (Parallel only)
        #[arg(long = "query", value_name = "QUERY")]
        queries: Vec<String>,

        /// Number of results
        #[arg(long, short)]
        n: Option<usize>,

        /// Restrict to a single site/domain (e.g. example.com)
        #[arg(long)]
        site: Option<String>,

        /// Recency filter: day, week, month, year
        #[arg(long)]
        recency: Option<String>,

        /// Force one provider: parallel, brave, exa or firecrawl
        /// (default: parallel -> brave -> exa, each when its key is set).
        /// firecrawl is opt-in only (paid per result).
        #[arg(long)]
        provider: Option<String>,

        /// Max chars per result snippet (0 = uncapped)
        #[arg(long, default_value_t = 500)]
        max_snippet: usize,
    },

    /// Ask a question and get a sourced answer with citations (Exa -> Perplexity)
    Answer {
        /// Question or query
        query: String,

        /// Provider: exa (default) or perplexity
        #[arg(long)]
        provider: Option<String>,

        /// Language hint (BCP-47 code, e.g. en, de) forwarded to the provider
        #[arg(long)]
        lang: Option<String>,
    },

    /// Crawl a site to markdown (Firecrawl v2).
    /// --map lists discovered URLs, --depth limits crawl depth.
    Crawl {
        /// Root URL to crawl
        url: String,

        /// Only list discovered URLs, do not fetch page content
        #[arg(long)]
        map: bool,

        /// Maximum number of pages to crawl
        #[arg(long, default_value = "20")]
        limit: usize,

        /// Maximum crawl depth from the root URL
        #[arg(long)]
        depth: Option<usize>,
    },
}

fn main() {
    let cli = Cli::parse();
    let json = cli.json;

    let result = match cli.command {
        Commands::Fetch {
            url,
            objective,
            raw,
        } => commands::fetch::run(&url, raw, objective.as_deref(), json),
        Commands::Search {
            query,
            objective,
            queries,
            n,
            site,
            recency,
            provider,
            max_snippet,
        } => commands::search::run(
            &query,
            &queries,
            objective.as_deref(),
            n,
            site.as_deref(),
            recency.as_deref(),
            provider.as_deref(),
            max_snippet,
            json,
        ),
        Commands::Answer {
            query,
            provider,
            lang,
        } => commands::answer::run(&query, provider.as_deref(), lang.as_deref(), json),
        Commands::Crawl {
            url,
            map,
            limit,
            depth,
        } => commands::crawl::run(&url, map, limit, depth, json),
    };

    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}
