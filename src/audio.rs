//! Zvuk v tabech: pozná, že stránka přehrává zvuk, a umí ji ztlumit.
//!
//! Obě jádra dostanou do stránky malý skript, který sleduje prvky `<video>`
//! a `<audio>` a změnu (hraje / nehraje) oznámí zprávou do konzole se značkou
//! `__telson_audio:`. Telson tu zprávu zachytí (do konzole ji nepustí).
//!
//! Ztlumení: Blink (CEF) umí ztlumit celou stránku sám; Servo to zatím neumí,
//! tak ztlumíme mediální prvky skriptem (i ty, které stránka přidá později).
//! Zvuk z Web Audio API skript nepozná.
//!
//! Stejnou cestou hlásí stránka v Servu i posun a velikost obsahu (`__telson_scroll:`)
//! – Servo posuvníky nekreslí, kreslí je Telson vedle stránky.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use servo::{LoadStatus, WebView, WebViewId};

/// Značka zprávy do konzole.
pub const MARKER: &str = "__telson_audio:";

/// Skript, který hlídá přehrávání (vloží se jednou do každé stránky / rámu).
pub const DETECT_JS: &str = r#"(() => {
  if (window.__telsonAudio) return;
  window.__telsonAudio = true;
  let last = -1;
  const report = () => {
    const playing = Array.from(document.querySelectorAll('video, audio')).some(m =>
      !m.paused && !m.ended && m.readyState > 2 && m.volume > 0 &&
      (!m.muted || m.dataset.telsonMuted));
    const value = playing ? 1 : 0;
    if (value !== last) { last = value; console.log('__telson_audio:' + value); }
  };
  for (const e of ['play', 'playing', 'pause', 'ended', 'volumechange', 'emptied']) {
    document.addEventListener(e, report, true);
  }
  setInterval(report, 2000);
})();"#;

/// Značka zprávy „stáhni tento odkaz“ (Servo stahovat neumí, stahuje Telson).
pub const DOWNLOAD_MARKER: &str = "__telson_download:";

/// Skript, který zachytí kliknutí na odkazy ke stažení (atribut `download` nebo
/// typický soubor ke stažení podle přípony) a pošle je Telsonu.
pub const DOWNLOAD_JS: &str = r#"(() => {
  if (window.__telsonDownloads) return;
  window.__telsonDownloads = true;
  const EXT = /\.(zip|7z|rar|tar|gz|tgz|bz2|xz|zst|exe|msi|dmg|deb|rpm|appimage|apk|iso|img|bin|stl|3mf|step|stp|obj|gcode|bgcode|pdf|epub|mp3|flac|wav|ogg|mp4|mkv|avi|mov|webm|docx?|xlsx?|pptx?|odt|ods|odp|csv|torrent)$/i;
  document.addEventListener('click', e => {
    if (e.button !== 0 || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
    const a = e.target && e.target.closest ? e.target.closest('a[href]') : null;
    if (!a) return;
    let url;
    try { url = new URL(a.href, location.href); } catch (_) { return; }
    if (url.protocol !== 'http:' && url.protocol !== 'https:') return;
    if (a.hasAttribute('download') || EXT.test(url.pathname)) {
      e.preventDefault();
      console.log('__telson_download:' + url.href);
    }
  }, true);
})();"#;

/// Značka zprávy o výsledku hledání na stránce (`__telson_find:počet,aktivní`).
pub const FIND_MARKER: &str = "__telson_find:";

