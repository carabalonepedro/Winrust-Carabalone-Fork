//! Cine: films and series of the catalogue, and where each can be seen. Only the screen: cine.exe does the asking
//! (`cine_link`), the player plays.
//! Rule: the state is never borrowed across a call that can send a message to this window.
use crate::{
    cine_link::{Cut, EVENT, Key, Link, News, Pixels},
    draw,
    gui::*,
    theme,
};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap, ptr::null_mut};
use windows_sys::Win32::{Graphics::Gdi::*, UI::Shell::ShellExecuteW};
use winrust_common::{
    motion,
    style::{pal, tok},
    t, tf,
};

const SEARCH: usize = 10;
const BACK: usize = 11;
const ADDONS: usize = 12;
const ADD: usize = 13;
const RETRY: usize = 14;
const STOP: usize = 15;
const SEASON: usize = 16;
const PARTS: usize = 17;
const KINDS: usize = 20; // three segments
const FIND: usize = 30; // keys only
const RELOAD: usize = 31;

const STEP: usize = 1; // timer: a frame of a movement
const TYPED: usize = 2; // timer: the typing has paused

const BAR: i32 = 56; // the row of controls
const FILM: i32 = 60; // the strip of the film that runs
const EDGE: i32 = 32;
const CARD: (i32, i32) = (150, 225);
const COVER: (i32, i32) = (220, 330);
const LINE: i32 = 60;
const HOVER: i32 = 5000; // keys of motion::hover

#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Page {
    #[default]
    Shelf,
    Title,
    Addons,
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Shelf,
    Meta,
    Streams,
    Addons,
    Play,
}

impl Want {
    fn page(self) -> Page {
        match self {
            Want::Shelf => Page::Shelf,
            Want::Addons => Page::Addons,
            _ => Page::Title,
        }
    }
}

#[derive(Clone, Default)]
struct Title {
    id: String,
    kind: String,
    name: String,
    year: String,
    poster: String,
}

struct Part {
    id: String,
    season: u64,
    n: u64,
    name: String,
}

struct Source {
    addon: String,
    name: String,
    about: String,
    how: String,
}

/// The title that is looked at.
#[derive(Default)]
struct Open {
    of: Title,
    facts: String,
    about: String,
    back: String,
    parts: Vec<Part>,
    seasons: Vec<u64>,
    season: u64,
    /// The episode whose sources are shown.
    part: Option<usize>,
    sources: Option<Vec<Source>>,
    /// Addons that did not answer about it.
    bad: Vec<String>,
    /// The number of the answer the sources came with.
    asked: u64,
}

struct Addon {
    id: String,
    name: String,
    about: String,
    ok: bool,
    streams: bool,
}

enum Pic {
    Asked,
    None,
    Here { bmp: HBITMAP, size: (i32, i32), since: u64 },
}
impl Drop for Pic {
    fn drop(&mut self) {
        if let Pic::Here { bmp, .. } = self {
            unsafe { DeleteObject(*bmp) };
        }
    }
}

struct Running {
    state: String,
    title: String,
    error: String,
    done: u64,
    total: u64,
    speed: f64,
}

#[derive(Default)]
struct State {
    link: Option<Link>,
    page: Page,
    query: String,
    kind: usize,
    /// What the addons put forward, kept for when the search is emptied.
    front: Vec<Title>,
    titles: Vec<Title>,
    /// Those of the chosen kind.
    shown: Vec<usize>,
    open: Open,
    addons: Vec<Addon>,
    wait: Vec<(u64, Want)>,
    error: Option<String>,
    /// Why there is no cine.exe to ask: nothing works any more.
    dead: Option<String>,
    at: usize,
    /// The keyboard was used last: it is shown where it stands.
    keys: bool,
    hot: Option<usize>,
    /// The pointer is over the bin of the line it is on.
    bin: bool,
    scroll: i32,
    slide: motion::Slide,
    /// Where the pages below were left.
    left: Vec<(Page, usize, i32)>,
    pics: HashMap<Key, Pic>,
    film: Option<Running>,
}

thread_local!(static S: RefCell<State> = RefCell::default());

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    S.with_borrow_mut(f)
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

fn title(v: &Value) -> Title {
    Title {
        id: string(&v["id"]),
        kind: string(&v["kind"]),
        name: string(&v["name"]),
        year: string(&v["year"]),
        poster: string(&v["poster"]),
    }
}

/// The segment a title belongs under.
fn kind_of(kind: &str) -> usize {
    match kind {
        "movie" => 0,
        "series" | "anime" => 1,
        _ => 2,
    }
}

impl State {
    fn ask(&mut self, want: Want, v: Value) -> u64 {
        let Some(l) = &mut self.link else { return 0 };
        let n = l.ask(v);
        self.wait.retain(|x| x.1 != want);
        self.wait.push((n, want));
        n
    }

    fn waits(&self, want: Want) -> bool {
        self.wait.iter().any(|x| x.1 == want)
    }

    /// The titles are new: another kind is shown when the chosen one has none, or when only it has the very title that was
    /// searched for.
    fn sort_out(&mut self) {
        let query = self.query.to_lowercase();
        let mut same = self.titles.iter().filter(|t| t.name.to_lowercase() == query).map(|t| kind_of(&t.kind));
        if let Some(k) = same.clone().find(|&k| k == self.kind).or_else(|| same.next()) {
            self.kind = k;
        }
        let of = |s: &State, k| -> Vec<usize> {
            s.titles.iter().enumerate().filter(|(_, t)| kind_of(&t.kind) == k).map(|x| x.0).collect()
        };
        self.shown = of(self, self.kind);
        if self.shown.is_empty()
            && let Some(k) = (0..3).find(|&k| !of(self, k).is_empty())
        {
            self.kind = k;
            self.shown = of(self, k);
        }
    }

    /// What is shown in place of the list.
    fn fault(&self) -> Option<&String> {
        self.dead.as_ref().or(self.error.as_ref())
    }

    /// How many of each kind a search found; nothing while nothing is searched.
    fn found(&self) -> Option<[usize; 3]> {
        let of = |k| self.titles.iter().filter(|t| kind_of(&t.kind) == k).count();
        (!self.query.is_empty() && !self.titles.is_empty()).then(|| [0, 1, 2].map(of))
    }

    /// The lines of the page's list, by their number in the state.
    fn lines(&self) -> Vec<usize> {
        match self.page {
            Page::Shelf => vec![],
            Page::Addons => (0..self.addons.len()).collect(),
            Page::Title if self.picks_part() => {
                let o = &self.open;
                (0..o.parts.len()).filter(|&i| o.parts[i].season == o.season).collect()
            }
            Page::Title => (0..self.open.sources.as_ref().map_or(0, Vec::len)).collect(),
        }
    }

    /// The episodes are listed, not the sources.
    fn picks_part(&self) -> bool {
        self.open.part.is_none() && !self.open.parts.is_empty()
    }

    fn count(&self) -> usize {
        if self.page == Page::Shelf { self.shown.len() } else { self.lines().len() }
    }

    /// A page is entered: its list starts at the top.
    fn top(&mut self) {
        (self.at, self.scroll, self.slide, self.hot) = (0, 0, motion::Slide::NEW, None);
        motion::forget(|k| k >= HOVER);
    }

    fn go(&mut self, page: Page) {
        self.left.push((self.page, self.at, self.scroll));
        self.page = page;
        self.error = None;
        self.top();
    }

