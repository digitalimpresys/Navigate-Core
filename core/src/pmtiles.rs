//! Lettura di un file PMTiles v3 (un archivio di tasselli in un unico file, come quelli di
//! Protomaps): intestazione, directory (anche a foglie) e dati di un tassello z/x/y.
//! Specifica: github.com/protomaps/PMTiles/blob/main/spec/v3/spec.md

use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct Header {
    pub root_offset: u64,
    pub root_length: u64,
    pub leaf_offset: u64,
    pub data_offset: u64,
    /// 1 nessuna, 2 gzip, 3 brotli, 4 zstd
    pub internal_compression: u8,
    pub tile_compression: u8,
    /// 1 vettoriale (MVT), 2 png, 3 jpeg, 4 webp
    pub tile_type: u8,
    pub min_zoom: u8,
    pub max_zoom: u8,
    /// gradi: ovest, sud, est, nord
    pub bounds: [f64; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    tile_id: u64,
    offset: u64,
    length: u32,
    run_length: u32,
}

type Dir = std::sync::Arc<Vec<Entry>>;
/// Archivio aperto, con dimensione e data del file per accorgersi se cambia.
type Opened = (
    PathBuf,
    (u64, std::time::SystemTime),
    std::sync::Arc<Archive>,
);

pub struct Archive {
    file: File,
    pub header: Header,
    root: Vec<Entry>,
    leaves: Mutex<HashMap<(u64, u64), Dir>>,
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

fn i32_at(b: &[u8], i: usize) -> i32 {
    i32::from_le_bytes(b[i..i + 4].try_into().unwrap())
}

pub fn parse_header(b: &[u8]) -> Result<Header, String> {
    if b.len() < 127 || &b[0..7] != b"PMTiles" {
        return Err("non è un file PMTiles".into());
    }
    if b[7] != 3 {
        return Err(format!(
            "PMTiles versione {} non gestita (serve la 3)",
            b[7]
        ));
    }
    Ok(Header {
        root_offset: u64_at(b, 8),
        root_length: u64_at(b, 16),
        leaf_offset: u64_at(b, 40),
        data_offset: u64_at(b, 56),
        internal_compression: b[97],
        tile_compression: b[98],
        tile_type: b[99],
        min_zoom: b[100],
        max_zoom: b[101],
        bounds: [
            i32_at(b, 102) as f64 / 1e7,
            i32_at(b, 106) as f64 / 1e7,
            i32_at(b, 110) as f64 / 1e7,
            i32_at(b, 114) as f64 / 1e7,
        ],
    })
}

fn varint(b: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut v = 0u64;
    let mut shift = 0;
    loop {
        let byte = *b.get(*pos).ok_or("directory troncata")?;
        *pos += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(v);
        }
        shift += 7;
        if shift > 63 {
            return Err("varint troppo lungo".into());
        }
    }
}

fn decompress(data: Vec<u8>, compression: u8) -> Result<Vec<u8>, String> {
    match compression {
        0 | 1 => Ok(data),
        2 => {
            let mut out = Vec::new();
            flate2::read::GzDecoder::new(&data[..])
                .read_to_end(&mut out)
                .map_err(|e| format!("gzip: {e}"))?;
            Ok(out)
        }
        c => Err(format!("compressione {c} delle directory non gestita")),
    }
}

fn parse_directory(b: &[u8]) -> Result<Vec<Entry>, String> {
    let mut pos = 0;
    let n = varint(b, &mut pos)? as usize;
    if n > 10_000_000 {
        return Err("directory troppo grande".into());
    }
    let mut e = vec![
        Entry {
            tile_id: 0,
            offset: 0,
            length: 0,
            run_length: 0
        };
        n
    ];
    let mut last = 0u64;
    for x in e.iter_mut() {
        last += varint(b, &mut pos)?;
        x.tile_id = last;
    }
    for x in e.iter_mut() {
        x.run_length = varint(b, &mut pos)? as u32;
    }
    for x in e.iter_mut() {
        x.length = varint(b, &mut pos)? as u32;
    }
    for i in 0..n {
        let v = varint(b, &mut pos)?;
        e[i].offset = if v == 0 && i > 0 {
            e[i - 1].offset + e[i - 1].length as u64
        } else {
            v.wrapping_sub(1)
        };
    }
    Ok(e)
}

/// Numero del tassello nella curva di Hilbert, come nella specifica.
pub fn tile_id(z: u8, x: u32, y: u32) -> u64 {
    let mut acc: u64 = ((1u64 << (z as u32 * 2)) - 1) / 3;
    if z == 0 {
        return 0;
    }
    let (mut x, mut y) = (x, y);
    let mut s: u32 = 1 << (z - 1);
    while s > 0 {
        let rx = s & x;
        let ry = s & y;
        acc += ((3 * rx as u64) ^ ry as u64) * s as u64;
        if ry == 0 {
            if rx != 0 {
                x = s.wrapping_sub(1).wrapping_sub(x);
                y = s.wrapping_sub(1).wrapping_sub(y);
            }
            std::mem::swap(&mut x, &mut y);
        }
        s >>= 1;
    }
    acc
}

fn find(entries: &[Entry], id: u64) -> Option<Entry> {
    // l'ultima voce con tile_id <= id
    let i = entries.partition_point(|e| e.tile_id <= id);
    let e = *entries.get(i.checked_sub(1)?)?;
    if e.run_length == 0 || id - e.tile_id < e.run_length as u64 {
        Some(e)
    } else {
        None
    }
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        let mut head = [0u8; 127];
        file.read_exact_at(&mut head, 0)
            .map_err(|e| format!("lettura: {e}"))?;
        let header = parse_header(&head)?;
        if header.root_length > 16 * 1024 * 1024 {
            return Err("directory principale troppo grande".into());
        }
        let mut raw = vec![0u8; header.root_length as usize];
        file.read_exact_at(&mut raw, header.root_offset)
            .map_err(|e| format!("lettura: {e}"))?;
        let root = parse_directory(&decompress(raw, header.internal_compression)?)?;
        Ok(Archive {
            file,
            header,
            root,
            leaves: Mutex::new(HashMap::new()),
        })
    }

    fn leaf(&self, offset: u64, length: u32) -> Result<std::sync::Arc<Vec<Entry>>, String> {
        let key = (offset, length as u64);
        if let Some(l) = self.leaves.lock().unwrap().get(&key) {
            return Ok(l.clone());
        }
        let mut raw = vec![0u8; length as usize];
        self.file
            .read_exact_at(&mut raw, self.header.leaf_offset + offset)
            .map_err(|e| format!("lettura: {e}"))?;
        let dir = std::sync::Arc::new(parse_directory(&decompress(
            raw,
            self.header.internal_compression,
        )?)?);
        let mut l = self.leaves.lock().unwrap();
        if l.len() > 256 {
            l.clear();
        }
        l.insert(key, dir.clone());
        Ok(dir)
    }

    /// I byte del tassello così come stanno nel file (compressi come dice `tile_compression`).
    pub fn tile(&self, z: u8, x: u32, y: u32) -> Result<Option<Vec<u8>>, String> {
        if z < self.header.min_zoom || z > self.header.max_zoom || x >= 1 << z || y >= 1 << z {
            return Ok(None);
        }
        let id = tile_id(z, x, y);
        let mut dir: std::sync::Arc<Vec<Entry>> = std::sync::Arc::new(self.root.clone());
        for _ in 0..4 {
            let Some(e) = find(&dir, id) else {
                return Ok(None);
            };
            if e.run_length > 0 {
                if e.length as usize > 32 * 1024 * 1024 {
                    return Err("tassello troppo grande".into());
                }
                let mut buf = vec![0u8; e.length as usize];
                self.file
                    .read_exact_at(&mut buf, self.header.data_offset + e.offset)
                    .map_err(|e| format!("lettura: {e}"))?;
                return Ok(Some(buf));
            }
            dir = self.leaf(e.offset, e.length)?;
        }
        Ok(None)
    }
}

