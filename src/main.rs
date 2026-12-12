use std::{error::Error, io};

use agent_speak::{
    cli::{Cli, Command, ConfigCommand, DeviceCommand, ServePlan},
    config::{LogLevel, TtsProvider, ValidatedConfig},
    mcp::{AgentSpeakServer, preflight_config_media},
};
use clap::Parser;
use rmcp::{ServiceExt, transport::stdio};
use tracing::level_filters::LevelFilter;

fn main() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    let result = agent_speak::macos_runtime::run(application_main);
    #[cfg(not(target_os = "macos"))]
    let result = application_main();
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            // The message, not the Rust debug form of the error value.
            eprintln!("error: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn application_main() -> Result<(), Box<dyn Error + Send + Sync>> {
    match Cli::parse().command {
        Command::Config(args) => match args.command {
            ConfigCommand::Create(args) => create_profile(args),
            ConfigCommand::Validate(args) => validate(args),
            ConfigCommand::List(data) => {
                print!("{}", agent_speak::cli_edit::config_list(&data.open()?)?);
                Ok(())
            }
            ConfigCommand::Get(args) => {
                let store = args.data.open()?;
                print!("{}", agent_speak::cli_edit::config_get(&store, &args.key)?);
                Ok(())
            }
            ConfigCommand::Set(args) => {
                let store = args.data.open()?;
                print!(
                    "{}",
                    agent_speak::cli_edit::config_set(&store, &args.key, &args.value)?
                );
                Ok(())
            }
            ConfigCommand::Unset(args) => {
                let store = args.data.open()?;
                print!(
                    "{}",
                    agent_speak::cli_edit::config_unset(&store, &args.key)?
                );
                Ok(())
            }
        },
        Command::Edit(args) => {
            print!("{}", args.run()?);
            Ok(())
        }
        Command::Device(args) => match args.command {
            DeviceCommand::List(args) => {
                print!("{}", args.render()?);
                Ok(())
            }
            DeviceCommand::Remove(args) => {
                print!("{}", args.remove_device()?);
                Ok(())
            }
        },
        Command::User(args) => {
            print!("{}", args.run()?);
            Ok(())
        }
        Command::Guest(args) => {
            print!("{}", args.run()?);
            Ok(())
        }
        Command::Token(args) => {
            let (out, note) = args.run()?;
            if let Some(note) = note {
                eprintln!("{note}");
            }
            print!("{out}");
            Ok(())
        }
        Command::Voices(args) => {
            print!("{}", args.render()?);
            Ok(())
        }
        Command::Provider(args) => {
            print!("{}", args.render()?);
            Ok(())
        }
        Command::Prepare(args) => {
            print!("{}", args.render()?);
            Ok(())
        }
        Command::Serve(args) => {
            let plan = args.plan()?;
            let control_file = args.control_file.clone();
            serve(args.startup_config()?, plan, control_file).await
        }
    }
}

fn validate(args: agent_speak::cli::ValidateArgs) -> Result<(), Box<dyn Error + Send + Sync>> {
    let config = args.validated_config()?;
    println!("configuration source: {}", config.origin());
    preflight_config_media(config.profile())?;
    #[cfg(target_os = "linux")]
    if config.profile().tts.enabled
        && matches!(config.profile().tts.provider, TtsProvider::System(_))
    {
        return Err("Linux system TTS is no longer built into Agent Speak; configure the utterpipe-espeak-ng provider".into());
    }
    if matches!(config.profile().tts.provider, TtsProvider::Utterpipe(_)) {
        let provider = agent_speak::provider::validate_provider(&config)?;
        let status = provider
            .get("status")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("invalid");
        if status != "ready" {
            return Err(format!(
                "configured provider validation status is {status}: {}",
                agent_speak::provider::render_json(&provider)
            )
            .into());
        }
    }
    println!(
        "valid Agent Speak profile: {} ({} tools)",
        config.profile().profile_name,
        config.capabilities().tools.len()
    );
    Ok(())
}

fn create_profile(args: agent_speak::cli::InitArgs) -> Result<(), Box<dyn Error + Send + Sync>> {
    let path = args.generate()?;
    println!("created optional Agent Speak profile: {}", path.display());
    println!(
        "next: agent-speak config validate --config {}",
        path.display()
    );
    Ok(())
}