/// Pomocník pro hledání na stránce (Ctrl+F) – Servo 0.8 hledání v API nemá.
/// Nálezy obalí do `<mark>`, aktivní zvýrazní jinou barvou a posune na něj stránku.
/// Až Servo hledání přidá, nahradíme ho (viz NAPADY – Sledovat nové verze Serva).
const FIND_HELPER_JS: &str = r#"
if (!window.__telsonFind) window.__telsonFind = {
  marks: [], index: -1, text: null, cs: false,
  report() { console.log('__telson_find:' + this.marks.length + ',' + (this.index + 1)); },
  clear() {
    for (const m of this.marks) {
      const p = m.parentNode;
      if (!p) continue;
      p.replaceChild(document.createTextNode(m.textContent), m);
      p.normalize();
    }
    this.marks = []; this.index = -1; this.text = null;
  },
  search(text, cs) {
    this.clear();
    this.text = text; this.cs = cs;
    if (!text || !document.body) return;
    const needle = cs ? text : text.toLowerCase();
    const skip = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEXTAREA', 'TEMPLATE']);
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT, {
      acceptNode(n) {
        const p = n.parentNode;
        if (!p || skip.has(p.nodeName)) return NodeFilter.FILTER_REJECT;
        return n.data.trim() ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_REJECT;
      }
    });
    const nodes = [];
    while (walker.nextNode()) nodes.push(walker.currentNode);
    for (const node of nodes) {
      const data = node.data;
      const hay = cs ? data : data.toLowerCase();
      let pos = hay.indexOf(needle);
      if (pos < 0) continue;
      const frag = document.createDocumentFragment();
      let last = 0;
      while (pos >= 0 && this.marks.length < 5000) {
        frag.appendChild(document.createTextNode(data.slice(last, pos)));
        const m = document.createElement('mark');
        m.textContent = data.slice(pos, pos + needle.length);
        m.style.cssText = 'background:#ffe14d;color:#000;border-radius:2px';
        frag.appendChild(m);
        this.marks.push(m);
        last = pos + needle.length;
        pos = hay.indexOf(needle, last);
      }
      frag.appendChild(document.createTextNode(data.slice(last)));
      node.parentNode.replaceChild(frag, node);
    }
  },
  activate(i) {
    const old = this.marks[this.index];
    if (old) old.style.background = '#ffe14d';
    this.index = i;
    const m = this.marks[i];
    if (m) {
      m.style.background = '#ff9632';
      m.scrollIntoView({ block: 'center', inline: 'nearest' });
    }
  },
  run(text, cs, forward, next) {
    if (text !== this.text || cs !== this.cs || !this.marks.length || !this.marks[0].isConnected) {
      this.search(text, cs);
      if (this.marks.length) this.activate(forward ? 0 : this.marks.length - 1);
    } else if (next && this.marks.length) {
      const n = this.marks.length;
      this.activate((this.index + (forward ? 1 : n - 1)) % n);
    }
    this.report();
  }
};
"#;

/// Hledání na stránce: nové hledání, nebo další/předchozí nález (`next`).
pub fn find_js(text: &str, forward: bool, match_case: bool, next: bool) -> String {
    let text = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into());
    format!("(() => {{ {FIND_HELPER_JS} window.__telsonFind.run({text}, {match_case}, {forward}, {next}); }})();")
}

/// Ukončí hledání a odstraní zvýraznění nálezů.
pub const STOP_FIND_JS: &str = "(() => { if (window.__telsonFind) window.__telsonFind.clear(); })();";

/// Výsledek hledání ze zprávy konzole: (počet nálezů, pořadí aktivního od 1).
fn parse_find(message: &str) -> Option<(usize, usize)> {
    let rest = message.trim().strip_prefix(FIND_MARKER)?;
    let (count, active) = rest.split_once(',')?;
    Some((count.trim().parse().ok()?, active.trim().parse().ok()?))
}

/// Značka zprávy o posunu stránky.
pub const SCROLL_MARKER: &str = "__telson_scroll:";

/// Skript, který hlásí posun a velikost stránky (pro posuvníky v Servu).
pub const SCROLL_JS: &str = r#"(() => {
  if (window.__telsonScroll) return;
  window.__telsonScroll = true;
  let last = '';
  let pending = false;
  const report = () => {
    pending = false;
    const e = document.scrollingElement || document.documentElement;
    if (!e) return;
    const v = [e.scrollLeft, e.scrollTop, e.scrollWidth, e.scrollHeight, e.clientWidth, e.clientHeight]
      .map(n => Math.round(n)).join(',');
    if (v !== last) { last = v; console.log('__telson_scroll:' + v); }
  };
  const schedule = () => { if (!pending) { pending = true; requestAnimationFrame(report); } };
  addEventListener('scroll', schedule, { passive: true });
  addEventListener('resize', schedule);
  setInterval(report, 1000);
  report();
})();"#;

