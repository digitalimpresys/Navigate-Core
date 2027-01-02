//! Navigate Core Major: server di bordo.
//!
//! Legge i sensori (NMEA 0183 da seriale/USB, UDP, TCP), mantiene il bus dati e
//! lo trasmette all'interfaccia touch via WebSocket. Serve anche i file della UI.

mod aggiorna;
mod ais;
mod alarms;
mod api;
mod autopilot;
mod bgwrite;
mod ble;
mod bus;
mod camalarm;
mod cameras;
mod camptz;
mod camvideo;
mod camvision;
mod chimera;
mod config;
mod copia;
mod demo;
mod derived;
mod grib;
mod hardware;
mod imu;
mod imupair;
mod n2kbridge;
mod io;
mod licenza;
mod logbook;
mod lora;
mod maps;
mod menu;
mod meteo;
mod modbus;
mod navplotter_api;
mod nmea0183;
mod nmea2000;
mod onboard;
mod pmtiles;
mod polar;
mod rete;
mod routesim;
mod rtspauth;
mod sdnotify;
mod selector;
mod setup;
mod sim;
mod sources;
mod stima;
mod sysinfo;
mod waypoints;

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
  --sim           parte in modalità dimostrazione (simulazioni accese)
  --no-sim        (come senza opzioni: simulazioni spente)
  parse           legge frasi NMEA da stdin e stampa i valori (prova di un log)
  n2k             legge l'uscita di candump da stdin e stampa i valori NMEA 2000
  codice-pi       stampa il codice del Pi da mandare per avere il codice di attivazione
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
            "n2k" => return n2k_stdin(),
            "codice-pi" => {
                println!("{}", licenza::this_pi_code());
                return;
            }
            "account-reset" => {
                let dir = args
                    .next()
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("/var/lib/navigate"));
                match setup::reset_account(&dir) {
                    Ok(()) => println!(
                        "Account del Setup cancellato: al prossimo accesso se ne crea uno nuovo."
                    ),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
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

    // Senza file di configurazione il core parte senza sorgenti: la simulazione si accende
    // solo con la modalità dimostrazione (Setup → Sistema) o con --sim.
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
        info!("nessuna configurazione in {DEFAULT_CONFIG}");
        config::Config::default()
    };
    // La simulazione non si accende più dalla configurazione: solo dal Setup (modalità
    // dimostrazione) o con --sim per le prove al tavolo.
    if cfg.simulator.enabled && sim.is_none() {
        info!(
            "[simulator] enabled nella configurazione è ignorato: la simulazione si accende dal Setup (modalità dimostrazione)"
        );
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
    // Cartella dei dati che restano (impostazioni del nodo, waypoint, traccia).
    let data_dir = cfg
        .server
        .data_dir
        .clone()
        .or_else(|| std::env::var_os("STATE_DIRECTORY").map(PathBuf::from))
        .filter(|d| match std::fs::create_dir_all(d) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(
                    "{}: {e}: waypoint e traccia restano solo in memoria",
                    d.display()
                );
                false
            }
        });
    if let Some(d) = &data_dir {
        info!("dati: {}", d.display());
    }
    let node = Arc::new(std::sync::Mutex::new(lora::node::Node::new(
        data_dir.clone(),
        lora::mono(),
    )));
    lora::spawn_node_task(bus.clone(), node.clone());
    imu::init(data_dir.as_ref());
    setup::init(data_dir.as_ref());
    modbus::init(data_dir.as_ref());
    licenza::init(data_dir.as_ref());
    camvision::init(data_dir.as_ref());
    sysinfo::spawn(data_dir.as_ref());
    imupair::init(data_dir.as_ref());
    imupair::spawn();
    ble::spawn(bus.clone());
    ble::spawn_poller(bus.clone());
    let userdata = waypoints::UserStore::new(data_dir.as_ref());
    waypoints::spawn(bus.clone(), userdata.clone());
    let onboard_app = onboard::Onboard {
        bus: bus.clone(),
        userdata: userdata.clone(),
        anchor: onboard::AnchorStore::new(data_dir.as_ref()),
        mob: onboard::MobStore::new(data_dir.as_ref()),
        pos: Default::default(),
    };
    onboard::spawn(onboard_app.clone());
    let logbook = logbook::Logbook::new(data_dir.as_ref(), bus.clone());
    logbook::spawn(logbook.clone());
    alarms::spawn(bus.clone(), logbook.clone());
    // Navigazione stimata quando si perde il GPS.
    stima::spawn(bus.clone(), logbook.clone());
    meteo::init(data_dir.as_ref(), bus.clone());
    meteo::spawn();
    autopilot::init(bus.clone());
    camalarm::spawn(bus.clone());
    selector::spawn();
    // Simulazione lungo la rotta per le prove al tavolo: sempre spenta all'avvio.
    routesim::spawn(onboard_app.clone());

    menu::init(&cfg);
    let mut inputs = Vec::new();
    // La Heltec (modem) la guida il Setup → Configurazione (hardware::spawn_heltec).
    for s in cfg
        .sources
        .iter()
        .filter(|s| !matches!(s.kind, config::SourceKind::Modem { .. }))
        .filter(|s| !hardware::is_setup_board(s))
    {
        info!(
            "sorgente {}: {} (priorità {})",
            s.name,
            s.kind.label(),
            s.priority
        );
        inputs.push(sources::spawn(bus.clone(), s, &node));
    }
    // GPS USB scelto dal Setup (livello 1 delle configurazioni): lavora solo se acceso lì.
    inputs.push(hardware::spawn(bus.clone(), &cfg));
    inputs.push(hardware::spawn_heltec(bus.clone(), &node, &cfg));
    inputs.extend(hardware::spawn_boards(bus.clone(), &cfg));
    inputs.push(hardware::spawn_gyro_eth(bus.clone()));
    // Barca simulata: sempre pronta, si muove solo in modalità dimostrazione.
    // Senza codice di attivazione valido si parte (e si resta) in dimostrazione.
    demo::init(
        bus.clone(),
        sim == Some(true) || licenza::demo_required(),
        cfg.simulator.time_scale,
    );
    licenza::spawn();
    inputs.push(sim::spawn(bus.clone(), node.clone(), userdata.clone()));
    if cfg.sources.is_empty() && !hardware::enabled() && !hardware::heltec_enabled() {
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
        kiosk_exit_file,
        onboard: Some(onboard_app.clone()),
    };
    if let Some(dir) = &cfg.server.ui_dir {
        info!("interfaccia: {}", dir.display());
    }
    let host = std::fs::read_to_string("/etc/hostname")
        .map(|h| format!("{}.local", h.trim()))
        .unwrap_or_default();
    let tiles_dir = cfg
        .server
        .tiles_dir
        .clone()
        .or_else(|| data_dir.as_ref().map(|d| d.join("tiles")));
    // Mappe offline: cartelle predefinite, il Setup → Mappe può sceglierne altre.
    maps::init(
        tiles_dir,
        data_dir.as_ref().map(|d| d.join("layers")),
        data_dir.as_ref().map(|d| d.join("mappa.pmtiles")),
    );
    let nav = navplotter_api::NavApp {
        node,
        userdata,
        host,
    };
    let router = api::router(app, cfg.server.ui_dir.clone())
        .merge(navplotter_api::router(nav))
        .merge(maps::router())
        .merge(polar::router())
        .merge(alarms::router())
        .merge(meteo::router())
        .merge(autopilot::router())
        .merge(cameras::router())
        .merge(camvision::router())
        .merge(camalarm::router())
        .merge(logbook::router(logbook))
        .merge(ais::router())
        .merge(chimera::router())
        .merge(routesim::router(onboard_app.clone()))
        .merge(demo::router())
        .merge(licenza::router())
        .merge(hardware::router())
        .merge(selector::router())
        .merge(imu::router())
        .merge(io::router())
        .merge(setup::router())
        .merge(aggiorna::router())
        .merge(copia::router())
        .merge(sysinfo::router())
        .merge(imupair::router())
        .merge(n2kbridge::router())
        .merge(onboard::router(onboard_app));

    let listener = match tokio::net::TcpListener::bind(&cfg.server.listen).await {
        Ok(l) => l,
        Err(e) => {
            error!("impossibile ascoltare su {}: {e}", cfg.server.listen);
            std::process::exit(1);
        }
    };
    info!(
        "Navigate Core Major {} in ascolto su http://{}",
        env!("CARGO_PKG_VERSION"),
        cfg.server.listen
    );
    if let Ok(a) = listener.local_addr() {
        rete::set_bound(a);
    }
    // systemd: "pronto" (il kiosk può partire) e cane da guardia.
    sdnotify::ready(&cfg.server.listen);
    let shutdown = async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = term.recv() => {} }
        info!("arresto");
        sources::STOPPING.store(true, std::sync::atomic::Ordering::Relaxed);
        // Video, immagini dal vivo e aggiornamenti restano aperti finché il browser non li chiude:
        // l'arresto "gentile" li aspetterebbe per sempre (e systemd ucciderebbe dopo 90 s).
        // Si lascia un attimo per finire le richieste brevi, poi si esce; i figli (ffmpeg) li
        // chiude systemd con il resto del servizio.
        tokio::spawn(async {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            info!("arresto: connessioni ancora aperte, esco lo stesso");
            std::process::exit(0);
        });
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

