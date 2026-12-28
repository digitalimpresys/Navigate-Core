//! Stato del sistema (Setup → Stato): quanto lavora il Raspberry mentre il core cresce.
//!
//! Ogni 5 secondi si leggono processore, temperatura, memoria, dischi, alimentazione e
//! rallentamenti del Raspberry (throttling), i programmi che consumano di più e lo stato
//! dell'Hailo (dal servizio navigate-vision). Ogni minuto si tiene un punto della storia
//! (24 ore, media e massimo del processore, temperatura massima, memoria) e i fatti importanti
//! (alimentazione insufficiente, caldo, Hailo che si ferma…) finiscono in un elenco di eventi.
//! Storia ed eventi si salvano in `<dati>/sistema.json` ogni 10 minuti, così restano dopo un
//! riavvio e si vede l'andamento di giorni diversi.
//!
//! GET /api/v1/system/status → { now, verdict, history, events }

use axum::Router;
use axum::response::Json;
use axum::routing::get;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const SAMPLE: Duration = Duration::from_secs(5);
const HISTORY_MIN: usize = 24 * 60;
const MAX_EVENTS: usize = 60;
const SAVE_EVERY_MIN: u32 = 10;
/// Temperature (°C) del processore: oltre 80 il Raspberry 5 comincia a rallentarsi da solo.
const TEMP_WARN: f64 = 75.0;
const TEMP_BAD: f64 = 80.0;

#[derive(Default)]
struct Sys {
    file: Option<PathBuf>,
    now: Value,
    verdict: Value,
    history: VecDeque<Value>,
    events: VecDeque<Value>,
    /// campioni del minuto in corso: (cpu %, temperatura, memoria usata %, temperatura Hailo)
    minute: Vec<MinuteSample>,
}

type MinuteSample = (f64, Option<f64>, f64, Option<f64>);

static SYS: Mutex<Option<Sys>> = Mutex::new(None);

fn sys<R>(f: impl FnOnce(&mut Sys) -> R) -> R {
    let mut g = SYS.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Sys::default))
}

fn read(p: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(p)
        .ok()
        .map(|s| s.trim().to_string())
}
fn read_num(p: impl AsRef<Path>) -> Option<f64> {
    read(p)?.parse().ok()
}

fn now_ms() -> u64 {
    crate::bus::now_ms()
}

// ---------- Letture ----------

/// Contatori del processore da /proc/stat: (tutti, inattivo) per il totale e per ogni core.
pub fn cpu_times(stat: &str) -> Vec<(u64, u64)> {
    stat.lines()
        .filter(|l| l.starts_with("cpu"))
        .map(|l| {
            let v: Vec<u64> = l
                .split_whitespace()
                .skip(1)
                .filter_map(|x| x.parse().ok())
                .collect();
            // user nice system idle iowait irq softirq steal
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            (v.iter().take(8).sum(), idle)
        })
        .collect()
}

fn pct(prev: (u64, u64), cur: (u64, u64)) -> f64 {
    let total = cur.0.saturating_sub(prev.0);
    let idle = cur.1.saturating_sub(prev.1);
    if total == 0 {
        0.0
    } else {
        100.0 * (total - idle.min(total)) as f64 / total as f64
    }
}

/// Valore di /proc/meminfo in byte.
pub fn meminfo(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find(|l| l.starts_with(key) && l[key.len()..].starts_with(':'))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|v| v.parse::<u64>().ok())
        .map(|kb| kb * 1024)
}

/// Bit del throttling del Raspberry (come `vcgencmd get_throttled`).
pub fn throttle_bits(raw: u32) -> Value {
    let b = |n: u32| raw & (1 << n) != 0;
    json!({
        "raw": format!("0x{raw:x}"),
        "underVoltage": b(0), "capped": b(1), "throttled": b(2), "softTemp": b(3),
        "underVoltageSeen": b(16), "cappedSeen": b(17), "throttledSeen": b(18), "softTempSeen": b(19),
    })
}