/// Značka zpráv skriptu hesel (`__telson_pw:` + JSON) – krok89, viz `passwords.rs`.
pub const PASSWORD_MARKER: &str = "__telson_pw:";

/// Skript hesel: hlídá přihlašovací pole (fokus → nabídka účtů) a odeslání formuláře
/// (→ nabídka uložení). Jen hlavní rám stránky. Pomocné funkce nechává ve
/// `window.__telsonPw` pro vyplnění (`passwords::fill_js`).
pub const PASSWORD_JS: &str = r#"(() => {
  if (window.__telsonPw) return;
  const W = window.__telsonPw = { open: false, lastSent: '' };
  const send = o => console.log('__telson_pw:' + JSON.stringify(o));
  W.visible = el => {
    const r = el.getBoundingClientRect();
    const s = getComputedStyle(el);
    return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none' && !el.disabled;
  };
  W.passwords = root => Array.from(root.querySelectorAll('input[type=password]')).filter(W.visible);
  const textual = i => ['text', 'email', 'tel', ''].includes((i.getAttribute('type') || '').toLowerCase());
  W.userField = (root, pw) => {
    const inputs = Array.from(root.querySelectorAll('input')).filter(i => textual(i) && W.visible(i));
    const named = inputs.find(i => /username|email/.test(i.autocomplete || ''));
    if (named) return named;
    let prev = null;
    for (const i of inputs) {
      if (!pw || (i.compareDocumentPosition(pw) & Node.DOCUMENT_POSITION_FOLLOWING)) prev = i;
    }
    return prev;
  };
  W.root = el => el.form || document;
  const kind = root => {
    const pws = W.passwords(root);
    return pws.some(p => p.autocomplete === 'new-password') || pws.length >= 2 ? 'new' : 'login';
  };
  const relevant = el => {
    if (!(el instanceof HTMLInputElement) || !W.visible(el)) return false;
    if (el.type === 'password') return true;
    if (!textual(el)) return false;
    const pws = W.passwords(W.root(el));
    return pws.length > 0 && W.userField(W.root(el), pws[0]) === el;
  };
  const report = el => {
    if (!relevant(el)) return;
    W.field = el;
    W.open = true;
    W.focusedAt = Date.now();
    const r = el.getBoundingClientRect();
    send({ t: 'focus', kind: kind(W.root(el)), pw: el.type === 'password', x: r.left, y: r.top, w: r.width, h: r.height });
  };
  document.addEventListener('focusin', e => report(e.target), true);
  // Klik do pole, které už fokus má (např. `autofocus` dřív, než se skript vložil, nebo
  // nabídka zavřená Esc) – focusin nepřijde, nabídku otevře klik.
  document.addEventListener('mousedown', e => {
    if (e.target === document.activeElement) report(e.target);
  }, true);
  const hide = () => { if (W.open) { W.open = false; send({ t: 'blur' }); } };
  document.addEventListener('focusout', e => { if (e.target === W.field) setTimeout(() => { if (document.activeElement !== W.field) hide(); }, 150); }, true);
  // Posun hned po kliknutí (stránka posouvá pole do výřezu) nabídku nezavírá.
  window.addEventListener('scroll', () => { if (Date.now() - (W.focusedAt || 0) > 400) hide(); }, { passive: true, capture: true });
  window.addEventListener('resize', hide);
  const capture = root => {
    const pws = W.passwords(root).filter(p => p.value);
    if (!pws.length) return;
    const pw = pws[pws.length - 1];
    const u = W.userField(root, pws[0]);
    const user = u ? u.value : '';
    const key = user + '\u0000' + pw.value;
    if (W.lastSent === key) return;
    W.lastSent = key;
    send({ t: 'submit', user: user, pass: pw.value });
  };
  document.addEventListener('submit', e => capture(e.target), true);
  document.addEventListener('click', e => {
    const b = e.target.closest && e.target.closest('button, input[type=submit], input[type=image], [role=button]');
    if (b) capture(b.form || document);
  }, true);
  document.addEventListener('keydown', e => {
    if (e.key === 'Enter' && e.target instanceof HTMLInputElement) capture(W.root(e.target));
  }, true);
  window.addEventListener('pagehide', () => capture(document), true);
})();"#;