/// `candump can0 | navigate-core n2k`: mostra cosa capisce il core della rete NMEA 2000.
/// Accetta i due formati di candump: `can0  09FD0223   [8]  01 8A ...` e `can0 09FD0223#018A...`.
fn n2k_stdin() {
    use std::io::BufRead;
    let mut asm = nmea2000::Assembler::default();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Some((id, data)) = candump_line(&line) else {
            continue;
        };
        let Some((pgn, src, msg)) = asm.push(id, &data, bus::now_ms()) else {
            continue;
        };
        if nmea2000::is_simulator(pgn, &msg) {
            println!("{pgn} da {src}: SIMULATORE");
            continue;
        }
        match nmea2000::decode(pgn, &msg) {
            Some(u) => {
                let values: serde_json::Map<_, _> =
                    u.into_iter().map(|(p, v)| (p.to_string(), v)).collect();
                println!("{pgn} da {src}: {}", serde_json::Value::Object(values));
            }
            None => println!("{pgn} da {src}: non gestito"),
        }
    }
}

fn candump_line(line: &str) -> Option<(u32, Vec<u8>)> {
    let hex = |s: &str| u8::from_str_radix(s, 16).ok();
    let mut words = line.split_whitespace().filter(|w| !w.starts_with('('));
    words.next()?; // interfaccia
    let second = words.next()?;
    if let Some((id, payload)) = second.split_once('#') {
        let data = (0..payload.len() / 2)
            .map(|i| hex(payload.get(i * 2..i * 2 + 2)?))
            .collect::<Option<Vec<u8>>>()?;
        return Some((u32::from_str_radix(id, 16).ok()?, data));
    }
    let id = u32::from_str_radix(second, 16).ok()?;
    words.next()?; // [8]
    Some((id, words.map(hex).collect::<Option<Vec<u8>>>()?))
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
