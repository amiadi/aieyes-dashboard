mod cli;
mod config_store;
/// Test-only: asserts the deployment files agree with [`DEFAULT_STATE_DIR`].
#[cfg(test)]
mod deploy_files;
mod engines;
mod hub;
mod metrics;
mod proxy;
mod server;
mod ws;

#[cfg(target_os = "linux")]
mod logs;

use clap::{Args, Parser, Subcommand};
use cli::service::ServiceCommand;
use engines::{ApiKeyResolver, EngineOverride, EngineType};
use std::process::ExitCode;
use std::sync::Arc;
use tokio::sync::{broadcast, RwLock};

/// Default directory for mutable state.
///
/// Both deployments are arranged to hand the service exactly this path, so the
/// binary needs no deployment-specific default: the systemd unit's
/// `StateDirectory=aieyes-dashboard` grant resolves here, and the container image
/// creates it owned by its non-root user for a named volume to be mounted over.
/// `src/deploy_files.rs` holds the tests that keep those files and this constant
/// in agreement.
const DEFAULT_STATE_DIR: &str = "/var/lib/aieyes-dashboard";

/// AIEyes Dashboard — Real-time hardware and LLM monitoring for Linux hosts with NVIDIA GPUs.
#[derive(Parser, Debug)]
#[command(name = "aieyes-dashboard", version, about)]
struct Cli {
    #[command(flatten)]
    run: RunArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Manage the systemd service (install, uninstall, status).
    #[command(subcommand)]
    Service(ServiceCommand),
    /// Probe the local /healthz endpoint and exit 0 (healthy) or 1.
    ///
    /// Used as the container HEALTHCHECK: the distroless runtime has no shell or
    /// `wget`, so the image execs the binary itself to check liveness.
    Healthcheck(HealthcheckArgs),
    /// Serve a stand-in Ollama/OpenAI engine for testing the session proxy
    /// without GPUs or models. Generates nothing real.
    MockEngine(cli::mock_engine::MockEngineArgs),
    /// Run many concurrent streaming clients against an engine or the
    /// session proxy and report time to first token and total time.
    Loadtest(cli::loadtest::LoadtestArgs),
}

#[derive(Args, Debug)]
struct HealthcheckArgs {
    /// Port the server listens on (probed over 127.0.0.1).
    #[arg(
        short = 'p',
        long,
        env = "AIEYES_DASHBOARD_PORT",
        default_value_t = 3333
    )]
    port: u16,
}