/// Posun a velikost stránky (v CSS pixelech).
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ScrollInfo {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub client_width: f32,
    pub client_height: f32,
}

impl ScrollInfo {
    /// Jde stránka posouvat svisle / vodorovně?
    pub fn vertical(&self) -> bool {
        self.height > self.client_height + 1.0
    }

    pub fn horizontal(&self) -> bool {
        self.width > self.client_width + 1.0
    }
}

/// Zpráva o posunu stránky.
pub fn parse_scroll(message: &str) -> Option<ScrollInfo> {
    let values: Vec<f32> = message
        .trim()
        .strip_prefix(SCROLL_MARKER)?
        .split(',')
        .map(|v| v.trim().parse().unwrap_or(0.0))
        .collect();
    let [x, y, width, height, client_width, client_height] = values[..] else { return None };
    Some(ScrollInfo {
        x,
        y,
        width,
        height,
        client_width,
        client_height,
    })
}

/// Skript, který posune stránku.
pub fn scroll_to_js(x: f32, y: f32) -> String {
    format!("window.scrollTo({:.0}, {:.0});", x.max(0.0), y.max(0.0))
}

/// Skript, který ztlumí (nebo vrátí zvuk) mediálním prvkům stránky – pro Servo.
pub fn mute_js(muted: bool) -> String {
    format!(
        r#"(() => {{
  window.__telsonMuted = {muted};
  const apply = () => document.querySelectorAll('video, audio').forEach(m => {{
    if (window.__telsonMuted) {{
      if (!m.muted) {{ m.muted = true; m.dataset.telsonMuted = '1'; }}
    }} else if (m.dataset.telsonMuted) {{
      m.muted = false; delete m.dataset.telsonMuted;
    }}
  }});
  apply();
  if (!window.__telsonMuteObserver) {{
    window.__telsonMuteObserver = new MutationObserver(() => {{ if (window.__telsonMuted) apply(); }});
    window.__telsonMuteObserver.observe(document.documentElement, {{ childList: true, subtree: true }});
  }}
}})();"#
    )
}

/// Zpráva do konzole od skriptu → hraje / nehraje. `None` = obyčejná zpráva stránky.
pub fn parse(message: &str) -> Option<bool> {
    message.trim().strip_prefix(MARKER).map(|v| v.trim() == "1")
}

/// Stav zvuku stránek jedné instance Serva (výchozí profil nebo proces profilu).
#[derive(Default)]
pub struct ServoAudio {
    playing: RefCell<HashMap<WebViewId, bool>>,
    muted: RefCell<HashSet<WebViewId>>,
    scroll: RefCell<HashMap<WebViewId, ScrollInfo>>,
    /// Odkazy ke stažení, které stránka poslala (Telson je stáhne).
    downloads: RefCell<HashMap<WebViewId, Vec<String>>>,
    /// Výsledek hledání na stránce: (počet nálezů, aktivní od 1).
    find: RefCell<HashMap<WebViewId, (usize, usize)>>,
    /// Zprávy skriptu hesel (JSON bez značky) – vyzvedne je Telson.
    passwords: RefCell<HashMap<WebViewId, Vec<String>>>,
}

impl ServoAudio {
    /// Volat z `notify_load_status_changed`: po načtení vloží skripty.
    pub fn on_load_status(&self, webview: &WebView, status: LoadStatus) {
        match status {
            LoadStatus::Started => {
                self.playing.borrow_mut().remove(&webview.id());
                self.find.borrow_mut().remove(&webview.id());
            },
            LoadStatus::HeadParsed => {
                // Posuvníky a stahování co nejdřív (stránka se může používat dřív,
                // než se celá načte).
                webview.evaluate_javascript(SCROLL_JS, |_| {});
                webview.evaluate_javascript(DOWNLOAD_JS, |_| {});
                webview.evaluate_javascript(PASSWORD_JS, |_| {});
            },
            LoadStatus::Complete => {
                webview.evaluate_javascript(PASSWORD_JS, |_| {});
                webview.evaluate_javascript(DETECT_JS, |_| {});
                webview.evaluate_javascript(SCROLL_JS, |_| {});
                webview.evaluate_javascript(DOWNLOAD_JS, |_| {});
                if self.muted.borrow().contains(&webview.id()) {
                    webview.evaluate_javascript(mute_js(true), |_| {});
                }
            },
            _ => {},
        }
    }

