//! Hesla (krok89, část 1): šifrovaný trezor s hlavním heslem, správa v Nastavení › Hesla,
//! generátor, import a export CSV. Zadání a rozhodnutí: `claude/HESLA.md`.
//!
//! - **Jedno hlavní heslo pro celý Telson**, hesla **po profilech**: každý profil má vlastní
//!   soubor `hesla/<id profilu>.trezor` s vlastní solí. Kontrolní soubor `hesla/hlavni.trezor`
//!   (šifrovaný známý text) ověřuje hlavní heslo.
//! - Klíč: Argon2id (64 MiB, t = 3, p = 1) z hlavního hesla a soli souboru → XChaCha20-Poly1305.
//!   Hlavička souboru je zároveň přidružená data (AAD) – změna hlavičky = soubor nejde otevřít.
//! - Dočasné profily: hesla jen v paměti, na disk nikdy.
//! - Trezor se odemkne jednou (klíče v paměti), zamkne se po nastavené době nečinnosti
//!   (Nastavení › Hesla) a vždy při zavření Telsonu (`lock()`). Klíče a hesla se mažou `zeroize`.
//! - Smazání je hned natrvalo – v trezoru zůstane jen „náhrobek“ (ID + čas) kvůli synchronizaci.
//! - Ukázat nebo zkopírovat heslo ve správě chce vždy znovu hlavní heslo.
//!
//! Stav trezoru je globální (`STATE`), protože ho později použije i stránka (vyplňování,
//! nabídka uložení – část 2). Stav stránky nastavení žije jen ve vlákně rozhraní (`PAGE`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::chrome::SmallIcon;
use crate::i18n::t;
use crate::profiles::Profiles;
use crate::settings::Settings;

// ---------------------------------------------------------------------------------------------
// Soubor trezoru
// ---------------------------------------------------------------------------------------------

const MAGIC: &[u8; 8] = b"TLSNVLT1";
const FORMAT: u8 = 1;
/// Magie (8) + verze (1) + parametry Argon2 (3 × 4) + sůl (16) + nonce (24).
const HEADER_LEN: usize = 8 + 1 + 12 + 16 + 24;
/// Obsah kontrolního souboru `hlavni.trezor`.
const CHECK_TEXT: &[u8] = b"Telson - kontrola hlavniho hesla v1";

/// Parametry Argon2id (paměť v KiB, počet průchodů, vlákna).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Kdf {
    m: u32,
    t: u32,
    p: u32,
}

const KDF: Kdf = Kdf { m: 64 * 1024, t: 3, p: 1 };

type Key = Zeroizing<[u8; 32]>;

fn dir() -> PathBuf {
    crate::profiles::data_dir().join("hesla")
}

fn master_path() -> PathBuf {
    dir().join("hlavni.trezor")
}

fn vault_path(profile: u64) -> PathBuf {
    dir().join(format!("{profile}.trezor"))
}

fn backup_path(path: &Path) -> PathBuf {
    path.with_extension("trezor.bak")
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("systémový generátor náhodných čísel");
    bytes
}

fn derive_key(password: &str, salt: &[u8; 16], kdf: Kdf) -> Result<Key, String> {
    let params = Params::new(kdf.m, kdf.t, kdf.p, Some(32)).map_err(|e| e.to_string())?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(password.as_bytes(), salt, &mut key[..])
        .map_err(|e| e.to_string())?;
    Ok(key)
}

fn header(salt: &[u8; 16], kdf: Kdf, nonce: &[u8; 24]) -> Vec<u8> {
    let mut head = Vec::with_capacity(HEADER_LEN);
    head.extend_from_slice(MAGIC);
    head.push(FORMAT);
    head.extend_from_slice(&kdf.m.to_le_bytes());
    head.extend_from_slice(&kdf.t.to_le_bytes());
    head.extend_from_slice(&kdf.p.to_le_bytes());
    head.extend_from_slice(salt);
    head.extend_from_slice(nonce);
    head
}

/// Sůl a parametry z hlavičky souboru (bez dešifrování).
fn parse_header(bytes: &[u8]) -> Option<([u8; 16], Kdf, [u8; 24])> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != MAGIC || bytes[8] != FORMAT {
        return None;
    }
    let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let kdf = Kdf { m: u32_at(9), t: u32_at(13), p: u32_at(17) };
    // Nesmyslné parametry (poškozený soubor) by mohly zabrat obří paměť.
    if kdf.m > 4 * 1024 * 1024 || kdf.t > 64 || kdf.p == 0 || kdf.p > 16 {
        return None;
    }
    let salt: [u8; 16] = bytes[21..37].try_into().unwrap();
    let nonce: [u8; 24] = bytes[37..61].try_into().unwrap();
    Some((salt, kdf, nonce))
}

fn seal(key: &Key, salt: &[u8; 16], kdf: Kdf, plain: &[u8]) -> Result<Vec<u8>, String> {
    let nonce: [u8; 24] = random_bytes();
    let mut out = header(salt, kdf, &nonce);
    let cipher = XChaCha20Poly1305::new_from_slice(&key[..]).map_err(|e| e.to_string())?;
    let sealed = cipher
        .encrypt(&XNonce::from(nonce), Payload { msg: plain, aad: &out })
        .map_err(|_| t("Šifrování se nepovedlo.").to_string())?;
    out.extend_from_slice(&sealed);
    Ok(out)
}

/// Dešifruje soubor; `None` = špatný klíč nebo poškozený soubor.
fn open_sealed(key: &Key, bytes: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let (_, _, nonce) = parse_header(bytes)?;
    let cipher = XChaCha20Poly1305::new_from_slice(&key[..]).ok()?;
    cipher
        .decrypt(&XNonce::from(nonce), Payload { msg: &bytes[HEADER_LEN..], aad: &bytes[..HEADER_LEN] })
        .ok()
        .map(Zeroizing::new)
}

/// Zápis přes dočasný soubor; předchozí verze zůstane jako `.trezor.bak`.
fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("trezor.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::File::open(&tmp)?.sync_all()?;
    if path.exists() {
        let _ = std::fs::rename(path, backup_path(path));
    }
    std::fs::rename(&tmp, path)
}

/// Přečte soubor trezoru; když hlavní nejde, zkusí zálohu.
fn read_with_backup(path: &Path, key_for: impl Fn(&[u8]) -> Option<Key>) -> Option<(Zeroizing<Vec<u8>>, Key, [u8; 16], Kdf)> {
    for candidate in [path.to_path_buf(), backup_path(path)] {
        let Ok(bytes) = std::fs::read(&candidate) else { continue };
        let Some((salt, kdf, _)) = parse_header(&bytes) else { continue };
        let Some(key) = key_for(&bytes) else { continue };
        if let Some(plain) = open_sealed(&key, &bytes) {
            return Some((plain, key, salt, kdf));
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// Obsah trezoru
// ---------------------------------------------------------------------------------------------

/// Uložené přihlášení.
#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    /// Stálé ID (náhodné – platí i na jiných počítačích kvůli synchronizaci).
    pub id: u64,
    /// Schéma + host + port, např. `https://example.com`.
    pub origin: String,
    /// Název webu (výchozí = host bez `www.`).
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub created: i64,
    #[serde(default)]
    pub modified: i64,
    /// 0 = zatím nepoužito.
    #[serde(default)]
    pub last_used: i64,
}

impl Drop for Entry {
    fn drop(&mut self) {
        self.password.zeroize();
        self.username.zeroize();
        self.note.zeroize();
    }
}

/// Smazaná položka (jen ID a čas – kvůli synchronizaci).
#[derive(Clone, Serialize, Deserialize)]
struct Tombstone {
    id: u64,
    deleted: i64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct VaultData {
    #[serde(default)]
    entries: Vec<Entry>,
    #[serde(default)]
    deleted: Vec<Tombstone>,
    /// Weby (originy), pro které se nemá nabízet uložení.
    #[serde(default)]
    never: Vec<String>,
}

/// Trezor jednoho (stálého) profilu v paměti.
struct Vault {
    salt: [u8; 16],
    kdf: Kdf,
    key: Key,
    data: VaultData,
}

struct Unlocked {
    /// Hlavní heslo – potřeba pro založení trezoru nového profilu (nová sůl).
    password: Zeroizing<String>,
    vaults: HashMap<u64, Vault>,
}

/// Co právě běží ve vlákně (Argon2 trvá desetiny sekundy).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Job {
    Create,
    Unlock,
    Verify,
    Change,
}

struct State {
    unlocked: Option<Unlocked>,
    /// Dočasné profily – jen v paměti, přežijí zamčení (ne zavření Telsonu).
    temporary: HashMap<u64, VaultData>,
    /// Profily, jejichž soubor nešel otevřít – nikdy ho nepřepisovat.
    broken: HashSet<u64>,
    last_activity: Instant,
    /// Počet špatných pokusů za sebou (rostoucí zpoždění).
    failures: u32,
    job: Option<Job>,
    /// Výsledek posledního vlákna: `Ok(())` / chyba k zobrazení.
    job_result: Option<(Job, Result<(), String>)>,
    clipboard_clear_at: Option<Instant>,
    /// Zvýší se při každém zamčení (stránka pak zapomene ukázaná hesla).
    lock_generation: u64,
    /// Chyba při zápisu na disk (ukáže stránka).
    write_error: Option<String>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    Mutex::new(State {
        unlocked: None,
        temporary: HashMap::new(),
        broken: HashSet::new(),
        last_activity: Instant::now(),
        failures: 0,
        job: None,
        job_result: None,
        clipboard_clear_at: None,
        lock_generation: 0,
        write_error: None,
    })
});

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn new_id(data: &VaultData) -> u64 {
    loop {
        let id = u64::from_le_bytes(random_bytes()) & 0x001f_ffff_ffff_ffff; // bezpečně i v JSON/JS
        if id != 0 && !data.entries.iter().any(|e| e.id == id) && !data.deleted.iter().any(|d| d.id == id) {
            return id;
        }
    }
}

/// Zpoždění před dalším pokusem po `failures` špatných heslech (1, 2, 4… nejvýš 30 s).
fn failure_delay(failures: u32) -> Duration {
    if failures == 0 {
        Duration::ZERO
    } else {
        Duration::from_secs((1u64 << (failures - 1).min(5)).min(30))
    }
}

/// Je nastavené hlavní heslo (existuje kontrolní soubor)?
pub fn has_master() -> bool {
    master_path().exists()
}

pub fn is_unlocked() -> bool {
    state().unlocked.is_some()
}

fn busy() -> Option<Job> {
    state().job
}

/// Zamkne trezor: klíče, hlavní heslo i obsah trezorů stálých profilů zmizí z paměti.
pub fn lock() {
    let mut st = state();
    if st.unlocked.take().is_some() {
        st.lock_generation += 1;
    }
}

/// Smaže trezor odstraněného profilu (soubor i zálohu).
pub fn remove_profile(profile: u64) {
    let mut st = state();
    st.temporary.remove(&profile);
    st.broken.remove(&profile);
    if let Some(unlocked) = &mut st.unlocked {
        unlocked.vaults.remove(&profile);
    }
    let path = vault_path(profile);
    let _ = std::fs::remove_file(backup_path(&path));
    let _ = std::fs::remove_file(path);
}

/// Volá se každý snímek (`redraw`): automatické zamčení a mazání schránky.
pub fn tick(ctx: &egui::Context, settings: &Settings) {
    let mut st = state();
    let now = Instant::now();
    if st.unlocked.is_some() && st.job.is_none() && settings.passwords_lock_minutes > 0 {
        let limit = Duration::from_secs(settings.passwords_lock_minutes as u64 * 60);
        let idle = now.duration_since(st.last_activity);
        if idle >= limit {
            st.unlocked = None;
            st.lock_generation += 1;
        } else {
            ctx.request_repaint_after(limit - idle);
        }
    }
    if let Some(at) = st.clipboard_clear_at {
        if now >= at {
            st.clipboard_clear_at = None;
            ctx.copy_text(String::new());
        } else {
            ctx.request_repaint_after(at - now);
        }
    }
}

/// Spustí práci ve vlákně; výsledek se zapíše do `job_result`.
fn spawn_job(ctx: &egui::Context, job: Job, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
    {
        let mut st = state();
        if st.job.is_some() {
            return;
        }
        st.job = Some(job);
        st.job_result = None;
    }
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name("telson-hesla".into())
        .spawn(move || {
            let result = work();
            let mut st = state();
            st.job = None;
            st.job_result = Some((job, result));
            st.last_activity = Instant::now();
            drop(st);
            ctx.request_repaint();
        })
        .expect("vlákno trezoru");
}

fn take_result(job: Job) -> Option<Result<(), String>> {
    let mut st = state();
    if st.job_result.as_ref().is_some_and(|(j, _)| *j == job) {
        st.job_result.take().map(|(_, r)| r)
    } else {
        None
    }
}

/// Ověří hlavní heslo proti `hlavni.trezor` (Argon2 – volat ve vlákně).
/// Špatné heslo zvýší počet chyb a čeká podle něj.
fn check_master(password: &str) -> Result<(), String> {
    let delay = failure_delay(state().failures);
    std::thread::sleep(delay);
    let bytes = std::fs::read(master_path()).map_err(|e| e.to_string())?;
    let (salt, kdf, _) = parse_header(&bytes).ok_or_else(|| t("Kontrolní soubor hesel je poškozený.").to_string())?;
    let key = derive_key(password, &salt, kdf)?;
    match open_sealed(&key, &bytes) {
        Some(plain) if plain.as_slice() == CHECK_TEXT => {
            state().failures = 0;
            Ok(())
        },
        _ => {
            state().failures += 1;
            Err(t("Hlavní heslo nesedí.").to_string())
        },
    }
}

/// Načte trezory všech stálých profilů ze složky `hesla/` (volat ve vlákně).
fn load_all(password: &str) -> (HashMap<u64, Vault>, HashSet<u64>) {
    let mut vaults = HashMap::new();
    let mut broken = HashSet::new();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return (vaults, broken);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".trezor").and_then(|s| s.parse::<u64>().ok()) else { continue };
        let path = entry.path();
        let loaded = read_with_backup(&path, |bytes| {
            let (salt, kdf, _) = parse_header(bytes)?;
            derive_key(password, &salt, kdf).ok()
        });
        match loaded.and_then(|(plain, key, salt, kdf)| {
            serde_json::from_slice::<VaultData>(&plain).ok().map(|data| Vault { salt, kdf, key, data })
        }) {
            Some(vault) => {
                vaults.insert(id, vault);
            },
            None => {
                eprintln!("Hesla: trezor profilu {id} nejde otevřít – nebude se přepisovat.");
                broken.insert(id);
            },
        }
    }
    (vaults, broken)
}