/// L'archivio aperto, riaperto se cambia il percorso o il file (dimensione o data).
static OPEN: Mutex<Option<Opened>> = Mutex::new(None);

pub fn get(path: &Path) -> Result<std::sync::Arc<Archive>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let stamp = (meta.len(), meta.modified().unwrap_or(std::time::UNIX_EPOCH));
    let mut g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((p, s, a)) = g.as_ref()
        && p == path
        && *s == stamp
    {
        return Ok(a.clone());
    }
    let a = std::sync::Arc::new(Archive::open(path)?);
    *g = Some((path.to_path_buf(), stamp, a.clone()));
    Ok(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hilbert_ids() {
        assert_eq!(tile_id(0, 0, 0), 0);
        assert_eq!(tile_id(1, 0, 0), 1);
        assert_eq!(tile_id(1, 0, 1), 2);
        assert_eq!(tile_id(1, 1, 1), 3);
        assert_eq!(tile_id(1, 1, 0), 4);
        assert_eq!(tile_id(2, 0, 0), 5);
        // dalla specifica: 12/3423/1763 -> 19078479
        assert_eq!(tile_id(12, 3423, 1763), 19078479);
    }

    fn put_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }

    /// Un piccolo archivio fatto qui: tre tasselli, il secondo ripetuto due volte (run_length 2).
    #[test]
    fn read_small_archive() {
        let tiles: Vec<(u64, &[u8], u32)> =
            vec![(0, b"zero", 1), (1, b"uno", 2), (5, b"cinque", 1)];
        let mut dir = Vec::new();
        put_varint(&mut dir, tiles.len() as u64);
        let mut last = 0;
        for (id, _, _) in &tiles {
            put_varint(&mut dir, id - last);
            last = *id;
        }
        for (_, _, r) in &tiles {
            put_varint(&mut dir, *r as u64);
        }
        for (_, d, _) in &tiles {
            put_varint(&mut dir, d.len() as u64);
        }
        for i in 0..tiles.len() {
            // offset consecutivi: 0 dopo il primo
            put_varint(&mut dir, if i == 0 { 1 } else { 0 });
        }
        let data: Vec<u8> = tiles.iter().flat_map(|t| t.1.iter().copied()).collect();
        let mut h = vec![0u8; 127];
        h[0..7].copy_from_slice(b"PMTiles");
        h[7] = 3;
        h[8..16].copy_from_slice(&127u64.to_le_bytes());
        h[16..24].copy_from_slice(&(dir.len() as u64).to_le_bytes());
        let data_off = 127 + dir.len() as u64;
        h[56..64].copy_from_slice(&data_off.to_le_bytes());
        h[97] = 1;
        h[98] = 1;
        h[99] = 1;
        h[100] = 0;
        h[101] = 2;
        let mut file = h;
        file.extend_from_slice(&dir);
        file.extend_from_slice(&data);
        let p = std::env::temp_dir().join(format!("nc-pm-{}.pmtiles", std::process::id()));
        std::fs::write(&p, &file).unwrap();
        let a = Archive::open(&p).unwrap();
        assert_eq!(a.tile(0, 0, 0).unwrap().as_deref(), Some(&b"zero"[..]));
        assert_eq!(a.tile(1, 0, 0).unwrap().as_deref(), Some(&b"uno"[..]));
        assert_eq!(a.tile(1, 0, 1).unwrap().as_deref(), Some(&b"uno"[..])); // id 2 nel run
        assert_eq!(a.tile(1, 1, 1).unwrap(), None); // id 3
        assert_eq!(a.tile(2, 0, 0).unwrap().as_deref(), Some(&b"cinque"[..]));
        let _ = std::fs::remove_file(p);
    }
}