fn parse_hex(s: &str) -> Option<u32> {
    let s = s.trim();
    let s = s.rsplit('=').next().unwrap_or(s).trim();
    u32::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

/// Il file get_throttled del firmware (Raspberry Pi OS), dove c'è.
fn throttled_file() -> Option<PathBuf> {
    let base = Path::new("/sys/devices/platform");
    let mut dirs = vec![base.join("soc/soc:firmware")];
    for e in std::fs::read_dir(base).into_iter().flatten().flatten() {
        dirs.push(e.path());
        for c in std::fs::read_dir(e.path()).into_iter().flatten().flatten() {
            if c.file_name().to_string_lossy().contains("firmware") {
                dirs.push(c.path());
            }
        }
    }
    dirs.into_iter()
        .map(|d| d.join("get_throttled"))
        .find(|f| f.exists())
}

fn vcgencmd(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("vcgencmd")
        .args(args)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// hwmon per nome ("cpu_thermal", "pwmfan", "rpi_volt").
fn hwmon(name: &str) -> Option<PathBuf> {
    std::fs::read_dir("/sys/class/hwmon")
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| read(p.join("name")).as_deref() == Some(name))
}

fn disk(path: &Path) -> Option<(u64, u64, u64)> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let bs = st.f_frsize as u64;
    let dev = std::fs::metadata(path)
        .map(|m| std::os::unix::fs::MetadataExt::dev(&m))
        .unwrap_or(0);
    Some((st.f_blocks as u64 * bs, st.f_bavail as u64 * bs, dev))
}

/// Da /proc/<pid>/stat: (nome, tempo di processore in tick, memoria in pagine).
pub fn proc_stat(text: &str) -> Option<(String, u64, u64)> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text[open + 1..close].to_string();
    let f: Vec<&str> = text[close + 1..].split_whitespace().collect();
    // dopo ")" il primo campo è lo stato (campo 3): utime 14, stime 15, rss 24
    let ut: u64 = f.get(11)?.parse().ok()?;
    let stt: u64 = f.get(12)?.parse().ok()?;
    let rss: u64 = f.get(21)?.parse().ok()?;
    Some((name, ut + stt, rss))
}

/// A quale gruppo appartiene un programma, per la tabella "chi consuma".
pub fn group_of(name: &str, cmdline: &str, is_self: bool) -> &'static str {
    if is_self {
        "Navigate Core Major"
    } else if cmdline.contains("navigate_vision") {
        "Riconoscimento (Hailo)"
    } else if name.starts_with("chrom") || name == "cage" || cmdline.contains("chromium") {
        "Schermo (Chromium)"
    } else if name == "ffmpeg" {
        "Video telecamere (ffmpeg)"
    } else if matches!(
        name,
        "labwc" | "pcmanfm" | "wf-panel-pi" | "Xwayland" | "lightdm" | "wayvnc" | "lxpolkit"
    ) {
        "Desktop"
    } else {
        "Altro"
    }
}

struct Sampler {
    cpu_prev: Vec<(u64, u64)>,
    proc_prev: HashMap<u32, u64>,
    last: std::time::Instant,
    throttled_file: Option<PathBuf>,
    use_vcgencmd: bool,
    clk: f64,
    page: u64,
    ncpu: usize,
    tick: u64,
    input_v: Option<f64>,
    data_dir: Option<PathBuf>,
}

impl Sampler {
    fn new(data_dir: Option<PathBuf>) -> Self {
        let clk = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        let ncpu = cpu_times(&read("/proc/stat").unwrap_or_default())
            .len()
            .saturating_sub(1)
            .max(1);
        let throttled_file = throttled_file();
        Sampler {
            use_vcgencmd: throttled_file.is_none(),
            throttled_file,
            cpu_prev: vec![],
            proc_prev: HashMap::new(),
            last: std::time::Instant::now(),
            clk,
            page,
            ncpu,
            tick: 0,
            input_v: None,
            data_dir,
        }
    }