fn create_master(ctx: &egui::Context, password: Zeroizing<String>) {
    spawn_job(ctx, Job::Create, move || {
        let salt: [u8; 16] = random_bytes();
        let key = derive_key(&password, &salt, KDF)?;
        let bytes = seal(&key, &salt, KDF, CHECK_TEXT)?;
        write_atomic(&master_path(), &bytes).map_err(|e| e.to_string())?;
        let (vaults, broken) = load_all(&password);
        let mut st = state();
        st.broken = broken;
        st.unlocked = Some(Unlocked { password, vaults });
        Ok(())
    });
}

fn unlock(ctx: &egui::Context, password: Zeroizing<String>) {
    spawn_job(ctx, Job::Unlock, move || {
        check_master(&password)?;
        let (vaults, broken) = load_all(&password);
        let mut st = state();
        st.broken = broken;
        st.unlocked = Some(Unlocked { password, vaults });
        Ok(())
    });
}

/// Ověření hlavního hesla před ukázáním / zkopírováním hesla nebo exportem.
fn verify(ctx: &egui::Context, password: Zeroizing<String>) {
    spawn_job(ctx, Job::Verify, move || check_master(&password));
}

/// Změna hlavního hesla: nový kontrolní soubor a přešifrování všech trezorů (nové soli).
fn change_master(ctx: &egui::Context, old: Zeroizing<String>, new: Zeroizing<String>) {
    spawn_job(ctx, Job::Change, move || {
        check_master(&old)?;
        // Obsah všech trezorů (stálé profily) – musí být odemčené.
        let datas: Vec<(u64, VaultData)> = {
            let st = state();
            let unlocked = st.unlocked.as_ref().ok_or_else(|| t("Trezor je zamčený.").to_string())?;
            unlocked.vaults.iter().map(|(id, v)| (*id, v.data.clone())).collect()
        };
        let mut sealed = Vec::new();
        let mut new_vaults = HashMap::new();
        for (id, data) in datas {
            let salt: [u8; 16] = random_bytes();
            let key = derive_key(&new, &salt, KDF)?;
            let json = Zeroizing::new(serde_json::to_vec(&data).map_err(|e| e.to_string())?);
            sealed.push((vault_path(id), seal(&key, &salt, KDF, &json)?));
            new_vaults.insert(id, Vault { salt, kdf: KDF, key, data });
        }
        let salt: [u8; 16] = random_bytes();
        let key = derive_key(&new, &salt, KDF)?;
        let check = seal(&key, &salt, KDF, CHECK_TEXT)?;
        for (path, bytes) in &sealed {
            write_atomic(path, bytes).map_err(|e| e.to_string())?;
            // Záloha je zašifrovaná starým heslem – po změně pryč.
            let _ = std::fs::remove_file(backup_path(path));
        }
        write_atomic(&master_path(), &check).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(backup_path(&master_path()));
        let mut st = state();
        st.unlocked = Some(Unlocked { password: new, vaults: new_vaults });
        Ok(())
    });
}

/// „Zapomněl jsem heslo“: smaže všechny trezory i kontrolní soubor.
fn forget_everything() {
    let mut st = state();
    st.unlocked = None;
    st.temporary.clear();
    st.broken.clear();
    st.failures = 0;
    st.lock_generation += 1;
    if let Ok(entries) = std::fs::read_dir(dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".trezor") || name.ends_with(".trezor.bak") || name.ends_with(".trezor.tmp") {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Uloží trezor stálého profilu na disk (zašifrovaný).
fn persist(st: &mut State, profile: u64) {
    let Some(unlocked) = &st.unlocked else { return };
    let Some(vault) = unlocked.vaults.get(&profile) else { return };
    let result = serde_json::to_vec(&vault.data)
        .map_err(|e| e.to_string())
        .map(Zeroizing::new)
        .and_then(|json| seal(&vault.key, &vault.salt, vault.kdf, &json))
        .and_then(|bytes| write_atomic(&vault_path(profile), &bytes).map_err(|e| e.to_string()));
    if let Err(err) = result {
        eprintln!("Hesla: zápis trezoru profilu {profile}: {err}");
        st.write_error = Some(err);
    }
}

/// Upraví data trezoru profilu (odemčeného); u stálého profilu pak uloží na disk.
/// Trezor nového profilu se založí (Argon2 s novou solí – jednou, chvilku trvá).
fn modify<R>(profile: u64, temporary: bool, change: impl FnOnce(&mut VaultData) -> R) -> Result<R, String> {
    let mut st = state();
    if st.unlocked.is_none() {
        return Err(t("Trezor je zamčený.").to_string());
    }
    st.last_activity = Instant::now();
    if temporary {
        return Ok(change(st.temporary.entry(profile).or_default()));
    }
    if st.broken.contains(&profile) {
        return Err(t("Trezor tohoto profilu nejde otevřít – nic se do něj neukládá.").to_string());
    }
    let unlocked = st.unlocked.as_mut().unwrap();
    if !unlocked.vaults.contains_key(&profile) {
        let salt: [u8; 16] = random_bytes();
        let key = derive_key(&unlocked.password, &salt, KDF)?;
        unlocked.vaults.insert(profile, Vault { salt, kdf: KDF, key, data: VaultData::default() });
    }
    let result = change(&mut unlocked.vaults.get_mut(&profile).unwrap().data);
    persist(&mut st, profile);
    Ok(result)
}

/// Přečte data trezoru profilu (odemčeného).
fn read<R>(profile: u64, temporary: bool, look: impl FnOnce(&VaultData) -> R) -> Option<R> {
    let mut st = state();
    st.last_activity = Instant::now();
    let unlocked = st.unlocked.as_ref()?;
    let empty = VaultData::default();
    let data = if temporary {
        st.temporary.get(&profile).unwrap_or(&empty)
    } else {
        unlocked.vaults.get(&profile).map(|v| &v.data).unwrap_or(&empty)
    };
    Some(look(data))
}

// ---------------------------------------------------------------------------------------------
// Veřejné API pro stránku (část 2 – vyplňování a ukládání)
// ---------------------------------------------------------------------------------------------

/// Origin adresy (schéma + host + port) – jen http/https. Bez schématu se doplní `https://`.
pub fn origin_of(address: &str) -> Option<String> {
    let address = address.trim();
    let url = url::Url::parse(address)
        .ok()
        .filter(|u| u.has_host())
        .or_else(|| url::Url::parse(&format!("https://{address}")).ok())?;
    match url.scheme() {
        "http" | "https" if url.host_str().is_some_and(|h| !h.is_empty()) => Some(url.origin().ascii_serialization()),
        _ => None,
    }
}

/// Výchozí název webu: host bez `www.`.
pub fn site_name(origin: &str) -> String {
    url::Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(|h| h.trim_start_matches("www.").to_string()))
        .unwrap_or_else(|| origin.to_string())
}

/// Účet nabízený u pole (bez hesla).
#[derive(Clone, Debug)]
pub struct Account {
    /// Web, pro který je účet uložený (může být jiná subdoména než stránka).
    pub origin: String,
    /// Poznámka k účtu (ukáže se v nabídce pod jménem).
    pub note: String,
    pub id: u64,
    pub username: String,
    pub last_used: i64,
}

/// Uložené účty pro origin (naposledy použité první). `None` = trezor je zamčený.
/// Hlavní doména („registrovatelná“ část) – přibližně bez seznamu veřejných přípon:
/// poslední dvě části, u přípon typu `co.uk` / `com.au` tři.
fn base_domain(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() <= 2 {
        return host;
    }
    let second = parts[parts.len() - 2];
    let tld = parts[parts.len() - 1];
    let keep = if tld.len() == 2 && ["co", "com", "org", "net", "gov", "ac", "edu", "ne", "or"].contains(&second) {
        3
    } else {
        2
    };
    let skip: usize = parts[..parts.len() - keep].iter().map(|p| p.len() + 1).sum();
    &host[skip..]
}

/// Patří uložené heslo (origin `saved`) ke stránce (`page`)? Stejný web = stejná hlavní
/// doména (i jiná subdoména, např. `seznam.cz` a `login.seznam.cz`), stejný port a schéma –
/// heslo uložené pro http jde vyplnit i na https, obráceně ne (nešifrované spojení).
pub fn site_matches(saved: &str, page: &str) -> bool {
    if saved == page {
        return true;
    }
    let (Ok(a), Ok(b)) = (url::Url::parse(saved), url::Url::parse(page)) else { return false };
    let scheme_ok = a.scheme() == b.scheme() || (a.scheme() == "http" && b.scheme() == "https");
    let (Some(ha), Some(hb)) = (a.host_str(), b.host_str()) else { return false };
    scheme_ok
        && a.port_or_known_default().map(|p| if a.scheme() == "http" && b.scheme() == "https" { 443 } else { p })
            == b.port_or_known_default()
        && base_domain(ha) == base_domain(hb)
}

pub fn accounts_for(profile: u64, temporary: bool, origin: &str) -> Option<Vec<Account>> {
    read(profile, temporary, |data| {
        let mut list: Vec<Account> = data
            .entries
            .iter()
            .filter(|e| site_matches(&e.origin, origin))
            .map(|e| Account {
                id: e.id,
                username: e.username.clone(),
                last_used: e.last_used,
                origin: e.origin.clone(),
                note: e.note.clone(),
            })
            .collect();
        list.sort_by(|a, b| b.last_used.cmp(&a.last_used).then_with(|| a.username.cmp(&b.username)));
        list
    })
}

/// Popisek účtu v nabídce: jméno, u jiné subdomény i web („jan · login.seznam.cz“).
/// Tlačítko účtu v nabídce: jméno a pod ním první řádek poznámky (menším šedým písmem).
/// V popisku naposledy použito a celá poznámka.
fn account_button(ui: &mut egui::Ui, account: &Account, page_origin: &str) -> egui::Response {
    let visuals = ui.visuals().clone();
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &account_label(account, page_origin),
        0.0,
        egui::TextFormat { font_id: egui::FontId::proportional(14.0), color: visuals.text_color(), ..Default::default() },
    );
    let first_line = account.note.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if !first_line.is_empty() {
        let short: String = if first_line.chars().count() > 40 {
            first_line.chars().take(39).chain(['…']).collect()
        } else {
            first_line.to_string()
        };
        job.append(
            &format!("\n{short}"),
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(12.0),
                color: visuals.weak_text_color(),
                ..Default::default()
            },
        );
    }
    let mut tip = tr!("Naposledy použito: {date}", date = time_label(account.last_used));
    if !account.note.trim().is_empty() {
        tip.push_str("\n\n");
        tip.push_str(account.note.trim());
    }
    let button = egui::Button::new(job).min_size(egui::vec2(ui.available_width(), 26.0));
    ui.add(button).on_hover_text(tip)
}

fn account_label(account: &Account, page_origin: &str) -> String {
    let name = if account.username.is_empty() { t("(bez jména)").to_string() } else { account.username.clone() };
    if account.origin == page_origin { name } else { format!("{name} · {}", site_name(&account.origin)) }
}

/// Heslo účtu k vyplnění (jen pro stejný origin); zapíše „naposledy použito“.
pub fn take_for_fill(profile: u64, temporary: bool, origin: &str, id: u64) -> Option<(String, Zeroizing<String>)> {
    modify(profile, temporary, |data| {
        let entry = data.entries.iter_mut().find(|e| e.id == id && site_matches(&e.origin, origin))?;
        entry.last_used = now();
        Some((entry.username.clone(), Zeroizing::new(entry.password.clone())))
    })
    .ok()
    .flatten()
}

/// Co nabídnout po odeslání formuláře.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaveOffer {
    /// Nic (stejné heslo už je uložené, nebo „Nikdy pro tento web“).
    Nothing,
    /// Nový účet.
    New,
    /// Uživatel je uložený s jiným heslem – Přepsat / Uložit jako nové.
    Update(u64),
}

