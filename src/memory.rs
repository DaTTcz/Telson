//! Kolik paměti (RAM) zabírají procesy Telsonu – pro informace v popisku tabu.
//!
//! Na Linuxu čteme `/proc`: hlavní proces (rozhraní + Servo výchozího profilu),
//! procesy se Servem ostatních profilů a procesy CEF (Blink) – všechno potomci
//! hlavního procesu. Měří se RSS (skutečně obsazená paměť). Taby téhož profilu
//! v Servu sdílí jeden proces a všechny taby Blinku sdílí procesy CEF, takže paměť
//! jednoho tabu zvlášť zjistit nejde – ukazujeme paměť procesu, ve kterém tab běží.

use std::collections::HashMap;

#[derive(Default, Clone)]
pub struct MemoryInfo {
    /// Hlavní proces Telsonu (bajty).
    pub main: u64,
    /// Proces se Servem podle PID (bajty, i s jeho potomky).
    pub servo_hosts: HashMap<u32, u64>,
    /// Všechny procesy CEF dohromady (bajty) a jejich počet.
    pub cef: u64,
    pub cef_processes: usize,
    /// Proporcionální paměť (PSS) procesů se stránkami Blinku podle PID – sdílená
    /// paměť je rozdělená mezi procesy, které ji používají.
    pub renderers: HashMap<u32, u64>,
}

/// PSS procesu (bajty) z `/proc/<pid>/smaps_rollup`.
#[cfg(target_os = "linux")]
fn pss(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    text.lines().find_map(|line| {
        let value = line.strip_prefix("Pss:")?;
        let kb: u64 = value.trim().trim_end_matches("kB").trim().parse().ok()?;
        Some(kb * 1024)
    })
}

/// Lidsky čitelná velikost (MB / GB).
pub fn format_bytes(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

#[cfg(target_os = "linux")]
fn rss_and_parent(pid: u32) -> Option<(u64, u32)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut rss = 0;
    let mut parent = 0;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            let kb: u64 = value.trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
            rss = kb * 1024;
        } else if let Some(value) = line.strip_prefix("PPid:") {
            parent = value.trim().parse().unwrap_or(0);
        }
    }
    Some((rss, parent))
}

/// Změří paměť. `servo_pids` = PID procesů se Servem (ostatní potomci jsou CEF),
/// `renderer_pids` = procesy se stránkami Blinku, u kterých chceme PSS.
#[cfg(target_os = "linux")]
pub fn sample(servo_pids: &[u32], renderer_pids: &[u32]) -> MemoryInfo {
    let me = std::process::id();
    // Všechny procesy: PID → (RSS, rodič).
    let mut processes: HashMap<u32, (u64, u32)> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if let Some(info) = rss_and_parent(pid) {
                processes.insert(pid, info);
            }
        }
    }
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for (&pid, &(_, parent)) in &processes {
        children.entry(parent).or_default().push(pid);
    }
    // Součet RSS procesu a všech jeho potomků.
    fn subtree(pid: u32, processes: &HashMap<u32, (u64, u32)>, children: &HashMap<u32, Vec<u32>>) -> (u64, usize) {
        let mut total = processes.get(&pid).map(|p| p.0).unwrap_or(0);
        let mut count = 1;
        for &child in children.get(&pid).map(Vec::as_slice).unwrap_or(&[]) {
            let (bytes, n) = subtree(child, processes, children);
            total += bytes;
            count += n;
        }
        (total, count)
    }

    let mut info = MemoryInfo {
        main: processes.get(&me).map(|p| p.0).unwrap_or(0),
        ..Default::default()
    };
    for &child in children.get(&me).map(Vec::as_slice).unwrap_or(&[]) {
        let (bytes, count) = subtree(child, &processes, &children);
        if servo_pids.contains(&child) {
            info.servo_hosts.insert(child, bytes);
        } else {
            info.cef += bytes;
            info.cef_processes += count;
        }
    }
    for &pid in renderer_pids {
        if let Some(bytes) = pss(pid) {
            info.renderers.insert(pid, bytes);
        }
    }
    info
}

#[cfg(not(target_os = "linux"))]
pub fn sample(_servo_pids: &[u32], _renderer_pids: &[u32]) -> MemoryInfo {
    MemoryInfo::default()
}