    fn throttled(&mut self) -> Option<u32> {
        if let Some(f) = &self.throttled_file
            && let Some(v) = read(f).and_then(|s| parse_hex(&s))
        {
            return Some(v);
        }
        if self.use_vcgencmd {
            let v = vcgencmd(&["get_throttled"]).and_then(|s| parse_hex(&s));
            if v.is_none() {
                self.use_vcgencmd = false; // niente vcgencmd o niente permesso: non riprovare
            }
            return v;
        }
        None
    }

    fn procs(&mut self, dt: f64) -> Vec<Value> {
        let me = std::process::id();
        let mut groups: HashMap<&'static str, (f64, u64, u32)> = HashMap::new();
        let mut seen = HashMap::new();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Some((name, ticks, rss)) = read(e.path().join("stat")).and_then(|s| proc_stat(&s))
            else {
                continue;
            };
            let cmd = if name.starts_with("python") || name == "navigate-vision" {
                std::fs::read(e.path().join("cmdline"))
                    .map(|b| String::from_utf8_lossy(&b).replace('\0', " "))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let g = group_of(&name, &cmd, pid == me);
            let prev = self.proc_prev.get(&pid).copied();
            seen.insert(pid, ticks);
            let used = prev.map_or(0, |p| ticks.saturating_sub(p)) as f64 / self.clk;
            let x = groups.entry(g).or_default();
            x.0 += used;
            x.1 += rss * self.page;
            x.2 += 1;
        }
        self.proc_prev = seen;
        let mut out: Vec<(&str, f64, u64, u32)> = groups
            .into_iter()
            .map(|(g, (cpu, mem, n))| (g, 100.0 * cpu / (dt * self.ncpu as f64), mem, n))
            .collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.2.cmp(&a.2)));
        out.into_iter()
            .map(|(g, cpu, mem, n)| json!({ "name": g, "cpu": r1(cpu), "mem": mem, "count": n }))
            .collect()
    }

    fn sample(&mut self) -> Value {
        let dt = self.last.elapsed().as_secs_f64().max(0.5);
        self.last = std::time::Instant::now();
        self.tick += 1;

        let cpu = cpu_times(&read("/proc/stat").unwrap_or_default());
        let (cpu_pct, cores): (Option<f64>, Vec<f64>) = if self.cpu_prev.len() == cpu.len() {
            let all: Vec<f64> = self
                .cpu_prev
                .iter()
                .zip(&cpu)
                .map(|(a, b)| r1(pct(*a, *b)))
                .collect();
            (all.first().copied(), all.into_iter().skip(1).collect())
        } else {
            (None, vec![])
        };
        self.cpu_prev = cpu;
        let load: Vec<f64> = read("/proc/loadavg")
            .unwrap_or_default()
            .split_whitespace()
            .take(3)
            .filter_map(|x| x.parse().ok())
            .collect();
        let freq = read_num("/sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq")
            .map(|k| (k / 1000.0).round());
        let freq_max = read_num("/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq")
            .map(|k| (k / 1000.0).round());
        let temp = read_num("/sys/class/thermal/thermal_zone0/temp").map(|m| r1(m / 1000.0));
        let fan = hwmon("pwmfan").and_then(|p| read_num(p.join("fan1_input")));
        let throttled = self.throttled();
        // tensione in ingresso del Raspberry 5 (dal suo PMIC), ogni minuto
        if self.tick % 12 == 1 {
            self.input_v = vcgencmd(&["pmic_read_adc", "EXT5V_V"]).and_then(|s| {
                s.split('=')
                    .nth(1)?
                    .trim_end_matches('V')
                    .parse::<f64>()
                    .ok()
            });
        }
        let low_volt = hwmon("rpi_volt")
            .and_then(|p| read_num(p.join("in0_lcrit_alarm")))
            .map(|v| v > 0.0);

        let mi = read("/proc/meminfo").unwrap_or_default();
        let total = meminfo(&mi, "MemTotal").unwrap_or(0);
        let avail = meminfo(&mi, "MemAvailable").unwrap_or(0);
        let swap_t = meminfo(&mi, "SwapTotal").unwrap_or(0);
        let swap_f = meminfo(&mi, "SwapFree").unwrap_or(0);

        let mut disks = vec![];
        let mut devs = vec![];
        let mut candidates: Vec<(String, PathBuf)> = vec![("Sistema".into(), "/".into())];
        if let Some(d) = &self.data_dir {
            candidates.push(("Dati di Navigate".into(), d.clone()));
        }
        candidates.push(("Partizione dati".into(), "/data".into()));
        for (label, p) in candidates {
            if let Some((t, f, dev)) = disk(&p)
                && t > 0
                && !devs.contains(&dev)
            {
                devs.push(dev);
                disks.push(json!({ "label": label, "path": p, "total": t, "free": f }));
            }
        }

        let procs = self.procs(dt);
        let uptime = read("/proc/uptime")
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .map(|s| s as u64);

        // Hailo: scheda vista dal sistema, driver, servizio di riconoscimento
        let vision = crate::camvision::vision_report();
        let hailo = json!({
            "device": Path::new("/dev/hailo0").exists(),
            "driver": read("/sys/module/hailo_pci/version"),
            "service": vision.as_ref().map(|(age, v)| json!({
                "ageS": age, "hailo": v["hailo"], "model": v["model"], "error": v["error"],
                "cameras": v["cameras"], "temp": v["temp"], "fps": v["fps"],
            })),
        });

        json!({
            "ts": now_ms(),
            "model": read("/proc/device-tree/model").map(|m| m.trim_end_matches('\0').to_string()),
            "kernel": read("/proc/sys/kernel/osrelease"),
            "version": env!("CARGO_PKG_VERSION"),
            "uptimeS": uptime,
            "cpu": { "pct": cpu_pct, "cores": cores, "load": load, "mhz": freq, "mhzMax": freq_max, "n": self.ncpu },
            "temp": temp,
            "fanRpm": fan,
            "power": {
                "throttled": throttled.map(throttle_bits),
                "inputV": self.input_v,
                "lowVoltage": low_volt,
            },
            "mem": { "total": total, "avail": avail, "swapTotal": swap_t, "swapUsed": swap_t.saturating_sub(swap_f) },
            "disks": disks,
            "procs": procs,
            "hailo": hailo,
        })
    }
}