#[derive(Args, Debug)]
struct RunArgs {
    /// Port to listen on
    #[arg(
        short = 'p',
        long,
        env = "AIEYES_DASHBOARD_PORT",
        default_value_t = 3333
    )]
    port: u16,

    /// Address to bind to
    #[arg(
        short = 'b',
        long,
        env = "AIEYES_DASHBOARD_BIND",
        default_value = "0.0.0.0"
    )]
    bind: String,

    /// Metrics polling interval in milliseconds
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_POLL_INTERVAL",
        default_value_t = 1000,
        // tokio::time::interval panics on a zero period.
        value_parser = clap::value_parser!(u64).range(1..)
    )]
    poll_interval: u64,

    /// Directory holding mutable state: the dashboard configuration document
    /// (`<state-dir>/dashboards.json`) and what each model has retained
    /// (`<state-dir>/retention.json`). The default is the path the
    /// unit's `StateDirectory=` grant yields; the container image points it at
    /// the same path, backed by a named volume.
    /// An unwritable directory is not fatal — the dashboard runs read-only.
    #[arg(
        long,
        value_name = "DIR",
        env = "AIEYES_DASHBOARD_STATE_DIR",
        default_value = DEFAULT_STATE_DIR
    )]
    state_dir: String,

    /// Optional NVML GPU index to monitor. By default, all available NVIDIA GPUs
    /// are monitored; set this to keep the dashboard focused on one device.
    /// Out-of-range values log a warning and fall back to empty GPU metrics.
    #[arg(long, env = "AIEYES_DASHBOARD_GPU_INDEX")]
    gpu_index: Option<u32>,

    /// Number of fictive GPUs to append after the real ones (development aid).
    /// Each emits plausible oscillating metrics and occasional thermal events
    /// through the normal snapshot pipeline, so multi-GPU UI paths can be
    /// exercised on single-GPU (or GPU-less) hosts.
    #[arg(long, env = "AIEYES_DASHBOARD_SIMULATE_GPUS", default_value_t = 0)]
    simulate_gpus: u32,

    /// Run on simulated data only, for demos and screenshots.
    ///
    /// Shows simulated GPUs (two, or --simulate-gpus N; 0 also means two), a
    /// vLLM and an Ollama engine, and simulated CPU, memory, disk and
    /// network. NVML and engine detection are off, --engine/--engine-url are
    /// ignored, and the clock starts at 2026-01-01 12:00 UTC. Hugging Face
    /// avatars of the demo models are still fetched.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_DEMO",
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    demo: bool,

    /// Manually specify engine type: vllm, sglang, llamacpp, infernix, hibana
    /// or ollama (use with --engine-url).
    ///
    /// llama.cpp's llama-server is also accepted as llama.cpp or llama-cpp.
    /// It serves metrics only when started with --metrics; without it the
    /// metric panels say so and name the flag.
    ///
    /// infernix is infernix-serve. Started with an API key, it serves its
    /// metrics and model only to requests carrying it: give the dashboard
    /// that key with --engine-api-key, or with --provider-api-key.
    ///
    /// hibana is `hibana serve`. It reports throughput, active, queued and
    /// finished requests, and a TTFT p50 and p95 over its recent requests —
    /// no TTFT mean or p99, no end-to-end, inter-token or per-token latency,
    /// no KV or prefix cache, batch size, preemptions or speculative
    /// decoding; those panels and tiles say "not reported".
    ///
    /// Ollama has no metric panels: it exposes no server-side metrics, so the
    /// dashboard shows only whether its server is up and which models it has
    /// loaded, and every metric panel bound to it says "not reported".
    #[arg(
        long,
        value_name = "TYPE",
        env = "AIEYES_DASHBOARD_ENGINE",
        value_delimiter = ','
    )]
    engine: Vec<String>,

    /// Manually specify engine endpoint URL (use with --engine)
    ///
    /// Detection finds an Ollama server where its OLLAMA_HOST binds it when
    /// it can read the server's environment, and otherwise — Ollama usually
    /// runs as its own user — probes Ollama's default, 127.0.0.1:11434. An
    /// Ollama bound elsewhere is configured here: --engine ollama
    /// --engine-url http://<host>:<port>.
    #[arg(
        long,
        value_name = "URL",
        env = "AIEYES_DASHBOARD_ENGINE_URL",
        value_delimiter = ','
    )]
    engine_url: Vec<String>,

    /// API key for an engine endpoint, paired by index with --engine-url.
    /// For auth-gated deployments (e.g. vLLM started with --api-key) this
    /// lets the initial /v1/models lookup succeed instead of 401-spamming.
    #[arg(
        long,
        value_name = "KEY",
        env = "AIEYES_DASHBOARD_ENGINE_API_KEY",
        value_delimiter = ','
    )]
    engine_api_key: Vec<String>,

    /// Fallback API key applied to any engine endpoint without an explicit
    /// --engine-api-key (also covers auto-detected engines).
    #[arg(long, env = "AIEYES_DASHBOARD_PROVIDER_API_KEY")]
    provider_api_key: Option<String>,

    /// Run as a hub: watch other dashboard instances (agents) and serve all
    /// of them together on /ws/hub, alongside this host's own dashboard.
    ///
    /// Hosts are added at runtime through /api/hosts and kept in the state
    /// directory, or named here with --hub-host. Implied by --hub-host.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_HUB",
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    hub: bool,

    /// A host for the hub to watch, as NAME=URL, where URL is the agent's
    /// dashboard address (http://host:port). Repeat, or separate with commas.
    /// Hosts named here cannot be removed from the UI.
    #[arg(
        long,
        value_name = "NAME=URL",
        env = "AIEYES_DASHBOARD_HUB_HOSTS",
        value_delimiter = ','
    )]
    hub_host: Vec<String>,

    /// Run the session proxy: listen on LISTEN and forward everything to the
    /// engine at UPSTREAM unchanged, accounting each inference request to the
    /// client's source IP and the agent its X-AIEyes-* headers name. Repeat, or separate with commas, for several
    /// engines. Example: 0.0.0.0:11435=http://127.0.0.1:11434
    #[arg(
        long,
        value_name = "LISTEN=UPSTREAM",
        env = "AIEYES_DASHBOARD_PROXY",
        value_delimiter = ','
    )]
    proxy: Vec<String>,

    /// Take a proxied request's client address from X-Forwarded-For, for a
    /// session proxy that sits behind another reverse proxy. Off by default:
    /// a client could otherwise claim any address.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_PROXY_TRUST_FORWARDED",
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    proxy_trust_forwarded: bool,

    /// Log the headers of every request through the session proxy, with
    /// credentials (Authorization, cookies, anything named like a key or a
    /// token) redacted. For checking which X-AIEyes-* headers a client
    /// actually sends; off by default, as it logs a line per request.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_PROXY_LOG_HEADERS",
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    proxy_log_headers: bool,

    /// Name a proxied client that sends no X-AIEyes-Hostname by reverse DNS
    /// on its address, through this host's resolver (/etc/hosts, then DNS).
    /// Off by default. Lookups run in the background, time out after 2 s and
    /// are cached; an address with no name stays unnamed.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_PROXY_RESOLVE_HOSTNAMES",
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    proxy_resolve_hostnames: bool,

    /// Make no request to the internet: no Hugging Face model metadata and no
    /// provider avatars. For hosts in a network without internet access,
    /// where every lookup would only time out. Models still show by name.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_OFFLINE",
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    offline: bool,

    /// Seconds without a request after which a session counts as idle.
    #[arg(long, env = "AIEYES_DASHBOARD_SESSION_IDLE_SECS", default_value_t = 60)]
    session_idle_secs: u64,

    /// Seconds without a request after which a session is forgotten.
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_SESSION_EXPIRE_SECS",
        default_value_t = 1800
    )]
    session_expire_secs: u64,

    /// Enable the experimental log viewer at /ws/logs (Linux only).
    ///
    /// When set, the dashboard streams container logs from the Docker daemon
    /// using the bollard API. This is opt-in because engine logs can contain
    /// prompts and request payloads; the dashboard binds 0.0.0.0 by default
    /// and /ws/logs is unauthenticated.
    #[cfg(target_os = "linux")]
    #[arg(
        long,
        env = "AIEYES_DASHBOARD_ENABLE_LOG_VIEWER",
        // BoolishValueParser accepts 1/0, yes/no, on/off besides true/false,
        // matching the =1 convention of the other AIEYES_DASHBOARD_* env vars.
        value_parser = clap::builder::BoolishValueParser::new(),
        num_args = 0..=1,
        default_value_t = false,
        default_missing_value = "true"
    )]
    enable_log_viewer: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();

    let result = match cli.command {
        Some(Command::Service(cmd)) => cli::service::dispatch(cmd),
        Some(Command::Healthcheck(args)) => return cli::healthcheck::run(args.port),
        Some(Command::MockEngine(args)) => {
            run_tool(async move { cli::mock_engine::run(args).await.map_err(|e| e.to_string()) })
        }
        Some(Command::Loadtest(args)) => run_tool(cli::loadtest::run(args)),
        None => run_server(cli.run),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The engines configured by hand: each `--engine` paired by position with
/// its `--engine-url`. An unknown type is logged and left out.
fn engine_overrides(args: &RunArgs, api_keys: &ApiKeyResolver) -> Vec<EngineOverride> {
    args.engine
        .iter()
        .zip(args.engine_url.iter())
        .filter_map(|(engine_str, url)| {
            let engine_type = match engine_str.to_lowercase().as_str() {
                "vllm" => EngineType::Vllm,
                "sglang" => EngineType::Sglang,
                "ollama" => EngineType::Ollama,
                "llamacpp" | "llama.cpp" | "llama-cpp" => EngineType::LlamaCpp,
                "infernix" => EngineType::Infernix,
                "hibana" => EngineType::Hibana,
                unknown => {
                    tracing::warn!("Unknown engine type '{}', ignoring override", unknown);
                    return None;
                }
            };
            Some(EngineOverride {
                engine_type,
                endpoint: url.clone(),
                api_key: api_keys.resolve(url),
            })
        })
        .collect()
}

/// How many GPUs to simulate: `--simulate-gpus`, except that a demo shows at
/// least [`metrics::demo::DEFAULT_GPUS`] when it is not given (or given 0).
fn simulated_gpu_count(args: &RunArgs) -> u32 {
    if args.demo && args.simulate_gpus == 0 {
        metrics::demo::DEFAULT_GPUS
    } else {
        args.simulate_gpus
    }
}

fn run_tool(
    task: impl std::future::Future<Output = Result<(), String>>,
) -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(task)
        .map_err(Into::into)
}

