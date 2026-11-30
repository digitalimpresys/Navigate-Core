//! Navigate Core: server di bordo.
//!
//! Legge i sensori (NMEA 0183 da seriale/USB, UDP, TCP), mantiene il bus dati e
//! lo trasmette all'interfaccia touch via WebSocket. Serve anche i file della UI.

mod api;
mod bus;
mod config;
mod derived;
mod nmea0183;
mod sim;
mod sources;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::{error, info};

const DEFAULT_CONFIG: &str = "/etc/navigate/core.toml";

const USAGE: &str = "\
Uso: navigate-core [opzioni]

  --config FILE   configurazione TOML (predefinita: /etc/navigate/core.toml)
  --ui DIR        cartella dell'interfaccia web da servire
  --listen ADDR   indirizzo di ascolto (es. 0.0.0.0:8080)
  --sim           attiva il simulatore NMEA
  --no-sim        disattiva il simulatore
  parse           legge frasi NMEA da stdin e stampa i valori (prova di un log)
";

#[tokio::main]
async fn main() {
    // Sotto systemd (journald) niente colori.
    let tty = std::io::IsTerminal::is_terminal(&std::io::stdout());
    tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(tty)
        .init();

    let mut args = std::env::args().skip(1);
    let mut config_path: Option<PathBuf> = None;
    let mut ui: Option<PathBuf> = None;
    let mut listen: Option<String> = None;
    let mut sim: Option<bool> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" => config_path = args.next().map(PathBuf::from),
            "--ui" => ui = args.next().map(PathBuf::from),
            "--listen" => listen = args.next(),
            "--sim" => sim = Some(true),
            "--no-sim" => sim = Some(false),
            "parse" => return parse_stdin(),
            "-h" | "--help" => {
                print!("{USAGE}");
                return;
            }
            other => {
                eprintln!("Opzione sconosciuta: {other}\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }

    // Senza file di configurazione parte il simulatore, così l'interfaccia mostra qualcosa.
    let explicit = config_path.is_some();
    let path = config_path.unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG));
    let mut cfg = if explicit || path.exists() {
        match config::load(&path) {
            Ok(c) => {
                info!("configurazione: {}", path.display());
                c
            }
            Err(e) => {
                error!("configurazione non valida: {e}");
                std::process::exit(1);
            }
        }
    } else {
        info!("nessuna configurazione in {DEFAULT_CONFIG}: parte il simulatore");
        let mut c = config::Config::default();
        c.simulator.enabled = true;
        c
    };
    if let Some(s) = sim {
        cfg.simulator.enabled = s;
    }
    if let Some(l) = listen {
        cfg.server.listen = l;
    }
    if ui.is_some() {
        cfg.server.ui_dir = ui;
    }

    let bus = Arc::new(bus::Bus::new(derived::Settings {
        depth_offset: cfg.boat.depth_offset,
    }));
    let mut inputs = Vec::new();
    for s in &cfg.sources {
        info!(
            "sorgente {}: {} (priorità {})",
            s.name,
            s.kind.label(),
            s.priority
        );
        inputs.push(sources::spawn(bus.clone(), s));
    }
    if cfg.simulator.enabled {
        info!(
            "simulatore NMEA attivo (scala tempo {})",
            cfg.simulator.time_scale
        );
        inputs.push(sim::spawn(bus.clone(), cfg.simulator.time_scale));
    }
    if inputs.is_empty() {
        info!(
            "nessuna sorgente configurata: aggiungi un [[source]] in {}",
            path.display()
        );
    }

    let kiosk_exit_file = cfg.server.kiosk_exit_file.clone().unwrap_or_else(|| {
        let dir = std::env::var_os("RUNTIME_DIRECTORY")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        dir.join("kiosk-exit")
    });
    let app = api::App {
        bus,
        inputs: Arc::new(inputs),
        simulator: cfg.simulator.enabled,
        kiosk_exit_file,
    };
    if let Some(dir) = &cfg.server.ui_dir {
        info!("interfaccia: {}", dir.display());
    }
    let router = api::router(app, cfg.server.ui_dir.clone());

    let listener = match tokio::net::TcpListener::bind(&cfg.server.listen).await {
        Ok(l) => l,
        Err(e) => {
            error!("impossibile ascoltare su {}: {e}", cfg.server.listen);
            std::process::exit(1);
        }
    };
    info!(
        "Navigate Core {} in ascolto su http://{}",
        env!("CARGO_PKG_VERSION"),
        cfg.server.listen
    );
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        info!("arresto");
    };
    if let Err(e) = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
    {
        error!("server: {e}");
        std::process::exit(1);
    }
}

/// `navigate-core parse < log.nmea`: mostra cosa capisce il core di ogni frase.
fn parse_stdin() {
    use std::io::BufRead;
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        if line.trim().is_empty() {
            continue;
        }
        match nmea0183::parse(&line) {
            Ok(u) => {
                let values: serde_json::Map<_, _> =
                    u.into_iter().map(|(p, v)| (p.to_string(), v)).collect();
                println!("{line}\n    {}", serde_json::Value::Object(values));
            }
            Err(e) => println!("{line}\n    ! {e:?}"),
        }
    }
}