pub fn save_offer(profile: u64, temporary: bool, origin: &str, username: &str, password: &str) -> Option<SaveOffer> {
    read(profile, temporary, |data| {
        if data.never.iter().any(|o| o == origin) {
            return SaveOffer::Nothing;
        }
        let same_site = data.entries.iter().filter(|e| site_matches(&e.origin, origin));
        if same_site.clone().any(|e| e.username == username && e.password == password) {
            return SaveOffer::Nothing;
        }
        match same_site.clone().find(|e| e.username == username) {
            Some(entry) => SaveOffer::Update(entry.id),
            None => SaveOffer::New,
        }
    })
}

#[allow(dead_code)] // zatím nepoužito
/// Je web na seznamu „Nikdy“? (Funguje i u zamčeného trezoru dočasného profilu jen po odemčení.)
pub fn is_never(profile: u64, temporary: bool, origin: &str) -> bool {
    read(profile, temporary, |data| data.never.iter().any(|o| o == origin)).unwrap_or(false)
}

pub fn add_entry(
    profile: u64,
    temporary: bool,
    origin: &str,
    name: &str,
    username: &str,
    password: &str,
    note: &str,
) -> Result<u64, String> {
    modify(profile, temporary, |data| {
        let id = new_id(data);
        let ts = now();
        data.entries.push(Entry {
            id,
            origin: origin.to_string(),
            name: if name.trim().is_empty() { site_name(origin) } else { name.trim().to_string() },
            username: username.to_string(),
            password: password.to_string(),
            note: note.to_string(),
            created: ts,
            modified: ts,
            last_used: 0,
        });
        id
    })
}

pub fn update_password(profile: u64, temporary: bool, id: u64, password: &str) -> Result<(), String> {
    modify(profile, temporary, |data| {
        if let Some(entry) = data.entries.iter_mut().find(|e| e.id == id) {
            entry.password.zeroize();
            entry.password = password.to_string();
            entry.modified = now();
        }
    })
}

pub fn add_never(profile: u64, temporary: bool, origin: &str) -> Result<(), String> {
    modify(profile, temporary, |data| {
        if !data.never.iter().any(|o| o == origin) {
            data.never.push(origin.to_string());
            data.never.sort();
        }
    })
}

fn delete_entry(profile: u64, temporary: bool, id: u64) -> Result<(), String> {
    modify(profile, temporary, |data| {
        data.entries.retain(|e| e.id != id);
        if !temporary {
            data.deleted.push(Tombstone { id, deleted: now() });
        }
    })
}

/// Zkopíruje heslo do schránky; smaže ji po době z nastavení.
fn copy_secret(ctx: &egui::Context, settings: &Settings, text: String) {
    ctx.copy_text(text);
    let mut st = state();
    st.clipboard_clear_at = (settings.passwords_clipboard_seconds > 0)
        .then(|| Instant::now() + Duration::from_secs(settings.passwords_clipboard_seconds as u64));
}

// ---------------------------------------------------------------------------------------------
// Generátor a síla hesla
// ---------------------------------------------------------------------------------------------

/// Výchozí nastavení generátoru (Nastavení › Hesla, celý prohlížeč).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneratorOptions {
    pub length: usize,
    pub lower: bool,
    pub upper: bool,
    pub digits: bool,
    pub symbols: bool,
    /// Bez zaměnitelných znaků (0 O o 1 l I | …).
    pub avoid_ambiguous: bool,
}

impl Default for GeneratorOptions {
    fn default() -> Self {
        Self { length: 20, lower: true, upper: true, digits: true, symbols: true, avoid_ambiguous: true }
    }
}

const AMBIGUOUS: &str = "0Oo1lI|`'\"";

fn random_below(n: usize) -> usize {
    // Bez zkreslení: zahodit čísla z neúplného posledního „kola“.
    let n = n as u32;
    let zone = u32::MAX - (u32::MAX % n);
    loop {
        let v = u32::from_le_bytes(random_bytes());
        if v < zone {
            return (v % n) as usize;
        }
    }
}

pub fn generate(options: &GeneratorOptions) -> Zeroizing<String> {
    let mut classes: Vec<Vec<char>> = Vec::new();
    let mut add = |on: bool, chars: &str| {
        if on {
            let set: Vec<char> = chars
                .chars()
                .filter(|c| !options.avoid_ambiguous || !AMBIGUOUS.contains(*c))
                .collect();
            if !set.is_empty() {
                classes.push(set);
            }
        }
    };
    add(options.lower, "abcdefghijklmnopqrstuvwxyz");
    add(options.upper, "ABCDEFGHIJKLMNOPQRSTUVWXYZ");
    add(options.digits, "0123456789");
    add(options.symbols, "!#$%&()*+,-./:;<=>?@[]^_{}~");
    if classes.is_empty() {
        classes.push("abcdefghijkmnpqrstuvwxyz".chars().collect());
    }
    let length = options.length.clamp(4, 128).max(classes.len());
    let all: Vec<char> = classes.iter().flatten().copied().collect();
    let mut chars: Vec<char> = Vec::with_capacity(length);
    // Z každé zapnuté skupiny aspoň jeden znak, zbytek ze všech, pak zamíchat.
    for class in &classes {
        chars.push(class[random_below(class.len())]);
    }
    while chars.len() < length {
        chars.push(all[random_below(all.len())]);
    }
    for i in (1..chars.len()).rev() {
        chars.swap(i, random_below(i + 1));
    }
    let password = Zeroizing::new(chars.iter().collect::<String>());
    chars.zeroize();
    password
}

/// Odhad síly hesla 0–4 (velmi slabé … velmi silné).
pub fn strength(password: &str) -> u8 {
    if password.is_empty() {
        return 0;
    }
    let mut pool = 0u32;
    if password.chars().any(|c| c.is_lowercase()) {
        pool += 26;
    }
    if password.chars().any(|c| c.is_uppercase()) {
        pool += 26;
    }
    if password.chars().any(|c| c.is_ascii_digit()) {
        pool += 10;
    }
    if password.chars().any(|c| !c.is_alphanumeric()) {
        pool += 32;
    }
    let distinct = password.chars().collect::<HashSet<_>>().len();
    // Opakované znaky („aaaaaaa“) se počítají jen jednou navíc.
    let effective = distinct.max(1) as f32 + (password.chars().count() - distinct) as f32 * 0.3;
    let bits = effective * (pool.max(1) as f32).log2();
    match bits {
        b if b < 28.0 => 0,
        b if b < 40.0 => 1,
        b if b < 60.0 => 2,
        b if b < 80.0 => 3,
        _ => 4,
    }
}

fn strength_label(level: u8) -> (&'static str, egui::Color32) {
    match level {
        0 => (t("velmi slabé"), egui::Color32::from_rgb(0xd9, 0x48, 0x3b)),
        1 => (t("slabé"), egui::Color32::from_rgb(0xe8, 0x84, 0x2c)),
        2 => (t("průměrné"), egui::Color32::from_rgb(0xd8, 0xb4, 0x2a)),
        3 => (t("silné"), egui::Color32::from_rgb(0x6a, 0xb0, 0x4c)),
        _ => (t("velmi silné"), egui::Color32::from_rgb(0x2e, 0x9e, 0x5b)),
    }
}

/// Pruh síly hesla s popiskem.
fn strength_bar(ui: &mut egui::Ui, password: &str, width: f32) {
    let level = strength(password);
    let (label, color) = strength_label(level);
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 6.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 3.0, ui.visuals().faint_bg_color);
        if !password.is_empty() {
            let mut filled = rect;
            filled.set_width(rect.width() * (level as f32 + 1.0) / 5.0);
            ui.painter().rect_filled(filled, 3.0, color);
        }
        if !password.is_empty() {
            ui.label(egui::RichText::new(tr!("Síla: {level}", level = label)).color(color).small());
        }
    });
}

// ---------------------------------------------------------------------------------------------
// CSV (import / export)
// ---------------------------------------------------------------------------------------------

/// Jednoduché čtení CSV (uvozovky, zdvojené uvozovky, nové řádky v uvozovkách, BOM).
fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                },
                '"' => quoted = false,
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            ',' => row.push(std::mem::take(&mut field)),
            '\r' => {},
            '\n' => {
                row.push(std::mem::take(&mut field));
                if !(row.len() == 1 && row[0].is_empty()) {
                    rows.push(std::mem::take(&mut row));
                } else {
                    row.clear();
                }
            },
            _ => field.push(c),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

/// Odkud pochází importovaný soubor (podle hlavičky).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CsvKind {
    Chrome,
    Firefox,
    Bitwarden,
    Other,
}

impl CsvKind {
    fn name(self) -> &'static str {
        match self {
            CsvKind::Chrome => "Chrome / Vivaldi / Edge",
            CsvKind::Firefox => "Firefox",
            CsvKind::Bitwarden => "Bitwarden",
            CsvKind::Other => t("neznámý formát"),
        }
    }
}

struct ImportRow {
    origin: String,
    name: String,
    username: String,
    password: Zeroizing<String>,
    note: String,
    duplicate: bool,
}

struct ImportPreview {
    path: PathBuf,
    kind: CsvKind,
    rows: Vec<ImportRow>,
    /// Řádky bez webové adresy nebo hesla (přeskočí se).
    skipped: usize,
    profile: u64,
}

/// Rozpozná formát a převede řádky. `Err` = chybí sloupce s adresou nebo heslem.
fn read_import(text: &str) -> Result<(CsvKind, Vec<ImportRow>, usize), String> {
    let rows = parse_csv(text);
    let Some((head, body)) = rows.split_first() else {
        return Err(t("Soubor je prázdný.").to_string());
    };
    let head: Vec<String> = head.iter().map(|h| h.trim().to_lowercase()).collect();
    let col = |names: &[&str]| names.iter().find_map(|n| head.iter().position(|h| h == n));
    let kind = if col(&["login_uri"]).is_some() {
        CsvKind::Bitwarden
    } else if col(&["httprealm", "formactionorigin"]).is_some() {
        CsvKind::Firefox
    } else if col(&["name"]).is_some() && col(&["url"]).is_some() {
        CsvKind::Chrome
    } else {
        CsvKind::Other
    };
    let url = col(&["url", "login_uri", "uri", "website"]);
    let username = col(&["username", "login_username", "user", "login", "email"]);
    let password = col(&["password", "login_password"]);
    let name = col(&["name", "title"]);
    let note = col(&["note", "notes"]);
    let type_col = col(&["type"]);
    let (Some(url), Some(password)) = (url, password) else {
        return Err(t("V souboru chybí sloupec s adresou nebo s heslem.").to_string());
    };
    let get = |row: &Vec<String>, i: Option<usize>| i.and_then(|i| row.get(i)).cloned().unwrap_or_default();
    let mut out = Vec::new();
    let mut skipped = 0;
    for row in body {
        // Bitwarden: jen položky typu „login“ (ne poznámky, karty…).
        if type_col.is_some_and(|i| row.get(i).is_some_and(|v| !v.is_empty() && v != "login")) {
            skipped += 1;
            continue;
        }
        let pw = Zeroizing::new(get(row, Some(password)));
        // Bitwarden může mít víc adres oddělených čárkou – bere se první.
        let address = get(row, Some(url));
        let first = address.split(',').next().unwrap_or("").trim().to_string();
        match origin_of(&first) {
            Some(origin) if !pw.is_empty() => {
                let raw_name = get(row, name);
                out.push(ImportRow {
                    name: if raw_name.trim().is_empty() { site_name(&origin) } else { raw_name.trim().to_string() },
                    origin,
                    username: get(row, username),
                    password: pw,
                    note: get(row, note),
                    duplicate: false,
                });
            },
            _ => skipped += 1,
        }
    }
    Ok((kind, out, skipped))
}

/// Označí řádky, které už v trezoru profilu jsou (stejný web, uživatel i heslo), i opakované v souboru.
fn mark_duplicates(preview: &mut ImportPreview, temporary: bool) {
    let existing: HashSet<(String, String, String)> = read(preview.profile, temporary, |data| {
        data.entries
            .iter()
            .map(|e| (e.origin.clone(), e.username.clone(), e.password.clone()))
            .collect()
    })
    .unwrap_or_default();
    let mut seen = HashSet::new();
    for row in &mut preview.rows {
        let key = (row.origin.clone(), row.username.clone(), row.password.to_string());
        row.duplicate = existing.contains(&key) || !seen.insert(key);
    }
}

fn export_csv(profile: u64, temporary: bool) -> Option<Zeroizing<String>> {
    read(profile, temporary, |data| {
        let mut out = Zeroizing::new(String::from("name,url,username,password,note\n"));
        for e in &data.entries {
            out.push_str(&format!(
                "{},{},{},{},{}\n",
                csv_field(&e.name),
                csv_field(&e.origin),
                csv_field(&e.username),
                csv_field(&e.password),
                csv_field(&e.note)
            ));
        }
        out
    })
}

// ---------------------------------------------------------------------------------------------
// Nastavení › Hesla
// ---------------------------------------------------------------------------------------------

/// Co čeká na ověření hlavním heslem.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    Reveal(u64),
    Copy(u64),
    Export,
}