fn run_server(args: RunArgs) -> Result<(), Box<dyn std::error::Error>> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async move { run_server_inner(args).await })
}

async fn run_server_inner(args: RunArgs) -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // Parse manual engine overrides: --engine ollama --engine-url http://localhost:11434
    // Both vectors must have the same length. Each pair creates an EngineOverride.
    let api_keys = ApiKeyResolver::from_pairs(
        &args.engine_url,
        &args.engine_api_key,
        args.provider_api_key.clone(),
    );

    let overrides = engine_overrides(&args, &api_keys);

    if !args.demo && !overrides.is_empty() {
        tracing::info!("Manual engine overrides: {:?}", overrides);
    }

    // Under --demo every figure is a function of the time since this moment.
    let demo_start = args.demo.then(std::time::Instant::now);
    if demo_start.is_some() {
        tracing::info!(
            "Demo mode: simulated GPUs, engines and system metrics; NVML and engine detection are off"
        );
    }

    if args.offline {
        engines::set_offline(true);
        tracing::info!("Offline mode: no Hugging Face lookups");
    }

    let (tx, _rx) = broadcast::channel::<String>(16);

    let (sessions, proxy_tasks) = start_proxies(&args)?;

    // Shared engine state: engine collector writes, metrics collector reads
    let engine_state: Arc<RwLock<Vec<engines::EngineSnapshot>>> = Arc::new(RwLock::new(Vec::new()));

    // Persistence is always on: writing two small files is not the kind of
    // capability the opt-in flags gate (a Docker socket, an unbounded database).
    let state_dir = std::path::Path::new(&args.state_dir);
    let config = Arc::new(config_store::ConfigStore::new(state_dir).await);
    tracing::info!("Dashboard state directory: {}", args.state_dir);

    let retention = open_retention(args.demo, state_dir, config.is_read_only()).await;
    tokio::spawn(retention.clone().flush_every(RETENTION_FLUSH_PERIOD));

    // Spawn engine collector loop as separate tokio task (Research Pitfall 7:
    // separate task so slow engine API calls don't block hardware metrics)
    let engine_task = tokio::spawn(engines::engine_collector_loop(
        engine_state.clone(),
        overrides,
        api_keys,
        demo_start,
        retention.clone(),
    ));

    // Pass engine_state to metrics collector so it includes engines in
    // snapshots. A demo's collector replaces the platform one, so nothing
    // reads the host.
    let gpu_count = simulated_gpu_count(&args);
    let metrics_task = match demo_start {
        Some(start) => tokio::spawn(metrics::demo::collector(
            tx.clone(),
            args.poll_interval,
            gpu_count,
            engine_state.clone(),
            start,
            sessions.clone(),
        )),
        None => tokio::spawn(metrics::metrics_collector(
            tx.clone(),
            args.poll_interval,
            args.gpu_index,
            gpu_count,
            engine_state.clone(),
            sessions.clone(),
        )),
    };

    // Enable the log viewer if the opt-in flag was passed (Linux only).
    // This registers /ws/logs in the router; nothing is exposed by default.
    #[cfg(target_os = "linux")]
    if args.enable_log_viewer {
        logs::enable_log_viewer(engine_state.clone());
        tracing::info!(
            "Log viewer enabled at /ws/logs - unauthenticated, container logs are exposed"
        );
    }

    let hub = start_hub(&args, state_dir, config.is_read_only()).await?;

    let app = server::create_router(server::AppState {
        metrics_tx: tx,
        config,
        retention,
        hub,
        sessions,
    });

    let addr = format!("{}:{}", args.bind, args.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("AIEyes Dashboard running at http://{}", addr);

    // A dead collector would leave /healthz green while /ws goes silent or
    // stale, so exit non-zero and let the service manager restart us.
    let (task, result) = tokio::select! {
        served = axum::serve(listener, app) => return Ok(served?),
        result = engine_task => ("engine collector", result),
        result = metrics_task => ("metrics collector", result),
        result = first_to_end(proxy_tasks) => ("session proxy", result),
    };
    let reason = match result {
        Ok(()) => "returned".to_string(),
        Err(err) => err.to_string(),
    };
    Err(format!("{task} task ended ({reason}), exiting").into())
}