fn r1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Il giudizio in parole semplici: "good", "warn" o "bad" e i motivi.
pub fn verdict(now: &Value, history: &VecDeque<Value>) -> Value {
    let mut level = 0;
    let mut why: Vec<String> = vec![];
    let mut add = |l: i32, t: String| {
        level = level.max(l);
        why.push(t);
    };
    let th = &now["power"]["throttled"];
    if th["underVoltage"] == true || now["power"]["lowVoltage"] == true {
        add(
            2,
            "Alimentazione insufficiente adesso: serve un alimentatore da 5 V 5 A e un cavo corto"
                .into(),
        );
    } else if th["underVoltageSeen"] == true {
        add(
            1,
            "Da quando è acceso l'alimentazione è scesa sotto il minimo almeno una volta".into(),
        );
    }
    if th["throttled"] == true || th["capped"] == true {
        add(
            2,
            "Il Raspberry si sta rallentando da solo (troppo caldo o poca corrente)".into(),
        );
    } else if th["throttledSeen"] == true || th["softTempSeen"] == true {
        add(
            1,
            "Da quando è acceso si è rallentato almeno una volta per il caldo".into(),
        );
    }
    if let Some(t) = now["temp"].as_f64() {
        if t >= TEMP_BAD {
            add(
                2,
                format!("Processore a {t:.0} °C: troppo caldo, serve più aria o una ventola"),
            );
        } else if t >= TEMP_WARN {
            add(1, format!("Processore a {t:.0} °C: caldo"));
        }
    }
    // processore: media degli ultimi 5 minuti, così un picco non spaventa
    let recent: Vec<f64> = history
        .iter()
        .rev()
        .take(5)
        .filter_map(|p| p["cpu"].as_f64())
        .collect();
    let cpu5 = if recent.is_empty() {
        now["cpu"]["pct"].as_f64()
    } else {
        Some(recent.iter().sum::<f64>() / recent.len() as f64)
    };
    if let Some(c) = cpu5 {
        if c >= 85.0 {
            add(
                2,
                format!("Processore quasi sempre pieno ({c:.0} % negli ultimi minuti)"),
            );
        } else if c >= 60.0 {
            add(
                1,
                format!("Processore molto occupato ({c:.0} % negli ultimi minuti)"),
            );
        }
    }
    let total = now["mem"]["total"].as_f64().unwrap_or(0.0);
    let avail = now["mem"]["avail"].as_f64().unwrap_or(0.0);
    if total > 0.0 {
        let free = 100.0 * avail / total;
        if free < 10.0 {
            add(2, format!("Memoria quasi finita (libera {free:.0} %)"));
        } else if free < 25.0 {
            add(1, format!("Memoria in uso alta (libera {free:.0} %)"));
        }
    }
    for d in now["disks"].as_array().into_iter().flatten() {
        let (t, f) = (
            d["total"].as_f64().unwrap_or(0.0),
            d["free"].as_f64().unwrap_or(0.0),
        );
        if t > 0.0 && f / t < 0.05 {
            add(
                2,
                format!(
                    "{}: disco quasi pieno",
                    d["label"].as_str().unwrap_or("Disco")
                ),
            );
        } else if t > 0.0 && f / t < 0.15 {
            add(
                1,
                format!(
                    "{}: poco spazio libero",
                    d["label"].as_str().unwrap_or("Disco")
                ),
            );
        }
    }
    let svc = &now["hailo"]["service"];
    if let Some(e) = svc["error"].as_str().filter(|e| !e.is_empty()) {
        add(
            1,
            if hailo_needs_reboot(e) {
                "Hailo bloccato: il riconoscimento è fermo, si sblocca riavviando il Raspberry"
                    .into()
            } else {
                format!("Riconoscimento fermo: {e}")
            },
        );
    }
    if why.is_empty() {
        why.push(
            "Il Raspberry ha margine: niente caldo, niente rallentamenti, memoria e dischi a posto"
                .into(),
        );
    }
    let lv = ["good", "warn", "bad"][level as usize];
    json!({ "level": lv, "why": why, "cpu5": cpu5.map(r1) })
}

