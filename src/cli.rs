//! Command-line parsing and startup policy selection.

use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::{self, IsTerminal, Write},
    net::SocketAddr,
    path::PathBuf,
};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;
use thiserror::Error;

use crate::accounts::{AccountError, hash_password, validate_name, validate_password};
use crate::config::{
    BuiltInConfigOverrides, ConfigError, LogLevel, OutputsConfig, ServerOutputConfig,
    ServerOutputKind, ValidatedConfig, built_in_config, load_config, load_discovered_config,
};
use crate::net::{IpNet, PublicName};
use crate::playback::{
    OutputDevice, PlaybackError, SystemVoice, list_output_devices, list_system_voices,
};
use crate::provider::{
    CatalogScope, PrepareOptions, ProviderError, import_asset, inspect_provider, list_catalog,
    prepare_provider, remove_provider,
};
use crate::store::{Store, StoreError, UserId, default_data_dir};

/// Agent-controlled, user-policy-constrained local audio playback.
#[derive(Debug, Parser)]
#[command(name = "agent-speak", version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the MCP server: over standard input and output by default, or on
    /// the network with `--http`.
    Serve(Box<ServeArgs>),
    /// List or remove playback devices.
    Device(DeviceArgs),
    /// List native system voices.
    Voices(VoicesArgs),
    /// Inspect or manage the configured UtterPipe provider.
    Provider(ProviderArgs),
    /// Plan and explicitly install the configured provider assets.
    Prepare(PrepareArgs),
    /// Create or validate Agent Speak configuration.
    Config(ConfigArgs),
    /// Manage the web UI user and its password.
    User(UserArgs),
    /// Allow or refuse agents that send no token.
    Guest(GuestArgs),
    /// Manage agent access tokens.
    Token(TokenArgs),
    /// Edit a workspace, soundboard, device or the server settings in your
    /// editor ($VISUAL or $EDITOR); applied on save and close.
    Edit(EditArgs),
}

#[derive(Debug, Args)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Write an optional complete profile for the current system.
    Create(InitArgs),
    /// Validate a profile; configured providers are executed read-only.
    Validate(ValidateArgs),
    /// List the saved server settings (secrets show as "<saved>").
    List(DataDirArgs),
    /// Print one server setting, such as `server.longest_sound_seconds`.
    Get(SettingArgs),
    /// Set one server setting; a running server applies it.
    Set(SetSettingArgs),
    /// Return one server setting to its default.
    Unset(SettingArgs),
}

#[derive(Debug, Args)]
pub struct SettingArgs {
    /// The setting's dotted name, as `config list` shows it.
    #[arg(value_name = "KEY")]
    pub key: String,
    #[command(flatten)]
    pub data: DataDirArgs,
}

#[derive(Debug, Args)]
pub struct SetSettingArgs {
    #[arg(value_name = "KEY")]
    pub key: String,
    /// A TOML value (`30`, `true`, `"info"`); a bare word is text.
    #[arg(value_name = "VALUE")]
    pub value: String,
    #[command(flatten)]
    pub data: DataDirArgs,
}

#[derive(Debug, Args)]
pub struct EditArgs {
    /// What to edit.
    #[arg(value_enum, value_name = "KIND")]
    pub kind: crate::cli_edit::Kind,
    /// Its ID (none for `server`).
    #[arg(value_name = "ID")]
    pub id: Option<String>,
    /// Where uploaded sounds are kept [default: `audio` in the data
    /// directory].
    #[arg(long, value_name = "DIR", env = "AGENT_SPEAK_AUDIO_DIR")]
    pub audio_dir: Option<PathBuf>,
    #[command(flatten)]
    pub data: DataDirArgs,
}

impl EditArgs {
    pub fn run(&self) -> Result<String, String> {
        use crate::cli_edit::Kind;
        let id = match (self.kind, &self.id) {
            (Kind::Server, None) => String::new(),
            (Kind::Server, Some(_)) => return Err("`edit server` takes no ID".into()),
            (_, Some(id)) => id.clone(),
            (_, None) => return Err("give the ID of what to edit".into()),
        };
        let store = self.data.open().map_err(|error| error.to_string())?;
        let audio_dir = match &self.audio_dir {
            Some(path) => std::path::absolute(path).map_err(|error| error.to_string())?,
            None => self
                .data
                .path()
                .map_err(|error| error.to_string())?
                .join("audio"),
        };
        crate::cli_edit::edit(&store, self.kind, &id, &audio_dir)
    }
}

#[derive(Debug, Args)]
pub struct DeviceArgs {
    #[command(subcommand)]
    pub command: DeviceCommand,
}

#[derive(Debug, Subcommand)]
pub enum DeviceCommand {
    /// List playback devices without opening an audio stream.
    List(DevicesArgs),
    /// Remove a browser device (it can no longer listen).
    Remove(NameArgs),
}

#[derive(Debug, Args)]
pub struct UserArgs {
    #[command(subcommand)]
    pub command: UserCommand,
}

#[derive(Debug, Subcommand)]
pub enum UserCommand {
    /// List users and whether each has a password.
    List(DataDirArgs),
    /// Set a user's password (read from the terminal), or clear it. Either
    /// way, every browser signed in as that user must sign in again.
    Password(UserPasswordArgs),
}

#[derive(Debug, Args)]
pub struct GuestArgs {
    #[command(subcommand)]
    pub command: GuestCommand,
}

#[derive(Debug, Subcommand)]
pub enum GuestCommand {
    /// Let agents without a token use the default workspace.
    Enable(DataDirArgs),
    /// Require a token from every agent.
    Disable(DataDirArgs),
    /// Show whether agents without a token are accepted.
    Status(DataDirArgs),
}

#[derive(Debug, Args)]
pub struct TokenArgs {
    #[command(subcommand)]
    pub command: TokenCommand,
}

#[derive(Debug, Subcommand)]
pub enum TokenCommand {
    /// Create an agent token; it is shown once.
    Create(NameArgs),
    /// List agent tokens (names and last use, never the secret).
    List(DataDirArgs),
    /// Revoke an agent token.
    Revoke(NameArgs),
}

#[derive(Debug, Args)]
pub struct DataDirArgs {
    /// The server's data directory (default: the per-user data location).
    #[arg(long, value_name = "DIR", env = "AGENT_SPEAK_DATA_DIR")]
    pub data_dir: Option<PathBuf>,
}

impl DataDirArgs {
    pub fn path(&self) -> Result<PathBuf, StoreError> {
        Ok(match &self.data_dir {
            Some(path) => std::path::absolute(path)?,
            None => default_data_dir()?,
        })
    }

    pub fn open(&self) -> Result<Store, StoreError> {
        Store::open(&self.path()?)
    }
}

#[derive(Debug, Args)]
pub struct NameArgs {
    /// Name of the token or device.
    #[arg(value_name = "NAME")]
    pub name: String,

    #[command(flatten)]
    pub data: DataDirArgs,
}

#[derive(Debug, Args)]
pub struct UserPasswordArgs {
    /// The user (default: the only user).
    #[arg(value_name = "NAME")]
    pub name: Option<String>,

    /// Read the password from the first line of standard input instead of
    /// prompting, for scripts.
    #[arg(long, conflicts_with = "clear")]
    pub stdin: bool,

    /// Remove the password: with a single user, browsers then sign in
    /// without one.
    #[arg(long)]
    pub clear: bool,

    #[command(flatten)]
    pub data: DataDirArgs,
}

#[derive(Debug, Error)]
pub enum AccountCommandError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Account(#[from] AccountError),
    #[error("reading the password: {0}")]
    Password(io::Error),
    #[error("no user named `{0}`")]
    NoSuchUser(String),
    #[error("there are several users; name one")]
    WhichUser,
}

impl UserArgs {
    pub fn run(&self) -> Result<String, AccountCommandError> {
        match &self.command {
            UserCommand::List(data) => {
                let store = data.open()?;
                store.ensure_owner()?;
                let mut out = String::new();
                for (user, has_password) in store.users_with_password_state()? {
                    let state = if has_password {
                        "password set"
                    } else {
                        "no password"
                    };
                    out.push_str(&format!("{}\t{state}\n", user.name));
                }
                Ok(out)
            }
            UserCommand::Password(args) => args.run(),
        }
    }
}