/// Run MCP over stdio, HTTP, or both. With stdio, the server ends when its
/// input closes; with HTTP only, on an interrupt or terminate signal.
async fn serve(
    config: ValidatedConfig,
    plan: ServePlan,
    control_file: Option<std::path::PathBuf>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    initialize_diagnostics(config.profile().logging.level)?;
    // Register process signals before publishing either descriptor. A desktop
    // broker can treat descriptor visibility as the server-ready boundary and
    // may immediately request shutdown.
    let shutdown = ShutdownSignal::new()?;
    tracing::info!(configuration_source = %config.origin(), "Agent Speak configuration selected");
    if plan.web.is_some()
        && config
            .profile()
            .outputs
            .devices
            .iter()
            .any(|output| output.kind == agent_speak::config::ServerOutputKind::Device)
    {
        // Facts only (design.md §5.1): with --web, output settings live in
        // the web UI's store.
        eprintln!("profile [[outputs.devices]]: not used with --web; set outputs up in the web UI");
    }
    for output in &config.profile().outputs.devices {
        if output.kind == agent_speak::config::ServerOutputKind::SystemDefault {
            eprintln!(
                "profile output `{}`: kind = \"system_default\" no longer names a device and is ignored; agents name a real output",
                output.name
            );
        }
    }
    // Engines installed from Settings (design.md §9), before the profile's
    // engine starts.
    if let Some(web) = &plan.web {
        let data_dir = match &web.data_dir {
            Some(path) => std::path::absolute(path)?,
            None => agent_speak::store::default_data_dir()?,
        };
        agent_speak::engines::use_data_dir(&data_dir);
    }
    let server = AgentSpeakServer::new(config)?;
    let control = match control_file {
        Some(path) => {
            tracing::info!(descriptor = %path.display(), "starting local UI control channel");
            Some(agent_speak::control::ControlServer::start(path, server.playback_handle()).await?)
        }
        None => None,
    };
    tracing::info!(tools = ?server.registered_tool_names(), stdio = plan.stdio, http = plan.http.len(), "Agent Speak MCP server starting");

    let result = run_transports(&server, &plan, shutdown).await;
    let control_result = match control {
        Some(control) => control.shutdown().await,
        None => Ok(()),
    };
    let shutdown_result = server.shutdown().await;

    result?;
    control_result?;
    shutdown_result?;
    Ok(())
}