/// Formulář přidání / úpravy položky.
struct EditForm {
    /// `None` = nová položka.
    id: Option<u64>,
    address: String,
    name: String,
    username: String,
    password: Zeroizing<String>,
    note: String,
    show_password: bool,
    error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickerPurpose {
    Import,
    Export,
}

#[derive(Default)]
struct PageUi {
    profile: Option<u64>,
    search: String,
    /// Pole pro hlavní heslo (vytvoření, odemčení, ověření).
    master1: Zeroizing<String>,
    master2: Zeroizing<String>,
    /// Změna hlavního hesla: staré, nové, znovu.
    change: Option<[Zeroizing<String>; 3]>,
    error: Option<String>,
    info: Option<String>,
    revealed: HashSet<u64>,
    lock_generation: u64,
    pending: Option<Pending>,
    edit: Option<EditForm>,
    confirm_delete: Option<u64>,
    /// „Zapomněl jsem heslo“: 1 = první potvrzení, 2 = druhé.
    forget_step: u8,
    export_warned: bool,
    import: Option<ImportPreview>,
    picker: Option<(PickerPurpose, crate::filepicker::FilePicker)>,
    /// Ukázka hesla z generátoru v nastavení.
    sample: Option<Zeroizing<String>>,
}

thread_local! {
    /// Stav stránky nastavení (jen vlákno rozhraní).
    static PAGE: RefCell<PageUi> = RefCell::new(PageUi::default());
}

/// Nadpis oddílu ve stylu ostatních stránek nastavení.
fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(18.0);
    ui.label(egui::RichText::new(title.to_uppercase()).strong().size(14.5));
    ui.separator();
    ui.add_space(6.0);
}

fn password_field(ui: &mut egui::Ui, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.add(
        egui::TextEdit::singleline(value)
            .password(true)
            .hint_text(hint)
            .desired_width(width),
    )
}

fn time_label(ts: i64) -> String {
    use chrono::TimeZone;
    if ts <= 0 {
        return t("nikdy").to_string();
    }
    let format = match crate::i18n::lang() {
        crate::i18n::Lang::Cs => "%-d. %-m. %Y",
        _ => "%-m/%-d/%Y",
    };
    chrono::Local
        .timestamp_opt(ts, 0)
        .single()
        .map(|time| time.format(format).to_string())
        .unwrap_or_default()
}

/// Stránka Nastavení › Hesla. Vrací `true`, když se změnilo nastavení (uložit `nastaveni.json`).
pub fn settings_page(ui: &mut egui::Ui, settings: &mut Settings, profiles: &Profiles) -> bool {
    PAGE.with_borrow_mut(|page| page_inner(ui, settings, profiles, page))
}

fn page_inner(ui: &mut egui::Ui, settings: &mut Settings, profiles: &Profiles, page: &mut PageUi) -> bool {
    let ctx = ui.ctx().clone();
    let mut changed = false;

    // Po zamčení zapomenout ukázaná hesla a rozpracované akce.
    let generation = state().lock_generation;
    if page.lock_generation != generation {
        page.lock_generation = generation;
        page.revealed.clear();
        page.pending = None;
        page.edit = None;
        page.import = None;
        page.change = None;
    }
    if let Some(err) = state().write_error.take() {
        page.error = Some(tr!("Trezor se nepodařilo uložit: {error}", error = err));
    }

    let job = busy();
    let unlocked = is_unlocked();

    section(ui, t("Hesla"));
    if !has_master() && job != Some(Job::Create) {
        create_master_ui(ui, &ctx, page);
    } else if !unlocked {
        unlock_ui(ui, &ctx, page, job);
    } else {
        manager_ui(ui, &ctx, settings, profiles, page);
    }

    if let Some(msg) = &page.error {
        ui.add_space(6.0);
        ui.colored_label(ui.visuals().error_fg_color, msg);
    }
    if let Some(msg) = &page.info {
        ui.add_space(6.0);
        ui.label(msg);
    }

    changed |= options_ui(ui, settings, page);

    if has_master() {
        master_ui(ui, &ctx, page, unlocked, job);
    }

    verify_dialog(&ctx, settings, profiles, page);
    edit_dialog(&ctx, settings, profiles, page);
    picker_ui(&ctx, profiles, page);
    changed
}

fn create_master_ui(ui: &mut egui::Ui, ctx: &egui::Context, page: &mut PageUi) {
    if let Some(Err(err)) = take_result(Job::Create) {
        page.error = Some(err);
    }
    ui.label(t("Hesla v Telsonu chrání jedno hlavní heslo. Vytvořte ho – bude platit pro všechny profily."));
    ui.add_space(8.0);
    egui::Grid::new("pw_create").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
        ui.label(t("Hlavní heslo:"));
        password_field(ui, &mut page.master1, "", 280.0);
        ui.end_row();
        ui.label("");
        strength_bar(ui, &page.master1, 180.0);
        ui.end_row();
        ui.label(t("Znovu:"));
        let again = password_field(ui, &mut page.master2, "", 280.0);
        ui.end_row();
        let ready = page.master1.chars().count() >= 8 && *page.master1 == *page.master2;
        ui.label("");
        let clicked = ui.add_enabled(ready, egui::Button::new(t("Vytvořit hlavní heslo"))).clicked()
            || (ready && again.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        ui.end_row();
        if clicked {
            create_master(ctx, std::mem::take(&mut page.master1));
            page.master2.zeroize();
            page.error = None;
        }
    });
    ui.add_space(6.0);
    if !page.master2.is_empty() && *page.master1 != *page.master2 {
        ui.colored_label(ui.visuals().warn_fg_color, t("Hesla se neshodují."));
    } else if !page.master1.is_empty() && page.master1.chars().count() < 8 {
        ui.colored_label(ui.visuals().warn_fg_color, t("Hlavní heslo musí mít aspoň 8 znaků."));
    }
    ui.horizontal(|ui| {
        crate::chrome::warning_icon(ui);
        ui.strong(t("Zapomenuté hlavní heslo nejde obnovit – uložená hesla by pak bylo nutné smazat."));
    });
}

fn unlock_ui(ui: &mut egui::Ui, ctx: &egui::Context, page: &mut PageUi, job: Option<Job>) {
    if let Some(result) = take_result(Job::Unlock).or_else(|| take_result(Job::Create)) {
        match result {
            Ok(()) => page.error = None,
            Err(err) => page.error = Some(err),
        }
    }
    ui.horizontal(|ui| {
        crate::chrome::small_icon(ui, SmallIcon::Key);
        ui.label(t("Trezor hesel je zamčený."));
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(t("Hlavní heslo:"));
        let working = job.is_some();
        let field = ui.add_enabled(
            !working,
            egui::TextEdit::singleline(&mut *page.master1).password(true).desired_width(260.0),
        );
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if (ui.add_enabled(!working && !page.master1.is_empty(), egui::Button::new(t("Odemknout"))).clicked()
            || enter)
            && !page.master1.is_empty()
            && !working
        {
            unlock(ctx, std::mem::take(&mut page.master1));
            page.error = None;
        }
        if working {
            ui.spinner();
            ui.weak(t("Odemykám…"));
        }
    });
}

fn manager_ui(ui: &mut egui::Ui, ctx: &egui::Context, settings: &Settings, profiles: &Profiles, page: &mut PageUi) {
    let _ = take_result(Job::Unlock);
    let _ = take_result(Job::Create);
    // Profil (výchozí = první); smazaný profil → první.
    let list = profiles.all();
    if page.profile.is_none_or(|id| profiles.get(id).is_none()) {
        page.profile = list.first().map(|p| p.id);
        page.import = None;
    }
    let Some(profile) = page.profile.and_then(|id| profiles.get(id)) else { return };
    let (profile_id, temporary) = (profile.id, profile.temporary);

    ui.horizontal(|ui| {
        ui.label(t("Profil:"));
        egui::ComboBox::from_id_salt("pw_profile")
            .selected_text(&profile.name)
            .show_ui(ui, |ui| {
                for p in list {
                    let label = if p.temporary { tr!("{name} (dočasný)", name = p.name) } else { p.name.clone() };
                    if ui.selectable_label(p.id == profile_id, label).clicked() {
                        page.profile = Some(p.id);
                        page.revealed.clear();
                        page.import = None;
                    }
                }
            });
        ui.add_space(12.0);
        ui.add(egui::TextEdit::singleline(&mut page.search).hint_text(t("Hledat web nebo uživatele")).desired_width(240.0));
        ui.add_space(12.0);
        if ui.button(t("+ Přidat heslo")).clicked() {
            page.edit = Some(EditForm {
                id: None,
                address: String::new(),
                name: String::new(),
                username: String::new(),
                password: Zeroizing::new(String::new()),
                note: String::new(),
                show_password: false,
                error: None,
            });
        }
    });
    if temporary {
        ui.weak(t("Dočasný profil: hesla zůstávají jen v paměti a po zavření Telsonu zmizí."));
    }
    if state().broken.contains(&profile_id) {
        ui.colored_label(
            ui.visuals().error_fg_color,
            t("Trezor tohoto profilu nejde otevřít (poškozený soubor). Telson ho nepřepíše."),
        );
    }
    ui.add_space(8.0);

    let needle = page.search.trim().to_lowercase();
    let rows: Vec<(u64, String, String, String, i64)> = read(profile_id, temporary, |data| {
        let mut rows: Vec<_> = data
            .entries
            .iter()
            .filter(|e| {
                needle.is_empty()
                    || e.name.to_lowercase().contains(&needle)
                    || e.origin.to_lowercase().contains(&needle)
                    || e.username.to_lowercase().contains(&needle)
            })
            .map(|e| (e.id, e.name.clone(), e.origin.clone(), e.username.clone(), e.last_used))
            .collect();
        rows.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then_with(|| a.3.cmp(&b.3)));
        rows
    })
    .unwrap_or_default();

    if rows.is_empty() {
        ui.weak(if needle.is_empty() { t("Pro tento profil zatím nejsou uložená žádná hesla.") } else { t("Nic nenalezeno.") });
    } else {
        // Seznam s vlastním posuvníkem; kreslí se jen viditelné řádky (zvládne i tisíce hesel).
        const ROW: f32 = 28.0;
        const COLUMNS: [f32; 4] = [210.0, 230.0, 170.0, 130.0];
        let cell = |ui: &mut egui::Ui, width: f32, add: &mut dyn FnMut(&mut egui::Ui)| {
            ui.allocate_ui_with_layout(
                egui::vec2(width, ROW),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_width(width);
                    add(ui);
                },
            );
        };
        ui.weak(crate::i18n::tn(rows.len() as u64, ["{n} heslo", "{n} hesla", "{n} hesel"]));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            for (title, width) in [t("Web"), t("Uživatel"), t("Heslo"), t("Naposledy použito")].into_iter().zip(COLUMNS) {
                cell(ui, width, &mut |ui| {
                    ui.strong(title);
                });
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("pw_list_scroll")
            .max_height(ROW * 15.0)
            .auto_shrink([false, true])
            .show_rows(ui, ROW, rows.len(), |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for index in range {
                    let (id, name, origin, username, last_used) = &rows[index];
                    let id = *id;
                    // Místo pro pruh pozadí – vyplní se až po řádku (pak je známá jeho velikost).
                    let background = ui.painter().add(egui::Shape::Noop);
                    let row = ui.horizontal(|ui| {
                        ui.set_height(ROW);
                        cell(ui, COLUMNS[0], &mut |ui| {
                            ui.add(egui::Label::new(name.as_str()).truncate()).on_hover_text(origin.as_str());
                        });
                        cell(ui, COLUMNS[1], &mut |ui| {
                            if username.is_empty() {
                                ui.weak(t("(bez jména)"));
                            } else {
                                ui.add(egui::Label::new(username.as_str()).truncate());
                            }
                        });
                        cell(ui, COLUMNS[2], &mut |ui| {
                            if page.revealed.contains(&id) {
                                let secret = read(profile_id, temporary, |d| {
                                    d.entries.iter().find(|e| e.id == id).map(|e| e.password.clone())
                                })
                                .flatten()
                                .unwrap_or_default();
                                ui.add(egui::Label::new(egui::RichText::new(secret).monospace()).truncate());
                            } else {
                                ui.label("••••••••");
                            }
                        });
                        cell(ui, COLUMNS[3], &mut |ui| {
                            ui.label(time_label(*last_used));
                        });
                        let shown = page.revealed.contains(&id);
                        let eye = if shown { SmallIcon::EyeOff } else { SmallIcon::Eye };
                        let tip = if shown { t("Skrýt heslo") } else { t("Ukázat heslo") };
                        if crate::chrome::small_icon_button(ui, eye, false, true).on_hover_text(tip).clicked() {
                            if shown {
                                page.revealed.remove(&id);
                            } else {
                                page.pending = Some(Pending::Reveal(id));
                            }
                        }
                        if crate::chrome::small_icon_button(ui, SmallIcon::Copy, false, true)
                            .on_hover_text(t("Kopírovat heslo"))
                            .clicked()
                        {
                            page.pending = Some(Pending::Copy(id));
                        }
                        if crate::chrome::small_icon_button(ui, SmallIcon::Edit, false, true)
                            .on_hover_text(t("Upravit"))
                            .clicked()
                        {
                            page.edit = read(profile_id, temporary, |d| {
                                d.entries.iter().find(|e| e.id == id).map(|e| EditForm {
                                    id: Some(id),
                                    address: e.origin.clone(),
                                    name: e.name.clone(),
                                    username: e.username.clone(),
                                    password: Zeroizing::new(e.password.clone()),
                                    note: e.note.clone(),
                                    show_password: false,
                                    error: None,
                                })
                            })
                            .flatten();
                        }
                        if page.confirm_delete == Some(id) {
                            if ui.button(t("Opravdu smazat")).clicked() {
                                if let Err(err) = delete_entry(profile_id, temporary, id) {
                                    page.error = Some(err);
                                }
                                page.revealed.remove(&id);
                                page.confirm_delete = None;
                            }
                            if ui.button(t("Zrušit")).clicked() {
                                page.confirm_delete = None;
                            }
                        } else if crate::chrome::small_icon_button(ui, SmallIcon::Trash, false, true)
                            .on_hover_text(t("Smazat (natrvalo)"))
                            .clicked()
                        {
                            page.confirm_delete = Some(id);
                        }
                    });
                    // Pruhování jako v tabulce (pod obsahem řádku).
                    if index % 2 == 1 {
                        let rect = row.response.rect.with_max_x(ui.max_rect().right());
                        let color = ui.visuals().faint_bg_color;
                        ui.painter().set(background, egui::Shape::rect_filled(rect, 2.0, color));
                    }
                }
            });
    }

    // Weby, pro které se nemá nabízet uložení.
    let never: Vec<String> = read(profile_id, temporary, |d| d.never.clone()).unwrap_or_default();
    if !never.is_empty() {
        ui.add_space(14.0);
        ui.strong(t("Nikdy neukládat pro tyto weby"));
        ui.add_space(4.0);
        for origin in never {
            ui.horizontal(|ui| {
                ui.label(&origin);
                if crate::chrome::small_icon_button(ui, SmallIcon::Close, false, true)
                    .on_hover_text(t("Odebrat ze seznamu"))
                    .clicked()
                {
                    let _ = modify(profile_id, temporary, |d| d.never.retain(|o| *o != origin));
                }
            });
        }
    }

    import_export_ui(ui, ctx, settings, profile_id, temporary, page);
}