impl UserPasswordArgs {
    fn run(&self) -> Result<String, AccountCommandError> {
        let store = self.data.open()?;
        let owner = store.ensure_owner()?;
        let user = match &self.name {
            Some(name) => store
                .user_by_name(name)?
                .ok_or_else(|| AccountCommandError::NoSuchUser(name.clone()))?,
            None if store.users()?.len() == 1 => owner,
            None => return Err(AccountCommandError::WhichUser),
        };
        if self.clear {
            store.set_password(user.id, None, "cli")?;
            return Ok(format!("cleared the password of `{}`\n", user.name));
        }
        let password = if self.stdin {
            let mut line = String::new();
            io::stdin()
                .read_line(&mut line)
                .map_err(AccountCommandError::Password)?;
            line.trim_end_matches(['\r', '\n']).to_owned()
        } else {
            let first =
                rpassword::prompt_password("Password: ").map_err(AccountCommandError::Password)?;
            validate_password(&first)?;
            let second = rpassword::prompt_password("Repeat password: ")
                .map_err(AccountCommandError::Password)?;
            if first != second {
                return Err(AccountError::PasswordMismatch.into());
            }
            first
        };
        let hash = hash_password(&password)?;
        store.set_password(user.id, Some(&hash), "cli")?;
        Ok(format!("set the password of `{}`\n", user.name))
    }
}

impl GuestArgs {
    pub fn run(&self) -> Result<String, AccountCommandError> {
        let (data, change) = match &self.command {
            GuestCommand::Enable(data) => (data, Some(true)),
            GuestCommand::Disable(data) => (data, Some(false)),
            GuestCommand::Status(data) => (data, None),
        };
        let store = data.open()?;
        let user = sole_user(&store)?;
        let scope = store.user(user);
        let workspace = scope.default_workspace()?;
        if let Some(on) = change {
            workspace.set_guest_agents(on, "cli")?;
        }
        let slug = workspace.info()?.slug;
        Ok(if workspace.guest_agents()? {
            format!("agents without a token: accepted (workspace `{slug}`)\n")
        } else {
            format!("agents without a token: refused (workspace `{slug}`)\n")
        })
    }
}

/// The owner, created on first use. New tokens join its default workspace.
fn sole_user(store: &Store) -> Result<UserId, AccountCommandError> {
    Ok(store.ensure_owner()?.id)
}

impl TokenArgs {
    /// Returns what to print on stdout and an optional note for stderr.
    pub fn run(&self) -> Result<(String, Option<&'static str>), AccountCommandError> {
        match &self.command {
            TokenCommand::Create(args) => {
                validate_name(&args.name)?;
                let store = args.data.open()?;
                let user = sole_user(&store)?;
                let secret = store.user(user).create_token(&args.name, None, "cli")?;
                Ok((
                    format!("{}\n", secret.expose()),
                    Some("This token is shown once; Agent Speak keeps only its hash."),
                ))
            }
            TokenCommand::List(data) => {
                let store = data.open()?;
                let user = sole_user(&store)?;
                let tokens = store.user(user).tokens()?;
                Ok((render_token_table(&tokens), None))
            }
            TokenCommand::Revoke(args) => {
                let store = args.data.open()?;
                let user = sole_user(&store)?;
                store.user(user).revoke_token(&args.name, "cli")?;
                Ok((format!("revoked token `{}`\n", args.name), None))
            }
        }
    }
}

impl NameArgs {
    /// `device remove`: the device's credential stops working at once.
    pub fn remove_device(&self) -> Result<String, AccountCommandError> {
        let store = self.data.open()?;
        let user = sole_user(&store)?;
        store.user(user).remove_device(&self.name)?;
        Ok(format!("removed device `{}`\n", self.name))
    }
}

fn render_token_table(tokens: &[crate::store::AgentToken]) -> String {
    if tokens.is_empty() {
        return "no agent tokens\n".into();
    }
    let when = |at: Option<i64>| {
        at.and_then(|at| time::OffsetDateTime::from_unix_timestamp(at).ok())
            .and_then(|at| {
                at.format(&time::format_description::well_known::Rfc3339)
                    .ok()
            })
            .unwrap_or_else(|| "never".into())
    };
    let rows: Vec<[String; 4]> = tokens
        .iter()
        .map(|token| {
            [
                token.name.clone(),
                when(Some(token.created_at)),
                when(token.last_used_at),
                token
                    .last_used_from
                    .as_deref()
                    .map(single_line)
                    .unwrap_or_else(|| "-".into()),
            ]
        })
        .collect();
    let headers = ["NAME", "CREATED", "LAST USED", "FROM"];
    let widths: Vec<usize> = (0..4)
        .map(|column| {
            rows.iter()
                .map(|row| row[column].chars().count())
                .chain([headers[column].len()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let mut out = String::new();
    let mut line = |cells: [&str; 4]| {
        let mut text = String::new();
        for (column, cell) in cells.iter().enumerate() {
            if column > 0 {
                text.push_str("  ");
            }
            text.push_str(&format!("{cell:<width$}", width = widths[column]));
        }
        out.push_str(text.trim_end());
        out.push('\n');
    };
    line(headers);
    for row in &rows {
        line([&row[0], &row[1], &row[2], &row[3]]);
    }
    out
}

#[derive(Debug, Args)]
pub struct ServeArgs {
    /// Use this complete TOML policy instead of configuration discovery.
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = [
            "voice_id",
            "minimum_gain",
            "maximum_gain",
            "default_gain",
            "maximum_text_characters",
            "log_level",
            "no_config"
        ]
    )]
    pub config: Option<PathBuf>,

    /// Ignore all config files and use the built-in default configuration.
    #[arg(long)]
    pub no_config: bool,

    /// Write a private descriptor for the optional local UI control channel.
    #[arg(long, value_name = "ABSOLUTE_PATH")]
    pub control_file: Option<PathBuf>,

    /// Select the TTS voice in the built-in default configuration.
    #[arg(long, value_name = "ID", requires = "no_config")]
    pub voice_id: Option<String>,

    /// Set the lowest permitted normalized gain in the built-in configuration.
    #[arg(long, value_name = "0.0..1.0", requires = "no_config")]
    pub minimum_gain: Option<f64>,

    /// Set the highest permitted normalized gain in the built-in configuration.
    #[arg(long, value_name = "0.0..1.0", requires = "no_config")]
    pub maximum_gain: Option<f64>,

    /// Set the gain used when a call omits one in the built-in configuration.
    #[arg(long, value_name = "0.0..1.0", requires = "no_config")]
    pub default_gain: Option<f64>,

    /// Limit arbitrary TTS input in the built-in configuration.
    #[arg(long, value_name = "COUNT", requires = "no_config")]
    pub maximum_text_characters: Option<usize>,

    /// Set stderr diagnostic verbosity in the built-in configuration.
    #[arg(long, value_enum, value_name = "LEVEL", requires = "no_config")]
    pub log_level: Option<LogLevel>,

    /// Serve MCP over HTTP on this address, such as `127.0.0.1:8787` (port 0
    /// picks a free one). Repeatable. Turns off stdio unless `--stdio` is given.
    #[arg(long = "http", value_name = "ADDR")]
    pub http: Vec<SocketAddr>,

    /// Also serve MCP over standard input and output when `--http` is given.
    #[arg(long, conflicts_with = "no_stdio")]
    pub stdio: bool,

    /// Don't serve MCP over standard input and output.
    #[arg(long)]
    pub no_stdio: bool,

    /// Write the private endpoint and bearer token descriptor for `--http`
    /// here. Required without `--web`; with `--web`, agents use their own tokens.
    #[arg(long, value_name = "ABSOLUTE_PATH", requires = "http")]
    pub descriptor_file: Option<PathBuf>,

    /// Serve the web UI and browser devices.
    #[arg(long)]
    pub web: bool,

    /// Keep accounts, tokens and devices in this directory.
    #[arg(
        long,
        value_name = "DIR",
        requires = "web",
        env = "AGENT_SPEAK_DATA_DIR"
    )]
    pub data_dir: Option<PathBuf>,

    /// Keep uploaded sounds in this directory [default: `audio` in the
    /// data directory].
    #[arg(
        long,
        value_name = "DIR",
        requires = "web",
        env = "AGENT_SPEAK_AUDIO_DIR"
    )]
    pub audio_dir: Option<PathBuf>,

    /// An extra origin pages may post from, such as
    /// `https://speak.example.net` behind a proxy that rewrites the Host
    /// header. Not needed to reach the server by name. Repeatable.
    #[arg(
        long = "public-name",
        value_name = "NAME",
        requires = "web",
        env = "AGENT_SPEAK_PUBLIC_NAME",
        value_delimiter = ','
    )]
    pub public_names: Vec<PublicName>,

    /// Trust forwarded headers from this proxy address or CIDR block, in
    /// addition to loopback. Repeatable.
    #[arg(
        long = "trusted-proxy",
        value_name = "ADDR|CIDR",
        requires = "web",
        env = "AGENT_SPEAK_TRUSTED_PROXY",
        value_delimiter = ','
    )]
    pub trusted_proxies: Vec<IpNet>,

    /// UDP port shared by every browser's WebRTC audio. Defaults to the web
    /// listener's port number.
    #[arg(
        long = "webrtc-port",
        value_name = "PORT",
        requires = "web",
        env = "AGENT_SPEAK_WEBRTC_PORT"
    )]
    pub webrtc_port: Option<u16>,

    /// TCP port for browsers whose network blocks UDP (ICE-TCP). Defaults to
    /// the WebRTC UDP port + 1.
    #[arg(
        long = "webrtc-tcp-port",
        value_name = "PORT",
        requires = "web",
        env = "AGENT_SPEAK_WEBRTC_TCP_PORT"
    )]
    pub webrtc_tcp_port: Option<u16>,

    /// The address browsers send WebRTC audio traffic to, when it isn't one
    /// of this machine's own (for example a public IP in front of NAT).
    /// Repeatable.
    #[arg(
        long = "webrtc-address",
        value_name = "IP",
        requires = "web",
        env = "AGENT_SPEAK_WEBRTC_ADDRESS",
        value_delimiter = ','
    )]
    pub webrtc_addresses: Vec<std::net::IpAddr>,

    /// Serve HTTPS with this certificate chain (PEM).
    #[arg(long, value_name = "PATH", requires_all = ["tls_key", "web"], conflicts_with = "acme", hide = true)]
    pub tls_cert: Option<PathBuf>,

    /// Private key for `--tls-cert` (PEM).
    #[arg(long, value_name = "PATH", requires = "tls_cert", hide = true)]
    pub tls_key: Option<PathBuf>,

    /// Obtain a certificate for this domain with ACME.
    #[arg(long, value_name = "DOMAIN", requires = "web", hide = true)]
    pub acme: Option<String>,

    /// Contact address for the ACME account.
    #[arg(long, value_name = "EMAIL", requires = "acme", hide = true)]
    pub acme_email: Option<String>,
}