type ProxyTask = tokio::task::JoinHandle<()>;
type Proxies = (Option<Arc<proxy::sessions::Sessions>>, Vec<ProxyTask>);

/// Starts one session proxy listener per `--proxy`. An address that cannot be
/// bound ends the process: clients would otherwise silently miss the proxy.
fn start_proxies(args: &RunArgs) -> Result<Proxies, Box<dyn std::error::Error>> {
    if args.proxy.is_empty() {
        return Ok((None, Vec::new()));
    }
    let specs = args
        .proxy
        .iter()
        .map(|spec| proxy::parse_spec(spec))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("--proxy: {err}"))?;
    let sessions = Arc::new(proxy::sessions::Sessions::new(proxy::sessions::Config {
        idle_after: std::time::Duration::from_secs(args.session_idle_secs),
        expire_after: std::time::Duration::from_secs(args.session_expire_secs),
    }));
    let proxy = proxy::Proxy::new(
        sessions.clone(),
        args.proxy_trust_forwarded,
        args.proxy_log_headers,
        args.proxy_resolve_hostnames,
    );
    let tasks = specs
        .into_iter()
        .map(|spec| {
            let proxy = proxy.clone();
            tokio::spawn(async move {
                let listen = spec.listen;
                if let Err(err) = proxy.serve(spec).await {
                    tracing::error!("session proxy on {listen} stopped: {err}");
                }
            })
        })
        .collect();
    Ok((Some(sessions), tasks))
}