/// L'errore che si è visto con il driver Hailo del kernel 6.18: non si riprende da solo.
pub fn hailo_needs_reboot(e: &str) -> bool {
    let e = e.to_lowercase();
    e.contains("disconnect") || e.contains("ioctl") || e.contains("hailo_driver")
}

/// Fatti da segnare fra un campione e l'altro.
fn events_between(prev: &Value, now: &Value) -> Vec<(&'static str, String)> {
    let mut out = vec![];
    let flag = |v: &Value, k: &str| v["power"]["throttled"][k] == true;
    let first = prev.is_null();
    if flag(now, "underVoltage") && (first || !flag(prev, "underVoltage")) {
        out.push((
            "bad",
            "Alimentazione insufficiente (sotto 4,6 V circa)".to_string(),
        ));
    }
    if flag(now, "throttled") && (first || !flag(prev, "throttled")) {
        out.push(("bad", "Il Raspberry si è rallentato da solo".to_string()));
    }
    if first && !flag(now, "underVoltage") && flag(now, "underVoltageSeen") {
        out.push((
            "warn",
            "Prima di adesso: alimentazione insufficiente almeno una volta".into(),
        ));
    }
    let t = now["temp"].as_f64().unwrap_or(0.0);
    let tp = prev["temp"].as_f64().unwrap_or(0.0);
    if t >= TEMP_BAD && tp < TEMP_BAD {
        out.push(("bad", format!("Processore a {t:.0} °C")));
    }
    let e = now["hailo"]["service"]["error"].as_str().unwrap_or("");
    let ep = prev["hailo"]["service"]["error"].as_str().unwrap_or("");
    if !e.is_empty() && e != ep {
        out.push((
            "warn",
            if e.starts_with("Hailo") {
                e.to_string()
            } else {
                format!("Hailo: {e}")
            },
        ));
    } else if e.is_empty() && !ep.is_empty() && now["hailo"]["service"].is_object() {
        out.push(("good", "Hailo di nuovo a posto".to_string()));
    }
    let avail = now["mem"]["avail"].as_f64().unwrap_or(1.0);
    let total = now["mem"]["total"].as_f64().unwrap_or(1.0).max(1.0);
    let pavail = prev["mem"]["avail"].as_f64().unwrap_or(total);
    if avail / total < 0.1 && pavail / total >= 0.1 {
        out.push(("bad", "Memoria quasi finita".to_string()));
    }
    out
}