/// What `serve` will run, after the flag rules are applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServePlan {
    pub stdio: bool,
    pub http: Vec<SocketAddr>,
    pub descriptor_file: Option<PathBuf>,
    pub web: Option<WebPlan>,
}

/// The web server's settings; present only with `--web`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebPlan {
    /// `None` means the per-user default location.
    pub data_dir: Option<PathBuf>,
    /// `None`: `audio` in the data directory.
    pub audio_dir: Option<PathBuf>,
    pub public_names: Vec<PublicName>,
    pub trusted_proxies: Vec<IpNet>,
    pub webrtc: crate::web::webrtc::WebRtcOptions,
}

/// Where `serve --web` listens when `--http` isn't given.
pub const DEFAULT_WEB_ADDRESS: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 8787);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ServeError {
    #[error("nothing to serve: `--no-stdio` needs `--http ADDR`")]
    NothingToServe,
    #[error("`--descriptor-file` isn't used with `--web`; agents use tokens or guest access")]
    DescriptorWithWeb,
    #[error("`--http` without `--web` needs `--descriptor-file` for its token")]
    HttpNeedsDescriptor,
    #[error("`--descriptor-file` needs `--http ADDR`")]
    DescriptorNeedsHttp,
    #[error(transparent)]
    NotYetAvailable(#[from] NotYetAvailableFlag),
}

#[derive(Debug, Error, PartialEq, Eq)]
#[error(
    "`{0}` isn't available in this version: serve HTTPS through a reverse proxy (see `--trusted-proxy`)"
)]
pub struct NotYetAvailableFlag(pub &'static str);

impl ServeArgs {
    /// Apply the transport rules: stdio is on unless `--http` is given;
    /// `--stdio` adds it back and `--no-stdio` turns it off.
    pub fn plan(&self) -> Result<ServePlan, ServeError> {
        if self.tls_cert.is_some() {
            return Err(NotYetAvailableFlag("--tls-cert").into());
        }
        if self.acme.is_some() {
            return Err(NotYetAvailableFlag("--acme").into());
        }
        if self.descriptor_file.is_some() && self.http.is_empty() {
            return Err(ServeError::DescriptorNeedsHttp);
        }
        if self.web && self.descriptor_file.is_some() {
            return Err(ServeError::DescriptorWithWeb);
        }
        if !self.web && !self.http.is_empty() && self.descriptor_file.is_none() {
            return Err(ServeError::HttpNeedsDescriptor);
        }
        // `--web` alone listens on loopback.
        let http = if self.web && self.http.is_empty() {
            vec![DEFAULT_WEB_ADDRESS]
        } else {
            self.http.clone()
        };
        let stdio = if http.is_empty() {
            !self.no_stdio
        } else {
            self.stdio
        };
        if !stdio && http.is_empty() {
            return Err(ServeError::NothingToServe);
        }
        Ok(ServePlan {
            stdio,
            http,
            descriptor_file: self.descriptor_file.clone(),
            web: self.web.then(|| WebPlan {
                data_dir: self.data_dir.clone(),
                audio_dir: self.audio_dir.clone(),
                public_names: self.public_names.clone(),
                trusted_proxies: self.trusted_proxies.clone(),
                webrtc: crate::web::webrtc::WebRtcOptions {
                    port: self.webrtc_port,
                    tcp_port: self.webrtc_tcp_port,
                    addresses: self.webrtc_addresses.clone(),
                },
            }),
        })
    }

    /// Load an explicit file, built-in defaults, or discovered layers.
    pub fn startup_config(&self) -> Result<ValidatedConfig, ConfigError> {
        self.startup_config_with(load_discovered_config)
    }

    fn startup_config_with<F>(&self, discover: F) -> Result<ValidatedConfig, ConfigError>
    where
        F: FnOnce() -> Result<Option<ValidatedConfig>, ConfigError>,
    {
        match &self.config {
            Some(path) => load_config(path),
            None if self.no_config => built_in_config(self.default_config_overrides()),
            None => match discover()? {
                Some(config) => Ok(config),
                None => built_in_config(BuiltInConfigOverrides::default()),
            },
        }
    }

    pub fn default_config_overrides(&self) -> BuiltInConfigOverrides {
        BuiltInConfigOverrides {
            voice_id: self.voice_id.clone(),
            minimum_gain: self.minimum_gain,
            maximum_gain: self.maximum_gain,
            default_gain: self.default_gain,
            maximum_text_characters: self.maximum_text_characters,
            log_level: self.log_level,
        }
    }
}

#[derive(Debug, Args)]
pub struct ValidateArgs {
    /// Validate this complete TOML profile instead of discovered layers.
    #[arg(long, value_name = "PATH", conflicts_with = "no_config")]
    pub config: Option<PathBuf>,

    /// Ignore all config files and validate the built-in default configuration.
    #[arg(long)]
    pub no_config: bool,
}

impl ValidateArgs {
    pub fn validated_config(&self) -> Result<ValidatedConfig, ConfigError> {
        match &self.config {
            Some(path) => load_config(path),
            None if self.no_config => built_in_config(BuiltInConfigOverrides::default()),
            None => match load_discovered_config()? {
                Some(config) => Ok(config),
                None => built_in_config(BuiltInConfigOverrides::default()),
            },
        }
    }
}

#[derive(Debug, Args)]
pub struct DevicesArgs {
    /// Choose a readable inventory or a copyable output-policy TOML section.
    #[arg(long, value_enum, default_value_t = DeviceListFormat::Table)]
    pub format: DeviceListFormat,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum DeviceListFormat {
    #[default]
    Table,
    Toml,
    Json,
}

#[derive(Debug, Error)]
pub enum DevicesError {
    #[error(transparent)]
    Playback(#[from] PlaybackError),
    #[error("output policy could not be serialized: {0}")]
    Serialize(#[from] toml::ser::Error),
}

impl DevicesArgs {
    pub fn render(&self) -> Result<String, DevicesError> {
        let devices = list_output_devices()?;
        match self.format {
            DeviceListFormat::Table => Ok(render_device_table(&devices)),
            DeviceListFormat::Toml => render_device_toml(&devices).map_err(Into::into),
            DeviceListFormat::Json => Ok(render_device_json(&devices)),
        }
    }
}

#[derive(Debug, Args)]
pub struct VoicesArgs {
    /// Choose a readable table or a versioned machine-readable inventory.
    #[arg(long, value_enum, default_value_t = VoiceListFormat::Table)]
    pub format: VoiceListFormat,
}

#[derive(Clone, Copy, Debug, Default, ValueEnum)]
pub enum VoiceListFormat {
    #[default]
    Table,
    Json,
}

impl VoicesArgs {
    pub fn render(&self) -> Result<String, CliProviderError> {
        let voices = list_system_voices()?;
        Ok(match self.format {
            VoiceListFormat::Table => render_voice_table(&voices),
            VoiceListFormat::Json => render_voice_json(&voices),
        })
    }
}

#[derive(Debug, Args)]
pub struct ProviderArgs {
    #[command(subcommand)]
    pub command: ProviderCommand,
}

#[derive(Debug, Subcommand)]
pub enum ProviderCommand {
    /// Show provider identity, executable, protocol, and capabilities.
    Info(ProviderInfoArgs),
    /// List one provider-declared generic catalog.
    Catalog(ProviderCatalogArgs),
    /// Import a user-approved file using a provider-declared import kind.
    Import(ProviderImportArgs),
    /// Plan and remove exact provider-owned artifacts.
    Remove(ProviderRemoveArgs),
}

#[derive(Debug, Args)]
pub struct ProviderRemoveArgs {
    /// Use this complete profile instead of discovered configuration layers.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Exact provider artifact ID to remove; repeat for multiple artifacts.
    #[arg(long, value_name = "ID")]
    pub artifact: Vec<String>,
    /// Plan removal of all provider-owned data.
    #[arg(long)]
    pub purge: bool,
    /// Apply without ordinary action confirmation.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Debug, Args)]
pub struct ProviderInfoArgs {
    /// Use this complete profile instead of discovered configuration layers.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct ProviderCatalogArgs {
    /// Use this complete profile instead of discovered configuration layers.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Provider-declared catalog ID shown by `provider info`.
    #[arg(long, required = true, value_name = "ID")]
    pub catalog: String,
    #[arg(long, value_enum, default_value_t = CatalogScope::All)]
    pub scope: CatalogScope,
    /// Explicitly permit a provider catalog network refresh.
    #[arg(long)]
    pub refresh: bool,
}

#[derive(Debug, Args)]
pub struct ProviderImportArgs {
    /// Use this complete profile instead of discovered configuration layers.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Provider-declared import kind shown by `provider info`.
    #[arg(long, required = true, value_name = "KIND")]
    pub kind: String,
    #[arg(long, required = true, value_name = "FILE")]
    pub source: PathBuf,
    #[arg(long = "id", required = true, value_name = "ASSET_ID")]
    pub requested_id: String,
    /// Confirm permission and consent for the provider to import this file.
    #[arg(long)]
    pub consent_confirmed: bool,
}

#[derive(Debug, Args)]
pub struct PrepareArgs {
    /// Use this complete profile instead of discovered configuration layers.
    #[arg(long, value_name = "PATH")]
    pub config: Option<PathBuf>,
    /// Apply without ordinary action confirmation (licenses remain explicit).
    #[arg(long)]
    pub yes: bool,
    /// Explicitly accept a provider-reported license ID.
    #[arg(long = "accept-license", value_name = "ID")]
    pub accepted_licenses: Vec<String>,
}

#[derive(Debug, Error)]
pub enum CliProviderError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Playback(#[from] PlaybackError),
    #[error(transparent)]
    Provider(#[from] ProviderError),
}

impl ProviderArgs {
    pub fn render(&self) -> Result<String, CliProviderError> {
        match &self.command {
            ProviderCommand::Info(args) => {
                let config = load_selected_config(args.config.as_deref())?;
                let info = inspect_provider(&config)?;
                let executable = single_line(&info.executable.to_string_lossy());
                let name = single_line(&info.provider.name);
                let vendor = single_line(&info.provider.vendor);
                let audio_deliveries = info
                    .audio_deliveries
                    .iter()
                    .map(|delivery| {
                        format!("{:?}/{}", delivery.mode, single_line(&delivery.format))
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let catalogs = info
                    .catalogs
                    .iter()
                    .map(|catalog| catalog.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                let import_kinds = info
                    .import_kinds
                    .iter()
                    .map(|kind| kind.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                Ok(format!(
                    "executable: {}\nprovider: {} ({})\nvendor: {}\nversion: {}\nprotocol: utterpipe.tts/{}\ncapabilities: synthesis={}, cancellation={}, catalog={}, prepare={}, remove={}, asset_import={}\naudio_deliveries: {}\ncatalogs: {}\nimport_kinds: {}\n",
                    executable,
                    name,
                    info.provider.slug,
                    vendor,
                    info.provider.version,
                    info.protocol_version,
                    info.capabilities.synthesis,
                    info.capabilities.cancellation,
                    info.capabilities.catalog,
                    info.capabilities.prepare,
                    info.capabilities.remove,
                    info.capabilities.asset_import,
                    audio_deliveries,
                    catalogs,
                    import_kinds
                ))
            }
            ProviderCommand::Catalog(args) => {
                let config = load_selected_config(args.config.as_deref())?;
                let result = list_catalog(&config, &args.catalog, args.scope, args.refresh)?;
                Ok(crate::provider::render_json(&result) + "\n")
            }
            ProviderCommand::Import(args) => {
                let config = load_selected_config(args.config.as_deref())?;
                let result = import_asset(
                    &config,
                    &args.kind,
                    &args.source,
                    &args.requested_id,
                    args.consent_confirmed,
                )?;
                Ok(crate::provider::render_json(&result) + "\n")
            }
            ProviderCommand::Remove(args) => {
                let config = load_selected_config(args.config.as_deref())?;
                let result = remove_provider(&config, &args.artifact, args.purge, args.yes)?;
                Ok(crate::provider::render_json(&result) + "\n")
            }
        }
    }
}

impl PrepareArgs {
    pub fn render(&self) -> Result<String, CliProviderError> {
        let config = load_selected_config(self.config.as_deref())?;
        let result = prepare_provider(
            &config,
            &PrepareOptions {
                yes: self.yes,
                accepted_licenses: self.accepted_licenses.clone(),
            },
        )?;
        Ok(crate::provider::render_json(&result) + "\n")
    }
}

fn load_selected_config(path: Option<&std::path::Path>) -> Result<ValidatedConfig, ConfigError> {
    match path {
        Some(path) => load_config(path),
        None => match load_discovered_config()? {
            Some(config) => Ok(config),
            None => built_in_config(BuiltInConfigOverrides::default()),
        },
    }
}

#[derive(Debug, Args)]
pub struct InitArgs {
    /// Create the profile at this path; existing files are never overwritten.
    #[arg(long, value_name = "PATH")]
    pub output: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum InitError {
    #[error(transparent)]
    Playback(#[from] PlaybackError),
    #[error("generated profile could not be serialized: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("could not read the profile path: {0}")]
    Prompt(io::Error),
    #[error("could not create configuration file '{}': {source}", path.display())]
    Create {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not write configuration file '{}': {source}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

impl InitArgs {
    pub fn generate(&self) -> Result<PathBuf, InitError> {
        let devices = list_output_devices()?;
        let source = render_complete_config(&devices)?;
        self.write_source(&source, &self.output_path()?)
    }

    fn output_path(&self) -> Result<PathBuf, InitError> {
        if let Some(output) = &self.output {
            return Ok(output.clone());
        }
        let default = PathBuf::from(".agent-speak.toml");
        if !io::stdin().is_terminal() || !io::stderr().is_terminal() {
            return Ok(default);
        }
        eprint!("Profile path [./.agent-speak.toml]: ");
        io::stderr().flush().map_err(InitError::Prompt)?;
        let mut answer = String::new();
        io::stdin()
            .read_line(&mut answer)
            .map_err(InitError::Prompt)?;
        let answer = answer.trim();
        Ok(if answer.is_empty() {
            default
        } else {
            PathBuf::from(answer)
        })
    }

    fn write_source(&self, source: &str, output: &std::path::Path) -> Result<PathBuf, InitError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output)
            .map_err(|source| InitError::Create {
                path: output.to_owned(),
                source,
            })?;
        file.write_all(source.as_bytes())
            .map_err(|source| InitError::Write {
                path: output.to_owned(),
                source,
            })?;
        Ok(output.to_owned())
    }
}

fn render_device_table(devices: &[OutputDevice]) -> String {
    if devices.is_empty() {
        return "No output devices are currently available.\n".to_owned();
    }
    let mut output = String::new();
    for device in devices {
        let marker = if device.is_default { " [default]" } else { "" };
        let name = device.name.replace(['\r', '\n'], " ");
        output.push_str(&format!("{name}{marker}\n  {}\n", device.device_id));
    }
    output
}

fn render_device_json(devices: &[OutputDevice]) -> String {
    serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "devices": devices.iter().map(|device| json!({
            "device_id": device.device_id,
            "display_name": device.name,
            "is_default": device.is_default,
        })).collect::<Vec<_>>()
    }))
    .expect("output device inventory must serialize")
        + "\n"
}

fn render_voice_table(voices: &[SystemVoice]) -> String {
    if voices.is_empty() {
        return "No system TTS voices are available.\n".to_owned();
    }
    let mut output = String::new();
    for voice in voices {
        let marker = if voice.is_default {
            " [Agent Speak default]"
        } else {
            ""
        };
        let name = single_line(&voice.display_name);
        let language = single_line(&voice.language);
        let gender = single_line(&voice.gender);
        let description = single_line(&voice.description);
        let id = single_line(&voice.id);
        let config_value = toml::Value::String(id.clone()).to_string();
        output.push_str(&format!(
            "{name} ({language}, {gender}){marker}\n  id: {id}\n  config: [tts.provider_options] voice_id = {config_value}\n  {description}\n"
        ));
    }
    output.push_str(
        "\n[Agent Speak default] is used when voice_id is empty; other operating-system speech features may use a different voice inventory or default.\n",
    );
    output
}

fn render_voice_json(voices: &[SystemVoice]) -> String {
    serde_json::to_string_pretty(&json!({
        "schema_version": 1,
        "voices": voices.iter().map(|voice| json!({
            "id": voice.id,
            "display_name": voice.display_name,
            "language": voice.language,
            "description": voice.description,
            "gender": voice.gender,
            "is_default": voice.is_default,
        })).collect::<Vec<_>>()
    }))
    .expect("system voice inventory must serialize")
        + "\n"
}

fn single_line(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
}

fn render_device_toml(devices: &[OutputDevice]) -> Result<String, toml::ser::Error> {
    #[derive(Serialize)]
    struct Document {
        outputs: OutputsConfig,
    }

    toml::to_string_pretty(&Document {
        outputs: outputs_for_devices(devices),
    })
}

fn render_complete_config(devices: &[OutputDevice]) -> Result<String, toml::ser::Error> {
    let mut profile = built_in_config(BuiltInConfigOverrides::default())
        .expect("the built-in default configuration must remain valid")
        .into_profile();
    profile.profile_name = "local".to_owned();
    profile.outputs = outputs_for_devices(devices);
    let serialized = toml::to_string_pretty(&profile)?;
    let mut source = annotate_config_sections(&serialized);
    let example_audio_path = if cfg!(windows) {
        "C:/path/to/your/sound.wav"
    } else {
        "/path/to/your/sound.wav"
    };
    source.push_str(&format!(
        r#"
# Example speech cue (remove `# ` from each line to enable):
# [[audio_cues]]
# id = "needs-attention"
# kind = "speech"
# text = "Your agent needs your attention."
# description = "Use when work cannot continue without user input."
# default_gain = 0.4

# Example audio-file cue (provide the referenced file yourself):
# [[audio_cues]]
# id = "finished-chime"
# kind = "audio_file"
# source = "{example_audio_path}"
# description = "Use when a long-running task is complete."
# default_gain = 0.4
"#,
    ));
    Ok(source)
}

fn annotate_config_sections(source: &str) -> String {
    let mut output = String::with_capacity(source.len() + 1_024);
    output
        .push_str("# Agent Speak profile (optional; built-in defaults work without this file).\n");
    output.push_str(
        "# -----------------------------------------------------------------------------\n",
    );
    output.push_str("# Profile identity\n");
    output.push_str("# The schema version is fixed; profile_name is a diagnostic label.\n");
    const OUTPUTS_HEADING: (&str, &str) = (
        "Audio outputs",
        "The audio outputs of this machine. Agents address each by name, or by tag; a call with neither uses the tag \"default\".",
    );
    let mut outputs_heading_written = false;
    for line in source.lines() {
        if line == "[outputs]" {
            outputs_heading_written = true;
        }
        let heading = match line {
            "[permissions]" => Some((
                "Permissions",
                "Controls which arbitrary content MCP clients may play.",
            )),
            "[playback]" => Some((
                "Playback",
                "Sets gain, queueing, and decoded-audio safety limits.",
            )),
            "[outputs]" => Some(OUTPUTS_HEADING),
            "[[outputs.devices]]" if !outputs_heading_written => {
                outputs_heading_written = true;
                Some(OUTPUTS_HEADING)
            }
            "[tts]" => Some((
                "Text to speech",
                "Selects the provider and universal host-side synthesis policy. Provider-specific settings belong under provider_options.",
            )),
            "[tts.provider_options]" => Some((
                "Provider startup options",
                "Fixes settings understood only by the selected provider.",
            )),
            "[tts.utterance_options]" => Some((
                "Provider utterance defaults",
                "Sets per-request defaults that authorized agent values may override.",
            )),
            "[logging]" => Some((
                "Diagnostics and history",
                "Controls diagnostic output and optional local history.",
            )),
            _ => None,
        };
        if let Some((title, description)) = heading {
            output.push_str(
                "# -----------------------------------------------------------------------------\n",
            );
            output.push_str("# ");
            output.push_str(title);
            output.push('\n');
            output.push_str("# ");
            output.push_str(description);
            output.push('\n');
        } else if line == "[[outputs.devices]]" {
            output.push_str("# One audio output, with the name and tags agents use.\n");
        } else if line == "[[audio_cues]]" {
            output.push_str("# One reusable agent-visible sound or speech cue.\n");
        }
        output.push_str(line);
        output.push('\n');
    }
    output
}

fn outputs_for_devices(devices: &[OutputDevice]) -> OutputsConfig {
    let mut outputs = OutputsConfig::default();
    let mut used_ids = HashSet::new();
    outputs.devices.extend(
        devices
            .iter()
            .enumerate()
            .map(|(index, device)| ServerOutputConfig {
                name: crate::devices::unique_device_alias(&device.name, index + 1, &mut used_ids),
                label: None,
                kind: ServerOutputKind::Device,
                device_id: Some(device.device_id.clone()),
                tags: Vec::new(),
                // Listed so they're easy to switch on: the OS's default
                // output on, the others off.
                enabled: device.is_default,
            }),
    );
    outputs
}

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, Parser};

    use super::*;

    #[test]
    fn clap_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn serve_without_options_falls_back_to_built_in_defaults_when_discovery_is_empty() {
        let cli = Cli::try_parse_from(["agent-speak", "serve"]).unwrap();
        let Command::Serve(args) = cli.command else {
            panic!("serve command expected");
        };

        let config = args.startup_config_with(|| Ok(None)).unwrap();
        assert_eq!(config.profile().profile_name, "default");
        assert!(config.capabilities().permissions.arbitrary_text);
    }

    #[test]
    fn serve_without_options_prefers_a_discovered_profile() {
        let cli = Cli::try_parse_from(["agent-speak", "serve"]).unwrap();
        let Command::Serve(args) = cli.command else {
            panic!("serve command expected");
        };
        let discovered = built_in_config(BuiltInConfigOverrides {
            maximum_text_characters: Some(77),
            ..BuiltInConfigOverrides::default()
        })
        .unwrap();

        let config = args.startup_config_with(|| Ok(Some(discovered))).unwrap();
        assert_eq!(config.profile().tts.maximum_characters, 77);
    }

    #[test]
    fn serve_accepts_an_independent_control_descriptor_path() {
        let cli = Cli::try_parse_from([
            "agent-speak",
            "serve",
            "--config",
            "profile.toml",
            "--control-file",
            "/private/control.json",
        ])
        .unwrap();
        let Command::Serve(args) = cli.command else {
            panic!("serve command expected");
        };
        assert_eq!(
            args.control_file,
            Some(PathBuf::from("/private/control.json"))
        );
    }

    fn plan(args: &[&str]) -> Result<ServePlan, String> {
        let mut argv = vec!["agent-speak", "serve"];
        argv.extend_from_slice(args);
        let cli = Cli::try_parse_from(argv).map_err(|error| error.to_string())?;
        let Command::Serve(args) = cli.command else {
            panic!("serve command expected");
        };
        args.plan().map_err(|error| error.to_string())
    }

    #[test]
    fn serve_alone_is_stdio_only() {
        let plan = plan(&[]).unwrap();
        assert!(plan.stdio);
        assert!(plan.http.is_empty());
    }

    #[test]
    fn http_turns_stdio_off_unless_stdio_is_asked_for() {
        let http = [
            "--http",
            "127.0.0.1:0",
            "--descriptor-file",
            "/private/http.json",
        ];
        let only = plan(&http).unwrap();
        assert!(!only.stdio);
        assert_eq!(
            only.http,
            vec!["127.0.0.1:0".parse::<SocketAddr>().unwrap()]
        );
        assert_eq!(
            only.descriptor_file,
            Some(PathBuf::from("/private/http.json"))
        );

        let mut both = http.to_vec();
        both.push("--stdio");
        assert!(plan(&both).unwrap().stdio);

        let mut repeated = http.to_vec();
        repeated.extend(["--http", "[::1]:8787"]);
        assert_eq!(plan(&repeated).unwrap().http.len(), 2);
    }

    #[test]
    fn transport_flag_combinations_that_make_no_sense_are_refused() {
        assert!(
            plan(&["--no-stdio"])
                .unwrap_err()
                .contains("nothing to serve")
        );
        assert!(plan(&["--stdio", "--no-stdio"]).is_err());
        assert!(
            plan(&["--http", "127.0.0.1:0"]).is_err(),
            "HTTP needs a descriptor for its token"
        );
        assert!(plan(&["--descriptor-file", "/private/http.json"]).is_err());
        assert!(
            plan(&["--http", "localhost:8787", "--descriptor-file", "/p"]).is_err(),
            "ADDR is an IP and port"
        );
    }

    #[test]
    fn web_mode_listens_with_agent_tokens_and_tls_waits_for_a_later_phase() {
        let web = plan(&[
            "--web",
            "--http",
            "0.0.0.0:8787",
            "--data-dir",
            "/var/lib/agent-speak",
            "--public-name",
            "https://speak.example.net",
            "--trusted-proxy",
            "10.0.9.0/24",
            "--trusted-proxy",
            "192.168.1.5",
        ])
        .unwrap();
        assert!(!web.stdio);
        assert_eq!(web.descriptor_file, None, "agents use their own tokens");
        let settings = web.web.unwrap();
        assert_eq!(
            settings.data_dir,
            Some(PathBuf::from("/var/lib/agent-speak"))
        );
        assert_eq!(settings.public_names[0].host, "speak.example.net");
        assert_eq!(settings.trusted_proxies.len(), 2);

        let local = plan(&["--web"]).unwrap();
        assert_eq!(
            local.http,
            vec![DEFAULT_WEB_ADDRESS],
            "`--web` alone listens on loopback"
        );
        assert!(!local.stdio);
        assert!(
            plan(&[
                "--web",
                "--http",
                "127.0.0.1:0",
                "--descriptor-file",
                "/d.json"
            ])
            .unwrap_err()
            .contains("isn't used with `--web`")
        );
        assert!(
            plan(&["--http", "127.0.0.1:0"])
                .unwrap_err()
                .contains("--descriptor-file")
        );
        assert!(
            plan(&[
                "--web",
                "--public-name",
                "bad/name",
                "--http",
                "127.0.0.1:0"
            ])
            .is_err()
        );
        assert!(
            plan(&[
                "--web",
                "--http",
                "127.0.0.1:0",
                "--tls-cert",
                "/c.pem",
                "--tls-key",
                "/k.pem"
            ])
            .unwrap_err()
            .contains("reverse proxy")
        );
        assert!(
            plan(&[
                "--web",
                "--http",
                "127.0.0.1:0",
                "--acme",
                "speak.example.net"
            ])
            .unwrap_err()
            .contains("reverse proxy")
        );
    }

    #[test]
    fn web_only_flags_need_web_and_tls_flags_come_in_pairs() {
        assert!(plan(&["--data-dir", "/d"]).unwrap_err().contains("--web"));
        assert!(
            plan(&["--trusted-proxy", "10.0.9.0/24"])
                .unwrap_err()
                .contains("--web")
        );
        assert!(
            plan(&["--web", "--tls-cert", "/c.pem"])
                .unwrap_err()
                .contains("--tls-key")
        );
        assert!(
            plan(&["--web", "--tls-key", "/k.pem"])
                .unwrap_err()
                .contains("--tls-cert")
        );
        assert!(
            plan(&["--web", "--acme-email", "me@example.net"])
                .unwrap_err()
                .contains("--acme")
        );
        assert!(
            plan(&[
                "--web",
                "--acme",
                "a.example",
                "--tls-cert",
                "/c.pem",
                "--tls-key",
                "/k.pem"
            ])
            .is_err(),
            "ACME and a fixed certificate exclude each other"
        );
    }

    #[test]
    fn webrtc_follows_the_web_listener_unless_told_otherwise() {
        use crate::web::webrtc::WebRtcOptions;
        let web = |args: &[&str]| plan(args).unwrap().web.unwrap().webrtc;
        let listener: std::net::SocketAddr = "0.0.0.0:9000".parse().unwrap();

        let default = web(&["--web"]);
        assert_eq!(default, WebRtcOptions::default());
        assert_eq!(
            default.config(listener).bind,
            listener,
            "same IP and port number"
        );
        assert_eq!(
            default.config(listener).tcp_bind,
            "0.0.0.0:9001".parse().unwrap()
        );
        let any_port: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        assert_eq!(default.config(any_port).tcp_bind, any_port);

        let options = web(&[
            "--web",
            "--webrtc-port",
            "5000",
            "--webrtc-address",
            "203.0.113.7",
            "--webrtc-address",
            "2001:db8::7",
        ]);
        let config = options.config(listener);
        assert_eq!(config.bind, "0.0.0.0:5000".parse().unwrap());
        assert_eq!(config.tcp_bind, "0.0.0.0:5001".parse().unwrap());
        let tcp = web(&["--web", "--webrtc-tcp-port", "443"]).config(listener);
        assert_eq!(tcp.tcp_bind, "0.0.0.0:443".parse().unwrap());
        assert_eq!(config.addresses.len(), 2);

        assert!(plan(&["--webrtc-port", "5000"]).is_err(), "needs --web");
        assert!(plan(&["--web", "--webrtc-address", "speak.example"]).is_err());
    }

    #[test]
    fn trusted_proxy_values_are_checked_at_parse_time() {
        let error = plan(&["--web", "--trusted-proxy", "10.0.9.7/24"]).unwrap_err();
        assert!(error.contains("host bits"), "{error}");
        assert!(
            plan(&["--web", "--trusted-proxy", "proxy.local"])
                .unwrap_err()
                .contains("isn't an IP address")
        );
    }

    /// `serve` and the commands that change its data must agree on the data
    /// directory, also when a container sets it in the environment.
    #[test]
    fn every_data_dir_option_reads_the_same_environment_variable() {
        fn walk(command: &clap::Command, found: &mut usize) {
            for argument in command.get_arguments() {
                if argument.get_id() == "data_dir" {
                    *found += 1;
                    assert_eq!(
                        argument.get_env().and_then(|name| name.to_str()),
                        Some("AGENT_SPEAK_DATA_DIR"),
                        "`{}` --data-dir",
                        command.get_name()
                    );
                }
            }
            for subcommand in command.get_subcommands() {
                walk(subcommand, found);
            }
        }
        let mut found = 0;
        walk(&<Cli as clap::CommandFactory>::command(), &mut found);
        assert!(found > 5, "found {found} --data-dir options");
    }

    /// A container sets these as one environment variable each, so a list
    /// is written with commas.
    #[test]
    fn webrtc_addresses_and_proxies_take_comma_lists() {
        let plan = plan(&[
            "--web",
            "--webrtc-address",
            "192.168.1.20,203.0.113.7",
            "--trusted-proxy",
            "10.0.9.0/24,127.0.0.2",
        ])
        .unwrap();
        let web = plan.web.unwrap();
        assert_eq!(
            web.webrtc.addresses,
            [
                "192.168.1.20".parse::<std::net::IpAddr>().unwrap(),
                "203.0.113.7".parse().unwrap()
            ]
        );
        assert_eq!(web.trusted_proxies.len(), 2);
    }

    #[test]
    fn user_guest_token_and_device_subcommands_parse() {
        for argv in [
            &["user", "list"][..],
            &["user", "password"],
            &["user", "password", "admin", "--stdin"],
            &["user", "password", "--clear"],
            &["guest", "enable"],
            &["guest", "disable"],
            &["guest", "status"],
            &["token", "create", "laptop-claude"],
            &["token", "list"],
            &["token", "revoke", "laptop-claude"],
            &["device", "list"],
            &["device", "remove", "kitchen-tablet"],
        ] {
            let mut full = vec!["agent-speak"];
            full.extend_from_slice(argv);
            assert!(Cli::try_parse_from(full).is_ok(), "rejected {argv:?}");
        }
        assert!(
            Cli::try_parse_from(["agent-speak", "token", "create"]).is_err(),
            "a token needs a name"
        );
    }

    #[test]
    fn no_config_overrides_are_applied() {
        let cli = Cli::try_parse_from([
            "agent-speak",
            "serve",
            "--no-config",
            "--voice-id",
            "test-voice",
            "--minimum-gain",
            "0.1",
            "--maximum-gain",
            "0.9",
            "--default-gain",
            "0.6",
            "--maximum-text-characters",
            "42",
            "--log-level",
            "debug",
        ])
        .unwrap();
        let Command::Serve(args) = cli.command else {
            panic!("serve command expected");
        };

        let config = args
            .startup_config_with(|| panic!("no-config options must bypass discovery"))
            .unwrap();
        let profile = config.profile();
        #[cfg(target_os = "linux")]
        {
            let provider = profile.tts.utterpipe().unwrap();
            assert_eq!(provider.provider, "espeak-ng");
            assert_eq!(
                provider.utterance_options["voice"].as_str(),
                Some("test-voice")
            );
        }
        #[cfg(not(target_os = "linux"))]
        assert_eq!(profile.tts.system_voice_id(), Some("test-voice"));
        assert_eq!(profile.playback.minimum_gain, 0.1);
        assert_eq!(profile.playback.maximum_gain, 0.9);
        assert_eq!(profile.playback.default_gain, 0.6);
        assert_eq!(profile.tts.maximum_characters, 42);
        assert_eq!(profile.logging.level, LogLevel::Debug);
    }

    #[test]
    fn config_conflicts_with_every_built_in_override() {
        let cases: &[&[&str]] = &[
            &["--voice-id", "voice"],
            &["--minimum-gain", "0.1"],
            &["--maximum-gain", "0.9"],
            &["--default-gain", "0.5"],
            &["--maximum-text-characters", "10"],
            &["--log-level", "info"],
        ];

        for extra in cases {
            let mut args = vec!["agent-speak", "serve", "--config", "profile.toml"];
            args.extend_from_slice(extra);
            assert!(Cli::try_parse_from(args).is_err(), "accepted {extra:?}");
        }
    }

    #[test]
    fn built_in_overrides_require_explicit_no_config_mode() {
        for extra in [
            ["--voice-id", "voice"],
            ["--minimum-gain", "0.1"],
            ["--maximum-gain", "0.9"],
            ["--default-gain", "0.5"],
            ["--maximum-text-characters", "10"],
            ["--log-level", "info"],
        ] {
            assert!(
                Cli::try_parse_from(["agent-speak", "serve", extra[0], extra[1]]).is_err(),
                "accepted {extra:?} without --no-config"
            );
        }
    }

    #[test]
    fn validate_accepts_discovery_or_an_explicit_config() {
        assert!(Cli::try_parse_from(["agent-speak", "config", "validate"]).is_ok());
        assert!(Cli::try_parse_from(["agent-speak", "config", "validate", "--no-config"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "config",
                "validate",
                "--config",
                "profile.toml"
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "config",
                "validate",
                "--no-config",
                "--config",
                "profile.toml"
            ])
            .is_err()
        );
    }

    #[test]
    fn device_and_voice_commands_accept_structured_inventory_formats() {
        assert!(Cli::try_parse_from(["agent-speak", "device", "list"]).is_ok());
        assert!(Cli::try_parse_from(["agent-speak", "device", "list", "--format", "toml"]).is_ok());
        assert!(Cli::try_parse_from(["agent-speak", "device", "list", "--format", "json"]).is_ok());
        assert!(Cli::try_parse_from(["agent-speak", "voices", "--format", "json"]).is_ok());
        assert!(Cli::try_parse_from(["agent-speak", "voices", "--format", "toml"]).is_err());
    }

    #[test]
    fn system_voices_and_generic_provider_commands_are_unambiguous() {
        assert!(Cli::try_parse_from(["agent-speak", "voices"]).is_ok());
        assert!(
            Cli::try_parse_from(["agent-speak", "voices", "--config", "profile.toml"]).is_err()
        );
        assert!(Cli::try_parse_from(["agent-speak", "provider", "info"]).is_ok());
        assert!(
            Cli::try_parse_from(["agent-speak", "provider", "catalog", "--catalog", "voices"])
                .is_ok()
        );
        assert!(Cli::try_parse_from(["agent-speak", "prepare"]).is_ok());
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "provider",
                "catalog",
                "--config",
                "profile.toml",
                "--catalog",
                "voices",
                "--refresh"
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "provider",
                "import",
                "--config",
                "profile.toml",
                "--kind",
                "reference_audio",
                "--source",
                "/tmp/reference.wav",
                "--id",
                "my-voice",
                "--consent-confirmed"
            ])
            .is_ok()
        );
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "provider",
                "import",
                "--config",
                "profile.toml",
                "--kind",
                "reference_audio",
                "--source",
                "/tmp/reference.wav"
            ])
            .is_err()
        );
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "provider",
                "remove",
                "--config",
                "profile.toml",
                "--artifact",
                "voice:my-voice",
                "--yes"
            ])
            .is_ok()
        );
    }

    #[test]
    fn config_create_defaults_to_a_discovered_project_profile() {
        let cli = Cli::try_parse_from(["agent-speak", "config", "create"]).unwrap();
        let Command::Config(config) = cli.command else {
            panic!("config command expected");
        };
        let ConfigCommand::Create(args) = config.command else {
            panic!("config create expected");
        };
        assert_eq!(args.output, None);

        let cli = Cli::try_parse_from([
            "agent-speak",
            "config",
            "create",
            "--output",
            "private-profile.toml",
        ])
        .unwrap();
        let Command::Config(config) = cli.command else {
            panic!("config command expected");
        };
        let ConfigCommand::Create(args) = config.command else {
            panic!("config create expected");
        };
        assert_eq!(args.output, Some(PathBuf::from("private-profile.toml")));
    }

    #[test]
    fn explicit_no_config_mode_ignores_discovery() {
        assert!(Cli::try_parse_from(["agent-speak", "serve", "--quick"]).is_err());
        let args = match Cli::try_parse_from(["agent-speak", "serve", "--no-config"])
            .unwrap()
            .command
        {
            Command::Serve(args) => args,
            _ => panic!("serve command expected"),
        };
        let profile = args
            .startup_config_with(|| panic!("no-config mode must not discover profiles"))
            .unwrap();
        assert_eq!(
            profile.origin().to_string(),
            "built-in default configuration"
        );
        assert!(
            Cli::try_parse_from([
                "agent-speak",
                "serve",
                "--no-config",
                "--config",
                "profile.toml"
            ])
            .is_err()
        );
    }

    #[test]
    fn device_rendering_is_copyable_and_escapes_display_names() {
        let devices = vec![OutputDevice {
            device_id: "wasapi:stable-id".to_owned(),
            name: "Desk\nSpeakers".to_owned(),
            is_default: true,
        }];
        let table = render_device_table(&devices);
        assert_eq!(table, "Desk Speakers [default]\n  wasapi:stable-id\n");

        let source = render_device_toml(&devices).unwrap();
        let parsed: toml::Value = toml::from_str(&source).unwrap();
        let outputs = parsed["outputs"]["devices"].as_array().unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0]["name"].as_str(), Some("desk-speakers"));
        assert_eq!(outputs[0]["device_id"].as_str(), Some("wasapi:stable-id"));
        // The OS default is listed switched on (the default omits the key).
        assert!(outputs[0].get("enabled").is_none());

        let inventory: serde_json::Value =
            serde_json::from_str(&render_device_json(&devices)).unwrap();
        assert_eq!(inventory["schema_version"], 1);
        assert_eq!(inventory["devices"][0]["device_id"], "wasapi:stable-id");
        assert_eq!(inventory["devices"][0]["display_name"], "Desk\nSpeakers");
        assert_eq!(inventory["devices"][0]["is_default"], true);
    }

    #[test]
    fn voice_rendering_exposes_copyable_ids_and_sanitizes_lines() {
        let voices = vec![SystemVoice {
            id: "voice-id".to_owned(),
            display_name: "Microsoft\nAva".to_owned(),
            language: "en-US".to_owned(),
            description: "Natural\r\nvoice".to_owned(),
            gender: "female".to_owned(),
            is_default: true,
        }];

        assert_eq!(
            render_voice_table(&voices),
            "Microsoft Ava (en-US, female) [Agent Speak default]\n  id: voice-id\n  config: [tts.provider_options] voice_id = \"voice-id\"\n  Natural  voice\n\n[Agent Speak default] is used when voice_id is empty; other operating-system speech features may use a different voice inventory or default.\n"
        );
        let inventory: serde_json::Value =
            serde_json::from_str(&render_voice_json(&voices)).unwrap();
        assert_eq!(inventory["schema_version"], 1);
        assert_eq!(inventory["voices"][0]["id"], "voice-id");
        assert_eq!(inventory["voices"][0]["display_name"], "Microsoft\nAva");
        assert_eq!(inventory["voices"][0]["language"], "en-US");
        assert_eq!(inventory["voices"][0]["is_default"], true);
    }

    #[test]
    fn generated_device_aliases_are_readable_unique_and_valid() {
        let devices = vec![
            OutputDevice {
                device_id: "wasapi:first".to_owned(),
                name: "Speakers (USB Audio)".to_owned(),
                is_default: true,
            },
            OutputDevice {
                device_id: "wasapi:second".to_owned(),
                name: "Speakers (USB Audio)".to_owned(),
                is_default: false,
            },
            OutputDevice {
                device_id: "wasapi:third".to_owned(),
                name: "系统扬声器".to_owned(),
                is_default: false,
            },
        ];
        let outputs = outputs_for_devices(&devices);
        let ids: Vec<_> = outputs
            .devices
            .iter()
            .map(|output| output.name.as_str())
            .collect();
        assert_eq!(
            ids,
            ["speakers-usb-audio", "speakers-usb-audio-2", "device-3"]
        );
    }

    #[test]
    fn complete_generated_profile_uses_safe_built_in_defaults() {
        let devices = vec![OutputDevice {
            device_id: "wasapi:stable-id".to_owned(),
            name: "Desk Speakers".to_owned(),
            is_default: true,
        }];
        let source = render_complete_config(&devices).unwrap();
        let profile: crate::config::ProfileConfig = toml::from_str(&source).unwrap();
        assert_eq!(profile.profile_name, "local");
        assert!(profile.permissions.arbitrary_text);
        assert!(!profile.permissions.arbitrary_local_audio);
        assert_eq!(profile.outputs.devices[0].name, "desk-speakers");
        assert!(profile.outputs.devices[0].enabled, "the OS default is on");
        assert_eq!(
            profile.outputs.devices[0].device_id.as_deref(),
            Some("wasapi:stable-id")
        );
        assert!(source.contains("# [[audio_cues]]"));
        assert!(source.contains("# kind = \"speech\""));
        assert!(source.contains("# kind = \"audio_file\""));
        assert!(!source.contains("audio_cues = []"));
        assert!(!source.contains("maximum_file_bytes"));
        assert!(source.contains("maximum_audio_seconds = 0"));
        assert!(source.starts_with("# Agent Speak profile (optional;"));
        assert!(source.contains("# Profile identity\n"));
        assert!(source.matches("# -----------------------------------------------------------------------------").count() >= 6);
        assert!(source.contains("Provider-specific settings belong under provider_options"));
        for section in [
            "[permissions]",
            "[playback]",
            "[[outputs.devices]]",
            "[tts]",
            "[logging]",
        ] {
            let position = source.find(section).unwrap();
            assert!(
                source[..position]
                    .lines()
                    .next_back()
                    .unwrap()
                    .starts_with("# ")
            );
        }
        assert!(!source.contains("maximum_plays_per_minute"));
        if cfg!(windows) {
            assert!(source.contains("# source = \"C:/path/to/your/sound.wav\""));
        } else {
            assert!(source.contains("# source = \"/path/to/your/sound.wav\""));
        }

        let enabled_speech_cue = format!(
            r#"{source}
[[audio_cues]]
id = "needs-attention"
kind = "speech"
text = "Your agent needs your attention."
description = "Use when work cannot continue without user input."
default_gain = 0.4
"#
        );
        let profile: crate::config::ProfileConfig = toml::from_str(&enabled_speech_cue).unwrap();
        assert_eq!(profile.audio_cues.len(), 1);
    }

    #[test]
    fn init_never_overwrites_an_existing_file() {
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("agent-speak.toml");
        std::fs::write(&output, "user-owned").unwrap();
        let args = InitArgs {
            output: Some(output.clone()),
        };

        assert!(matches!(
            args.write_source("replacement", &output),
            Err(InitError::Create {
                source,
                ..
            }) if source.kind() == io::ErrorKind::AlreadyExists
        ));
        assert_eq!(std::fs::read_to_string(output).unwrap(), "user-owned");
    }

    #[test]
    fn unsupported_log_level_is_rejected() {
        assert!(Cli::try_parse_from(["agent-speak", "serve", "--log-level", "warn"]).is_err());
    }
}