fn import_export_ui(
    ui: &mut egui::Ui,
    _ctx: &egui::Context,
    _settings: &Settings,
    profile_id: u64,
    temporary: bool,
    page: &mut PageUi,
) {
    section(ui, t("Import a export"));
    ui.horizontal(|ui| {
        if ui.button(t("Importovat z CSV…")).clicked() {
            page.picker = Some((
                PickerPurpose::Import,
                crate::filepicker::FilePicker::new(
                    crate::filepicker::PickerMode::Open,
                    t("Importovat hesla"),
                    None,
                    vec!["csv".to_string()],
                    "",
                ),
            ));
        }
        if ui.button(t("Exportovat do CSV…")).clicked() {
            page.export_warned = true;
        }
    });
    ui.weak(t("Import umí soubory CSV z Chromu, Vivaldi, Edge, Firefoxu a Bitwardenu. Hesla se přidají do vybraného profilu."));

    if page.export_warned {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            crate::chrome::warning_icon(ui);
            ui.label(t("Exportovaný soubor není šifrovaný – kdokoli s přístupem k němu uvidí všechna hesla profilu."));
        });
        ui.horizontal(|ui| {
            if ui.button(t("Rozumím, exportovat")).clicked() {
                page.export_warned = false;
                page.pending = Some(Pending::Export);
            }
            if ui.button(t("Zrušit")).clicked() {
                page.export_warned = false;
            }
        });
    }

    // Náhled importu.
    let mut close = false;
    if let Some(preview) = &mut page.import {
        if preview.profile != profile_id {
            preview.profile = profile_id;
            mark_duplicates(preview, temporary);
        }
        ui.add_space(8.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(tr!("Import ze souboru {file}", file = preview.path.file_name().unwrap_or_default().to_string_lossy()));
            ui.label(tr!("Formát: {kind}", kind = preview.kind.name()));
            let new = preview.rows.iter().filter(|r| !r.duplicate).count();
            let dup = preview.rows.len() - new;
            ui.label(crate::i18n::tn(new as u64, ["{n} nové heslo", "{n} nová hesla", "{n} nových hesel"]));
            if dup > 0 {
                ui.weak(crate::i18n::tn(dup as u64, ["{n} už je uložené (přeskočí se)", "{n} už jsou uložená (přeskočí se)", "{n} už je uložených (přeskočí se)"]));
            }
            if preview.skipped > 0 {
                ui.weak(crate::i18n::tn(preview.skipped as u64, ["{n} řádek bez webu nebo hesla (přeskočí se)", "{n} řádky bez webu nebo hesla (přeskočí se)", "{n} řádků bez webu nebo hesla (přeskočí se)"]));
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(180.0).id_salt("pw_import_rows").show(ui, |ui| {
                egui::Grid::new("pw_import").num_columns(3).spacing([16.0, 3.0]).show(ui, |ui| {
                    for row in preview.rows.iter().take(200) {
                        if row.duplicate {
                            ui.weak(&row.name);
                            ui.weak(&row.username);
                            ui.weak(t("už je uložené"));
                        } else {
                            ui.label(&row.name);
                            ui.label(&row.username);
                            ui.label("");
                        }
                        ui.end_row();
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if ui.add_enabled(new > 0, egui::Button::new(t("Importovat"))).clicked() {
                    let rows: Vec<ImportRow> = preview.rows.drain(..).filter(|r| !r.duplicate).collect();
                    let count = rows.len();
                    let result = modify(profile_id, temporary, |data| {
                        let ts = now();
                        for row in rows {
                            let id = new_id(data);
                            data.entries.push(Entry {
                                id,
                                origin: row.origin.clone(),
                                name: row.name.clone(),
                                username: row.username.clone(),
                                password: row.password.to_string(),
                                note: row.note.clone(),
                                created: ts,
                                modified: ts,
                                last_used: 0,
                            });
                        }
                    });
                    match result {
                        Ok(()) => page.info = Some(crate::i18n::tn(count as u64, ["Importováno {n} heslo.", "Importována {n} hesla.", "Importováno {n} hesel."])),
                        Err(err) => page.error = Some(err),
                    }
                    close = true;
                }
                if ui.button(t("Zrušit")).clicked() {
                    close = true;
                }
            });
        });
    }
    if close {
        page.import = None;
    }
}

fn options_ui(ui: &mut egui::Ui, settings: &mut Settings, page: &mut PageUi) -> bool {
    let mut changed = false;
    section(ui, t("Možnosti"));
    ui.weak(t("Platí pro celý prohlížeč."));
    ui.add_space(4.0);
    changed |= ui.checkbox(&mut settings.passwords_offer_save, t("Nabízet uložení hesel")).changed();
    changed |= ui
        .checkbox(&mut settings.passwords_offer_fill, t("Nabízet uložené účty po kliknutí do pole"))
        .changed();
    changed |= ui
        .checkbox(&mut settings.passwords_warn_http, t("Upozornit na nezabezpečených stránkách (HTTP)"))
        .changed();
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(t("Zamknout trezor po:"));
        let label = |m: u32| -> String {
            if m == 0 { t("jen při zavření Telsonu").to_string() } else { tr!("{n} min", n = m) }
        };
        egui::ComboBox::from_id_salt("pw_lock")
            .selected_text(label(settings.passwords_lock_minutes))
            .show_ui(ui, |ui| {
                for m in [5, 15, 30, 60, 0] {
                    if ui.selectable_label(settings.passwords_lock_minutes == m, label(m)).clicked() {
                        settings.passwords_lock_minutes = m;
                        changed = true;
                    }
                }
            });
        ui.weak(t("(od posledního použití; vždy také při zavření Telsonu)"));
    });
    ui.horizontal(|ui| {
        ui.label(t("Smazat zkopírované heslo ze schránky po:"));
        let label = |s: u32| -> String {
            if s == 0 { t("nemazat").to_string() } else { tr!("{n} s", n = s) }
        };
        egui::ComboBox::from_id_salt("pw_clip")
            .selected_text(label(settings.passwords_clipboard_seconds))
            .show_ui(ui, |ui| {
                for s in [15, 30, 60, 0] {
                    if ui.selectable_label(settings.passwords_clipboard_seconds == s, label(s)).clicked() {
                        settings.passwords_clipboard_seconds = s;
                        changed = true;
                    }
                }
            });
    });

    ui.add_space(10.0);
    ui.strong(t("Generátor hesel – výchozí nastavení"));
    ui.add_space(4.0);
    let gen_options = &mut settings.password_generator;
    ui.horizontal(|ui| {
        ui.label(t("Délka:"));
        changed |= ui.add(egui::Slider::new(&mut gen_options.length, 8..=64)).changed();
    });
    ui.horizontal_wrapped(|ui| {
        changed |= ui.checkbox(&mut gen_options.lower, t("malá písmena")).changed();
        changed |= ui.checkbox(&mut gen_options.upper, t("velká písmena")).changed();
        changed |= ui.checkbox(&mut gen_options.digits, t("číslice")).changed();
        changed |= ui.checkbox(&mut gen_options.symbols, t("znaky")).changed();
        changed |= ui.checkbox(&mut gen_options.avoid_ambiguous, t("bez zaměnitelných znaků (0 O 1 l I)")).changed();
    });
    if changed {
        page.sample = None;
    }
    ui.horizontal(|ui| {
        if page.sample.is_none() {
            page.sample = Some(generate(gen_options));
        }
        if let Some(sample) = &page.sample {
            ui.label(egui::RichText::new(sample.as_str()).monospace());
        }
        if crate::chrome::small_icon_button(ui, SmallIcon::Retry, false, true)
            .on_hover_text(t("Vygenerovat jiné"))
            .clicked()
        {
            page.sample = Some(generate(gen_options));
        }
    });
    changed
}

fn master_ui(ui: &mut egui::Ui, ctx: &egui::Context, page: &mut PageUi, unlocked: bool, job: Option<Job>) {
    section(ui, t("Hlavní heslo"));
    if let Some(result) = take_result(Job::Change) {
        match result {
            Ok(()) => {
                page.change = None;
                page.info = Some(t("Hlavní heslo je změněné.").to_string());
                page.error = None;
            },
            Err(err) => page.error = Some(err),
        }
    }
    ui.horizontal(|ui| {
        if unlocked && ui.button(t("Zamknout teď")).clicked() {
            lock();
            page.info = None;
        }
        if unlocked && page.change.is_none() && ui.button(t("Změnit hlavní heslo…")).clicked() {
            page.change = Some(Default::default());
        }
        if page.forget_step == 0 && ui.button(t("Zapomněl jsem heslo…")).clicked() {
            page.forget_step = 1;
        }
    });

    if let Some(fields) = &mut page.change {
        ui.add_space(6.0);
        let mut start = false;
        let mut cancel = false;
        egui::Grid::new("pw_change").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(t("Současné heslo:"));
            password_field(ui, &mut fields[0], "", 260.0);
            ui.end_row();
            ui.label(t("Nové heslo:"));
            password_field(ui, &mut fields[1], "", 260.0);
            ui.end_row();
            ui.label("");
            strength_bar(ui, &fields[1], 160.0);
            ui.end_row();
            ui.label(t("Znovu:"));
            password_field(ui, &mut fields[2], "", 260.0);
            ui.end_row();
            ui.label("");
            ui.horizontal(|ui| {
                let ready = !fields[0].is_empty() && fields[1].chars().count() >= 8 && *fields[1] == *fields[2];
                start = ui.add_enabled(ready && job.is_none(), egui::Button::new(t("Změnit"))).clicked();
                cancel = ui.button(t("Zrušit")).clicked();
                if job == Some(Job::Change) {
                    ui.spinner();
                    ui.weak(t("Přešifrovávám trezory…"));
                }
            });
            ui.end_row();
        });
        if !fields[2].is_empty() && *fields[1] != *fields[2] {
            ui.colored_label(ui.visuals().warn_fg_color, t("Hesla se neshodují."));
        }
        if start {
            let old = std::mem::take(&mut fields[0]);
            let new = std::mem::take(&mut fields[1]);
            fields[2].zeroize();
            change_master(ctx, old, new);
        }
        if cancel {
            page.change = None;
        }
    }

    if page.forget_step > 0 {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            crate::chrome::warning_icon(ui);
            ui.strong(if page.forget_step == 1 {
                t("Smažou se všechna uložená hesla ve všech profilech. Bez hlavního hesla je nejde obnovit.")
            } else {
                t("Opravdu? Tento krok nejde vrátit.")
            });
        });
        ui.horizontal(|ui| {
            let label = if page.forget_step == 1 { t("Pokračovat") } else { t("Smazat všechna hesla") };
            if ui.button(label).clicked() {
                if page.forget_step == 1 {
                    page.forget_step = 2;
                } else {
                    forget_everything();
                    page.forget_step = 0;
                    page.error = None;
                    page.info = Some(t("Všechna hesla jsou smazaná. Můžete vytvořit nové hlavní heslo.").to_string());
                }
            }
            if ui.button(t("Zrušit")).clicked() {
                page.forget_step = 0;
            }
        });
    }
}

