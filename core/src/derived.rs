//! Valori calcolati dal core, identici su tutti gli schermi.

use crate::bus::View;
use crate::nmea0183::{norm, signed};
use serde_json::{Value, json};

#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// Offset del trasduttore in metri: + verso la superficie, - verso la chiglia.
    /// Usato quando l'ecoscandaglio non lo invia (frase DBT).
    pub depth_offset: f64,
}

pub fn compute(changed: &[&str], v: &View, s: &Settings) -> Vec<(&'static str, Value)> {
    let mut out = Vec::new();
    let has = |p: &str| changed.contains(&p);

    // Prua vera da prua magnetica + declinazione (solo se nessun sensore la dà già).
    if has("nav.headingMagnetic")
        && !v.is_from_sensor("nav.heading")
        && let (Some(m), Some(var)) = (v.num("nav.headingMagnetic"), v.num("nav.magneticVariation"))
    {
        out.push(("nav.heading", json!(norm(m + var))));
    }

    // Profondità sotto la superficie (o la chiglia) dal valore sotto il trasduttore.
    if has("nav.depthBelowTransducer")
        && let Some(d) = v.num("nav.depthBelowTransducer")
    {
        let off = v.num("nav.depthTransducerOffset").unwrap_or(s.depth_offset);
        out.push(("nav.depth", json!(d + off)));
    }

    // Vento reale da apparente: si toglie il "vento" generato dal moto della barca.
    if has("wind.awa") || has("wind.aws") {
        let speed = v.num("nav.stw").or_else(|| v.num("nav.sog"));
        if let (Some(awa), Some(aws), Some(bs)) = (v.num("wind.awa"), v.num("wind.aws"), speed) {
            // vettore "da dove viene" in assi barca (x = prua, y = dritta)
            let x = aws * awa.cos() - bs;
            let y = aws * awa.sin();
            let tws = x.hypot(y);
            let twa = if tws < 0.05 { 0.0 } else { y.atan2(x) };
            out.push(("wind.tws", json!(tws)));
            out.push(("wind.twa", json!(signed(twa))));
            let heading = v.num("nav.heading").or_else(|| out_heading(&out));
            if let Some(h) = heading {
                out.push(("wind.twd", json!(norm(h + twa))));
            }
        }
    }

    // Prestazioni sulla polare: velocità obiettivo, VMG, percentuale (solo se c'è una polare).
    if (has("wind.twa") || has("wind.tws") || has("nav.stw") || out_has(&out, "wind.tws"))
        && let Some(c) = crate::polar::current()
    {
        let get = |p: &str| out_num(&out, p).or_else(|| v.num(p));
        if let (Some(twa), Some(tws)) = (get("wind.twa"), get("wind.tws")) {
            let stw = v.num("nav.stw").or_else(|| v.num("nav.sog"));
            out.extend(crate::polar::perf(&c.polar, twa, tws, stw));
        }
    }

    // ETA al prossimo waypoint con la velocità attuale.
    if has("route.dtw")
        && let (Some(dtw), Some(sog)) = (v.num("route.dtw"), v.num("nav.sog"))
        && sog > 0.25
    {
        out.push(("route.eta", json!(v.now() + (dtw / sog * 1000.0) as u64)));
    }
    out
}

fn out_has(out: &[(&'static str, Value)], p: &str) -> bool {
    out.iter().any(|(k, _)| *k == p)
}

fn out_num(out: &[(&'static str, Value)], p: &str) -> Option<f64> {
    out.iter()
        .find(|(k, _)| *k == p)
        .and_then(|(_, v)| v.as_f64())
}

fn out_heading(out: &[(&'static str, Value)]) -> Option<f64> {
    out.iter()
        .find(|(p, _)| *p == "nav.heading")
        .and_then(|(_, v)| v.as_f64())
}

#[cfg(test)]
mod tests {
    use crate::bus::{Bus, Source};
    use serde_json::json;
    use std::f64::consts::PI;

    #[test]
    fn true_wind_from_apparent() {
        let bus = Bus::new(Default::default());
        let s = Source::new("i", 1);
        // Barca a 5 m/s prua nord, vento reale 10 m/s al traverso da dritta (twa 90°).
        // Apparente: da (5 avanti + 0, 10 dritta) -> aws = sqrt(125), awa = atan2(10, 5)
        bus.publish(&s, [("nav.stw", json!(5.0)), ("nav.heading", json!(0.0))]);
        let awa = (10.0f64).atan2(15.0 - 10.0);
        let aws = (125.0f64).sqrt();
        bus.publish(&s, [("wind.awa", json!(awa)), ("wind.aws", json!(aws))]);
        let snap = bus.snapshot(|_| true);
        assert!((snap["wind.tws"].as_f64().unwrap() - 10.0).abs() < 1e-9);
        assert!((snap["wind.twa"].as_f64().unwrap() - PI / 2.0).abs() < 1e-9);
        assert!((snap["wind.twd"].as_f64().unwrap() - PI / 2.0).abs() < 1e-9);
    }

    #[test]
    fn depth_and_heading() {
        let bus = Bus::new(crate::derived::Settings { depth_offset: 0.5 });
        let s = Source::new("i", 1);
        bus.publish(&s, [("nav.depthBelowTransducer", json!(10.0))]);
        assert_eq!(bus.snapshot(|_| true)["nav.depth"], json!(10.5));
        bus.publish(
            &s,
            [
                ("nav.magneticVariation", json!(0.1)),
                ("nav.headingMagnetic", json!(1.0)),
            ],
        );
        assert!((bus.snapshot(|_| true)["nav.heading"].as_f64().unwrap() - 1.1).abs() < 1e-12);
    }
}
