//! `plinth service …`: explicitly register external inference service addresses in `settings.json`.
//!
//! These entries are metadata only. Adding, listing or removing one never contacts, probes, forwards to or starts
//! the service; it never reads or collects a key, and it never touches the local instance registry
//! (`plinth instance list` is the separate registry of local instances). The canonical description is the same
//! shape the desktop uses (`describeService`): protocol, API base and the derived model-list address.

use std::path::PathBuf;

use clap::{Args, Subcommand, ValueEnum};
use plinth_core::msg::{Code, Coded};
use plinth_runtime::settings::{describe_service, ServiceDescription, SettingsStore};
use serde_json::{json, Value};

use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Protocol {
    Openai,
    Ollama,
}

impl Protocol {
    fn as_str(self) -> &'static str {
        match self {
            Protocol::Openai => "openai",
            Protocol::Ollama => "ollama",
        }
    }
}

#[derive(Args, Clone, Default)]
pub struct ServiceSettings {
    /// Settings file to read and write (default: the settings.json in the Plinth data folder). Also PLINTH_SETTINGS.
    #[arg(long, env = "PLINTH_SETTINGS")]
    pub settings: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum ServiceCommand {
    /// List registered external inference services (addresses only; local instances are `plinth instance list`).
    List {
        #[command(flatten)]
        settings: ServiceSettings,
    },
    /// Register one explicit external inference service address (metadata only: no contact, probe or key).
    #[command(after_long_help = "Example:\n  plinth service add --protocol openai https://api.example.invalid/v1 --json\nOnly the protocol and canonical API base are stored in settings.json. Nothing is contacted, probed, forwarded to or given a key, and no local instance is created or started.")]
    Add {
        /// Service protocol: openai or ollama (never inferred from the address).
        #[arg(long, value_enum)]
        protocol: Protocol,
        /// Explicit http(s) API base address, for example https://host/v1 or http://127.0.0.1:11434.
        base_url: String,
        #[command(flatten)]
        settings: ServiceSettings,
    },
    /// Remove one registered external inference service address (metadata only: nothing is stopped or contacted).
    Remove {
        /// Service protocol: openai or ollama.
        #[arg(long, value_enum)]
        protocol: Protocol,
        /// The registered http(s) API base address (canonical form or a bare origin spelling).
        base_url: String,
        #[command(flatten)]
        settings: ServiceSettings,
    },
}

pub fn run(cmd: ServiceCommand) -> Res<u8> {
    match cmd {
        ServiceCommand::List { settings } => list(settings),
        ServiceCommand::Add { protocol, base_url, settings } => add(protocol, base_url, settings),
        ServiceCommand::Remove { protocol, base_url, settings } => remove(protocol, base_url, settings),
    }
}

fn open(settings: &ServiceSettings) -> Res<(SettingsStore, plinth_runtime::Settings)> {
    let store = match &settings.settings {
        Some(path) => SettingsStore::at(path),
        None => SettingsStore::default_location()?,
    };
    let loaded = store.load()?;
    Ok((store, loaded))
}

fn description(protocol: Protocol, base_url: &str) -> Res<ServiceDescription> {
    describe_service(protocol.as_str(), base_url.trim())
        .map_err(|msg| out::usage(format!("invalid external service registration: {msg}")))
}

fn row(d: &ServiceDescription) -> Value {
    json!({
        "kind": "external",
        "protocol": d.protocol.as_str(),
        "baseUrl": d.base_url.as_str(),
        "modelsUrl": d.models_url.as_str(),
        "local_instance": false,
    })
}

fn list(settings: ServiceSettings) -> Res<u8> {
    let (store, s) = open(&settings)?;
    let services: Vec<Value> = s.external_service_descriptions().iter().map(row).collect();
    if out::json() {
        let count = services.len();
        out::print_json(json!({
            "kind": "external_services",
            "services": services,
            "count": count,
            "settings": store.path().display().to_string(),
        }))?;
        return Ok(exit::OK);
    }
    if services.is_empty() {
        println!("no external inference services registered");
    } else {
        for d in s.external_service_descriptions() {
            println!("external  {}  {}  ->  {}", d.protocol, d.base_url, d.models_url);
        }
    }
    println!("addresses only; local instances are listed by `plinth instance list`");
    Ok(exit::OK)
}

fn add(protocol: Protocol, base_url: String, settings: ServiceSettings) -> Res<u8> {
    let desc = description(protocol, &base_url)?;
    let (store, mut s) = open(&settings)?;
    let (stored, added) = s
        .add_external_service(&desc.protocol, &desc.base_url)
        .map_err(|msg| out::usage(format!("invalid external service registration: {msg}")))?;
    if added {
        store.save(&s)?;
    }
    let count = s.external_services.len();
    if out::json() {
        out::print_json(json!({
            "kind": "external_service",
            "service": row(&stored),
            "added": added,
            "count": count,
            "settings": store.path().display().to_string(),
        }))?;
        return Ok(exit::OK);
    }
    if added {
        println!("registered external {} service {} (address only; nothing was contacted)", stored.protocol, stored.base_url);
    } else {
        println!("already registered external {} service {}", stored.protocol, stored.base_url);
    }
    println!("local instances are separate: `plinth instance list`");
    Ok(exit::OK)
}

fn remove(protocol: Protocol, base_url: String, settings: ServiceSettings) -> Res<u8> {
    let desc = description(protocol, &base_url)?;
    let (store, mut s) = open(&settings)?;
    let removed = s
        .remove_external_service(&desc.protocol, &desc.base_url)
        .map_err(|msg| out::usage(format!("invalid external service registration: {msg}")))?;
    let Some(removed) = removed else {
        let message = "no registered external service matches that protocol and address";
        return Err(Box::new(
            out::CliError::new(Coded::new(Code::InvalidRequest).with("detail", message), message).with_exit(exit::MISSING),
        ));
    };
    store.save(&s)?;
    let count = s.external_services.len();
    if out::json() {
        out::print_json(json!({
            "kind": "external_service",
            "service": row(&removed),
            "removed": true,
            "count": count,
            "settings": store.path().display().to_string(),
        }))?;
        return Ok(exit::OK);
    }
    println!("removed external {} service {} (address only; nothing was stopped or contacted)", removed.protocol, removed.base_url);
    println!("local instances are separate: `plinth instance list`");
    Ok(exit::OK)
}