/// Okno „Zadejte hlavní heslo“ před ukázáním / zkopírováním hesla nebo exportem.
fn verify_dialog(ctx: &egui::Context, settings: &Settings, profiles: &Profiles, page: &mut PageUi) {
    let Some(pending) = page.pending else { return };
    let Some(profile) = page.profile.and_then(|id| profiles.get(id)) else {
        page.pending = None;
        return;
    };
    let (profile_id, temporary) = (profile.id, profile.temporary);

    if let Some(result) = take_result(Job::Verify) {
        match result {
            Ok(()) => {
                page.pending = None;
                page.error = None;
                let secret = |id: u64| {
                    read(profile_id, temporary, |d| d.entries.iter().find(|e| e.id == id).map(|e| e.password.clone())).flatten()
                };
                match pending {
                    Pending::Reveal(id) => {
                        page.revealed.insert(id);
                    },
                    Pending::Copy(id) => {
                        if let Some(password) = secret(id) {
                            copy_secret(ctx, settings, password);
                            page.info = Some(if settings.passwords_clipboard_seconds > 0 {
                                tr!("Heslo je ve schránce (smaže se za {n} s).", n = settings.passwords_clipboard_seconds)
                            } else {
                                t("Heslo je ve schránce.").to_string()
                            });
                        }
                    },
                    Pending::Export => {
                        let name = "telson-hesla.csv";
                        page.picker = Some((
                            PickerPurpose::Export,
                            crate::filepicker::FilePicker::new(
                                crate::filepicker::PickerMode::Save,
                                t("Exportovat hesla"),
                                None,
                                vec!["csv".to_string()],
                                name,
                            ),
                        ));
                    },
                }
                return;
            },
            Err(err) => page.error = Some(err),
        }
    }

    let working = busy() == Some(Job::Verify);
    let mut cancel = false;
    let modal = egui::Modal::new(egui::Id::new("pw_verify")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.strong(match pending {
            Pending::Reveal(_) => t("Ukázat heslo"),
            Pending::Copy(_) => t("Kopírovat heslo"),
            Pending::Export => t("Exportovat hesla"),
        });
        ui.add_space(6.0);
        ui.label(t("Zadejte hlavní heslo."));
        ui.add_space(6.0);
        let field = ui.add_enabled(
            !working,
            egui::TextEdit::singleline(&mut *page.master2).password(true).desired_width(f32::INFINITY),
        );
        if !working && !field.has_focus() && page.master2.is_empty() {
            field.request_focus();
        }
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if let Some(err) = &page.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let ok = ui.add_enabled(!working && !page.master2.is_empty(), egui::Button::new(t("Potvrdit"))).clicked();
            if (ok || enter) && !working && !page.master2.is_empty() {
                verify(ctx, std::mem::take(&mut page.master2));
            }
            if ui.button(t("Zrušit")).clicked() {
                cancel = true;
            }
            if working {
                ui.spinner();
            }
        });
    });
    if cancel || (modal.should_close() && !working) {
        page.pending = None;
        page.master2.zeroize();
        page.error = None;
    }
}

/// Okno přidání / úpravy hesla.
fn edit_dialog(ctx: &egui::Context, settings: &Settings, profiles: &Profiles, page: &mut PageUi) {
    let Some(form) = &mut page.edit else { return };
    let Some(profile) = page.profile.and_then(|id| profiles.get(id)) else {
        page.edit = None;
        return;
    };
    let (profile_id, temporary) = (profile.id, profile.temporary);
    let mut close = false;
    let mut save = false;
    let modal = egui::Modal::new(egui::Id::new("pw_edit")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.strong(if form.id.is_some() { t("Upravit heslo") } else { t("Přidat heslo") });
        ui.add_space(8.0);
        egui::Grid::new("pw_edit_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(t("Adresa webu:"));
            ui.add(egui::TextEdit::singleline(&mut form.address).hint_text("https://example.com").desired_width(300.0));
            ui.end_row();
            ui.label(t("Název:"));
            let hint = origin_of(&form.address).map(|o| site_name(&o)).unwrap_or_default();
            ui.add(egui::TextEdit::singleline(&mut form.name).hint_text(hint).desired_width(300.0));
            ui.end_row();
            ui.label(t("Uživatel:"));
            ui.add(egui::TextEdit::singleline(&mut form.username).desired_width(300.0));
            ui.end_row();
            ui.label(t("Heslo:"));
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut *form.password)
                        .password(!form.show_password)
                        .desired_width(230.0),
                );
                let eye = if form.show_password { SmallIcon::EyeOff } else { SmallIcon::Eye };
                if crate::chrome::small_icon_button(ui, eye, false, true)
                    .on_hover_text(if form.show_password { t("Skrýt heslo") } else { t("Ukázat heslo") })
                    .clicked()
                {
                    form.show_password = !form.show_password;
                }
                if crate::chrome::small_icon_button(ui, SmallIcon::Retry, false, true)
                    .on_hover_text(t("Vygenerovat silné heslo"))
                    .clicked()
                {
                    form.password = generate(&settings.password_generator);
                    form.show_password = true;
                }
            });
            ui.end_row();
            ui.label("");
            strength_bar(ui, &form.password, 160.0);
            ui.end_row();
            ui.label(t("Poznámka:"));
            ui.add(egui::TextEdit::multiline(&mut form.note).desired_rows(2).desired_width(300.0));
            ui.end_row();
        });
        if let Some(err) = &form.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            save = ui.button(t("Uložit")).clicked();
            close = ui.button(t("Zrušit")).clicked();
        });
    });
    if save {
        match origin_of(&form.address) {
            None => form.error = Some(t("Zadejte webovou adresu (http nebo https).").to_string()),
            Some(_) if form.password.is_empty() => form.error = Some(t("Heslo nesmí být prázdné.").to_string()),
            Some(origin) => {
                let result = match form.id {
                    None => add_entry(profile_id, temporary, &origin, &form.name, &form.username, &form.password, &form.note)
                        .map(|_| ()),
                    Some(id) => modify(profile_id, temporary, |data| {
                        if let Some(entry) = data.entries.iter_mut().find(|e| e.id == id) {
                            entry.origin = origin.clone();
                            entry.name = if form.name.trim().is_empty() { site_name(&origin) } else { form.name.trim().to_string() };
                            entry.username = form.username.clone();
                            if entry.password != *form.password {
                                entry.password.zeroize();
                                entry.password = form.password.to_string();
                            }
                            entry.note = form.note.clone();
                            entry.modified = now();
                        }
                    }),
                };
                match result {
                    Ok(()) => close = true,
                    Err(err) => form.error = Some(err),
                }
            },
        }
    }
    if close || modal.should_close() {
        page.edit = None;
    }
}

/// Výběr souboru pro import / export.
fn picker_ui(ctx: &egui::Context, profiles: &Profiles, page: &mut PageUi) {
    let Some((purpose, picker)) = &mut page.picker else { return };
    let purpose = *purpose;
    let result = picker.show(ctx);
    let paths = match result {
        crate::filepicker::PickerResult::Pending => return,
        crate::filepicker::PickerResult::Cancel => Vec::new(),
        crate::filepicker::PickerResult::Done(paths) => paths,
    };
    page.picker = None;
    let Some(path) = paths.into_iter().next() else { return };
    let Some(profile) = page.profile.and_then(|id| profiles.get(id)) else { return };
    let (profile_id, temporary) = (profile.id, profile.temporary);
    match purpose {
        PickerPurpose::Import => {
            let text = match std::fs::read_to_string(&path) {
                Ok(text) => Zeroizing::new(text),
                Err(err) => {
                    page.error = Some(tr!("Soubor nejde přečíst: {error}", error = err));
                    return;
                },
            };
            match read_import(&text) {
                Ok((kind, rows, skipped)) => {
                    let mut preview = ImportPreview { path, kind, rows, skipped, profile: profile_id };
                    mark_duplicates(&mut preview, temporary);
                    page.import = Some(preview);
                    page.error = None;
                    page.info = None;
                },
                Err(err) => page.error = Some(err),
            }
        },
        PickerPurpose::Export => {
            let Some(csv) = export_csv(profile_id, temporary) else {
                page.error = Some(t("Trezor je zamčený.").to_string());
                return;
            };
            match std::fs::write(&path, csv.as_bytes()) {
                Ok(()) => page.info = Some(tr!("Hesla jsou exportovaná do {file}.", file = path.display())),
                Err(err) => page.error = Some(tr!("Soubor nejde uložit: {error}", error = err)),
            }
        },
    }
}

// ---------------------------------------------------------------------------------------------
// Panel Hesla v boční liště (procházení a úpravy jako u záložek)
// ---------------------------------------------------------------------------------------------

/// Co má po panelu udělat hlavní smyčka.
pub enum PanelAction {
    /// Otevřít web položky.
    Open(crate::bookmarks::BookmarkAction),
    /// Otevřít Nastavení › Hesla.
    Manage,
}