fn push_event(s: &mut Sys, level: &str, text: String) {
    s.events
        .push_back(json!({ "t": now_ms(), "level": level, "text": text }));
    while s.events.len() > MAX_EVENTS {
        s.events.pop_front();
    }
}

fn save(s: &Sys) {
    let Some(f) = &s.file else { return };
    let body = json!({ "history": s.history, "events": s.events });
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, body.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, f);
    }
}

pub fn spawn(data_dir: Option<&PathBuf>) {
    let file = data_dir.map(|d| d.join("sistema.json"));
    sys(|s| {
        s.file = file.clone();
        if let Some(v) = file
            .as_ref()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        {
            let cut = now_ms().saturating_sub(HISTORY_MIN as u64 * 60_000);
            s.history = v["history"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| p["t"].as_u64().is_some_and(|t| t >= cut))
                .cloned()
                .collect();
            s.events = v["events"]
                .as_array()
                .into_iter()
                .flatten()
                .cloned()
                .collect();
        }
        push_event(s, "info", "Navigate Core Major avviato".into());
    });
    let data_dir = data_dir.cloned();
    std::thread::Builder::new()
        .name("sysinfo".into())
        .spawn(move || {
            let mut sm = Sampler::new(data_dir);
            let mut minute_of = now_ms() / 60_000;
            let mut saved_min = 0u32;
            loop {
                let now = sm.sample();
                sys(|s| {
                    for (level, text) in events_between(&s.now, &now) {
                        push_event(s, level, text);
                    }
                    let mem_pct = {
                        let t = now["mem"]["total"].as_f64().unwrap_or(0.0);
                        if t > 0.0 {
                            100.0 * (t - now["mem"]["avail"].as_f64().unwrap_or(0.0)) / t
                        } else {
                            0.0
                        }
                    };
                    if let Some(c) = now["cpu"]["pct"].as_f64() {
                        s.minute.push((
                            c,
                            now["temp"].as_f64(),
                            mem_pct,
                            now["hailo"]["service"]["temp"].as_f64(),
                        ));
                    }
                    let m = now_ms() / 60_000;
                    if m != minute_of && !s.minute.is_empty() {
                        let n = s.minute.len() as f64;
                        let maxo = |f: &dyn Fn(&MinuteSample) -> Option<f64>| {
                            s.minute.iter().filter_map(f).reduce(f64::max).map(r1)
                        };
                        let p = json!({
                            "t": minute_of * 60_000,
                            "cpu": r1(s.minute.iter().map(|x| x.0).sum::<f64>() / n),
                            "cpuMax": maxo(&|x| Some(x.0)),
                            "temp": maxo(&|x| x.1),
                            "mem": maxo(&|x| Some(x.2)),
                            "hailoTemp": maxo(&|x| x.3),
                        });
                        s.history.push_back(p);
                        while s.history.len() > HISTORY_MIN {
                            s.history.pop_front();
                        }
                        s.minute.clear();
                        minute_of = m;
                        saved_min += 1;
                        if saved_min >= SAVE_EVERY_MIN {
                            saved_min = 0;
                            save(s);
                        }
                    }
                    s.verdict = verdict(&now, &s.history);
                    s.now = now;
                });
                std::thread::sleep(SAMPLE);
            }
        })
        .expect("thread sysinfo");
}