    fn streams(&mut self) {
        let o = &self.open;
        let id = o.part.and_then(|i| o.parts.get(i)).map_or(&o.of.id, |p| &p.id).clone();
        let kind = o.of.kind.clone();
        (self.open.sources, self.open.bad) = (None, vec![]);
        self.ask(Want::Streams, json!({ "do": "streams", "kind": kind, "id": id }));
    }

    /// The picture, if it is there; else it is asked for once.
    fn picture(&mut self, address: &str, cut: Cut) -> Option<(HBITMAP, (i32, i32), f32)> {
        if address.is_empty() {
            return None;
        }
        let key = (address.to_string(), cut);
        match self.pics.get(&key) {
            Some(Pic::Here { bmp, size, since }) => Some((*bmp, *size, motion::progress(*since, 0.0, motion::MEDIUM))),
            Some(_) => None,
            None => {
                self.link.as_mut()?.picture(key.clone());
                self.pics.insert(key, Pic::Asked);
                None
            }
        }
    }

    fn learn(&mut self, want: Want, n: u64, v: Value) {
        let all = |v: &Value| v.as_array().cloned().unwrap_or_default();
        match want {
            Want::Shelf => {
                self.titles = all(&v).iter().map(title).collect();
                if self.query.is_empty() {
                    self.front = self.titles.clone();
                }
                self.sort_out();
                self.tidy();
                if self.page == Page::Shelf {
                    self.top();
                }
            }
            Want::Meta => {
                let o = &mut self.open;
                let runtime = string(&v["runtime"]);
                let genres: Vec<_> = all(&v["genres"]).iter().map(string).take(3).collect();
                let year = string(&v["year"]);
                o.facts = [year, runtime, genres.join(", ")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                (o.about, o.back) = (string(&v["about"]), string(&v["background"]));
                if o.of.poster.is_empty() {
                    o.of.poster = string(&v["poster"]);
                }
                let parts = all(&v["parts"])
                    .iter()
                    .filter(|p| !string(&p[0]).is_empty())
                    .map(|p| Part {
                        id: string(&p[0]),
                        season: p[1].as_u64().unwrap_or(1),
                        n: p[2].as_u64().unwrap_or(0),
                        name: string(&p[3]),
                    })
                    .collect::<Vec<_>>();
                // a film may come with one "episode": itself
                if kind_of(&o.of.kind) != 0 {
                    o.parts = parts;
                }
                o.parts.sort_by_key(|p| (p.season, p.n));
                o.seasons = o.parts.iter().map(|p| p.season).collect();
                o.seasons.dedup();
                o.season = o.seasons.iter().copied().find(|&s| s > 0).unwrap_or(0);
                if o.parts.is_empty() && o.sources.is_none() && !self.waits(Want::Streams) {
                    self.streams();
                }
            }
            Want::Streams => {
                let list = all(&v["list"]);
                let list = list.iter().map(|s| Source {
                    addon: string(&s["addon"]),
                    name: string(&s["name"]).replace('\n', " "),
                    about: string(&s["about"]).replace('\n', "  "),
                    how: string(&s["how"]),
                });
                self.open.sources = Some(list.collect());
                self.open.bad = all(&v["bad"]).iter().map(string).collect();
                self.open.asked = n;
            }
            Want::Addons => {
                let a = all(&v)
                    .iter()
                    .map(|a| Addon {
                        id: string(&a["id"]),
                        name: string(&a["name"]),
                        about: string(&a["about"]).replace('\n', " "),
                        ok: a["ok"] == true,
                        streams: a["streams"] == true,
                    })
                    .collect::<Vec<_>>();
                self.addons = a;
                if self.page == Page::Addons {
                    self.error = None;
                }
                self.at = self.at.min(self.addons.len().saturating_sub(1));
            }
            Want::Play => {}
        }
    }

    /// Lets go of pictures that belong to an earlier search or title.
    fn tidy(&mut self) {
        let titles = self.titles.iter().chain(&self.front).chain(std::iter::once(&self.open.of));
        let keep: std::collections::HashSet<&str> = titles.map(|t| t.poster.as_str()).collect();
        let (own, back, small) = (&self.open.of.poster, &self.open.back, px(CARD.0));
        // of the others only the small ones
        self.pics.retain(|k, _| {
            k.0 == *own || k.0 == *back || keep.contains(k.0.as_str()) && matches!(k.1, Cut::Card(w, ..) if w == small)
        });
    }
}

// ---- where things are ----

/// The part of the window that scrolls.
fn area(s: &State, (cx, cy): (i32, i32), head: i32) -> RECT {
    let top = head + px(BAR);
    let bottom = cy - if s.film.is_some() { px(FILM) } else { 0 };
    match s.page {
        Page::Shelf => RECT { left: 0, top, right: cx, bottom },
        Page::Title => RECT { left: px(EDGE + COVER.0 + 28), top: top + px(LIST_Y), right: cx - px(EDGE - 12), bottom },
        Page::Addons => RECT { left: px(EDGE), top: top + px(52), right: cx - px(EDGE - 12), bottom },
    }
}
/// Under the control row of a title: its name, facts, what it is about, and the row over the list.
const LIST_Y: i32 = 236;

/// How many cards stand side by side, and the room between them.
fn columns(width: i32) -> (i32, i32) {
    let (card, room) = (px(CARD.0), width - 2 * px(EDGE));
    let n = ((room + px(18)) / (card + px(18))).max(1);
    (n, if n > 1 { ((room - n * card) / (n - 1)).min(px(40)) } else { 0 })
}

fn card_height() -> i32 {
    px(CARD.1 + 64)
}

/// Item `i` in a list scrolled to `scroll`.
fn place_of(page: Page, a: &RECT, i: usize, scroll: i32) -> RECT {
    let i = i as i32;
    if page == Page::Shelf {
        let (n, gap) = columns(a.right - a.left);
        let left = a.left + px(EDGE) + (i % n) * (px(CARD.0) + gap);
        let top = a.top + px(10) + (i / n) * card_height() - scroll;
        RECT { left, top, right: left + px(CARD.0), bottom: top + px(CARD.1) }
    } else {
        let top = a.top + i * px(LINE) - scroll;
        RECT { left: a.left, top, right: a.right - px(12), bottom: top + px(LINE - 4) }
    }
}

/// How far it can be scrolled.
fn most(s: &State, a: &RECT) -> i32 {
    let n = s.count() as i32;
    let high = if s.page == Page::Shelf {
        let (cols, _) = columns(a.right - a.left);
        (n + cols - 1) / cols * card_height() + px(10)
    } else {
        n * px(LINE) + px(8)
    };
    (high - (a.bottom - a.top)).max(0)
}

/// So that item `at` is seen whole.
fn reveal(s: &mut State, a: &RECT) {
    if s.count() == 0 {
        return;
    }
    let r = place_of(s.page, a, s.at, s.scroll);
    let below = if s.page == Page::Shelf { px(56) } else { px(8) };
    if r.top < a.top + px(8) {
        s.scroll -= a.top + px(8) - r.top;
    } else if r.bottom + below > a.bottom {
        s.scroll += r.bottom + below - a.bottom;
    }
    s.scroll = s.scroll.clamp(0, most(s, a));
}

fn here(h: HWND, s: &State) -> RECT {
    area(s, client(h), theme::head(h))
}

fn hit(h: HWND, s: &State, at: (i32, i32)) -> Option<usize> {
    let a = here(h, s);
    if !draw::inside(&a, at) || s.fault().is_some() {
        return None;
    }
    (0..s.count()).find(|&i| draw::inside(&place_of(s.page, &a, i, s.scroll), at))
}

/// The bin at the end of an addon's line.
fn bin(line: &RECT) -> RECT {
    RECT { left: line.right - px(52), ..*line }
}

/// The arrows: where they lead from `at`. `n` items in rows of `cols`.
fn walk(at: usize, n: usize, cols: usize, key: u16, page: usize) -> usize {
    let last = n.saturating_sub(1);
    match key {
        VK_LEFT if cols > 1 => at.saturating_sub(1),
        VK_RIGHT if cols > 1 => (at + 1).min(last),
        VK_UP => at.checked_sub(cols).unwrap_or(at),
        VK_DOWN if at / cols < last / cols => (at + cols).min(last),
        VK_PRIOR => at.checked_sub(cols * page).unwrap_or(at % cols),
        VK_NEXT => (at + cols * page).min(last),
        VK_HOME => 0,
        VK_END => last,
        _ => at,
    }
}

// ---- what it looks like ----

fn blend(dc: HDC, bmp: HBITMAP, (w, h): (i32, i32), to: &RECT, strength: f32) {
    let f = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: (strength.clamp(0.0, 1.0) * 255.0) as u8,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let mem = CreateCompatibleDC(dc);
        let old = SelectObject(mem, bmp);
        AlphaBlend(dc, to.left, to.top, to.right - to.left, to.bottom - to.top, mem, 0, 0, w, h, f);
        SelectObject(mem, old);
        DeleteDC(mem);
    }
    if strength < 1.0 {
        motion::BUSY.set(true);
    }
}