async fn run_transports(
    server: &AgentSpeakServer,
    plan: &ServePlan,
    shutdown: ShutdownSignal,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let web = match &plan.web {
        None => None,
        Some(web) => {
            let data_dir = match &web.data_dir {
                Some(path) => std::path::absolute(path)?,
                None => agent_speak::store::default_data_dir()?,
            };
            let store_dir = data_dir.clone();
            let store =
                tokio::task::spawn_blocking(move || agent_speak::store::Store::open(&store_dir))
                    .await??;
            // Server settings live in the database (design.md §9); an
            // earlier version's settings.toml is imported once.
            let store = std::sync::Arc::new(store);
            let settings = agent_speak::web::settings::SettingsFile::new(store.clone(), &data_dir);
            store.ensure_owner()?;
            match settings.import_earlier_file() {
                Ok(Some(earlier)) => {
                    eprintln!(
                        "imported settings.toml into the database (renamed settings.toml.imported)"
                    );
                    // History moved to each workspace (design.md §11.3).
                    if let Some(history) = earlier.earlier_history() {
                        store.adopt_history_policy(history)?;
                    }
                }
                Ok(None) => {}
                Err(error) => eprintln!("settings.toml not imported: {error}"),
            }
            match settings.load() {
                Ok(saved) => saved.apply(server.devices().groups()),
                Err(error) => eprintln!(
                    "server settings: {error}; using the defaults until Settings is changed"
                ),
            }
            agent_speak::web::settings::apply_device_playback(&store)?;
            for (workspace, policy) in store.history_policies()? {
                server.activity().set_policy(workspace.get(), policy);
            }
            // Facts only, as with the listening lines (design.md §13.1).
            let signed_in = store.automatic_sign_in()?.is_some();
            let guests = store.accepts_guests(None)?;
            eprintln!(
                "web sign-in: {}",
                if signed_in {
                    "none (no password set)"
                } else {
                    "password"
                }
            );
            eprintln!(
                "agents without a token: {}",
                if guests { "accepted" } else { "refused" }
            );
            server.devices().attach_store(store.clone());
            let audio_dir = match &web.audio_dir {
                Some(path) => std::path::absolute(path)?,
                None => data_dir.join("audio"),
            };
            server.set_audio_dir(audio_dir.clone());
            // The profile's audio cues become an ordinary soundboard, once
            // (design.md §9).
            let owner = store.ensure_owner()?;
            if !server.profile_audio_cues().is_empty()
                && store.mark_imported("profile-audio-cues")?
            {
                match agent_speak::web::sounds::import_profile_cues(
                    &store,
                    owner.id,
                    server.profile_audio_cues(),
                    &audio_dir,
                ) {
                    Ok(count) => {
                        eprintln!("imported {count} audio cues into the soundboard Imported")
                    }
                    Err(error) => eprintln!("audio cues not imported: {error}"),
                }
            }
            Some(agent_speak::http::WebSetup {
                store,
                settings: std::sync::Arc::new(settings),
                policy: agent_speak::web::WebPolicy {
                    public_names: web.public_names.clone(),
                    trusted_proxies: web.trusted_proxies.clone(),
                    tls: false,
                },
                webrtc: web.webrtc.clone(),
                audio_dir,
                data_dir,
            })
        }
    };
    let http = if plan.http.is_empty() {
        None
    } else {
        Some(
            agent_speak::http::HttpMcpServer::start(
                &plan.http,
                plan.descriptor_file.as_deref(),
                server.clone(),
                web,
            )
            .await?,
        )
    };
    if !plan.stdio {
        let http = http.expect("the serve plan has HTTP when stdio is off");
        return Ok(http.run_until(shutdown.wait()).await?);
    }

    let running = server.clone().serve(stdio()).await?;
    match http {
        None => {
            running.waiting().await?;
            Ok(())
        }
        Some(http) => {
            // Whichever ends first ends both: stdin closing, a signal, or a
            // listener failure.
            let (stop_http, stopped) = tokio::sync::oneshot::channel::<()>();
            let http_task = http.run_until(async move {
                tokio::select! {
                    signal = shutdown.wait() => signal,
                    _ = stopped => Ok(()),
                }
            });
            tokio::pin!(http_task);
            let cancel = running.cancellation_token();
            let stdio_task = running.waiting();
            tokio::pin!(stdio_task);
            tokio::select! {
                stdio_result = &mut stdio_task => {
                    let _ = stop_http.send(());
                    let http_result = (&mut http_task).await;
                    stdio_result?;
                    http_result?;
                }
                http_result = &mut http_task => {
                    cancel.cancel();
                    let _ = (&mut stdio_task).await;
                    http_result?;
                }
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
struct ShutdownSignal {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl ShutdownSignal {
    fn new() -> io::Result<Self> {
        Ok(Self {
            interrupt: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
            terminate: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
        })
    }

    async fn wait(mut self) -> io::Result<()> {
        tokio::select! {
            _ = self.interrupt.recv() => Ok(()),
            _ = self.terminate.recv() => Ok(()),
        }
    }
}

#[cfg(windows)]
struct ShutdownSignal {
    ctrl_c: tokio::signal::windows::CtrlC,
    ctrl_break: tokio::signal::windows::CtrlBreak,
}

#[cfg(windows)]
impl ShutdownSignal {
    fn new() -> io::Result<Self> {
        Ok(Self {
            ctrl_c: tokio::signal::windows::ctrl_c()?,
            ctrl_break: tokio::signal::windows::ctrl_break()?,
        })
    }

    async fn wait(mut self) -> io::Result<()> {
        tokio::select! {
            _ = self.ctrl_c.recv() => Ok(()),
            _ = self.ctrl_break.recv() => Ok(()),
        }
    }
}

#[cfg(not(any(unix, windows)))]
struct ShutdownSignal;

#[cfg(not(any(unix, windows)))]
impl ShutdownSignal {
    fn new() -> io::Result<Self> {
        Ok(Self)
    }

    async fn wait(self) -> io::Result<()> {
        tokio::signal::ctrl_c().await
    }
}

fn log_filter(level: LogLevel) -> tracing_subscriber::EnvFilter {
    let agent_level = match level {
        LogLevel::Error => "error",
        LogLevel::Warning => "warn",
        LogLevel::Info => "info",
        LogLevel::Debug => "debug",
        LogLevel::Trace => "trace",
    };
    tracing_subscriber::EnvFilter::builder()
        .with_default_directive(LevelFilter::ERROR.into())
        .parse_lossy(format!("agent_speak={agent_level}"))
}

fn initialize_diagnostics(level: LogLevel) -> Result<(), io::Error> {
    let builder = tracing_subscriber::fmt()
        .with_env_filter(log_filter(level))
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_filter_reloading();
    // Settings › Server › Server log changes it live (design.md §9).
    let handle = builder.reload_handle();
    agent_speak::web::settings::on_log_level(move |level| {
        let _ = handle.reload(log_filter(level));
    });
    builder.try_init().map_err(io::Error::other)
}