/// Resolves when the first of `tasks` ends; never, when there are none.
async fn first_to_end(tasks: Vec<ProxyTask>) -> Result<(), tokio::task::JoinError> {
    if tasks.is_empty() {
        return std::future::pending().await;
    }
    futures_util::future::select_all(tasks).await.0
}

/// Starts hub mode when `--hub` or any `--hub-host` asks for it.
async fn start_hub(
    args: &RunArgs,
    state_dir: &std::path::Path,
    read_only: bool,
) -> Result<Option<Arc<hub::Hub>>, Box<dyn std::error::Error>> {
    if !args.hub && args.hub_host.is_empty() {
        return Ok(None);
    }
    let pinned = args
        .hub_host
        .iter()
        .map(|spec| hub::registry::parse_pinned(spec))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("--hub-host: {err}"))?;
    let registry = Arc::new(hub::registry::Registry::open(state_dir, read_only, pinned).await);
    tracing::info!(
        "Hub mode: watching {} host(s); all hosts at /ws/hub",
        registry.list().await.len()
    );
    let hub = hub::Hub::new(registry);
    tokio::spawn(hub.clone().supervise());
    tokio::spawn(
        hub.clone()
            .broadcast_every(std::time::Duration::from_millis(args.poll_interval)),
    );
    Ok(Some(hub))
}

/// How often retention is stored.
const RETENTION_FLUSH_PERIOD: std::time::Duration = std::time::Duration::from_secs(10);