thread_local! {
    /// Stav panelu v boční liště (jen vlákno rozhraní) – zvlášť od stránky nastavení.
    static PANEL: RefCell<(PageUi, Option<u64>)> = RefCell::new((PageUi::default(), None));
    /// Snímek (`cumulative_pass_nr`), ve kterém se panel naposledy kreslil.
    static PANEL_PASS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Panel boční lišty: hesla profilu aktivního tabu (jiný profil jde vybrat).
pub fn panel(ui: &mut egui::Ui, settings: &Settings, profiles: &Profiles, active_profile: u64) -> Option<PanelAction> {
    PANEL.with_borrow_mut(|(page, followed)| panel_inner(ui, settings, profiles, active_profile, page, followed))
}

fn panel_inner(
    ui: &mut egui::Ui,
    settings: &Settings,
    profiles: &Profiles,
    active_profile: u64,
    page: &mut PageUi,
    followed: &mut Option<u64>,
) -> Option<PanelAction> {
    let ctx = ui.ctx().clone();
    let mut action = None;

    // Panel byl zavřený (v minulém snímku se nekreslil) – ukázaná hesla znovu schovat
    // a rozbalenou položku sbalit.
    let pass = ctx.cumulative_pass_nr();
    let was_hidden = PANEL_PASS.with(|last| last.replace(pass)) + 1 < pass;
    if was_hidden {
        page.revealed.clear();
        page.pending = None;
        page.confirm_delete = None;
        page.info = None;
        ctx.data_mut(|d| d.remove::<Option<u64>>(egui::Id::new("pw_panel_open")));
    }

    let generation = state().lock_generation;
    if page.lock_generation != generation {
        page.lock_generation = generation;
        page.revealed.clear();
        page.pending = None;
        page.edit = None;
    }
    // Panel sleduje profil aktivního tabu; ruční výběr platí, dokud se aktivní profil nezmění.
    if *followed != Some(active_profile) {
        *followed = Some(active_profile);
        page.profile = Some(active_profile);
        page.revealed.clear();
        page.confirm_delete = None;
    }
    if page.profile.is_none_or(|id| profiles.get(id).is_none()) {
        page.profile = profiles.all().first().map(|p| p.id);
    }
    let Some(profile) = page.profile.and_then(|id| profiles.get(id)) else { return None };
    let (profile_id, temporary) = (profile.id, profile.temporary);

    let job = busy();
    if !has_master() && job != Some(Job::Create) {
        ui.add_space(6.0);
        ui.label(t("Hesla zatím nejsou nastavená – nejdřív je potřeba vytvořit hlavní heslo."));
        ui.add_space(6.0);
        if ui.button(t("Nastavit hesla…")).clicked() {
            action = Some(PanelAction::Manage);
        }
        return action;
    }

    if !is_unlocked() {
        if let Some(result) = take_result(Job::Unlock) {
            page.error = result.err();
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            crate::chrome::small_icon(ui, SmallIcon::Key);
            ui.label(t("Trezor hesel je zamčený."));
        });
        ui.add_space(4.0);
        let working = job.is_some();
        let field = ui.add_enabled(
            !working,
            egui::TextEdit::singleline(&mut *page.master1)
                .password(true)
                .hint_text(t("Hlavní heslo"))
                .desired_width(f32::INFINITY),
        );
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal(|ui| {
            let clicked =
                ui.add_enabled(!working && !page.master1.is_empty(), egui::Button::new(t("Odemknout"))).clicked();
            if (clicked || enter) && !working && !page.master1.is_empty() {
                unlock(&ctx, std::mem::take(&mut page.master1));
                page.error = None;
            }
            if working {
                ui.spinner();
            }
        });
        if let Some(err) = &page.error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        return action;
    }

    // Hlavička: profil, přidat, zamknout, správa.
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("pw_panel_profile")
            .selected_text(&profile.name)
            .width(ui.available_width() - 90.0)
            .show_ui(ui, |ui| {
                for p in profiles.all() {
                    if ui.selectable_label(p.id == profile_id, &p.name).clicked() {
                        page.profile = Some(p.id);
                        page.revealed.clear();
                        page.confirm_delete = None;
                    }
                }
            });
        if crate::chrome::small_icon_button(ui, SmallIcon::Plus, false, true)
            .on_hover_text(t("Přidat heslo"))
            .clicked()
        {
            page.edit = Some(EditForm {
                id: None,
                address: String::new(),
                name: String::new(),
                username: String::new(),
                password: Zeroizing::new(String::new()),
                note: String::new(),
                show_password: false,
                error: None,
            });
        }
        if crate::chrome::small_icon_button(ui, SmallIcon::Key, false, true)
            .on_hover_text(t("Zamknout teď"))
            .clicked()
        {
            lock();
        }
    });
    ui.add(
        egui::TextEdit::singleline(&mut page.search)
            .hint_text(t("Hledat web nebo uživatele"))
            .desired_width(f32::INFINITY),
    );
    if let Some(msg) = &page.info {
        ui.weak(msg);
    }
    if let Some(err) = &page.error {
        ui.colored_label(ui.visuals().error_fg_color, err);
    }
    ui.add_space(4.0);

    let needle = page.search.trim().to_lowercase();
    let rows: Vec<(u64, String, String, String, String)> = read(profile_id, temporary, |data| {
        let mut rows: Vec<_> = data
            .entries
            .iter()
            .filter(|e| {
                needle.is_empty()
                    || e.name.to_lowercase().contains(&needle)
                    || e.origin.to_lowercase().contains(&needle)
                    || e.username.to_lowercase().contains(&needle)
            })
            .map(|e| (e.id, e.name.clone(), e.origin.clone(), e.username.clone(), e.note.clone()))
            .collect();
        rows.sort_by(|a, b| a.1.to_lowercase().cmp(&b.1.to_lowercase()).then_with(|| a.3.cmp(&b.3)));
        rows
    })
    .unwrap_or_default();

    let open_id = egui::Id::new("pw_panel_open");
    let mut opened: Option<u64> = ui.ctx().data(|d| d.get_temp(open_id)).flatten();

    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        if rows.is_empty() {
            ui.weak(if needle.is_empty() {
                t("Pro tento profil zatím nejsou uložená žádná hesla.")
            } else {
                t("Nic nenalezeno.")
            });
        }
        for (id, name, origin, username, note) in rows {
            let is_open = opened == Some(id);
            // Řádek: šipka, název webu, uživatel pod ním. Klik = rozbalit, prostřední = otevřít web.
            let row = ui
                .horizontal(|ui| {
                    crate::chrome::small_icon(ui, if is_open { SmallIcon::ChevronDown } else { SmallIcon::ChevronRight });
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(egui::RichText::new(&name).strong()).truncate());
                        let user = if username.is_empty() { t("(bez jména)").to_string() } else { username.clone() };
                        ui.add(egui::Label::new(egui::RichText::new(user).weak()).truncate());
                    });
                    ui.allocate_space(egui::vec2(ui.available_width(), 0.0));
                })
                .response;
            let row = ui.interact(row.rect, egui::Id::new(("pw_panel_row", id)), egui::Sense::click());
            if row.hovered() {
                ui.painter().rect_filled(row.rect, 4.0, ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.4));
            }
            let row = row.on_hover_text(&origin);
            if row.clicked() {
                opened = if is_open { None } else { Some(id) };
                page.confirm_delete = None;
                page.info = None;
            }
            if row.middle_clicked() {
                if let Ok(url) = url::Url::parse(&origin) {
                    action = Some(PanelAction::Open(crate::bookmarks::BookmarkAction::Open {
                        url,
                        profile: profile_id,
                        engine: crate::Engine::Servo,
                        experimental: false,
                        new_tab: true,
                    }));
                }
            }

            if is_open {
                ui.indent(("pw_panel_detail", id), |ui| {
                    ui.horizontal(|ui| {
                        ui.weak(t("Uživatel:"));
                        ui.add(egui::Label::new(&username).truncate());
                        if !username.is_empty()
                            && crate::chrome::small_icon_button(ui, SmallIcon::Copy, false, true)
                                .on_hover_text(t("Kopírovat uživatele"))
                                .clicked()
                        {
                            ui.ctx().copy_text(username.clone());
                            page.info = Some(t("Uživatel je ve schránce.").to_string());
                        }
                    });
                    ui.horizontal(|ui| {
                        ui.weak(t("Heslo:"));
                        let shown = page.revealed.contains(&id);
                        if shown {
                            let secret = read(profile_id, temporary, |d| {
                                d.entries.iter().find(|e| e.id == id).map(|e| e.password.clone())
                            })
                            .flatten()
                            .unwrap_or_default();
                            ui.add(egui::Label::new(egui::RichText::new(secret).monospace()).truncate());
                        } else {
                            ui.label("••••••••");
                        }
                        let eye = if shown { SmallIcon::EyeOff } else { SmallIcon::Eye };
                        if crate::chrome::small_icon_button(ui, eye, false, true)
                            .on_hover_text(if shown { t("Skrýt heslo") } else { t("Ukázat heslo") })
                            .clicked()
                        {
                            if shown {
                                page.revealed.remove(&id);
                            } else {
                                page.pending = Some(Pending::Reveal(id));
                            }
                        }
                        if crate::chrome::small_icon_button(ui, SmallIcon::Copy, false, true)
                            .on_hover_text(t("Kopírovat heslo"))
                            .clicked()
                        {
                            page.pending = Some(Pending::Copy(id));
                        }
                    });
                    if !note.is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(&note).weak()).wrap());
                    }
                    ui.horizontal(|ui| {
                        if ui.button(t("Otevřít web")).clicked() {
                            if let Ok(url) = url::Url::parse(&origin) {
                                action = Some(PanelAction::Open(crate::bookmarks::BookmarkAction::Open {
                                    url,
                                    profile: profile_id,
                                    engine: crate::Engine::Servo,
                                    experimental: false,
                                    new_tab: false,
                                }));
                            }
                        }
                        if crate::chrome::small_icon_button(ui, SmallIcon::Edit, false, true)
                            .on_hover_text(t("Upravit"))
                            .clicked()
                        {
                            page.edit = read(profile_id, temporary, |d| {
                                d.entries.iter().find(|e| e.id == id).map(|e| EditForm {
                                    id: Some(id),
                                    address: e.origin.clone(),
                                    name: e.name.clone(),
                                    username: e.username.clone(),
                                    password: Zeroizing::new(e.password.clone()),
                                    note: e.note.clone(),
                                    show_password: false,
                                    error: None,
                                })
                            })
                            .flatten();
                        }
                        if page.confirm_delete == Some(id) {
                            if ui.button(t("Opravdu smazat")).clicked() {
                                if let Err(err) = delete_entry(profile_id, temporary, id) {
                                    page.error = Some(err);
                                }
                                page.revealed.remove(&id);
                                page.confirm_delete = None;
                            }
                        } else if crate::chrome::small_icon_button(ui, SmallIcon::Trash, false, true)
                            .on_hover_text(t("Smazat (natrvalo)"))
                            .clicked()
                        {
                            page.confirm_delete = Some(id);
                        }
                    });
                });
                ui.add_space(4.0);
            }
        }
        ui.add_space(8.0);
        if ui.link(t("Spravovat hesla…")).clicked() {
            action = Some(PanelAction::Manage);
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(open_id, opened));

    verify_dialog(&ctx, settings, profiles, page);
    edit_dialog(&ctx, settings, profiles, page);
    action
}

// ---------------------------------------------------------------------------------------------
// Část 2: stránka – nabídka účtů u pole, lišta „Uložit heslo?“, vyplnění
// ---------------------------------------------------------------------------------------------

/// Zpráva skriptu ve stránce (`audio::PASSWORD_JS`).
#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum PageMessage {
    /// Fokus v přihlašovacím poli; obdélník pole v CSS px vůči výřezu stránky.
    Focus {
        kind: String,
        #[serde(default)]
        pw: bool,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Blur,
    /// Odeslání formuláře s vyplněným heslem.
    Submit { user: String, pass: String },
}

impl Drop for PageMessage {
    fn drop(&mut self) {
        if let PageMessage::Submit { user, pass } = self {
            user.zeroize();
            pass.zeroize();
        }
    }
}

/// Nabídka účtů pod polem.
struct FieldPopup {
    origin: String,
    profile: u64,
    temporary: bool,
    /// Registrační formulář (nové heslo) – nabídnout silné heslo.
    new_form: bool,
    /// Obdélník pole v CSS px.
    field: egui::Rect,
    master: Zeroizing<String>,
    /// Uživatel pracuje v nabídce (myš nad ní nebo fokus v jejím poli) – `blur` ze stránky
    /// ji pak nezavře (klik do nabídky stránce fokus vezme).
    active: bool,
    /// Čas egui, kdy se nabídka poprvé nakreslila (klik do stránky po něm ji zavře).
    shown_at: Option<f64>,
}

/// Lišta „Uložit heslo pro …?“ nad stránkou.
struct SaveBar {
    origin: String,
    profile: u64,
    temporary: bool,
    username: String,
    password: Zeroizing<String>,
    master: Zeroizing<String>,
    error: Option<String>,
}

#[derive(Default)]
struct TabPasswords {
    popup: Option<FieldPopup>,
    save: Option<SaveBar>,
}

thread_local! {
    /// Nabídky a lišty po tabech (ID tabu) – jen vlákno rozhraní.
    static TABS: RefCell<HashMap<u64, TabPasswords>> = RefCell::new(HashMap::new());
}

/// Co má hlavní smyčka udělat po nabídce u pole.
pub enum PopupAction {
    /// Spustit skript ve stránce tabu (vyplnění).
    Fill(String),
    /// Otevřít Nastavení › Hesla.
    Manage,
}

/// Origin stránky tabu – bere se z tabu, ne ze zprávy stránky (ta by šla podvrhnout).
fn tab_origin(url: Option<&url::Url>) -> Option<String> {
    let url = url?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

/// Zprávy skriptu ze stránky tabu.
pub fn page_messages(
    tab: u64,
    profile: u64,
    temporary: bool,
    url: Option<&url::Url>,
    messages: Vec<String>,
    settings: &Settings,
) {
    let Some(origin) = tab_origin(url) else { return };
    TABS.with_borrow_mut(|tabs| {
        let state = tabs.entry(tab).or_default();
        for mut raw in messages {
            let parsed = serde_json::from_str::<PageMessage>(&raw);
            raw.zeroize();
            let Ok(message) = parsed else { continue };
            match &message {
                PageMessage::Focus { kind, pw, x, y, w, h } => {
                    if !settings.passwords_offer_fill || !has_master() {
                        continue;
                    }
                    let new_form = kind == "new" && *pw;
                    // Odemčený trezor bez účtů pro web a bez registrace = nic nenabízet.
                    if is_unlocked()
                        && !new_form
                        && accounts_for(profile, temporary, &origin).is_none_or(|list| list.is_empty())
                    {
                        state.popup = None;
                        continue;
                    }
                    state.popup = Some(FieldPopup {
                        origin: origin.clone(),
                        profile,
                        temporary,
                        new_form,
                        field: egui::Rect::from_min_size(egui::pos2(*x, *y), egui::vec2(*w, *h)),
                        master: Zeroizing::new(String::new()),
                        active: false,
                        shown_at: None,
                    });
                },
                PageMessage::Blur => {
                    // Rozepsané hlavní heslo v nabídce nezavírat.
                    if state.popup.as_ref().is_some_and(|p| p.master.is_empty() && !p.active) && busy().is_none() {
                        state.popup = None;
                    }
                },
                PageMessage::Submit { user, pass } => {
                    state.popup = None;
                    if !settings.passwords_offer_save || !has_master() || pass.is_empty() {
                        continue;
                    }
                    if is_unlocked()
                        && save_offer(profile, temporary, &origin, user, pass) == Some(SaveOffer::Nothing)
                    {
                        continue;
                    }
                    state.save = Some(SaveBar {
                        origin: origin.clone(),
                        profile,
                        temporary,
                        username: user.clone(),
                        password: Zeroizing::new(pass.clone()),
                        master: Zeroizing::new(String::new()),
                        error: None,
                    });
                },
            }
        }
    });
}

/// Zavřený tab – zapomenout jeho nabídky (i rozepsané heslo v liště).
pub fn forget_tab(tab: u64) {
    TABS.with_borrow_mut(|tabs| {
        tabs.remove(&tab);
    });
}

/// Skript, který vyplní pole, do kterého uživatel klikl (a jeho formulář).
/// `user = None` = jen heslo; `new_password` = do všech polí pro nové heslo.
pub fn fill_js(user: Option<&str>, password: &str, new_password: bool) -> String {
    let user = user.map(|u| serde_json::to_string(u).unwrap_or_default()).unwrap_or_else(|| "null".into());
    let password = serde_json::to_string(password).unwrap_or_default();
    format!(
        r#"(() => {{
  const W = window.__telsonPw;
  if (!W) return;
  // Bez kliknutí do pole (ikona klíče v adresním poli) = první viditelné pole hesla.
  if (!W.field || !W.field.isConnected) W.field = W.passwords(document)[0];
  if (!W.field) return;
  const set = (el, v) => {{
    const d = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value');
    d.set.call(el, v);
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  }};
  const root = W.root(W.field);
  const pws = W.passwords(root);
  const user = {user};
  const pass = {password};
  if (user !== null) {{
    const u = W.field.type === 'password' ? W.userField(root, pws[0]) : W.field;
    if (u) set(u, user);
  }}
  if ({new_password}) {{
    pws.filter(p => p.autocomplete !== 'current-password').forEach(p => set(p, pass));
  }} else {{
    const p = W.field.type === 'password' ? W.field : pws[0];
    if (p) set(p, pass);
  }}
}})();"#
    )
}

fn http_warning(ui: &mut egui::Ui, origin: &str, settings: &Settings) {
    if settings.passwords_warn_http && origin.starts_with("http:") {
        ui.horizontal(|ui| {
            crate::chrome::warning_icon(ui);
            ui.colored_label(
                ui.visuals().warn_fg_color,
                t("Nezabezpečené spojení (HTTP) – heslo může cestou někdo zachytit."),
            );
        });
    }
}