async fn status() -> Json<Value> {
    Json(sys(
        |s| json!({ "now": s.now, "verdict": s.verdict, "history": s.history, "events": s.events }),
    ))
}

pub fn router() -> Router {
    Router::new().route("/api/v1/system/status", get(status))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_and_mem() {
        let a = cpu_times("cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\n");
        let b = cpu_times("cpu  200 0 200 1000 0 0 0 0 0 0\ncpu0 100 0 100 500 0 0 0 0\n");
        assert_eq!(a.len(), 2);
        assert!((pct(a[0], b[0]) - 50.0).abs() < 1e-9);
        let mi = "MemTotal:        8000000 kB\nMemFree:  100 kB\nMemAvailable:    6000000 kB\n";
        assert_eq!(meminfo(mi, "MemAvailable"), Some(6_000_000 * 1024));
        assert_eq!(meminfo(mi, "Mem"), None);
    }

    #[test]
    fn throttling() {
        assert_eq!(parse_hex("throttled=0x50005"), Some(0x50005));
        assert_eq!(parse_hex("50000\n"), Some(0x50000));
        let t = throttle_bits(0x50005);
        assert_eq!(t["underVoltage"], json!(true));
        assert_eq!(t["throttled"], json!(true));
        assert_eq!(t["capped"], json!(false));
        assert_eq!(t["underVoltageSeen"], json!(true));
    }

    #[test]
    fn process_stat() {
        let s = "1234 (python3 -m x) S 1 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 3 0 100 123456789 4000 18446744073709551615";
        let (name, ticks, rss) = proc_stat(s).unwrap();
        assert_eq!((name.as_str(), ticks, rss), ("python3 -m x", 300, 4000));
        assert_eq!(
            group_of(
                "python3",
                "/usr/bin/python3 /opt/navigate-core/vision/navigate_vision.py",
                false
            ),
            "Riconoscimento (Hailo)"
        );
        assert_eq!(group_of("chromium", "", false), "Schermo (Chromium)");
        assert_eq!(group_of("navigate-core", "", true), "Navigate Core Major");
    }

    #[test]
    fn verdict_words() {
        let ok = json!({ "temp": 55.0, "cpu": { "pct": 20.0 }, "mem": { "total": 8e9, "avail": 6e9 },
            "power": { "throttled": throttle_bits(0) }, "disks": [], "hailo": {} });
        assert_eq!(verdict(&ok, &VecDeque::new())["level"], json!("good"));
        let mut bad = ok.clone();
        bad["power"]["throttled"] = throttle_bits(0x1);
        let v = verdict(&bad, &VecDeque::new());
        assert_eq!(v["level"], json!("bad"));
        assert!(v["why"][0].as_str().unwrap().contains("Alimentazione"));
        let mut h = ok.clone();
        h["hailo"] = json!({ "service": { "error": "Hailo: Device disconnected" } });
        let v = verdict(&h, &VecDeque::new());
        assert_eq!(v["level"], json!("warn"));
        assert!(v["why"][0].as_str().unwrap().contains("riavviando"));
        let ev = events_between(&ok, &h);
        assert_eq!(ev.len(), 1);
    }
}