async fn open_retention(
    demo: bool,
    state_dir: &std::path::Path,
    read_only: bool,
) -> Arc<engines::retention::Retention> {
    if demo {
        engines::retention::Retention::in_memory()
    } else {
        engines::retention::Retention::open(state_dir, read_only).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Clap reads the environment on every parse, so any test in this module
    /// could observe the AIEYES_DASHBOARD_* variables another test set.
    /// Every test takes this lock; env-setting tests clean up before releasing.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    fn parse(args: &[&str]) -> RunArgs {
        Cli::try_parse_from(std::iter::once("aieyes-dashboard").chain(args.iter().copied()))
            .expect("args should parse")
            .run
    }

    fn with_env_vars(vars: &[(&str, &str)], f: impl FnOnce()) {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved: Vec<_> = vars
            .iter()
            .map(|(key, value)| {
                let prior = std::env::var_os(key);
                std::env::set_var(key, value);
                (*key, prior)
            })
            .collect();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        for (key, prior) in saved {
            match prior {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn engine_flags_split_on_commas_and_pair_by_position() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let args = parse(&[
            "--engine",
            "vllm,vllm",
            "--engine-url",
            "http://127.0.0.1:8000,http://127.0.0.1:8001",
            "--engine-api-key",
            "key-a,key-b",
        ]);
        assert_eq!(args.engine, vec!["vllm", "vllm"]);
        assert_eq!(
            args.engine_url,
            vec!["http://127.0.0.1:8000", "http://127.0.0.1:8001"]
        );
        assert_eq!(args.engine_api_key, vec!["key-a", "key-b"]);
    }

    #[test]
    fn repeated_engine_flags_accumulate_in_order() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let args = parse(&[
            "--engine",
            "vllm",
            "--engine-url",
            "http://127.0.0.1:8000",
            "--engine",
            "vllm",
            "--engine-url",
            "http://127.0.0.1:8001",
        ]);
        assert_eq!(args.engine, vec!["vllm", "vllm"]);
        assert_eq!(
            args.engine_url,
            vec!["http://127.0.0.1:8000", "http://127.0.0.1:8001"]
        );
        assert!(args.engine_api_key.is_empty());
    }

    #[test]
    fn engine_env_vars_split_on_commas_and_pair_by_position() {
        with_env_vars(
            &[
                ("AIEYES_DASHBOARD_ENGINE", "vllm,vllm"),
                (
                    "AIEYES_DASHBOARD_ENGINE_URL",
                    "http://127.0.0.1:8000,http://127.0.0.1:8001",
                ),
                ("AIEYES_DASHBOARD_ENGINE_API_KEY", "key-a,key-b"),
            ],
            || {
                let args = parse(&[]);
                assert_eq!(args.engine, vec!["vllm", "vllm"]);
                assert_eq!(
                    args.engine_url,
                    vec!["http://127.0.0.1:8000", "http://127.0.0.1:8001"]
                );
                assert_eq!(args.engine_api_key, vec!["key-a", "key-b"]);
            },
        );
    }

    /// Each engine type is configured by its CLI name, in any case; an
    /// unknown one is left out rather than guessed.
    #[test]
    fn engine_flags_name_each_engine_type() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let args = parse(&[
            "--engine",
            "vllm,SGLang,ollama,llamacpp,llama.cpp,Llama-CPP,Infernix,Hibana,llamafile",
            "--engine-url",
            "http://127.0.0.1:8000,http://127.0.0.1:30000,http://127.0.0.1:11434,\
             http://127.0.0.1:9931,http://127.0.0.1:8080,http://127.0.0.1:8081,\
             http://127.0.0.1:8090,http://127.0.0.1:30007,http://127.0.0.1:8082",
        ]);
        let overrides: Vec<_> = engine_overrides(&args, &ApiKeyResolver::default())
            .into_iter()
            .map(|o| (o.engine_type, o.endpoint))
            .collect();
        assert_eq!(
            overrides,
            [
                (EngineType::Vllm, "http://127.0.0.1:8000".to_string()),
                (EngineType::Sglang, "http://127.0.0.1:30000".to_string()),
                (EngineType::Ollama, "http://127.0.0.1:11434".to_string()),
                // llama.cpp under each of its three spellings.
                (EngineType::LlamaCpp, "http://127.0.0.1:9931".to_string()),
                (EngineType::LlamaCpp, "http://127.0.0.1:8080".to_string()),
                (EngineType::LlamaCpp, "http://127.0.0.1:8081".to_string()),
                (EngineType::Infernix, "http://127.0.0.1:8090".to_string()),
                (EngineType::Hibana, "http://127.0.0.1:30007".to_string()),
            ]
        );
    }

    /// A zero poll interval would panic the metrics collector, so it is
    /// refused at parse time.
    #[test]
    fn poll_interval_rejects_zero() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(Cli::try_parse_from(["aieyes-dashboard", "--poll-interval", "0"]).is_err());
        assert_eq!(parse(&["--poll-interval", "1"]).poll_interval, 1);
    }

    #[tokio::test]
    async fn a_demo_keeps_retention_out_of_the_state_directory() {
        use engines::{prometheus::ParsedMetrics, warmup::WarmupTracker, EngineType};

        for (demo, stored) in [(true, false), (false, true)] {
            let dir = tempfile::tempdir().unwrap();
            let retention = open_retention(demo, dir.path(), false).await;
            let scrape = ParsedMetrics {
                counters: [("requests".to_string(), 7.0)].into(),
                ..ParsedMetrics::default()
            };
            retention
                .scope(EngineType::Vllm, "http://127.0.0.1:8000", Some("a-model"))
                .observe(&scrape, &WarmupTracker::new(0, "requests"));
            retention.flush().await.expect("flushed");

            let written = dir.path().join("retention.json").exists();
            assert_eq!(written, stored, "demo: {demo}");
        }
    }

    #[test]
    fn state_dir_defaults_to_the_systemd_state_directory() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert_eq!(parse(&[]).state_dir, "/var/lib/aieyes-dashboard");
    }

    #[test]
    fn state_dir_reads_its_env_var() {
        with_env_vars(
            &[("AIEYES_DASHBOARD_STATE_DIR", "/srv/spark/state")],
            || {
                assert_eq!(parse(&[]).state_dir, "/srv/spark/state");
            },
        );
    }

    #[test]
    fn state_dir_flag_takes_precedence_over_its_env_var() {
        with_env_vars(
            &[("AIEYES_DASHBOARD_STATE_DIR", "/srv/spark/state")],
            || {
                let args = parse(&["--state-dir", "/tmp/override"]);
                assert_eq!(args.state_dir, "/tmp/override");
            },
        );
    }

    #[test]
    fn engine_flags_take_precedence_over_env_vars() {
        with_env_vars(
            &[
                ("AIEYES_DASHBOARD_ENGINE", "vllm"),
                ("AIEYES_DASHBOARD_ENGINE_URL", "http://127.0.0.1:8000"),
            ],
            || {
                let args = parse(&["--engine-url", "http://127.0.0.1:9000"]);
                assert_eq!(args.engine, vec!["vllm"]);
                assert_eq!(args.engine_url, vec!["http://127.0.0.1:9000"]);
            },
        );
    }

    #[test]
    fn demo_is_off_by_default_and_on_with_the_flag() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        assert!(!parse(&[]).demo);
        assert!(parse(&["--demo"]).demo);
        assert!(!parse(&["--demo=false"]).demo);
    }

    #[test]
    fn demo_reads_its_env_var() {
        with_env_vars(&[("AIEYES_DASHBOARD_DEMO", "1")], || {
            assert!(parse(&[]).demo);
        });
    }

    #[test]
    fn a_demo_simulates_two_gpus_unless_told_otherwise() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let count = |args: &[&str]| simulated_gpu_count(&parse(args));
        assert_eq!(count(&["--demo"]), 2);
        assert_eq!(count(&["--demo", "--simulate-gpus", "0"]), 2);
        assert_eq!(count(&["--demo", "--simulate-gpus", "3"]), 3);
        assert_eq!(count(&["--simulate-gpus", "1"]), 1);
        assert_eq!(count(&[]), 0);
    }
}