    /// Volat ze `show_console_message`. Vrací `true`, když šlo o zprávu o zvuku.
    pub fn on_console_message(&self, webview: &WebView, message: &str) -> bool {
        if let Some(json) = message.trim().strip_prefix(PASSWORD_MARKER) {
            self.passwords.borrow_mut().entry(webview.id()).or_default().push(json.to_string());
            return true;
        }
        if let Some(url) = message.trim().strip_prefix(DOWNLOAD_MARKER) {
            self.downloads.borrow_mut().entry(webview.id()).or_default().push(url.trim().to_string());
            return true;
        }
        if let Some(result) = parse_find(message) {
            self.find.borrow_mut().insert(webview.id(), result);
            return true;
        }
        if let Some(info) = parse_scroll(message) {
            self.scroll.borrow_mut().insert(webview.id(), info);
            return true;
        }
        match parse(message) {
            Some(playing) => {
                self.playing.borrow_mut().insert(webview.id(), playing);
                true
            },
            None => false,
        }
    }

    pub fn is_playing(&self, webview: WebViewId) -> bool {
        self.playing.borrow().get(&webview).copied().unwrap_or(false)
    }

    pub fn set_muted(&self, webview: &WebView, muted: bool) {
        if muted {
            self.muted.borrow_mut().insert(webview.id());
        } else {
            self.muted.borrow_mut().remove(&webview.id());
        }
        webview.evaluate_javascript(mute_js(muted), |_| {});
    }

    pub fn forget(&self, webview: WebViewId) {
        self.playing.borrow_mut().remove(&webview);
        self.muted.borrow_mut().remove(&webview);
        self.scroll.borrow_mut().remove(&webview);
        self.downloads.borrow_mut().remove(&webview);
        self.passwords.borrow_mut().remove(&webview);
        self.find.borrow_mut().remove(&webview);
    }

    /// Hledání na stránce (výsledek přijde zprávou konzole).
    pub fn find(&self, webview: &WebView, text: &str, forward: bool, match_case: bool, next: bool) {
        if text.is_empty() {
            self.stop_find(webview);
            return;
        }
        webview.evaluate_javascript(find_js(text, forward, match_case, next), |_| {});
    }

    pub fn stop_find(&self, webview: &WebView) {
        self.find.borrow_mut().remove(&webview.id());
        webview.evaluate_javascript(STOP_FIND_JS, |_| {});
    }

    /// Poslední výsledek hledání: (počet nálezů, aktivní od 1).
    pub fn find_result(&self, webview: WebViewId) -> Option<(usize, usize)> {
        self.find.borrow().get(&webview).copied()
    }

    /// Odkazy ke stažení, které stránka poslala od minula.
    /// Zprávy skriptu hesel od minula.
    pub fn take_password_messages(&self, webview: WebViewId) -> Vec<String> {
        self.passwords.borrow_mut().remove(&webview).unwrap_or_default()
    }

    pub fn take_downloads(&self, webview: WebViewId) -> Vec<String> {
        self.downloads.borrow_mut().remove(&webview).unwrap_or_default()
    }

    /// Poslední známý posun a velikost stránky.
    pub fn scroll(&self, webview: WebViewId) -> Option<ScrollInfo> {
        self.scroll.borrow().get(&webview).copied()
    }

    /// Posune stránku (posuvník Telsonu). Hodnotu zapíšeme hned, ať posuvník nečeká
    /// na odpověď stránky.
    pub fn scroll_to(&self, webview: &WebView, x: f32, y: f32) {
        if let Some(info) = self.scroll.borrow_mut().get_mut(&webview.id()) {
            info.x = x.clamp(0.0, (info.width - info.client_width).max(0.0));
            info.y = y.clamp(0.0, (info.height - info.client_height).max(0.0));
        }
        webview.evaluate_javascript(scroll_to_js(x, y), |_| {});
    }
}