fn bitmap(p: &Pixels) -> Option<HBITMAP> {
    let mut i: BITMAPINFO = unsafe { std::mem::zeroed() };
    i.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    (i.bmiHeader.biWidth, i.bmiHeader.biHeight) = (p.size.0, -p.size.1);
    (i.bmiHeader.biPlanes, i.bmiHeader.biBitCount) = (1, 32);
    let mut at = null_mut();
    unsafe {
        let b = CreateDIBSection(null_mut(), &i, DIB_RGB_COLORS, &mut at, null_mut(), 0);
        if b.is_null() || at.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(p.px.as_ptr(), at.cast(), p.px.len());
        Some(b)
    }
}

const CUT: u32 = DT_LEFT | draw::ONE | DT_END_ELLIPSIS;

/// A poster, or its place with the name on it.
fn card(s: &mut State, dc: HDC, r: &RECT, t: &Title, radius: i32) {
    let p = pal();
    let pic = s.picture(&t.poster, Cut::Card(r.right - r.left, r.bottom - r.top, draw::corner(radius) / 2));
    if pic.is_none_or(|x| x.2 < 1.0) {
        draw::round(dc, r, draw::corner(radius), p.hover, None);
        let at =
            RECT { left: r.left + px(12), right: r.right - px(12), top: r.top + px(16), bottom: r.bottom - px(12) };
        draw::glyph(dc, "\u{E8B2}", *r, p.active, 40);
        if pic.is_none() {
            draw::text(dc, &t.name, at, p.dim, &draw::ui(13, 600), DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
        }
    }
    if let Some((bmp, size, k)) = pic {
        blend(dc, bmp, size, r, k);
    }
}

fn shelf(s: &mut State, dc: HDC, a: &RECT, scroll: i32) {
    let p = pal();
    for i in 0..s.shown.len() {
        let mut r = place_of(Page::Shelf, a, i, scroll);
        if r.bottom + px(60) < a.top || r.top > a.bottom {
            continue;
        }
        let on = s.hot == Some(i) || s.keys && s.at == i;
        let up = motion::hover(HOVER + i as i32, on);
        let t = s.titles[s.shown[i]].clone();
        let words = RECT { top: r.bottom + px(8), bottom: r.bottom + px(28), ..r };
        let lift = (up * px(4) as f32).round() as i32;
        (r.top, r.bottom) = (r.top - lift, r.bottom - lift);
        if up > 0.0 {
            let ring =
                RECT { left: r.left - px(3), top: r.top - px(3), right: r.right + px(3), bottom: r.bottom + px(3) };
            draw::round(dc, &ring, draw::corner(13), crate::anim::mix(p.bg, p.accent, up), None);
        }
        card(s, dc, &r, &t, 10);
        draw::text(dc, &t.name, words, p.text, &draw::ui(14, 600), CUT);
        let year = RECT { top: words.bottom, bottom: words.bottom + px(18), ..words };
        draw::text(dc, &t.year, year, p.dim, &draw::ui(12, 400), CUT);
    }
}

/// What a line says: its icon, name, more about it, and a word at its end.
fn line(s: &State, i: usize) -> (&'static str, String, String, String) {
    match s.page {
        Page::Addons => {
            let a = &s.addons[i];
            let (icon, tag) = match (a.ok, a.streams) {
                (false, _) => (theme::WARNING, t!("не отвечает", "no answer", pt: "não respondeu")),
                (_, true) => ("\u{E768}", t!("где смотреть", "where to watch", pt: "diz onde assistir")),
                _ => ("\u{E8F1}", t!("каталог", "catalogue", pt: "catálogo")),
            };
            (icon, a.name.clone(), a.about.clone(), tag.into())
        }
        _ if s.picks_part() => {
            let e = &s.open.parts[i];
            let name = if e.name.is_empty() {
                tf!("Серия {}", "Episode {}", pt: "Episódio {}", e.n)
            } else {
                e.name.clone()
            };
            ("", name, String::new(), String::new())
        }
        _ => {
            let Some(x) = s.open.sources.as_ref().and_then(|v| v.get(i)) else { return Default::default() };
            let (icon, tag) = match x.how.as_str() {
                "torrent" => ("\u{E896}", "torrent"),
                "address" => ("\u{E768}", t!("прямая ссылка", "direct", pt: "direto")),
                _ => ("\u{E8A7}", t!("в браузере", "in the browser", pt: "abre no site")),
            };
            let name = if x.name.is_empty() { x.addon.clone() } else { x.name.clone() };
            (icon, name, x.about.clone(), tag.into())
        }
    }
}

fn list(s: &State, dc: HDC, a: &RECT, scroll: i32) {
    let p = pal();
    for (row, i) in s.lines().into_iter().enumerate() {
        let r = place_of(s.page, a, row, scroll);
        if r.bottom < a.top || r.top > a.bottom {
            continue;
        }
        let on = s.hot == Some(row) || s.keys && s.at == row;
        let up = motion::hover(HOVER + row as i32, on);
        let edge = (s.keys && s.at == row).then_some(p.accent);
        draw::round(dc, &r, draw::corner(8), crate::anim::mix(draw::card(), p.active, up), edge);
        let (icon, name, about, tag) = line(s, i);
        let mark = RECT { left: r.left + px(6), right: r.left + px(50), ..r };
        if s.page == Page::Title && s.picks_part() {
            let n = s.open.parts[i].n.to_string();
            draw::text(dc, &n, mark, p.dim, &draw::ui(15, 600), DT_CENTER | draw::ONE);
        } else {
            let ink = if s.page == Page::Addons && !s.addons[i].ok { tok().bad } else { p.accent };
            draw::glyph(dc, icon, mark, ink, 17);
        }
        let mut right = r.right - px(14);
        if s.page == Page::Addons {
            let b = bin(&r);
            right = b.left;
            let ink = if s.bin && s.hot == Some(row) { tok().bad } else { p.dim };
            draw::glyph(dc, "\u{E74D}", b, ink, 16);
        }
        if !tag.is_empty() {
            let f = draw::ui(12, 400);
            let at = RECT { left: right - draw::width(dc, &tag, &f) - px(4), right, ..r };
            draw::text(dc, &tag, at, p.dim, &f, DT_LEFT | draw::ONE);
            right = at.left - px(14);
        }
        let words = RECT { left: mark.right + px(2), right, ..r };
        if about.is_empty() {
            draw::text(dc, &name, words, p.text, &draw::ui(14, 600), CUT);
        } else {
            let mid = (r.top + r.bottom) / 2;
            let (one, two) =
                (RECT { top: mid - px(21), bottom: mid, ..words }, RECT { top: mid, bottom: mid + px(20), ..words });
            draw::text(dc, &name, one, p.text, &draw::ui(14, 600), CUT);
            draw::text(dc, &about, two, p.dim, &draw::ui(13, 400), CUT);
        }
    }
}

/// The name, the facts and the plot of the open title, with its cover.
fn about(s: &mut State, dc: HDC, cx: i32, top: i32) {
    let p = pal();
    let back = s.open.back.clone();
    // right of the controls over the list, which are not see-through
    let wide = (cx - px(EDGE + COVER.0 + 28 + 190)).clamp(0, px(1100));
    if let Some((bmp, size, k)) = s.picture(&back, Cut::Back(px(1100), px(1100) * 9 / 16)) {
        blend(dc, bmp, size, &RECT { left: cx - wide, top, right: cx, bottom: top + wide * 9 / 16 }, k);
    }
    let of = s.open.of.clone();
    let cover = RECT { left: px(EDGE), top: top + px(8), right: px(EDGE + COVER.0), bottom: top + px(8 + COVER.1) };
    card(s, dc, &cover, &of, 12);
    let o = &s.open;
    let r = RECT { left: cover.right + px(28), top: top + px(4), right: cx - px(EDGE), bottom: top + px(44) };
    draw::text(dc, &of.name, r, p.text, &draw::ui(28, 600), CUT);
    let facts = RECT { top: r.bottom + px(2), bottom: r.bottom + px(24), ..r };
    draw::text(dc, if o.facts.is_empty() { &of.year } else { &o.facts }, facts, p.dim, &draw::ui(14, 400), CUT);
    let words = RECT { top: facts.bottom + px(10), bottom: facts.bottom + px(10 + 84), ..r };
    let f = draw::ui(14, 400);
    draw::text(dc, &o.about, words, p.text, &f, DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_EDITCONTROL);
    // over the list
    let row = RECT { top: top + px(LIST_Y - 46), bottom: top + px(LIST_Y - 12), ..r };
    if s.picks_part() {
        return; // the seasons stand there
    }
    let (left, text) = match o.part.and_then(|i| o.parts.get(i)) {
        Some(e) => (row.left + px(130), format!("{}×{:02}  {}", e.season, e.n, e.name)),
        None if s.waits(Want::Meta) && kind_of(&of.kind) != 0 => return,
        None => (row.left, t!("Где смотреть", "Where to watch", pt: "Onde assistir").into()),
    };
    draw::text(dc, &text, RECT { left, ..row }, p.text, &draw::ui(16, 600), CUT);
}

/// What stands in an empty list.
fn nothing(s: &State) -> Option<(String, String)> {
    let busy = |a: &str| Some((a.to_string(), String::new()));
    if let Some(e) = s.fault() {
        return Some((t!("Не получилось", "That did not work", pt: "Não deu certo").into(), e.clone()));
    }
    if s.count() > 0 {
        return None;
    }
    match s.page {
        Page::Shelf if s.waits(Want::Shelf) => busy(t!("Загрузка…", "Loading…", pt: "Carregando…")),
        Page::Shelf if s.query.is_empty() => {
            busy(t!("Каталог пуст", "The catalogue is empty", pt: "O catálogo está vazio"))
        }
        Page::Shelf => Some((
            t!("Ничего не найдено", "Nothing found", pt: "Nada encontrado").into(),
            t!(
                "Попробуйте название на английском",
                "Try the original title",
                pt: "Tente o título original, em inglês"
            )
            .into(),
        )),
        Page::Addons => busy(t!("Загрузка…", "Loading…", pt: "Carregando…")),
        Page::Title if s.waits(Want::Meta) || s.waits(Want::Streams) => {
            busy(t!("Ищем…", "Looking…", pt: "Procurando…"))
        }
        Page::Title => Some((
            t!(
                "Ни одно дополнение не знает, где это смотреть",
                "None of your addons knows where to watch it",
                pt: "Nenhum complemento seu diz onde assistir"
            )
            .into(),
            match s.open.bad.first() {
                Some(b) => b.clone(),
                None => t!(
                    "Каталог только показывает названия. Добавьте дополнение, чтобы смотреть.",
                    "The catalogue only shows titles. Register an addon to watch them.",
                    pt: "O catálogo só mostra os títulos. Para assistir, adicione um complemento em Complementos."
                )
                .into(),
            },
        )),
    }
}

fn film(f: &Running, dc: HDC, r: RECT) {
    let p = pal();
    draw::fill(dc, &r, draw::card());
    draw::line(dc, r.left, r.right, r.top);
    let bad = f.state == "failed";
    let icon = RECT { left: r.left + px(EDGE - 6), right: r.left + px(EDGE + 24), ..r };
    let (g, ink) = if bad { (theme::ERROR, tok().bad) } else { ("\u{E768}", p.accent) };
    draw::glyph(dc, g, icon, ink, 18);
    let words =
        RECT { left: icon.right + px(10), right: r.right - px(150), top: r.top + px(9), bottom: r.top + px(30) };
    draw::text(dc, &f.title, words, p.text, &draw::ui(14, 600), CUT);
    let two = RECT { top: words.bottom, bottom: words.bottom + px(20), ..words };
    let s = match f.state.as_str() {
        "failed" => f.error.clone(),
        "searching" => t!(
            "Ищем, кто раздаёт…",
            "Looking for people who share it…",
            pt: "Procurando quem compartilha…"
        )
        .into(),
        _ if f.total > 0 && f.done >= f.total => {
            tf!("Загружено полностью: {} МБ", "All of it is here: {} MB", pt: "Já baixou tudo: {} MB", f.total >> 20)
        }
        _ if f.total > 0 => {
            let mb = |b: u64| b >> 20;
            tf!("{} из {} МБ, {} МБ/с", "{} of {} MB, {} MB/s", pt: "{} de {} MB, {} MB/s",
                mb(f.done), mb(f.total), format!("{:.1}", f.speed).replace('.', if winrust_common::dot!() { "." } else { "," }))
        }
        _ => t!("В проигрывателе", "In the player", pt: "Aberto no Player").into(),
    };
    draw::text(dc, &s, two, p.dim, &draw::ui(13, 400), CUT);
    if f.total > 0 && !bad {
        let part = f.done as f32 / f.total as f32;
        draw::fill(
            dc,
            &RECT { right: r.left + ((r.right - r.left) as f32 * part) as i32, bottom: r.top + px(2), ..r },
            p.accent,
        );
    }
}

fn paint(h: HWND, dc: HDC, r: RECT) {
    motion::BUSY.set(false);
    let (head, p) = (theme::head(h), pal());
    with(|s| {
        let a = area(s, (r.right, r.bottom), head);
        let max = most(s, &a);
        s.scroll = s.scroll.clamp(0, max);
        let scroll = s.slide.to(s.scroll as f32, motion::MEDIUM).round() as i32;
        if s.page == Page::Title {
            about(s, dc, r.right, head + px(BAR));
        }
        if s.page == Page::Addons {
            let at =
                RECT { left: px(EDGE), top: head + px(BAR), right: r.right - px(EDGE), bottom: head + px(BAR + 44) };
            let busy = s.waits(Want::Addons) && !s.addons.is_empty();
            let why = t!(
                "Каталог показывает названия. Где их смотреть, говорят дополнения, которые вы добавляете по их адресу.",
                "The catalogue shows titles. Where to watch them is told by the addons you register, by their address.",
                pt: "O catálogo mostra os títulos. Quem diz onde assistir são os complementos que você adiciona, pelo endereço deles."
            );
            let why = if busy { t!("Подождите…", "One moment…", pt: "Um momento…") } else { why };
            draw::text(dc, why, at, p.dim, &draw::ui(14, 400), CUT);
        }
        if let Some((one, two)) = nothing(s) {
            let mid = if s.page == Page::Title { a.top + px(70) } else { (a.top + a.bottom) / 2 - px(20) };
            let at = RECT { left: a.left + px(20), right: a.right - px(20), top: mid - px(30), bottom: mid };
            draw::text(dc, &one, at, p.text, &draw::ui(17, 600), DT_CENTER | draw::ONE | DT_END_ELLIPSIS);
            let at = RECT { top: mid + px(4), bottom: mid + px(26), ..at };
            draw::text(dc, &two, at, p.dim, &draw::ui(14, 400), DT_CENTER | draw::ONE | DT_END_ELLIPSIS);
        } else {
            unsafe {
                let was = SaveDC(dc);
                IntersectClipRect(dc, 0, a.top, r.right, a.bottom);
                if s.page == Page::Shelf {
                    shelf(s, dc, &a, scroll)
                } else {
                    list(s, dc, &a, scroll)
                }
                RestoreDC(dc, was);
            }
            if max > 0 {
                let track = thumb(&a, r.right, scroll, max);
                draw::round(dc, &track, px(6), p.active, None);
            }
        }
        if let Some(f) = &s.film {
            film(f, dc, RECT { top: r.bottom - px(FILM), ..r });
        }
    });
    if motion::BUSY.get() {
        motion::frame(h, STEP);
    }
}

/// The mark that shows how far down the list is; it can be dragged.
fn thumb(a: &RECT, right: i32, scroll: i32, max: i32) -> RECT {
    let view = a.bottom - a.top;
    let high = (view as i64 * view as i64 / (view + max) as i64).max(px(36) as i64) as i32;
    let top = a.top + ((view - high) as i64 * scroll as i64 / max.max(1) as i64) as i32;
    RECT { left: right - px(10), top: top + px(2), right: right - px(4), bottom: top + high - px(2) }
}

// ---- what happens ----

fn item(h: HWND, id: usize) -> HWND {
    unsafe { GetDlgItem(h, id as i32) }
}

fn kinds() -> [&'static str; 3] {
    [t!("Фильмы", "Films", pt: "Filmes"), t!("Сериалы", "Series", pt: "Séries"), t!("Другое", "Other", pt: "Outros")]
}

/// Puts the controls where the state wants them.
fn arrange(h: HWND) {
    let (cx, cy) = client(h);
    let y = theme::head(h) + px(11);
    let (page, kind, running, failed, picks, part, retry, a) = with(|s| {
        let f = s.film.as_ref();
        let a = area(s, (cx, cy), theme::head(h));
        let part = s.page == Page::Title && s.open.part.is_some();
        (
            s.page,
            s.kind,
            f.is_some(),
            f.is_some_and(|f| f.state == "failed"),
            s.picks_part(),
            part,
            s.error.is_some() && s.dead.is_none(),
            a,
        )
    });
    let on = page == Page::Shelf;
    for id in [SEARCH, ADDONS, KINDS, KINDS + 1, KINDS + 2] {
        show_if(item(h, id), on);
    }
    show_if(item(h, BACK), !on);
    show_if(item(h, ADD), page == Page::Addons);
    show_if(item(h, SEASON), page == Page::Title && picks);
    show_if(item(h, PARTS), part);
    show_if(item(h, STOP), running);
    show_if(item(h, RETRY), retry);
    let wide = |id| button_width(item(h, id));
    if on {
        let found = with(|s| s.found());
        for (i, name) in kinds().into_iter().enumerate() {
            let label = found.map_or(name.to_string(), |n| format!("{name}  {}", n[i]));
            if text(item(h, KINDS + i)) != label {
                set_text(item(h, KINDS + i), &label);
            }
        }
        let end = place_segments(h, KINDS, 3, px(EDGE), y);
        let right = cx - px(EDGE) - wide(ADDONS);
        place(item(h, ADDONS), right, y, wide(ADDONS), px(34));
        place_field(item(h, SEARCH), end + px(14), y, (right - px(14) - end - px(14)).min(px(460)), px(34));
        pick_segment(h, KINDS, 3, kind);
    }
    place(item(h, BACK), px(EDGE - 12), y, wide(BACK), px(34));
    place(item(h, ADD), cx - px(EDGE) - wide(ADD), y, wide(ADD), px(34));
    let row = theme::head(h) + px(BAR + LIST_Y - 46);
    place(item(h, SEASON), px(EDGE + COVER.0 + 28), row, px(190), px(300));
    place(item(h, PARTS), px(EDGE + COVER.0 + 28), row, px(118), px(34));
    let end = if failed {
        t!("Закрыть", "Dismiss", pt: "Fechar")
    } else {
        t!("Остановить", "Stop", pt: "Parar")
    };
    if text(item(h, STOP)) != end {
        set_text(item(h, STOP), end);
    }
    place(item(h, STOP), cx - px(EDGE) - px(100), cy - px(FILM - 13), px(100), px(34));
    let mid = if page == Page::Title { a.top + px(110) } else { (a.top + a.bottom) / 2 + px(20) };
    place(item(h, RETRY), (a.left + a.right - wide(RETRY)) / 2, mid, wide(RETRY), px(34));
    redraw(h);
}

fn fill_seasons(h: HWND) {
    let (all, at) = with(|s| {
        let o = &s.open;
        (o.seasons.clone(), o.seasons.iter().position(|&n| n == o.season).unwrap_or(0))
    });
    let c = item(h, SEASON);
    send(c, CB_RESETCONTENT, 0, 0);
    for n in all {
        let name = match n {
            0 => t!("Спецвыпуски", "Specials", pt: "Especiais").to_string(),
            n => tf!("Сезон {}", "Season {}", pt: "Temporada {}", n),
        };
        send(c, CB_ADDSTRING, 0, w(&name).as_ptr() as isize);
    }
    send(c, CB_SETCURSEL, at, 0);
}

/// The titles for what stands in the search field.
fn load_shelf(h: HWND, again: bool) {
    if with(|s| s.link.is_none()) {
        return arrange(h); // it says why
    }
    with(|s| {
        s.error = None;
        let v = if s.query.is_empty() {
            json!({ "do": "front", "again": again })
        } else {
            json!({ "do": "search", "text": s.query })
        };
        s.titles.clear();
        s.shown.clear();
        s.top();
        s.ask(Want::Shelf, v);
    });
    arrange(h);
}

fn search(h: HWND) {
    unsafe { KillTimer(h, TYPED) };
    let q = text(item(h, SEARCH)).trim().to_string();
    let kept = with(|s| {
        if s.query == q {
            return true;
        }
        s.query = q;
        // back at the start nothing needs to be asked
        if s.query.is_empty() && !s.front.is_empty() {
            s.wait.retain(|x| x.1 != Want::Shelf);
            (s.titles, s.error) = (s.front.clone(), None);
            s.sort_out();
            s.top();
            return true;
        }
        false
    });
    if kept { arrange(h) } else { load_shelf(h, false) }
}

fn back(h: HWND) {
    let gone = with(|s| {
        if s.page == Page::Title && s.open.part.is_some() {
            let was = s.open.part.take();
            s.wait.retain(|x| x.1 != Want::Streams);
            s.error = None;
            s.top();
            // to the episode it came from
            s.at = s.lines().iter().position(|&i| Some(i) == was).unwrap_or(0);
            return false;
        }
        let Some((page, at, scroll)) = s.left.pop() else { return false };
        s.wait.retain(|x| !matches!(x.1, Want::Meta | Want::Streams | Want::Addons));
        s.error = None;
        s.top();
        (s.page, s.at, s.scroll) = (page, at, scroll);
        s.slide = motion::Slide::NEW;
        page == Page::Shelf && s.titles.is_empty() && !s.waits(Want::Shelf)
    });
    unsafe { SetFocus(h) };
    if gone {
        return load_shelf(h, false);
    }
    let a = with(|s| here(h, s));
    with(|s| reveal(s, &a));
    arrange(h);
}

fn open_title(h: HWND, t: Title) {
    with(|s| {
        s.go(Page::Title);
        let (kind, id) = (t.kind.clone(), t.id.clone());
        s.open = Open { of: t, ..Default::default() };
        s.tidy();
        s.ask(Want::Meta, json!({ "do": "meta", "kind": kind, "id": id }));
        if kind_of(&kind) == 0 {
            s.streams();
        }
    });
    arrange(h);
}

fn choose(h: HWND, i: usize) {
    let page = with(|s| s.page);
    match page {
        Page::Shelf => {
            if let Some(t) = with(|s| s.shown.get(i).and_then(|&i| s.titles.get(i)).cloned()) {
                open_title(h, t);
            }
        }
        Page::Title if with(|s| s.picks_part()) => {
            with(|s| {
                if let Some(&i) = s.lines().get(i) {
                    s.open.part = Some(i);
                    s.top();
                    s.streams();
                }
            });
            arrange(h);
        }
        Page::Title => {
            with(|s| {
                if s.waits(Want::Play) {
                    return; // clicked twice
                }
                let o = &s.open;
                let name = match o.part.and_then(|i| o.parts.get(i)) {
                    Some(e) => format!("{} {}×{:02}", o.of.name, e.season, e.n),
                    None => o.of.name.clone(),
                };
                let of = o.asked;
                s.ask(Want::Play, json!({ "do": "play", "of": of, "at": i, "title": name }));
            });
        }
        Page::Addons => {}
    }
}

fn remove(h: HWND, i: usize) {
    let Some((id, name)) = with(|s| s.addons.get(i).map(|a| (a.id.clone(), a.name.clone()))) else { return };
    let sure = tf!("Убрать дополнение «{}»?", "Remove the addon “{}”?", pt: "Tirar o complemento “{}”?", name);
    if confirm(h, &sure) {
        with(|s| s.ask(Want::Addons, json!({ "do": "remove", "id": id })));
        changed();
    }
}

/// Another set of addons: what was put forward is not true any more.
fn changed() {
    with(|s| {
        s.front.clear();
        s.titles.clear();
        s.shown.clear();
        s.left.retain(|l| l.0 == Page::Shelf);
        s.left.iter_mut().for_each(|l| (l.1, l.2) = (0, 0));
    });
}

fn add(h: HWND) {
    let ask = t!(
        "Адрес дополнения Stremio (заканчивается на manifest.json):",
        "The address of a Stremio addon (it ends in manifest.json):",
        pt: "Endereço do complemento do Stremio (termina em manifest.json):"
    );
    if let Some(a) = prompt(h, ask, "").filter(|a| !a.trim().is_empty()) {
        with(|s| s.ask(Want::Addons, json!({ "do": "add", "address": a.trim() })));
        changed();
    }
}

fn retry(h: HWND) {
    with(|s| s.pics.retain(|_, p| !matches!(p, Pic::None)));
    match with(|s| s.page) {
        Page::Shelf => load_shelf(h, true),
        Page::Title => {
            with(|s| {
                s.error = None;
                if s.open.part.is_some() {
                    return s.streams();
                }
                let (kind, id) = (s.open.of.kind.clone(), s.open.of.id.clone());
                s.ask(Want::Meta, json!({ "do": "meta", "kind": kind, "id": id }));
                if kind_of(&kind) == 0 {
                    s.streams();
                }
            });
            arrange(h);
        }
        Page::Addons => {
            with(|s| {
                s.error = None;
                s.ask(Want::Addons, json!({ "do": "addons" }));
            });
            arrange(h);
        }
    }
}

/// A site of a service, in the user's browser.
fn browse(h: HWND, address: &str) {
    if address.starts_with("https://") || address.starts_with("http://") {
        let (verb, a) = (w("open"), w(address));
        unsafe { ShellExecuteW(h, verb.as_ptr(), a.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
    }
}

fn hear(h: HWND) {
    let news = with(|s| s.link.as_ref().map(Link::news).unwrap_or_default());
    let mut later: Vec<String> = vec![]; // boxes, once everything is taken in
    let (mut seasons, mut open) = (false, None);
    let only_pictures = news.iter().all(|n| matches!(n, News::Picture(..)));
    for n in news {
        match n {
            News::Picture(key, p) => with(|s| {
                let pic =
                    p.as_ref().and_then(|p| Some(Pic::Here { bmp: bitmap(p)?, size: p.size, since: motion::now() }));
                // it may belong to a search that is over
                if let Some(at) = s.pics.get_mut(&key) {
                    *at = pic.unwrap_or(Pic::None);
                }
            }),
            News::Answer(n, got) => with(|s| {
                let Some(i) = s.wait.iter().position(|x| x.0 == n) else { return };
                let want = s.wait.remove(i).1;
                match got {
                    Ok(v) => {
                        if want == Want::Play {
                            open = v["open"].as_str().map(String::from);
                        }
                        seasons |= want == Want::Meta;
                        s.learn(want, n, v);
                    }
                    Err(e) if want == Want::Play || want == Want::Addons && !s.addons.is_empty() => later.push(e),
                    // the cover and the name are there all the same, and the sources may be too
                    Err(_) if want == Want::Meta && kind_of(&s.open.of.kind) == 0 => {}
                    // of a page that was left: asked again when it is come back to
                    Err(e) if want.page() == s.page => s.error = Some(e),
                    Err(_) => {}
                }
            }),
            News::Film(v) => with(|s| {
                let state = string(&v["state"]);
                s.film = (state != "ended").then(|| Running {
                    state,
                    title: string(&v["title"]),
                    error: string(&v["error"]),
                    done: v["done"].as_u64().unwrap_or(0),
                    total: v["total"].as_u64().unwrap_or(0),
                    speed: v["speed"].as_f64().unwrap_or(0.0),
                });
            }),
            News::Gone => with(|s| {
                (s.link, s.film) = (None, None);
                s.wait.clear();
                s.dead = Some(
                    t!("cine.exe завершился. Откройте окно заново.", "cine.exe has ended. Open this window again.",
                        pt: "O cine.exe parou. Feche e abra esta janela.")
                    .into(),
                );
            }),
        }
    }
    if seasons {
        fill_seasons(h);
    }
    if only_pictures {
        return redraw(h);
    }
    arrange(h);
    if let Some(a) = open {
        browse(h, &a);
    }
    for e in later {
        info(h, &e);
    }
}

fn pointer(h: HWND, lp: LPARAM) {
    draw::track_leave(h);
    let at = draw::point(lp);
    let new = with(|s| {
        let hot = hit(h, s, at);
        let a = here(h, s);
        let over =
            s.page == Page::Addons && hot.is_some_and(|i| draw::inside(&bin(&place_of(s.page, &a, i, s.scroll)), at));
        let new = (hot, over) != (s.hot, s.bin) || s.keys && hot.is_some();
        (s.hot, s.bin) = (hot, over);
        if new {
            s.keys = false;
        }
        new
    });
    if new {
        redraw(h);
    }
}

fn scroll_by(h: HWND, by: i32) {
    with(|s| {
        let a = here(h, s);
        s.scroll = (s.scroll + by).clamp(0, most(s, &a));
        s.hot = None;
    });
    redraw(h);
}

fn key(h: HWND, k: u16, held: bool) {
    match k {
        VK_RETURN | VK_SPACE if held => {}
        VK_RETURN | VK_SPACE => {
            let at = with(|s| (s.at < s.count()).then_some(s.at));
            return at.into_iter().for_each(|i| choose(h, i));
        }
        VK_ESCAPE | VK_BACK => return back(h),
        VK_DELETE if with(|s| s.page == Page::Addons) => return remove(h, with(|s| s.at)),
        // from the first row up to the search
        VK_UP if with(|s| s.page == Page::Shelf && s.at < cols(h, s)) => unsafe {
            SetFocus(item(h, SEARCH));
            return;
        },
        _ => {}
    }
    with(|s| {
        let a = here(h, s);
        let n = cols(h, s);
        let high = if s.page == Page::Shelf { card_height() } else { px(LINE) };
        let rows = ((a.bottom - a.top) / high).max(1) as usize;
        // the first press only shows where the keyboard stands
        if s.keys {
            s.at = walk(s.at, s.count(), n, k, rows);
        }
        (s.keys, s.hot) = (true, None);
        reveal(s, &a);
    });
    redraw(h);
}

fn cols(h: HWND, s: &State) -> usize {
    if s.page == Page::Shelf { columns(client(h).0).0 as usize } else { 1 }
}

thread_local!(static DRAG: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) }); // where the mark was taken

unsafe extern "system" fn proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            theme::own_paint(h, paint);
            field(h, SEARCH, "\u{E721}", t!("Фильм или сериал", "Film or series", pt: "Filme ou série"));
            segments(h, KINDS, &kinds());
            for (id, label, kind) in [
                (BACK, t!("\u{E72B}Назад", "\u{E72B}Back", pt: "\u{E72B}Voltar"), KIND_FLAT),
                (ADDONS, t!("\u{EA86}Дополнения", "\u{EA86}Addons", pt: "\u{EA86}Complementos"), 0),
                (ADD, t!("\u{E710}Добавить", "\u{E710}Add", pt: "\u{E710}Adicionar"), KIND_ACCENT),
                (RETRY, t!("Ещё раз", "Try again", pt: "Tentar de novo"), 0),
                (STOP, "", 0),
                (PARTS, t!("\u{E72B}Серии", "\u{E72B}Episodes", pt: "\u{E72B}Episódios"), 0),
            ] {
                button(h, id, label, kind);
            }
            unsafe { SetPropW(item(h, STOP), w("wr-card").as_ptr(), 1 as HANDLE) };
            combo(h, SEASON, &[]);
            match Link::new(h) {
                Ok(l) => with(|s| s.link = Some(l)),
                Err(e) => with(|s| s.dead = Some(format!("cine.exe: {e}"))),
            }
            if with(|s| s.link.is_some()) {
                load_shelf(h, false);
            } else {
                arrange(h);
            }
        }
        WM_SIZE if !item(h, SEASON).is_null() => arrange(h),
        WM_GETMINMAXINFO => unsafe {
            DefWindowProcW(h, msg, wp, lp);
            (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: px(820), y: px(560) };
        },
        EVENT => hear(h),
        WM_TIMER if wp == STEP => redraw(h),
        WM_TIMER if wp == TYPED => {
            unsafe { KillTimer(h, TYPED) };
            if with(|s| s.page == Page::Shelf) {
                search(h);
            }
        }
        WM_LBUTTONDOWN => {
            unsafe { SetFocus(h) };
            let at = draw::point(lp);
            let taken = with(|s| {
                let a = here(h, s);
                let max = most(s, &a);
                let t = thumb(&a, client(h).0, s.scroll, max);
                let wide = RECT { left: t.left - px(6), right: client(h).0, ..t };
                (max > 0 && s.fault().is_none() && draw::inside(&wide, at)).then(|| at.1 - t.top)
            });
            if taken.is_some() {
                DRAG.set(taken);
                unsafe { SetCapture(h) };
                return 0;
            }
            if let Some(i) = with(|s| hit(h, s, at)) {
                let over = with(|s| {
                    s.at = i;
                    let a = here(h, s);
                    s.page == Page::Addons && draw::inside(&bin(&place_of(s.page, &a, i, s.scroll)), at)
                });
                if over { remove(h, i) } else { choose(h, i) }
            }
        }
        WM_MOUSEMOVE => match DRAG.get() {
            Some(held) => {
                with(|s| {
                    let a = here(h, s);
                    let max = most(s, &a);
                    let t = thumb(&a, 0, 0, max);
                    let way = (a.bottom - a.top - (t.bottom - t.top) - px(4)).max(1);
                    let y = draw::point(lp).1 - held - t.top;
                    s.scroll = ((y as i64 * max as i64 / way as i64) as i32).clamp(0, max);
                    // under the hand it does not glide
                    s.slide = motion::Slide::NEW;
                });
                redraw(h);
            }
            None => pointer(h, lp),
        },
        WM_LBUTTONUP if DRAG.take().is_some() => unsafe {
            ReleaseCapture();
        },
        WM_CAPTURECHANGED => DRAG.set(None),
        WM_MOUSELEAVE => {
            with(|s| s.hot = None);
            redraw(h);
        }
        WM_MOUSEWHEEL => scroll_by(h, -((wp >> 16) as i16 as i32) * px(150) / 120),
        WM_XBUTTONUP if (wp >> 16) & 0xffff == 1 => {
            back(h);
            return 1;
        }
        WM_KEYDOWN => key(h, wp as u16, lp & (1 << 30) != 0),
        WM_COMMAND => {
            let (id, code) = (wp & 0xffff, (wp >> 16) as u32);
            match (id, code) {
                (SEARCH, EN_CHANGE) => unsafe {
                    SetTimer(h, TYPED, 450, None);
                },
                (SEARCH, ENTER) => {
                    search(h);
                    unsafe { SetFocus(h) };
                }
                (SEARCH, ESC) => {
                    set_text(item(h, SEARCH), "");
                    search(h);
                    unsafe { SetFocus(h) };
                }
                (SEARCH, _) => {}
                (SEASON, CBN_SELCHANGE) => {
                    let i = send(item(h, SEASON), CB_GETCURSEL, 0, 0) as usize;
                    with(|s| {
                        if let Some(&n) = s.open.seasons.get(i) {
                            s.open.season = n;
                            s.top();
                        }
                    });
                    unsafe { SetFocus(h) };
                    redraw(h);
                }
                (SEASON, _) => {}
                (FIND, _) if with(|s| s.page == Page::Shelf) => unsafe {
                    SetFocus(item(h, SEARCH));
                    send(item(h, SEARCH), EM_SETSEL, 0, -1);
                },
                (BACK | PARTS, _) => back(h),
                (RETRY | RELOAD, _) if with(|s| s.link.is_some()) => {
                    unsafe { SetFocus(h) };
                    retry(h);
                }
                (ADDONS, _) => {
                    with(|s| {
                        s.go(Page::Addons);
                        s.ask(Want::Addons, json!({ "do": "addons" }));
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                (ADD, _) => {
                    add(h);
                    unsafe { SetFocus(h) };
                }
                (STOP, _) => {
                    with(|s| {
                        if s.film.take().is_some_and(|f| f.state != "failed")
                            && let Some(l) = &mut s.link
                        {
                            l.ask(json!({ "do": "stop" }));
                        }
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                (k, _) if (KINDS..KINDS + 3).contains(&k) => {
                    with(|s| {
                        s.kind = k - KINDS;
                        s.shown = (0..s.titles.len()).filter(|&i| kind_of(&s.titles[i].kind) == s.kind).collect();
                        s.top();
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                _ => {}
            }
        }
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(h, msg, wp, lp) },
    }
    0
}

pub fn run() {
    let h = window("wintools-cine", "Cine", 1180, 800, proc, MAIN, 0);
    unsafe { SetFocus(h) };
    crate::gui::run(h, &[(true, b'F' as u16, FIND), (true, b'E' as u16, FIND), (false, VK_F5, RELOAD)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn film(id: &str, kind: &str) -> Value {
        json!({ "id": id, "kind": kind, "name": id, "year": "2010", "poster": "" })
    }

    #[test]
    fn another_kind_is_shown_when_the_chosen_one_is_empty() {
        let mut s = State::default();
        s.learn(Want::Shelf, 1, json!([film("a", "movie"), film("b", "series"), film("c", "movie")]));
        assert_eq!((s.kind, s.shown.clone(), s.front.len()), (0, vec![0, 2], 3));
        s.query = "x".into();
        s.learn(Want::Shelf, 2, json!([film("b", "series"), film("d", "tv")]));
        assert_eq!((s.kind, s.shown.clone(), s.front.len()), (1, vec![0], 3));
        s.learn(Want::Shelf, 3, json!([]));
        assert_eq!((s.kind, s.count()), (1, 0));
        assert!(nothing(&s).is_some());
    }

    #[test]
    fn a_search_shows_the_kind_that_has_the_very_title() {
        let mut s = State { query: "Breaking".into(), ..Default::default() };
        s.learn(Want::Shelf, 1, json!([film("El Camino", "movie"), film("breaking", "series"), film("x", "series")]));
        assert_eq!((s.kind, s.found()), (1, Some([1, 2, 0])));
        s.kind = 0;
        s.learn(Want::Shelf, 2, json!([film("breaking", "series"), film("breaking", "movie")]));
        assert_eq!(s.kind, 0);
        s.query.clear();
        assert_eq!(s.found(), None);
    }

    #[test]
    fn a_series_shows_seasons_then_sources() {
        let mut s = State { page: Page::Title, ..Default::default() };
        s.open.of.kind = "series".into();
        let parts = json!([
            ["s:0:1", 0, 1, "extra"],
            ["s:2:1", 2, 1, "c"],
            ["s:1:2", 1, 2, "b"],
            ["s:1:1", 1, 1, "a"],
            ["", 1, 3, "?"]
        ]);
        s.learn(Want::Meta, 1, json!({ "year": "2010", "runtime": "", "genres": ["Drama"], "parts": parts }));
        assert_eq!(
            (s.open.seasons.clone(), s.open.season, s.open.facts.as_str()),
            (vec![0, 1, 2], 1, "2010  ·  Drama")
        );
        let names = |s: &State| s.lines().iter().map(|&i| line(s, i).1).collect::<Vec<_>>();
        assert_eq!(names(&s), ["a", "b"]);
        s.open.part = Some(1);
        s.learn(
            Want::Streams,
            7,
            json!({ "list": [{ "addon": "A", "name": "", "about": "x\ny", "how": "torrent" }], "bad": [] }),
        );
        assert_eq!((names(&s), s.open.asked), (vec!["A".to_string()], 7));
    }

    #[test]
    fn a_film_has_no_episodes() {
        let mut s = State { page: Page::Title, ..Default::default() };
        s.open.of.kind = "movie".into();
        s.learn(Want::Meta, 1, json!({ "parts": [["tt1", 1, 1, "itself"]] }));
        assert!(!s.picks_part());
    }

    #[test]
    fn arrows_stay_inside() {
        let go = |at, k| walk(at, 10, 4, k, 2);
        assert_eq!([go(0, VK_LEFT), go(0, VK_UP), go(9, VK_RIGHT), go(9, VK_DOWN)], [0, 0, 9, 9]);
        assert_eq!([go(1, VK_DOWN), go(7, VK_DOWN), go(9, VK_UP)], [5, 9, 5]);
        assert_eq!([go(3, VK_NEXT), go(9, VK_PRIOR), go(5, VK_HOME), go(5, VK_END)], [9, 1, 0, 9]);
        assert_eq!((walk(0, 0, 4, VK_END, 2), walk(3, 9, 1, VK_RIGHT, 2)), (0, 3));
    }

    #[test]
    fn what_is_chosen_is_scrolled_into_sight() {
        let mut s = State { page: Page::Addons, ..Default::default() };
        s.addons = (0..50)
            .map(|_| Addon { id: String::new(), name: String::new(), about: String::new(), ok: true, streams: false })
            .collect();
        let a = RECT { left: 0, top: 100, right: 500, bottom: 400 };
        for at in [0, 49, 20, 3] {
            s.at = at;
            reveal(&mut s, &a);
            let r = place_of(s.page, &a, at, s.scroll);
            assert!(r.top >= a.top && r.bottom <= a.bottom, "{at}: {} {}", r.top, r.bottom);
        }
        s.scroll = 0;
        let end = thumb(&a, 500, most(&s, &a), most(&s, &a));
        assert!(end.bottom <= a.bottom && end.top > a.top);
    }
}