/// Malé pole s hlavním heslem a tlačítkem Odemknout (nabídka u pole, lišta uložení).
/// Vrací `true`, když má pole s hlavním heslem fokus.
fn inline_unlock(ui: &mut egui::Ui, ctx: &egui::Context, master: &mut Zeroizing<String>, width: f32) -> bool {
    let working = busy().is_some();
    let mut focused = false;
    ui.horizontal(|ui| {
        let field = ui.add_enabled(
            !working,
            egui::TextEdit::singleline(&mut **master)
                .password(true)
                .hint_text(t("Hlavní heslo"))
                .desired_width(width),
        );
        focused = field.has_focus();
        let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let clicked = ui.add_enabled(!working && !master.is_empty(), egui::Button::new(t("Odemknout"))).clicked();
        if (clicked || enter) && !working && !master.is_empty() {
            unlock(ctx, std::mem::take(master));
        }
        if working {
            ui.spinner();
        }
    });
    if let Some(Err(err)) = take_result(Job::Unlock) {
        ui.colored_label(ui.visuals().error_fg_color, err);
    }
    focused
}

thread_local! {
    /// Kde leží nabídka u pole (body egui) – myš nad ní nesmí propadnout do stránky.
    static POPUP_RECT: std::cell::Cell<Option<egui::Rect>> = const { std::cell::Cell::new(None) };
}

/// Je bod (body egui) nad nabídkou hesel? Pak klik nepatří stránce pod ní.
pub fn popup_contains(pos: egui::Pos2) -> bool {
    POPUP_RECT.with(|rect| rect.get().is_some_and(|r| r.expand(2.0).contains(pos)))
}

/// Nabídka účtů pod polem aktivního tabu. `page_rect` = plocha stránky (body egui),
/// `zoom` = přiblížení stránky (CSS px × zoom = body).
pub fn field_popup(
    ctx: &egui::Context,
    tab: u64,
    page_rect: egui::Rect,
    zoom: f32,
    url: Option<&url::Url>,
    settings: &Settings,
) -> Option<PopupAction> {
    POPUP_RECT.with(|rect| rect.set(None));
    TABS.with_borrow_mut(|tabs| {
        let state = tabs.get_mut(&tab)?;
        let popup = state.popup.as_mut()?;
        // Stránka mezitím přešla jinam – nabídka už nepatří k ní.
        if tab_origin(url).as_deref() != Some(popup.origin.as_str()) || !has_master() {
            state.popup = None;
            return None;
        }
        let zoom = zoom.max(0.1);
        let anchor = page_rect.min + egui::vec2(popup.field.min.x, popup.field.max.y + 2.0) * zoom;
        let mut action = None;
        let mut close = false;
        let mut field_focused = false;
        let now = ctx.input(|i| i.time);
        let shown_at = *popup.shown_at.get_or_insert(now);
        let area = egui::Area::new(egui::Id::new(("pw_field_popup", tab)))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor.min(page_rect.max - egui::vec2(290.0, 40.0)).max(page_rect.min))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(280.0);
                    http_warning(ui, &popup.origin, settings);
                    if !is_unlocked() {
                        ui.horizontal(|ui| {
                            crate::chrome::small_icon(ui, SmallIcon::Key);
                            ui.label(t("Uložená hesla jsou zamčená."));
                        });
                        field_focused = inline_unlock(ui, ctx, &mut popup.master, 170.0);
                        return;
                    }
                    let accounts = accounts_for(popup.profile, popup.temporary, &popup.origin).unwrap_or_default();
                    for account in &accounts {
                        if account_button(ui, account, &popup.origin).clicked() {
                            if let Some((user, password)) =
                                take_for_fill(popup.profile, popup.temporary, &popup.origin, account.id)
                            {
                                let user = (!user.is_empty()).then_some(user);
                                action = Some(PopupAction::Fill(fill_js(user.as_deref(), &password, false)));
                            }
                            close = true;
                        }
                    }
                    if popup.new_form {
                        if !accounts.is_empty() {
                            ui.separator();
                        }
                        if ui
                            .button(t("Navrhnout silné heslo"))
                            .on_hover_text(t("Vyplní nové heslo z generátoru; po odeslání ho Telson nabídne uložit."))
                            .clicked()
                        {
                            let password = generate(&settings.password_generator);
                            action = Some(PopupAction::Fill(fill_js(None, &password, true)));
                            close = true;
                        }
                    }
                    ui.separator();
                    if ui.link(t("Spravovat hesla…")).clicked() {
                        action = Some(PopupAction::Manage);
                        close = true;
                    }
                });
            });
        popup.active = field_focused || area.response.contains_pointer();
        POPUP_RECT.with(|rect| rect.set(Some(area.response.rect)));
        // Zavře ji Esc nebo klik jinam – i do stránky, ale jen klik začatý až po zobrazení
        // nabídky (fokus pole přijde už při stisku, nabídku otevírá tentýž klik).
        let pressed_after = ctx.input(|i| i.pointer.press_start_time()).is_some_and(|t| t > shown_at);
        if ctx.input(|i| i.key_pressed(egui::Key::Escape))
            || (area.response.clicked_elsewhere() && pressed_after && popup.master.is_empty() && busy().is_none())
        {
            close = true;
        }
        if close {
            POPUP_RECT.with(|rect| rect.set(None));
            state.popup = None;
        }
        action
    })
}

/// Lišta „Uložit heslo pro …?“ nad stránkou aktivního tabu.
pub fn save_bar(ui: &mut egui::Ui, tab: u64, settings: &Settings) {
    let ctx = ui.ctx().clone();
    TABS.with_borrow_mut(|tabs| {
        let Some(state) = tabs.get_mut(&tab) else { return };
        let Some(bar) = state.save.as_mut() else { return };
        // Po odemčení: heslo už může být uložené (nebo web na seznamu „Nikdy“).
        let offer = save_offer(bar.profile, bar.temporary, &bar.origin, &bar.username, &bar.password);
        if offer == Some(SaveOffer::Nothing) {
            state.save = None;
            return;
        }
        let mut close = false;
        egui::Panel::top(egui::Id::new(("pw_save_bar", tab))).show_inside(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                crate::chrome::small_icon(ui, SmallIcon::Key);
                ui.strong(tr!("Uložit heslo pro {site}?", site = site_name(&bar.origin)));
                ui.label(t("Uživatel:"));
                ui.add(egui::TextEdit::singleline(&mut bar.username).desired_width(180.0));
                match offer {
                    None => {
                        ui.label(t("Trezor je zamčený:"));
                        inline_unlock(ui, &ctx, &mut bar.master, 160.0);
                    },
                    Some(SaveOffer::New) => {
                        if ui.button(t("Uložit")).clicked() {
                            match add_entry(bar.profile, bar.temporary, &bar.origin, "", &bar.username, &bar.password, "") {
                                Ok(_) => close = true,
                                Err(err) => bar.error = Some(err),
                            }
                        }
                    },
                    Some(SaveOffer::Update(id)) => {
                        if ui.button(t("Přepsat")).on_hover_text(t("Nahradit uložené heslo tohoto uživatele")).clicked() {
                            match update_password(bar.profile, bar.temporary, id, &bar.password) {
                                Ok(()) => close = true,
                                Err(err) => bar.error = Some(err),
                            }
                        }
                        if ui.button(t("Uložit jako nové")).clicked() {
                            match add_entry(bar.profile, bar.temporary, &bar.origin, "", &bar.username, &bar.password, "") {
                                Ok(_) => close = true,
                                Err(err) => bar.error = Some(err),
                            }
                        }
                    },
                    Some(SaveOffer::Nothing) => {},
                }
                if ui.add_enabled(offer.is_some(), egui::Button::new(t("Nikdy pro tento web"))).clicked() {
                    match add_never(bar.profile, bar.temporary, &bar.origin) {
                        Ok(()) => close = true,
                        Err(err) => bar.error = Some(err),
                    }
                }
                if ui.button(t("Teď ne")).clicked() {
                    close = true;
                }
            });
            http_warning(ui, &bar.origin, settings);
            if let Some(err) = &bar.error {
                ui.colored_label(ui.visuals().error_fg_color, err);
            }
            ui.add_space(4.0);
        });
        if close {
            state.save = None;
        }
    });
}

/// Ikona klíče v adresním poli: web má uložená hesla (jen u odemčeného trezoru).
/// Klik = seznam účtů k vyplnění a „Spravovat hesla…“.
pub fn key_button(
    ui: &mut egui::Ui,
    profile: u64,
    temporary: bool,
    url: Option<&url::Url>,
) -> Option<PopupAction> {
    let origin = tab_origin(url)?;
    let accounts = accounts_for(profile, temporary, &origin)?;
    if accounts.is_empty() {
        return None;
    }
    let button = ui
        .add(crate::chrome::field_button(crate::chrome::ToolIcon::Key))
        .on_hover_text(crate::i18n::tn(accounts.len() as u64, [
            "Pro tento web je uložené {n} heslo",
            "Pro tento web jsou uložená {n} hesla",
            "Pro tento web je uložených {n} hesel",
        ]));
    let mut action = None;
    egui::Popup::from_toggle_button_response(&button).show(|ui| {
        ui.set_min_width(220.0);
        ui.weak(t("Vyplnit přihlášení:"));
        for account in &accounts {
            if account_button(ui, account, &origin).clicked() {
                if let Some((user, password)) = take_for_fill(profile, temporary, &origin, account.id) {
                    let user = (!user.is_empty()).then_some(user);
                    action = Some(PopupAction::Fill(fill_js(user.as_deref(), &password, false)));
                }
                ui.close();
            }
        }
        ui.separator();
        if ui.button(t("Spravovat hesla…")).clicked() {
            action = Some(PopupAction::Manage);
            ui.close();
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open() {
        let salt = [7u8; 16];
        let kdf = Kdf { m: 1024, t: 1, p: 1 };
        let key = derive_key("heslo", &salt, kdf).unwrap();
        let bytes = seal(&key, &salt, kdf, b"obsah").unwrap();
        assert_eq!(parse_header(&bytes).unwrap().0, salt);
        assert_eq!(open_sealed(&key, &bytes).unwrap().as_slice(), b"obsah");
        let wrong = derive_key("jine", &salt, kdf).unwrap();
        assert!(open_sealed(&wrong, &bytes).is_none());
        // Změněná hlavička (AAD) = nejde otevřít.
        let mut tampered = bytes.clone();
        tampered[9] ^= 1;
        assert!(open_sealed(&key, &tampered).is_none());
    }

    #[test]
    fn generator_uses_all_classes() {
        let options = GeneratorOptions::default();
        for _ in 0..50 {
            let pw = generate(&options);
            assert_eq!(pw.chars().count(), 20);
            assert!(pw.chars().any(|c| c.is_ascii_lowercase()));
            assert!(pw.chars().any(|c| c.is_ascii_uppercase()));
            assert!(pw.chars().any(|c| c.is_ascii_digit()));
            assert!(!pw.chars().any(|c| AMBIGUOUS.contains(c)));
        }
    }

    #[test]
    fn csv_formats() {
        let chrome = "name,url,username,password,note\nEx,https://www.example.com/login,jan,\"a,\"\"b\",\n";
        let (kind, rows, skipped) = read_import(chrome).unwrap();
        assert_eq!(kind, CsvKind::Chrome);
        assert_eq!(skipped, 0);
        assert_eq!(rows[0].origin, "https://www.example.com");
        assert_eq!(rows[0].password.as_str(), "a,\"b");
        let firefox = "\"url\",\"username\",\"password\",\"httpRealm\",\"formActionOrigin\",\"guid\"\n\"http://x.cz:8080\",\"u\",\"p\",,\"\",\"{1}\"\n";
        let (kind, rows, _) = read_import(firefox).unwrap();
        assert_eq!(kind, CsvKind::Firefox);
        assert_eq!(rows[0].origin, "http://x.cz:8080");
        let bitwarden = "folder,favorite,type,name,notes,fields,reprompt,login_uri,login_username,login_password,login_totp\n,,login,A,,,0,https://a.cz,u,p,\n,,note,B,text,,0,,,,\n";
        let (kind, rows, skipped) = read_import(bitwarden).unwrap();
        assert_eq!(kind, CsvKind::Bitwarden);
        assert_eq!(rows.len(), 1);
        assert_eq!(skipped, 1);
    }

    #[test]
    fn same_site() {
        assert!(site_matches("https://seznam.cz", "https://login.seznam.cz"));
        assert!(site_matches("https://www.seznam.cz", "https://seznam.cz"));
        assert!(site_matches("http://example.com", "https://example.com"));
        assert!(!site_matches("https://example.com", "http://example.com"));
        assert!(!site_matches("https://a.co.uk", "https://b.co.uk"));
        assert!(site_matches("https://x.bbc.co.uk", "https://www.bbc.co.uk"));
        assert!(!site_matches("https://example.com", "https://example.com:8443"));
        assert!(!site_matches("https://evil-seznam.cz", "https://seznam.cz"));
    }

    #[test]
    fn origins() {
        assert_eq!(origin_of("example.com/a?b").as_deref(), Some("https://example.com"));
        assert_eq!(origin_of("http://Example.com:80/").as_deref(), Some("http://example.com"));
        assert_eq!(origin_of("android://abc@com.app").as_deref(), None);
        assert_eq!(site_name("https://www.seznam.cz"), "seznam.cz");
    }
}
