//! Cine: films and series of the catalogue, and where each can be seen. Only the screen: cine.exe does the asking
//! (`cine_link`), the player plays.
//! Rule: the state is never borrowed across a call that can send a message to this window.
use crate::{
    cine_face::{self as face, Said},
    cine_link::{Cut, EVENT, Key, Link, News, Pixels},
    cine_offer::{Source, order},
    cine_people::{self as people, Person},
    cine_side::{self as side, BEGUN, Entry, List, MINE},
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
const SUBTITLES: usize = 18;
/// The addon most people use for subtitles; it wants no account.
const OPEN_SUBTITLES: &str = "https://opensubtitles-v3.strem.io/manifest.json";
const RETRY: usize = 14;
const STOP: usize = 15;
const SEASON: usize = 16;
const PARTS: usize = 17;
const ALL: usize = 19; // the whole season
const DOWNS: usize = 24;
// the Google Drive, on the page of the downloads
const KEY: usize = 25;
const FILMS: usize = 26;
const SERIES: usize = 27;
const LEAVE: usize = 28;
const KINDS: usize = 20; // three segments
const WHO: usize = 32;
const WANT: usize = 33; // onto the own list
const PLAY: usize = 34; // from the chosen source
const GET: usize = 35; // it is downloaded from there
const FIND: usize = 30; // keys only
const RELOAD: usize = 31;

const STEP: usize = 1; // timer: a frame of a movement
const TYPED: usize = 2; // timer: the typing has paused

const BAR: i32 = 56; // the row of controls
const FILM: i32 = 60; // the strip of the film that runs
const EDGE: i32 = 32;
const SIDE: i32 = 184; // the lists and genres left of the posters
const CARD: (i32, i32) = (150, 225);
const COVER: (i32, i32) = (150, 225);
const PANEL: (i32, i32) = (300, 350); // what is known of the chosen source
const LINE: i32 = 60;
const HOVER: i32 = 5000; // keys of motion::hover
const SIDE_HOVER: i32 = 4000;
const NEW_WORDS: usize = 3; // titles whose words are drawn for the first time, by frame
const AT_ONCE: usize = 24; // pictures that are asked for
const PICTURES: usize = 48 << 20; // bytes of posters kept at hand

#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Page {
    #[default]
    Shelf,
    Title,
    Addons,
    Downs,
    People,
}

#[derive(Clone, Copy, PartialEq)]
enum Want {
    Lists,
    /// The first titles: of a list, or found by a search.
    Shelf,
    /// Those that come after the ones shown.
    More,
    Meta,
    Streams,
    Addons,
    Play,
    /// Something new for the downloads.
    Get,
    Downs,
    /// The credential or the folders of the Drive.
    Drive,
    People,
    /// Another person sits down.
    Sit,
    /// What they have begun, and their list.
    Own,
    /// What there was between them and the open title.
    Past,
}

impl Want {
    fn page(self) -> Page {
        match self {
            Want::Lists | Want::Shelf | Want::More => Page::Shelf,
            Want::Addons => Page::Addons,
            Want::Downs => Page::Downs,
            Want::People | Want::Sit => Page::People,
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
    rating: String,
    poster: String,
    /// How well it fits the search; 0 is the very name.
    fit: u64,
    /// Of one that was begun: the episode, and where in it, in seconds.
    part: Option<(u64, u64)>,
    pos: u64,
    len: u64,
}

struct Part {
    id: String,
    season: u64,
    n: u64,
    name: String,
}

/// The title that is looked at.
#[derive(Default)]
struct Open {
    of: Title,
    facts: String,
    about: String,
    /// Who made it, and who plays in it.
    crew: String,
    /// Where the plot stands when it is longer than its place.
    cut: Option<RECT>,
    /// The width it was measured for, and whether it is.
    long: Option<(i32, bool)>,
    back: String,
    parts: Vec<Part>,
    seasons: Vec<u64>,
    season: u64,
    /// The episode whose sources are shown.
    part: Option<usize>,
    /// They are to be chosen from for the whole season.
    all: bool,
    sources: Option<Vec<Source>>,
    /// They, the best first.
    rows: Vec<usize>,
    /// The one the user has gone to; else it is the best.
    pick: Option<usize>,
    /// The episode that is to be opened, once they are known.
    goal: Option<String>,
    /// Addons that did not answer about it.
    bad: Vec<String>,
    /// The number of the answer the sources came with.
    asked: u64,
    /// On the own list.
    mine: bool,
    /// Episodes seen to the end.
    seen: std::collections::HashSet<String>,
    /// The one to go on with (empty for a film), and where in it; None as long as it is not known.
    past: Option<(String, u64, u64)>,
    /// It is to go on with that one at once.
    go_on: bool,
    /// The season and the episode were found once: from then on they are the user's.
    settled: bool,
}

struct Addon {
    id: String,
    name: String,
    about: String,
    ok: bool,
    /// Why it gave no answer the last time.
    ill: String,
    streams: bool,
    subs: bool,
}

/// Something that is downloaded for good.
struct Down {
    n: u64,
    title: String,
    state: String,
    error: String,
    done: u64,
    total: u64,
    speed: f64,
    /// Bytes that are in the Drive.
    up: u64,
    /// The title it belongs to, and the number of the film or the episode.
    of: Title,
    id: String,
}

/// The library in the Google Drive: the names of its folders, and whether Google wants to be asked anew.
#[derive(Default)]
struct Drive {
    key: bool,
    films: Option<(String, bool)>,
    series: Option<(String, bool)>,
    /// The browser is open.
    wait: bool,
    error: String,
}

enum Pic {
    Asked,
    None,
    /// `seen`: when it was last drawn.
    Here {
        bmp: HBITMAP,
        size: (i32, i32),
        since: u64,
        seen: u64,
        opaque: bool,
    },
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
    /// The kind was chosen by hand since the search began.
    picked: bool,
    kind: usize,
    lists: Vec<List>,
    /// The one that is looked through, and what it is narrowed to.
    list: usize,
    genre: String,
    /// Titles it gave so far, and whether there are no more.
    got: usize,
    full: bool,
    /// The next titles could not be had: not asked for again before this time.
    pause: u64,
    /// What was looked through already, by list and genre: the titles, `got`, `full`.
    seen: HashMap<(String, String), (Vec<Title>, usize, bool)>,
    side_scroll: i32,
    side_slide: motion::Chase,
    side_hot: Option<usize>,
    /// The keyboard stands on the side.
    side_at: Option<usize>,
    /// The pointer is over the side: the wheel turns it.
    over_side: bool,
    titles: Vec<Title>,
    /// Those of the chosen kind.
    shown: Vec<usize>,
    open: Open,
    addons: Vec<Addon>,
    downs: Vec<Down>,
    drive: Drive,
    /// There is a library to download for.
    library: bool,
    wait: Vec<(u64, Want)>,
    error: Option<String>,
    /// Why there is no cine.exe to ask: nothing works any more.
    dead: Option<String>,
    at: usize,
    /// The keyboard was used last: it is shown where it stands.
    keys: bool,
    hot: Option<usize>,
    /// The pointer is over the bin of the line it is on, or over its arrow for downloading.
    bin: bool,
    scroll: i32,
    slide: motion::Chase,
    /// Where the pages below were left.
    left: Vec<(Page, usize, i32)>,
    people: Vec<Person>,
    /// How many there can be.
    room: usize,
    me: Option<u64>,
    /// Somebody has just sat down.
    greet: bool,
    begun: Vec<Title>,
    mine: Vec<Title>,
    /// Which of these two is open, in place of a list of the addons.
    own: Option<usize>,
    pics: HashMap<Key, Pic>,
    /// Titles whose words were drawn before: `common` keeps those, only new ones take time.
    said: std::collections::HashSet<String>,
    /// Pictures the last frame lacked.
    lack: Vec<Key>,
    film: Option<Running>,
}

thread_local!(static S: RefCell<State> = RefCell::default());

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    S.with_borrow_mut(f)
}

fn string(v: &Value) -> String {
    v.as_str().unwrap_or_default().into()
}

/// "2026–2026" says no more than "2026"; "2026–" is a series that goes on.
fn years(s: &str) -> String {
    match s.split_once(['–', '-']) {
        Some((a, b)) if a == b => a.into(),
        _ => s.into(),
    }
}

fn title(v: &Value) -> Title {
    Title {
        id: string(&v["id"]),
        kind: string(&v["kind"]),
        name: string(&v["name"]),
        year: years(&string(&v["year"])),
        rating: string(&v["rating"]),
        poster: string(&v["poster"]),
        fit: v["fit"].as_u64().unwrap_or(0),
        part: v["part"][1].as_u64().zip(v["part"][2].as_u64()),
        pos: v["pos"].as_u64().unwrap_or(0),
        len: v["len"].as_u64().unwrap_or(0),
    }
}

fn source(v: &Value) -> Source {
    let of = |k: &str| string(&v[k]);
    Source {
        last: v["last"] == true,
        held: v["held"].as_u64(),
        ..Source::new(of("addon"), of("name"), of("about"), of("how"))
    }
}

fn card_of(t: &Title) -> Value {
    json!({ "kind": t.kind, "id": t.id, "name": t.name, "year": t.year, "rating": t.rating, "poster": t.poster })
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

    /// The titles are new: another kind is shown when the chosen one has none, or when only others have what fits best.
    fn sort_out(&mut self) {
        let of = |s: &State, k| -> Vec<usize> {
            s.titles.iter().enumerate().filter(|(_, t)| kind_of(&t.kind) == k).map(|x| x.0).collect()
        };
        let best = self.titles.iter().map(|t| t.fit).min();
        let mut fitting = self.titles.iter().filter(|t| Some(t.fit) == best).map(|t| kind_of(&t.kind));
        if !self.picked
            && let Some(k) = fitting.clone().find(|&k| k == self.kind).or_else(|| fitting.next())
        {
            self.kind = k;
        }
        self.shown = of(self, self.kind);
        if self.shown.is_empty()
            && let Some(k) = (0..3).find(|&k| !of(self, k).is_empty())
        {
            self.kind = k;
            self.shown = of(self, k);
        }
    }

    /// What a search has found so far.
    fn take_found(&mut self, new: Vec<Title>) {
        // nothing moves away under someone who is already looking through it
        let still = self.page == Page::Shelf && self.at == 0 && self.scroll == 0;
        if still {
            self.titles = new;
        } else {
            let known: std::collections::HashSet<_> =
                self.titles.iter().map(|t| (t.kind.clone(), t.id.clone())).collect();
            self.titles.extend(new.into_iter().filter(|t| !known.contains(&(t.kind.clone(), t.id.clone()))));
        }
        let kind = self.kind;
        self.sort_out();
        if self.page == Page::Shelf && kind != self.kind {
            self.top();
        }
    }

    /// Part of an answer; the rest is still waited for.
    fn learn_part(&mut self, want: Want, n: u64, v: &Value) {
        let all = |v: &Value| v.as_array().cloned().unwrap_or_default();
        match want {
            Want::Shelf if !self.query.is_empty() => self.take_found(all(v).iter().map(title).collect()),
            Want::Streams => {
                self.open.sources.get_or_insert_default().extend(all(&v["list"]).iter().map(source));
                self.open.asked = n;
                self.sort_sources();
            }
            _ => {}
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
            Page::Downs => (0..self.downs.len()).collect(),
            Page::People if self.people.is_empty() => vec![],
            Page::People => (0..(self.people.len() + 1).min(self.room)).collect(),
            Page::Title if self.picks_part() => {
                let o = &self.open;
                (0..o.parts.len()).filter(|&i| o.parts[i].season == o.season).collect()
            }
            Page::Title => self.open.rows.clone(),
        }
    }

    /// More of them have come: whoever has gone to one stays there.
    fn sort_sources(&mut self) {
        let o = &mut self.open;
        o.rows = order(o.sources.as_deref().unwrap_or_default(), o.all);
        if self.page == Page::Title && !self.picks_part() {
            let o = &self.open;
            self.at = o.pick.and_then(|p| o.rows.iter().position(|&i| i == p)).unwrap_or(0);
        }
    }

    /// The source that is chosen, by its number in the answer.
    fn chosen(&self) -> Option<usize> {
        if self.page != Page::Title || self.picks_part() {
            return None;
        }
        self.open.rows.get(self.at).copied()
    }

    fn chosen_source(&self) -> Option<&Source> {
        self.open.sources.as_ref()?.get(self.chosen()?)
    }

    /// It is gone to; nothing starts by it.
    fn select(&mut self, row: usize) {
        self.at = row;
        self.open.pick = self.chosen();
    }

    /// The episodes are listed, not the sources.
    fn picks_part(&self) -> bool {
        self.open.part.is_none() && !self.open.parts.is_empty()
    }

    /// What stands at the end of a line, to be clicked by itself.
    fn mark(&self, row: usize) -> Option<&'static str> {
        match self.page {
            Page::Addons | Page::Downs => Some("\u{E74D}"),
            Page::Shelf if self.owns() => Some("\u{E711}"),
            Page::Shelf => {
                let t = self.titles.get(*self.shown.get(row)?)?;
                Some(if self.keeps(t) { "\u{E73E}" } else { "\u{E710}" })
            }
            Page::People if row < self.people.len() => Some("\u{E712}"),
            _ => None,
        }
    }

    /// It is on the list of whoever sits there.
    fn keeps(&self, t: &Title) -> bool {
        self.mine.iter().any(|m| m.id == t.id && m.kind == t.kind)
    }

    /// The own titles are shown.
    fn owns(&self) -> bool {
        self.own.is_some() && self.query.is_empty()
    }

    /// Shows what stands there without a search.
    fn home(&mut self) {
        let Some(own) = self.own else { return self.browse() };
        self.wait.retain(|x| !matches!(x.1, Want::Shelf | Want::More));
        if self.page == Page::Shelf {
            self.error = None;
            self.top();
        }
        self.show_own(own);
    }

    fn show_own(&mut self, own: usize) {
        self.titles = if own == BEGUN { self.begun.clone() } else { self.mine.clone() };
        self.shown = (0..self.titles.len()).collect();
        if self.page == Page::Shelf {
            self.at = self.at.min(self.titles.len().saturating_sub(1));
        }
    }

    /// Somebody sat down: nothing of the one before is left.
    fn enter(&mut self) {
        self.page = Page::Shelf;
        self.left.clear();
        self.query.clear();
        (self.own, self.greet, self.side_at, self.error) = (None, true, None, None);
        (self.begun, self.mine) = (vec![], vec![]);
        self.top();
        self.ask(Want::Own, json!({ "do": "own" }));
        if self.lists.is_empty() {
            // on its way, or it failed while somebody was being chosen
            if !self.waits(Want::Lists) {
                self.ask(Want::Lists, json!({ "do": "lists" }));
            }
        } else {
            self.kind = self.lists.get(self.list).map_or(0, |l| l.kind);
            self.browse();
        }
    }

    /// Both the episodes and what was seen of them are known: it opens where it was left.
    fn settle(&mut self) {
        let o = &mut self.open;
        // a download leads to its episode
        if !o.parts.is_empty()
            && let Some(id) = o.goal.take()
            && let Some(i) = o.parts.iter().position(|p| p.id == id)
        {
            (o.settled, o.season, o.part) = (true, o.parts[i].season, Some(i));
            if self.page == Page::Title {
                self.top();
            }
            return self.streams();
        }
        let Some((id, ..)) = o.past.as_ref().filter(|_| !o.settled && !o.parts.is_empty()) else { return };
        o.settled = true;
        let Some(i) = o.parts.iter().position(|p| p.id == *id) else { return };
        if o.part.is_some() {
            return;
        }
        o.season = o.parts[i].season;
        if o.go_on {
            o.part = Some(i);
            if self.page == Page::Title {
                self.top();
            }
            return self.streams();
        }
        if self.page == Page::Title {
            self.at = self.lines().iter().position(|&x| x == i).unwrap_or(0);
        }
    }

    /// Where it was left, in seconds; 0: it starts from the beginning.
    fn left_at(&self) -> u64 {
        let o = &self.open;
        let id = o.part.and_then(|i| o.parts.get(i)).map_or("", |p| &p.id);
        o.past.as_ref().filter(|p| p.0 == id).map_or(0, |p| p.1)
    }

    fn card(&self) -> Value {
        card_of(&self.open.of)
    }

    /// Of whom watches it is kept how far they came: in this, and with this to go on with.
    fn show(&self) -> Value {
        let o = &self.open;
        let of = |p: &Part| json!([p.id, p.season, p.n]);
        let part = o.part.and_then(|i| o.parts.get(i));
        // after a special comes nothing
        let next = o.part.and_then(|i| o.parts.get(i + 1)).filter(|_| part.is_some_and(|p| p.season > 0));
        json!({ "card": self.card(), "part": part.map(of), "next": next.map(of) })
    }

    /// What the library calls the open title.
    fn work(&self) -> Value {
        let o = &self.open;
        let part = o.part.and_then(|i| o.parts.get(i)).map(|p| (p.season, p.n));
        json!({ "name": o.of.name, "year": o.of.year, "part": part })
    }

    /// Downloads from source `i`: the film, the episode or the whole season.
    fn get(&mut self, i: usize) {
        let o = &self.open;
        if self.waits(Want::Get) || !o.sources.as_ref().and_then(|v| v.get(i)).is_some_and(Source::gets) {
            return;
        }
        let parts: Vec<_> = match o.part {
            Some(_) if o.all => o.parts.iter().filter(|p| p.season == o.season).collect(),
            at => at.and_then(|i| o.parts.get(i)).into_iter().collect(),
        };
        let parts: Vec<_> = parts.iter().map(|p| json!([p.id, p.season, p.n])).collect();
        let v = json!({ "do": "download", "of": o.asked, "at": i, "work": self.work(), "parts": parts,
            "card": self.card() });
        self.ask(Want::Get, v);
    }

    /// The state of the downloads.
    fn take_downs(&mut self, v: &Value) {
        self.library = v["on"] == true;
        let d = &v["drive"];
        let of = |f: &Value| f.is_object().then(|| (string(&f["name"]), f["lost"] == true));
        self.drive = Drive {
            key: d["key"] == true,
            films: of(&d["films"]),
            series: of(&d["series"]),
            wait: !d["wait"].is_null(),
            error: string(&d["error"]),
        };
        let all = v["jobs"].as_array().into_iter().flatten();
        let downs = all.map(|j| Down {
            n: j["n"].as_u64().unwrap_or(0),
            title: string(&j["title"]),
            state: string(&j["state"]),
            error: string(&j["error"]),
            done: j["done"].as_u64().unwrap_or(0),
            total: j["total"].as_u64().unwrap_or(0),
            speed: j["speed"].as_f64().unwrap_or(0.0),
            up: j["up"].as_u64().unwrap_or(0),
            of: title(&j["card"]),
            id: string(&j["id"]),
        });
        self.downs = downs.collect();
        if self.page == Page::Downs {
            self.at = self.at.min(self.downs.len().saturating_sub(1));
        }
    }

    fn count(&self) -> usize {
        if self.page == Page::Shelf { self.shown.len() } else { self.lines().len() }
    }

    /// A page is entered: its list starts at the top.
    fn top(&mut self) {
        (self.at, self.scroll, self.slide, self.hot) = (0, 0, motion::Chase::NEW, None);
        motion::forget(|k| k >= HOVER);
    }

    fn waits_shelf(&self) -> bool {
        self.waits(Want::Lists) || self.waits(Want::Shelf)
    }

    fn entries(&self) -> Vec<Entry> {
        let mut all = vec![Entry::Head(t!("Для вас", "For you", pt: "Para você"))];
        if !self.begun.is_empty() {
            all.push(Entry::Own(BEGUN));
        }
        all.push(Entry::Own(MINE));
        all.extend(side::entries(&self.lists, self.kind, self.list));
        all
    }

    /// The open list, as it is asked for and remembered.
    fn place(&self) -> Option<(String, String)> {
        Some((self.lists.get(self.list)?.id.clone(), self.genre.clone()))
    }

    /// Shows the chosen list from its start.
    fn browse(&mut self) {
        self.wait.retain(|x| !matches!(x.1, Want::Shelf | Want::More));
        self.pause = 0;
        // the lists may come once another page is open
        if self.page == Page::Shelf {
            self.error = None;
            self.top();
        }
        self.titles.clear();
        self.shown.clear();
        // no addon has a list of this kind
        let Some(l) = self.lists.get(self.list).filter(|l| l.kind == self.kind) else { return };
        if !l.genres.contains(&self.genre) {
            self.genre = l.genres.first().filter(|_| l.must).cloned().unwrap_or_default();
        }
        let Some(place) = self.place() else { return };
        (self.titles, self.got, self.full) = self.seen.get(&place).cloned().unwrap_or_default();
        self.shown = (0..self.titles.len()).collect();
        if self.titles.is_empty() {
            self.ask(Want::Shelf, json!({ "do": "browse", "list": place.0, "genre": place.1, "skip": 0 }));
        }
    }

    /// Whether the next titles are to be asked for, now that the end is near.
    fn wants_more(&self) -> bool {
        self.page == Page::Shelf
            && self.query.is_empty()
            && self.own.is_none()
            && !self.titles.is_empty()
            && !self.full
            && !self.waits(Want::More)
            && !self.waits_shelf()
            && self.fault().is_none()
            && motion::now() >= self.pause
    }

    /// An answer that is an error.
    fn fail(&mut self, want: Want, e: String) {
        match want {
            // what is there stays; a later turn of the wheel tries again
            Want::More => self.pause = motion::now() + 5000,
            Want::Own | Want::Past => {}
            // the cover and the name are there all the same, and the sources may be too
            Want::Meta if kind_of(&self.open.of.kind) == 0 => {}
            // of a page that was left: asked again when it is come back to
            _ if want.page() == self.page => self.error = Some(e),
            _ => {}
        }
    }

    /// The titles after those shown, once the end comes near.
    fn more(&mut self) {
        let Some(place) = self.place() else { return };
        self.ask(Want::More, json!({ "do": "browse", "list": place.0, "genre": place.1, "skip": self.got }));
    }

    /// Titles of the open list have come.
    fn take(&mut self, new: Vec<Title>) {
        self.got += new.len();
        let had = self.titles.len();
        let mut known: std::collections::HashSet<_> = self.titles.iter().map(|t| t.id.clone()).collect();
        self.titles.extend(new.into_iter().filter(|t| known.insert(t.id.clone())));
        self.full = self.titles.len() == had;
        self.shown = (0..self.titles.len()).collect();
        if let Some(place) = self.place() {
            self.seen.insert(place, (self.titles.clone(), self.got, self.full));
        }
    }

    /// Asks for the pictures the frame lacked, a few at a time: what was only scrolled past is not asked for at all.
    fn fetch(&mut self) {
        let asked = self.pics.values().filter(|p| matches!(p, Pic::Asked)).count();
        let lack = std::mem::take(&mut self.lack);
        for key in lack.into_iter().take(AT_ONCE.saturating_sub(asked)) {
            if let Some(l) = &mut self.link
                && !self.pics.contains_key(&key)
            {
                l.picture(key.clone());
                self.pics.insert(key, Pic::Asked);
            }
        }
        let bytes = |s: (i32, i32)| (s.0 * s.1 * 4) as usize;
        let mut here: Vec<_> = self
            .pics
            .iter()
            .filter_map(|(k, p)| match p {
                Pic::Here { size, seen, .. } => Some((*seen, bytes(*size), k)),
                _ => None,
            })
            .collect();
        let mut all: usize = here.iter().map(|x| x.1).sum();
        if all > PICTURES {
            here.sort_by_key(|x| x.0);
            let recent = motion::now().saturating_sub(2000);
            let mut old = vec![];
            for (seen, n, k) in here {
                if all <= PICTURES * 3 / 4 || seen > recent {
                    break;
                }
                all -= n;
                old.push(k.clone());
            }
            old.iter().for_each(|k| drop(self.pics.remove(k)));
        }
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
        let work = self.work();
        (self.open.sources, self.open.bad) = (None, vec![]);
        (self.open.rows, self.open.pick) = (vec![], None);
        self.ask(Want::Streams, json!({ "do": "streams", "kind": kind, "id": id, "work": work }));
    }

    /// The picture, if it is there; else `fetch` asks for it.
    fn picture(&mut self, address: &str, cut: Cut) -> Option<(HBITMAP, (i32, i32), f32)> {
        if address.is_empty() {
            return None;
        }
        let key = (address.to_string(), cut);
        match self.pics.get_mut(&key) {
            Some(Pic::Here { bmp, size, since, seen, .. }) => {
                *seen = motion::now();
                Some((*bmp, *size, motion::progress(*since, 0.0, motion::MEDIUM)))
            }
            Some(_) => None,
            None => {
                self.lack.push(key);
                None
            }
        }
    }

    fn learn(&mut self, want: Want, n: u64, v: Value) {
        let all = |v: &Value| v.as_array().cloned().unwrap_or_default();
        match want {
            Want::Lists => {
                let list = |l: &Value| List {
                    id: string(&l["id"]),
                    kind: kind_of(&string(&l["kind"])),
                    name: string(&l["name"]),
                    addon: string(&l["addon"]),
                    genres: all(&l["genres"]).iter().map(string).collect(),
                    must: l["must"] == true,
                };
                let was = self.place().map(|p| p.0);
                self.lists = all(&v).iter().map(list).collect();
                self.side_at = None;
                let same = self.lists.iter().position(|l| l.kind == self.kind && Some(&l.id) == was.as_ref());
                let first = || self.lists.iter().position(|l| l.kind == self.kind);
                self.list = same.or_else(first).unwrap_or(0);
                let stays = same.is_some()
                    && (self.waits(Want::Shelf) || self.place().is_some_and(|p| self.seen.contains_key(&p)));
                if self.query.is_empty() && !stays {
                    self.kind = self.lists.first().map_or(0, |_| self.lists[self.list].kind);
                    self.home();
                }
            }
            Want::More => self.take(all(&v).iter().map(title).collect()),
            Want::Shelf => {
                let new = all(&v).iter().map(title).collect();
                if self.query.is_empty() {
                    (self.titles, self.got) = (vec![], 0);
                    self.take(new);
                    if self.page == Page::Shelf {
                        self.top();
                    }
                } else {
                    self.take_found(new);
                }
            }
            Want::Meta => {
                let o = &mut self.open;
                let runtime = string(&v["runtime"]);
                let genres: Vec<_> =
                    all(&v["genres"]).iter().map(|g| side::genre(&string(g)).to_string()).take(3).collect();
                let (year, rating) = (years(&string(&v["year"])), string(&v["rating"]));
                let rating = if rating.is_empty() { rating } else { format!("IMDb {rating}") };
                o.facts = [year, runtime, rating, genres.join(", ")]
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("  ·  ");
                o.long = None;
                (o.about, o.back) = (string(&v["about"]), string(&v["background"]));
                let few = |k: &str, n| all(&v[k]).iter().map(string).take(n).collect::<Vec<_>>().join(", ");
                let (director, cast) = (few("director", 2), few("cast", 5));
                let director = (!director.is_empty())
                    .then(|| tf!("Режиссёр: {director}", "Director: {director}", pt: "Direção: {director}"));
                let cast = (!cast.is_empty()).then(|| tf!("В ролях: {cast}", "Cast: {cast}", pt: "Elenco: {cast}"));
                o.crew = [director, cast].into_iter().flatten().collect::<Vec<_>>().join("  ·  ");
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
                self.settle();
            }
            Want::Streams => {
                self.open.sources = Some(all(&v["list"]).iter().map(source).collect());
                self.open.bad = all(&v["bad"]).iter().map(string).collect();
                self.open.asked = n;
                self.sort_sources();
            }
            Want::Addons => {
                let a = all(&v)
                    .iter()
                    .map(|a| Addon {
                        id: string(&a["id"]),
                        name: string(&a["name"]),
                        about: string(&a["about"]).replace('\n', " "),
                        ok: a["ok"] == true,
                        ill: string(&a["ill"]),
                        streams: a["streams"] == true,
                        subs: a["subs"] == true,
                    })
                    .collect::<Vec<_>>();
                self.addons = a;
                if self.page == Page::Addons {
                    self.error = None;
                }
                self.at = self.at.min(self.addons.len().saturating_sub(1));
            }
            Want::Downs => self.take_downs(&v),
            Want::People | Want::Sit => {
                let person = |p: &Value| Person {
                    n: p["n"].as_u64().unwrap_or(0),
                    name: string(&p["name"]),
                    colour: p["colour"].as_u64().unwrap_or(0) as usize,
                    face: p["face"].as_u64().unwrap_or(0) as usize,
                };
                self.people = all(&v["all"]).iter().map(person).collect();
                self.room = v["most"].as_u64().unwrap_or(1) as usize;
                let first = self.me.is_none();
                self.me = v["now"].as_u64();
                if want == Want::Sit {
                    self.enter();
                } else if self.me.is_none() {
                    self.left.clear(); // whoever sat there is gone: there is no way back
                }
                if self.page == Page::People {
                    // it is asked each time; the keyboard stands on whoever was there the last time
                    if first && let Some(i) = self.people.iter().position(|p| Some(p.n) == self.me) {
                        self.at = i;
                    }
                    self.at = self.at.min(self.count().saturating_sub(1));
                }
            }
            Want::Own => {
                let of = |v: &Value| all(v).iter().map(title).collect::<Vec<_>>();
                (self.begun, self.mine) = (of(&v["begun"]), of(&v["mine"]));
                let greet = std::mem::take(&mut self.greet);
                if !self.query.is_empty() {
                    // seen once the search is over
                } else if greet && !self.begun.is_empty() || self.own == Some(BEGUN) && self.begun.is_empty() {
                    self.own = greet.then_some(BEGUN);
                    self.home();
                } else if let Some(own) = self.own {
                    self.show_own(own);
                }
            }
            Want::Past => {
                let o = &mut self.open;
                o.mine = v["mine"] == true;
                o.seen = all(&v["seen"]).iter().map(string).collect();
                let at = |k: &str| v[k].as_u64().unwrap_or(0);
                o.past = Some((string(&v["part"][0]), at("pos"), at("len")));
                self.settle();
            }
            Want::Play | Want::Get | Want::Drive => {}
        }
    }

    /// Lets go of pictures that belong to an earlier search or title.
    fn tidy(&mut self) {
        let (own, back, small) = (&self.open.of.poster, &self.open.back, px(CARD.0));
        // of the others only the small ones; `fetch` sees to it that they do not become too many
        self.pics.retain(|k, _| k.0 == *own || k.0 == *back || matches!(k.1, Cut::Card(w, ..) if w == small));
    }
}

// ---- where things are ----

/// The part of the window that scrolls.
fn area(s: &State, (cx, cy): (i32, i32), head: i32) -> RECT {
    let top = head + px(BAR);
    let bottom = cy - if s.film.is_some() { px(FILM) } else { 0 };
    match s.page {
        Page::Shelf => RECT { left: px(SIDE), top, right: cx, bottom },
        Page::Title => {
            let panel = if s.chosen().is_some() { px(PANEL.0 + 12) } else { 0 };
            RECT { left: px(EDGE), top: top + px(LIST_Y), right: cx - px(EDGE - 12) - panel, bottom }
        }
        Page::People => people::area(cx, top, bottom, s.count()),
        Page::Addons | Page::Downs => RECT { left: px(EDGE), top: top + px(52), right: cx - px(EDGE - 12), bottom },
    }
}
/// What is told of the chosen source, right of the list.
fn panel(a: &RECT, cx: i32) -> RECT {
    let right = cx - px(EDGE);
    RECT { left: right - px(PANEL.0), top: a.top, right, bottom: (a.top + px(PANEL.1)).min(a.bottom - px(12)) }
}
/// The left edge of what `thumb` moves along is at its end.
fn rim(s: &State, a: &RECT, cx: i32) -> i32 {
    if s.chosen().is_some() { a.right } else { cx }
}
/// The lists left of the posters.
fn side_area(a: &RECT) -> RECT {
    RECT { left: px(EDGE - 12), right: px(SIDE + 8), ..*a }
}

/// Where the entries of the side stand, and how far it can be scrolled.
fn side_places(s: &State, a: &RECT, scroll: i32) -> (Vec<(RECT, Entry)>, i32) {
    let a = side_area(a);
    let mut y = a.top + px(4) - scroll;
    let mut all = vec![];
    for e in s.entries() {
        let bottom = y + px(e.high());
        all.push((RECT { top: y, bottom: bottom - px(2), ..a }, e));
        y = bottom;
    }
    (all, (y + scroll + px(8) - a.bottom).max(0))
}

/// Under the control row of a title: its name, facts, what it is about, and the row over the list.
const LIST_Y: i32 = 290;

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
    if page == Page::People {
        return people::tile(a, i, scroll);
    }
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
    } else if s.page == Page::People {
        people::rows_high(a, n)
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

/// Where the mark of item `i` stands.
fn mark_place(s: &State, a: &RECT, i: usize) -> RECT {
    let r = place_of(s.page, a, i, s.scroll);
    if matches!(s.page, Page::Shelf | Page::People) { people::corner_of(&r) } else { bin(&r) }
}

/// The bin or the arrow at the end of a line.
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

/// A poster that is there in full. Only its corners let the page through: the rest is copied, which costs a tenth.
fn solid(dc: HDC, bmp: HBITMAP, (w, h): (i32, i32), at: (i32, i32), corner: i32) {
    let c = corner.clamp(0, w.min(h) / 2);
    let f = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        let mem = CreateCompatibleDC(dc);
        let old = SelectObject(mem, bmp);
        BitBlt(dc, at.0, at.1 + c, w, h - 2 * c, mem, 0, c, SRCCOPY);
        for y in [0, h - c] {
            BitBlt(dc, at.0 + c, at.1 + y, w - 2 * c, c, mem, c, y, SRCCOPY);
            for x in [0, w - c] {
                AlphaBlend(dc, at.0 + x, at.1 + y, c, c, mem, x, y, c, c, f);
            }
        }
        SelectObject(mem, old);
        DeleteDC(mem);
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
    let cut = Cut::Card(r.right - r.left, r.bottom - r.top, draw::corner(radius) / 2);
    let pic = s.picture(&t.poster, cut);
    let none = || t.poster.is_empty() || matches!(s.pics.get(&(t.poster.clone(), cut)), Some(Pic::None));
    // a logo, say
    let clear = matches!(s.pics.get(&(t.poster.clone(), cut)), Some(Pic::Here { opaque: false, .. }));
    if clear {
        draw::round(dc, r, draw::corner(radius), p.hover, None);
    }
    if pic.is_none_or(|x| x.2 < 1.0) {
        draw::round(dc, r, draw::corner(radius), p.hover, None);
        let at =
            RECT { left: r.left + px(12), right: r.right - px(12), top: r.top + px(16), bottom: r.bottom - px(12) };
        draw::glyph(dc, "\u{E8B2}", *r, p.active, 40);
        // only where none will come: text on several lines is slow to draw
        if pic.is_none() && none() {
            draw::text(dc, &t.name, at, p.dim, &draw::ui(13, 600), DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS);
        }
    }
    if let Some((bmp, size, k)) = pic {
        if k < 1.0 || clear {
            blend(dc, bmp, size, r, k);
        } else {
            solid(dc, bmp, size, (r.left, r.top), draw::corner(radius) / 2 + 1);
        }
    }
}

fn shelf(s: &mut State, dc: HDC, a: &RECT, scroll: i32) {
    let p = pal();
    let mut new = 0;
    if s.said.len() > 500 {
        // those in sight stay, or they would blink
        let sight = |i: &usize| {
            let r = place_of(Page::Shelf, a, *i, scroll);
            r.bottom + px(60) >= a.top && r.top <= a.bottom
        };
        let ids = (0..s.shown.len()).filter(sight).map(|i| s.titles[s.shown[i]].id.clone());
        s.said = ids.filter(|id| s.said.contains(id)).collect();
    }
    for i in 0..s.shown.len() {
        let mut r = place_of(Page::Shelf, a, i, scroll);
        if r.bottom + px(60) < a.top || r.top > a.bottom {
            continue;
        }
        let on = s.hot == Some(i) || s.keys && s.at == i && s.side_at.is_none();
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
        if s.owns() {
            people::draw_part(dc, &r, t.pos, t.len);
        }
        if on || !s.owns() && s.keeps(&t) {
            people::draw_corner(dc, &r, s.mark(i).unwrap_or_default(), s.bin && s.hot == Some(i));
        }
        // a few new ones for each frame, or rows that come into view make it stutter
        if !s.said.contains(&t.id) {
            new += 1;
            if new > NEW_WORDS {
                motion::BUSY.set(true);
                continue;
            }
            s.said.insert(t.id.clone());
        }
        draw::text(dc, &t.name, words, p.text, &draw::ui(14, 600), CUT);
        let year = RECT { top: words.bottom, bottom: words.bottom + px(18), ..words };
        let begun = s.own == Some(BEGUN) && s.owns();
        let facts = match (t.year.is_empty(), t.rating.is_empty()) {
            (false, false) => format!("{}  ·  ★ {}", t.year, t.rating),
            (true, false) => format!("★ {}", t.rating),
            _ => t.year.clone(),
        };
        let facts = if begun { people::goes_on(t.part, t.pos, t.len) } else { facts };
        draw::text(dc, &facts, year, p.dim, &draw::ui(12, 400), CUT);
    }
    // the next rows, once it stands still
    if scroll == s.scroll {
        let cut = Cut::Card(px(CARD.0), px(CARD.1), draw::corner(10) / 2);
        for i in 0..s.shown.len() {
            let r = place_of(Page::Shelf, a, i, scroll);
            if r.top > a.bottom && r.top < a.bottom + 2 * card_height() {
                let poster = s.titles[s.shown[i]].poster.clone();
                let key = (poster, cut);
                if !key.0.is_empty() {
                    s.picture(&key.0, cut); // marks it as in use, or notes that it lacks
                }
            }
        }
    }
}

/// Where the posters will stand, while the titles are on their way.
fn waiting(dc: HDC, a: &RECT) {
    for i in 0.. {
        let r = place_of(Page::Shelf, a, i, 0);
        if r.top > a.bottom {
            return;
        }
        draw::round(dc, &r, draw::corner(10), pal().hover, None);
        let line = RECT { top: r.bottom + px(12), bottom: r.bottom + px(22), right: r.left + px(100), ..r };
        draw::round(dc, &line, draw::corner(4), pal().hover, None);
    }
}

fn side_list(s: &mut State, dc: HDC, a: &RECT) {
    let p = pal();
    let max = side_places(s, a, 0).1;
    s.side_scroll = s.side_scroll.clamp(0, max);
    let scroll = s.side_slide.to(s.side_scroll as f32).round() as i32;
    let (open, own) = (s.query.is_empty() && s.own.is_none(), s.own.filter(|_| s.owns()));
    for (i, (r, e)) in side_places(s, a, scroll).0.into_iter().enumerate() {
        if r.bottom < a.top || r.top > a.bottom {
            continue;
        }
        let words = RECT { left: r.left + px(12), right: r.right - px(8), ..r };
        let (name, on) = match &e {
            Entry::Head(name) => {
                let at = RECT { top: r.top + px(8), ..words };
                draw::text(dc, name, at, p.dim, &draw::ui(12, 600), CUT);
                continue;
            }
            Entry::Own(i) => (side::own(*i).to_string(), own == Some(*i)),
            Entry::List(i) => (side::name(&s.lists, *i), open && *i == s.list),
            Entry::Genre(g) => (side::genre(g).to_string(), open && *g == s.genre),
        };
        let up = motion::hover(SIDE_HOVER + i as i32, s.side_hot == Some(i));
        let edge = (s.side_at == Some(i)).then_some(p.accent);
        if on || up > 0.0 || edge.is_some() {
            let back = if on { p.active } else { crate::anim::mix(p.bg, p.hover, up) };
            draw::round(dc, &r, draw::corner(8), back, edge);
        }
        let ink = if on { p.text } else { crate::anim::mix(p.dim, p.text, up) };
        draw::text(dc, &name, words, ink, &draw::ui(14, if on { 600 } else { 400 }), CUT);
    }
}

/// How far it is: of what is downloaded, or of what is sent to the Drive.
fn part_of(d: &Down) -> Option<(u64, u64)> {
    let (n, sends) = match d.state.as_str() {
        "sent" => return None,
        "done" => (d.up, true),
        _ => (d.done, false),
    };
    (d.total > 0 && !(sends && n == 0)).then_some((n, d.total))
}

/// The line over the downloads: what the Drive waits for, and else how all this goes.
fn drive_says(s: &State) -> (String, bool) {
    let d = &s.drive;
    let lost = [&d.films, &d.series].into_iter().flatten().any(|f| f.1);
    if d.wait {
        (t!("Выберите папку в браузере…", "Pick the folder in the browser…", pt: "Escolha a pasta no navegador que abriu…").into(), false)
    } else if !d.error.is_empty() {
        (d.error.clone(), true)
    } else if lost {
        (
            t!("Доступ к Google истёк: выберите одну из папок ещё раз.", "Google wants you to sign in again: pick one of the folders once more.",
                pt: "O acesso ao Google venceu: escolha uma das pastas de novo.").into(),
            true,
        )
    } else if !d.key && (d.films.is_some() || d.series.is_some()) {
        (
            t!("Google не принимает учётные данные: выберите файл (JSON) ещё раз.",
                "Google does not take the credential any more: bring the file (JSON) once more.",
                pt: "O Google não aceita mais a credencial: escolha o arquivo (JSON) de novo.")
            .into(),
            true,
        )
    } else if !d.key {
        (
            t!("Чтобы скачивать, подключите Google Диск файлом учётных данных (JSON) из Google Cloud.",
                "To download, connect your Google Drive with the credential file (JSON) from the Google Cloud.",
                pt: "Para baixar, conecte seu Google Drive com o arquivo de credencial (JSON) do Google Cloud.")
            .into(),
            false,
        )
    } else if d.films.is_none() && d.series.is_none() {
        (
            t!("Выберите, куда в Google Диске складывать фильмы и сериалы.", "Choose where in your Google Drive films and series go.",
                pt: "Escolha onde guardar os filmes e as séries no seu Google Drive.").into(),
            false,
        )
    } else {
        (
            t!("Файлы загружаются и отправляются в Диск по одному, даже когда это окно закрыто.",
                "Downloads and goes to the Drive one after another, also when this window is closed.",
                pt: "Baixa e envia ao Drive um de cada vez, mesmo com esta janela fechada.")
            .into(),
            false,
        )
    }
}

fn looking() -> &'static str {
    t!("Ищем, кто раздаёт…", "Looking for people who share it…", pt: "Procurando quem compartilha…")
}

fn amount(done: u64, total: u64, speed: f64) -> String {
    tf!("{} из {} МБ, {} МБ/с", "{} of {} MB, {} MB/s", pt: "{} de {} MB, {} MB/s",
        done >> 20, total >> 20, format!("{:.1}", speed).replace('.', if winrust_common::dot!() { "." } else { "," }))
}

/// What a line says: its icon, name, more about it, and a word at its end.
fn line(s: &State, i: usize) -> (&'static str, String, String, String) {
    match s.page {
        Page::Addons => {
            let a = &s.addons[i];
            if !a.ill.is_empty() {
                let tag = t!("сейчас не работает", "out of order now", pt: "com problema agora");
                return (theme::WARNING, a.name.clone(), a.ill.clone(), tag.into());
            }
            let (icon, tag) = match (a.ok, a.streams) {
                (false, _) => (theme::WARNING, t!("не отвечает", "no answer", pt: "não respondeu")),
                (_, true) => ("\u{E768}", t!("где смотреть", "where to watch", pt: "diz onde assistir")),
                _ if a.subs => ("\u{E7F0}", t!("субтитры", "subtitles", pt: "legendas")),
                _ => ("\u{E8F1}", t!("каталог", "catalogue", pt: "catálogo")),
            };
            (icon, a.name.clone(), a.about.clone(), tag.into())
        }
        Page::Downs => {
            let d = &s.downs[i];
            let share = part_of(d).map_or(String::new(), |(a, b)| format!("{}%", a.min(b) * 100 / b));
            let watched = s.film.as_ref().is_some_and(|f| f.state != "failed" && (f.total == 0 || f.done < f.total));
            let (icon, about) = match d.state.as_str() {
                "sent" => (
                    "\u{E753}",
                    t!("В вашем Google Диске  ·  нажмите, чтобы смотреть", "In your Google Drive  ·  click to watch it",
                        pt: "No seu Google Drive  ·  clique para assistir").into(),
                ),
                "done" if !d.error.is_empty() => {
                    let soon = t!("скоро повторим", "will be tried again soon", pt: "vai tentar de novo sozinho");
                    ("\u{E898}", format!("{}  ·  {soon}", d.error))
                }
                "done" if d.up > 0 => (
                    "\u{E898}",
                    tf!("Отправка в Диск: {} из {} МБ", "Sending to the Drive: {} of {} MB", pt: "Enviando ao Drive: {} de {} MB",
                        d.up >> 20, (d.total >> 20).max(d.up >> 20)),
                ),
                "done" => (
                    "\u{E73E}",
                    t!("Загружено, ждёт отправки в Диск", "Downloaded, waits to be sent to the Drive",
                        pt: "Baixado, aguardando o envio ao Drive").into(),
                ),
                "bad" => {
                    let again = t!("нажмите, чтобы повторить", "click to try again", pt: "clique para tentar de novo");
                    (theme::ERROR, format!("{}  ·  {again}", d.error))
                }
                "run" if d.total > 0 => ("\u{E896}", amount(d.done, d.total, d.speed)),
                "run" => ("\u{E896}", looking().into()),
                _ if watched => (
                    "\u{E823}",
                    t!("Ждёт, пока вы смотрите фильм", "Waits while you watch a film", pt: "Espera enquanto você assiste").into(),
                ),
                _ if !d.error.is_empty() => {
                    let soon = t!("скоро повторим", "will be tried again soon", pt: "vai tentar de novo sozinho");
                    ("\u{E823}", format!("{}  ·  {soon}", d.error))
                }
                _ => ("\u{E823}", t!("В очереди", "In the queue", pt: "Na fila").into()),
            };
            (icon, d.title.clone(), about, share)
        }
        _ if s.picks_part() => {
            let e = &s.open.parts[i];
            let name = if e.name.is_empty() {
                tf!("Серия {}", "Episode {}", pt: "Episódio {}", e.n)
            } else {
                e.name.clone()
            };
            let tag = match &s.open.past {
                Some((id, pos, _)) if *id == e.id && *pos > 0 => {
                    let at = people::clock(*pos);
                    tf!("остановились на {at}", "left at {at}", pt: "parou em {at}")
                }
                _ if s.open.seen.contains(&e.id) => t!("просмотрено", "seen", pt: "visto").into(),
                _ => String::new(),
            };
            ("", name, String::new(), tag)
        }
        _ => {
            let Some(x) = s.open.sources.as_ref().and_then(|v| v.get(i)) else { return Default::default() };
            let icon = match x.how.as_str() {
                _ if s.open.all => "\u{E896}",
                "outside" => "\u{E8A7}",
                "drive" => "\u{E753}",
                _ if x.own() => "\u{E73E}",
                _ => "\u{E768}",
            };
            let tag = match x.how.as_str() {
                _ if x.last => t!("в прошлый раз", "last time", pt: "usada da última vez"),
                "outside" => t!("в браузере", "in the browser", pt: "abre no site"),
                _ if x.poor => t!("плохое качество", "poor quality", pt: "qualidade ruim"),
                _ if s.open.rows.first() == Some(&i) => t!("★ Советуем", "★ Recommended", pt: "★ Recomendada"),
                _ => "",
            };
            (icon, x.title(), x.facts(), tag.into())
        }
    }
}

fn tiles(s: &State, dc: HDC, a: &RECT, scroll: i32) {
    for i in 0..s.count() {
        let r = place_of(s.page, a, i, scroll);
        let on = s.hot == Some(i) || s.keys && s.at == i;
        let who = s.people.get(i);
        people::draw_tile(dc, &r, who, motion::hover(HOVER + i as i32, on), who.is_some_and(|p| Some(p.n) == s.me));
        if on && who.is_some() {
            people::draw_corner(dc, &r, "\u{E712}", s.bin && s.hot == Some(i));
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
        let chosen = s.at == row && s.chosen().is_some();
        let on = s.hot == Some(row) || s.keys && s.at == row || chosen;
        let up = motion::hover(HOVER + row as i32, on);
        let edge = (s.keys && s.at == row || chosen).then_some(p.accent);
        draw::round(dc, &r, draw::corner(8), crate::anim::mix(draw::card(), p.active, up), edge);
        let (icon, name, about, tag) = line(s, i);
        let mark = RECT { left: r.left + px(6), right: r.left + px(50), ..r };
        if s.page == Page::Title && s.picks_part() {
            let n = s.open.parts[i].n.to_string();
            draw::text(dc, &n, mark, p.dim, &draw::ui(15, 600), DT_CENTER | draw::ONE);
        } else {
            let bad = match s.page {
                Page::Addons => !s.addons[i].ok || !s.addons[i].ill.is_empty(),
                Page::Downs => s.downs[i].state == "bad",
                _ => false,
            };
            let ink = if bad { tok().bad } else { p.accent };
            draw::glyph(dc, icon, mark, ink, 17);
        }
        let mut right = r.right - px(14);
        if let Some(g) = s.mark(row) {
            let b = bin(&r);
            right = b.left;
            draw::glyph(dc, g, b, if s.bin && s.hot == Some(row) { tok().bad } else { p.dim }, 16);
        }
        if let Some((done, total)) = s.downs.get(i).filter(|_| s.page == Page::Downs).and_then(part_of) {
            let (left, wide) = (r.left + px(8), r.right - r.left - px(16));
            let part = (wide as f64 * done.min(total) as f64 / total as f64) as i32;
            draw::fill(
                dc,
                &RECT { left, right: left + part, top: r.bottom - px(3), bottom: r.bottom - px(1) },
                p.accent,
            );
        }
        if !tag.is_empty() {
            let f = draw::ui(12, 400);
            let at = RECT { left: right - draw::width(dc, &tag, &f) - px(4), right, ..r };
            let ink = if tag.starts_with('★') { p.accent } else { p.dim };
            draw::text(dc, &tag, at, ink, &f, DT_LEFT | draw::ONE);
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
    // over the row of controls, which are not see-through
    let wide = (cx - px(EDGE + COVER.0 + 28 + 190)).clamp(0, px(1100));
    if let Some((bmp, size, k)) = s.picture(&back, Cut::Back(px(1100), px(LIST_Y - 52))) {
        let bottom = top + wide * px(LIST_Y - 52) / px(1100);
        blend(dc, bmp, size, &RECT { left: cx - wide, top, right: cx, bottom }, k);
    }
    let of = s.open.of.clone();
    let cover = RECT { left: px(EDGE), top: top + px(4), right: px(EDGE + COVER.0), bottom: top + px(4 + COVER.1) };
    card(s, dc, &cover, &of, 12);
    let o = &mut s.open;
    let r = RECT { left: cover.right + px(24), top, right: cx - px(EDGE), bottom: top + px(40) };
    draw::text(dc, &of.name, r, p.text, &draw::ui(28, 600), CUT);
    let facts = RECT { top: r.bottom + px(2), bottom: r.bottom + px(24), ..r };
    draw::text(dc, if o.facts.is_empty() { &of.year } else { &o.facts }, facts, p.dim, &draw::ui(14, 400), CUT);
    o.cut = None;
    if !o.about.is_empty() {
        let f = draw::ui(14, 400);
        // no line is wider than can be read
        let words = RECT { top: top + px(96), right: r.right.min(r.left + px(860)), bottom: top + px(96 + 80), ..r };
        let label = RECT { top: top + px(74), bottom: top + px(94), ..words };
        draw::text(dc, t!("О чём", "Plot", pt: "Sinopse"), label, p.dim, &draw::ui(12, 600), CUT);
        let how = DT_LEFT | DT_WORDBREAK;
        let wide = words.right - words.left;
        let long = match o.long {
            Some((w, long)) if w == wide => long,
            _ => draw::height(dc, &o.about, wide, &f, how) > words.bottom - words.top,
        };
        o.long = Some((wide, long));
        if long {
            o.cut = Some(RECT { top: label.top, ..words });
            let all = t!("Читать целиком", "Read all of it", pt: "Ler tudo");
            draw::text(dc, all, label, p.accent, &draw::ui(12, 600), DT_RIGHT | draw::ONE);
        }
        draw::text(dc, &o.about, words, p.text, &f, how | DT_END_ELLIPSIS | DT_EDITCONTROL);
    }
    let crew = RECT { top: top + px(184), bottom: top + px(204), ..r };
    draw::text(dc, &o.crew, crew, p.dim, &draw::ui(13, 400), CUT);
    // over the list
    let o = &s.open;
    let row =
        RECT { left: px(EDGE), top: top + px(LIST_Y - 46), bottom: top + px(LIST_Y - 12), right: r.right - px(190) };
    if s.picks_part() {
        return; // the seasons stand there
    }
    let (left, text) = match o.part.and_then(|i| o.parts.get(i)) {
        Some(e) if o.all => (
            row.left + px(130),
            tf!("Источник для всего сезона {}", "Source for the whole of season {}", pt: "Escolha a fonte para baixar a temporada {} inteira", e.season),
        ),
        Some(e) => (row.left + px(130), format!("{}×{:02}  {}", e.season, e.n, e.name)),
        None if s.waits(Want::Meta) && kind_of(&of.kind) != 0 => return,
        None => (row.left, t!("Где смотреть", "Where to watch", pt: "Onde assistir").into()),
    };
    let n = o.rows.len();
    let text = if n > 0 && s.waits(Want::Streams) {
        format!("{text}  ·  {}", t!("ищем ещё…", "looking for more…", pt: "procurando mais…"))
    } else if n > 1 {
        format!("{text}  ·  {}", tf!("источников: {n}", "{n} sources", pt: "{n} fontes"))
    } else {
        text
    };
    draw::text(dc, &text, RECT { left, ..row }, p.text, &draw::ui(16, 600), CUT);
}

/// All that is known of the chosen source; the buttons at its foot are placed by `arrange`.
fn details(x: &Source, dc: HDC, r: &RECT) {
    let p = pal();
    draw::round(dc, r, draw::corner(10), draw::card(), None);
    let foot = r.bottom - px(if x.gets() { 112 } else { 68 });
    let mut at = RECT { left: r.left + px(18), top: r.top + px(14), right: r.right - px(18), bottom: r.top + px(40) };
    let mut row = |label: &str, value: &str, head: bool| {
        if value.is_empty() || at.bottom > foot {
            return;
        }
        if head {
            draw::text(dc, value, at, p.text, &draw::ui(17, 600), CUT);
            (at.top, at.bottom) = (at.bottom + px(8), at.bottom + px(30));
            return;
        }
        draw::text(dc, label, at, p.dim, &draw::ui(13, 400), CUT);
        draw::text(dc, value, RECT { left: at.left + px(92), ..at }, p.text, &draw::ui(13, 400), CUT);
        (at.top, at.bottom) = (at.bottom, at.bottom + px(22));
    };
    row("", &x.title(), true);
    row(t!("Звук", "Sound", pt: "Áudio"), if x.how == "outside" { "" } else { x.sound() }, false);
    row(t!("Размер", "Size", pt: "Tamanho"), &x.size(), false);
    row(t!("Раздача", "People", pt: "Pessoas"), &x.shared().unwrap_or_default(), false);
    row(t!("Видео", "Video", pt: "Vídeo"), x.codec, false);
    row(t!("Откуда", "From", pt: "De onde"), &x.addon, false);
    // in the words of the addon
    let all = format!("{}\n{}", x.name, x.about);
    let words = RECT { top: at.top + px(6), bottom: foot, ..at };
    if words.bottom - words.top >= px(16) {
        let how = DT_LEFT | DT_WORDBREAK | DT_END_ELLIPSIS | DT_EDITCONTROL;
        draw::text(dc, all.trim(), words, p.dim, &draw::ui(12, 400), how);
    }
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
        Page::Shelf if s.owns() => Some((
            t!("Ваш список пуст", "Your list is empty", pt: "Sua lista está vazia").into(),
            t!(
                "Нажмите «+» на обложке фильма или сериала",
                "Click the + on the cover of a film or a series",
                pt: "Clique no + que aparece na capa de um filme ou série"
            )
            .into(),
        )),
        Page::People => busy(""),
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
        Page::Downs => Some((
            t!("Загрузок нет", "No downloads", pt: "Nenhum download").into(),
            t!(
                "Откройте фильм, выберите источник и нажмите «Скачать»",
                "Open a film, choose a source and click Download",
                pt: "Abra um filme, escolha a fonte e clique em Baixar"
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
        "searching" => looking().into(),
        _ if f.total > 0 && f.done >= f.total => {
            tf!("Загружено полностью: {} МБ", "All of it is here: {} MB", pt: "Já baixou tudo: {} MB", f.total >> 20)
        }
        _ if f.total > 0 => amount(f.done, f.total, f.speed),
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
        let scroll = s.slide.to(s.scroll as f32).round() as i32;
        if s.page == Page::Shelf {
            unsafe {
                let was = SaveDC(dc);
                IntersectClipRect(dc, 0, a.top, a.left + px(EDGE - 8), a.bottom);
                side_list(s, dc, &a);
                RestoreDC(dc, was);
            }
        }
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
        if s.page == Page::People && s.count() > 0 {
            let at = RECT { left: 0, top: head + px(BAR + 40), right: r.right, bottom: head + px(BAR + 90) };
            let ask = t!("Кто смотрит?", "Who is watching?", pt: "Quem está assistindo?");
            draw::text(dc, ask, at, p.text, &draw::ui(30, 600), DT_CENTER | draw::ONE);
        }
        if s.page == Page::Downs {
            let at =
                RECT { left: px(EDGE), top: head + px(BAR), right: r.right - px(EDGE), bottom: head + px(BAR + 44) };
            let (why, bad) = drive_says(s);
            draw::text(dc, &why, at, if bad { tok().bad } else { p.dim }, &draw::ui(14, 400), CUT);
        }
        if s.page == Page::Shelf && s.count() == 0 && s.waits_shelf() && s.fault().is_none() {
            unsafe {
                let was = SaveDC(dc);
                IntersectClipRect(dc, a.left, a.top, r.right, a.bottom);
                waiting(dc, &a);
                RestoreDC(dc, was);
            }
        } else if let Some((one, two)) = nothing(s) {
            let mid = if s.page == Page::Title { a.top + px(70) } else { (a.top + a.bottom) / 2 - px(20) };
            let (left, right) = if s.page == Page::People { (0, r.right) } else { (a.left, a.right) };
            let at = RECT { left: left + px(20), right: right - px(20), top: mid - px(30), bottom: mid };
            draw::text(dc, &one, at, p.text, &draw::ui(17, 600), DT_CENTER | draw::ONE | DT_END_ELLIPSIS);
            let at = RECT { top: mid + px(4), bottom: mid + px(26), ..at };
            draw::text(dc, &two, at, p.dim, &draw::ui(14, 400), DT_CENTER | draw::ONE | DT_END_ELLIPSIS);
        } else {
            unsafe {
                let was = SaveDC(dc);
                IntersectClipRect(dc, if s.page == Page::Shelf { a.left } else { 0 }, a.top, r.right, a.bottom);
                match s.page {
                    Page::Shelf => shelf(s, dc, &a, scroll),
                    Page::People => tiles(s, dc, &a, scroll),
                    _ => list(s, dc, &a, scroll),
                }
                RestoreDC(dc, was);
            }
            if max > 0 {
                let track = thumb(&a, rim(s, &a, r.right), scroll, max);
                draw::round(dc, &track, px(6), p.active, None);
            }
        }
        if let Some(x) = s.chosen_source().filter(|_| s.fault().is_none()) {
            details(x, dc, &panel(&a, r.right));
        }
        if let Some(f) = &s.film {
            film(f, dc, RECT { top: r.bottom - px(FILM), ..r });
        }
        let view = a.bottom - a.top;
        // far from where it is going: these are only passed by
        if (scroll - s.scroll).abs() > view {
            s.lack.clear();
        }
        s.fetch();
        let near = s.scroll + 2 * view > max;
        if near && s.wants_more() {
            s.more();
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
    // most catalogues know films and series only
    let other = with(|s| s.kind == 2 || s.lists.iter().any(|l| l.kind == 2) || s.found().is_some_and(|n| n[2] > 0));
    show_if(item(h, KINDS + 2), on && other);
    for id in [SEARCH, ADDONS, WHO, KINDS, KINDS + 1] {
        show_if(item(h, id), on);
    }
    let left = with(|s| s.downs.iter().filter(|d| matches!(d.state.as_str(), "wait" | "run" | "done")).count());
    show_if(item(h, DOWNS), on);
    let (key, folders) = with(|s| (s.drive.key, [s.drive.films.clone(), s.drive.series.clone()]));
    let (here, any) = (page == Page::Downs, folders.iter().any(Option::is_some));
    // a wrong one can be changed: as long as no folder hangs on it, or once Google refuses it
    show_if(item(h, KEY), here && (!key || !any));
    show_if(item(h, FILMS), here && key);
    show_if(item(h, SERIES), here && key);
    show_if(item(h, LEAVE), here && any);
    show_if(item(h, ALL), page == Page::Title && picks);
    show_if(item(h, BACK), !on && (page != Page::People || with(|s| !s.left.is_empty())));
    show_if(item(h, WANT), page == Page::Title);
    // what can be done with the chosen source
    let source = with(|s| {
        let x = s.chosen_source().filter(|_| s.fault().is_none())?;
        Some((x.how == "outside", x.gets(), s.open.all, s.left_at()))
    });
    show_if(item(h, PLAY), source.is_some_and(|x| !x.2));
    show_if(item(h, GET), source.is_some_and(|x| x.1));
    show_if(item(h, ADD), page == Page::Addons);
    let lacks = with(|s| !s.waits(Want::Addons) && !s.addons.is_empty() && !s.addons.iter().any(|a| a.subs));
    show_if(item(h, SUBTITLES), page == Page::Addons && lacks);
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
        let end = place_segments(h, KINDS, if other { 3 } else { 2 }, px(EDGE), y);
        let right = cx - px(EDGE) - wide(ADDONS);
        place(item(h, ADDONS), right, y, wide(ADDONS), px(34));
        let right = {
            let name = "\u{E896}".to_string() + t!("Загрузки", "Downloads", pt: "Downloads");
            let label = if left > 0 { format!("{name}  {left}") } else { name };
            if text(item(h, DOWNS)) != label {
                set_text(item(h, DOWNS), &label);
            }
            let x = right - px(10) - wide(DOWNS);
            place(item(h, DOWNS), x, y, wide(DOWNS), px(34));
            x
        };
        let right = {
            let name =
                with(|s| s.people.iter().find(|p| Some(p.n) == s.me).map(|p| p.name.clone())).unwrap_or_default();
            let name: String = if cx < px(1000) { String::new() } else { name.chars().take(14).collect() };
            let label = format!("\u{E77B}{name}");
            if text(item(h, WHO)) != label {
                set_text(item(h, WHO), &label);
            }
            let x = right - px(10) - wide(WHO);
            place(item(h, WHO), x, y, wide(WHO), px(34));
            x
        };
        place_field(item(h, SEARCH), end + px(14), y, (right - px(14) - end - px(14)).min(px(460)), px(34));
        pick_segment(h, KINDS, 3, if with(|s| s.owns()) { 3 } else { kind });
    }
    place(item(h, BACK), px(EDGE - 12), y, wide(BACK), px(34));
    if here {
        let ask = [
            t!("Папка для фильмов", "Folder for films", pt: "Pasta de filmes"),
            t!("Папка для сериалов", "Folder for series", pt: "Pasta de séries"),
        ];
        for (id, f, ask) in [(FILMS, &folders[0], ask[0]), (SERIES, &folders[1], ask[1])] {
            let label = match f {
                // a long name would push the others off the window
                Some((n, _)) => format!("\u{E8B7}{ask}: {}", n.chars().take(24).collect::<String>()),
                None => format!("\u{E8B7}{ask}…"),
            };
            if text(item(h, id)) != label {
                set_text(item(h, id), &label);
            }
        }
        let label = if key {
            t!("Другие учётные данные…", "Change credential…", pt: "Trocar credencial…")
        } else {
            t!("\u{E753}Подключить Google Диск", "\u{E753}Connect Google Drive", pt: "\u{E753}Conectar Google Drive")
        };
        if text(item(h, KEY)) != label {
            set_text(item(h, KEY), label);
        }
        let mut right = cx - px(EDGE);
        for (id, on) in [(LEAVE, any), (KEY, !key || !any), (SERIES, key), (FILMS, key)] {
            if on {
                right -= wide(id);
                place(item(h, id), right, y, wide(id), px(34));
                right -= px(10);
            }
        }
    }
    let right = cx - px(EDGE) - wide(ADD);
    place(item(h, ADD), right, y, wide(ADD), px(34));
    place(item(h, SUBTITLES), right - px(10) - wide(SUBTITLES), y, wide(SUBTITLES), px(34));
    let row = theme::head(h) + px(BAR + LIST_Y - 46);
    place(item(h, SEASON), px(EDGE), row, px(190), px(300));
    place(item(h, ALL), px(EDGE + 200), row, wide(ALL), px(34));
    if page == Page::Title {
        let label = if with(|s| s.open.mine) {
            t!("\u{E73E}В моём списке", "\u{E73E}In my list", pt: "\u{E73E}Na minha lista")
        } else {
            t!("\u{E710}Мой список", "\u{E710}My list", pt: "\u{E710}Minha lista")
        };
        if text(item(h, WANT)) != label {
            set_text(item(h, WANT), label);
        }
        place(item(h, WANT), cx - px(EDGE) - wide(WANT), row, wide(WANT), px(34));
    }
    if let Some((outside, gets, all, pos)) = source {
        let label = if outside {
            t!("\u{E8A7}Открыть сайт", "\u{E8A7}Open the site", pt: "\u{E8A7}Abrir no site").into()
        } else if pos > 0 {
            let at = people::clock(pos);
            tf!("\u{E768}Продолжить с {at}", "\u{E768}Continue at {at}", pt: "\u{E768}Continuar em {at}")
        } else {
            t!("\u{E768}Смотреть", "\u{E768}Watch", pt: "\u{E768}Assistir").into()
        };
        if text(item(h, PLAY)) != label {
            set_text(item(h, PLAY), &label);
        }
        let label = if all {
            t!("\u{E896}Скачать сезон", "\u{E896}Download season", pt: "\u{E896}Baixar temporada")
        } else {
            t!("\u{E896}Скачать", "\u{E896}Download", pt: "\u{E896}Baixar")
        };
        if text(item(h, GET)) != label {
            set_text(item(h, GET), label);
        }
        set_kind(item(h, GET), if all { KIND_ACCENT } else { KIND_SEG });
        let r = panel(&a, cx);
        let (left, wide) = (r.left + px(14), r.right - r.left - px(28));
        place(item(h, GET), left, r.bottom - px(14 + 36), wide, px(36));
        place(item(h, PLAY), left, r.bottom - px(14 + 40) - if gets { px(36 + 8) } else { 0 }, wide, px(40));
    }
    place(item(h, PARTS), px(EDGE), row, px(118), px(34));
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
        if again {
            s.seen.clear();
        }
        s.side_at = None;
        if again || s.lists.is_empty() {
            // an answer still on its way would bring back the old
            s.wait.retain(|x| !matches!(x.1, Want::Lists | Want::Shelf | Want::More));
            s.ask(Want::Lists, json!({ "do": "lists", "again": again }));
        }
        if s.query.is_empty() {
            if s.own.is_some() || !s.waits(Want::Lists) || !again && !s.lists.is_empty() {
                s.home();
            }
            return;
        }
        s.titles.clear();
        s.shown.clear();
        s.top();
        s.wait.retain(|x| x.1 != Want::More);
        s.ask(Want::Shelf, json!({ "do": "search", "text": s.query }));
    });
    arrange(h);
}

fn search(h: HWND) {
    unsafe { KillTimer(h, TYPED) };
    let q = text(item(h, SEARCH)).trim().to_string();
    let kept = with(|s| {
        let same = s.query == q;
        s.query = q;
        s.picked &= same;
        s.side_at = None;
        // the search may have shown the other kind
        if s.query.is_empty()
            && let Some(l) = s.lists.get(s.list)
        {
            s.kind = l.kind;
        }
        same
    });
    if kept { arrange(h) } else { load_shelf(h, false) }
}

fn back(h: HWND) {
    let gone = with(|s| {
        if s.page == Page::Title && s.open.part.is_some() {
            let was = s.open.part.take();
            (s.open.all, s.open.rows, s.open.pick) = (false, vec![], None);
            s.wait.retain(|x| x.1 != Want::Streams);
            s.error = None;
            s.top();
            // to the episode it came from
            s.at = s.lines().iter().position(|&i| Some(i) == was).unwrap_or(0);
            return false;
        }
        let Some((page, at, scroll)) = s.left.pop() else { return false };
        // back at a title, more of its sources may still come
        let title = s.page == Page::Title;
        s.wait.retain(|x| match x.1 {
            Want::Meta | Want::Streams | Want::Past => !title,
            want => want != Want::Addons,
        });
        s.error = None;
        s.top();
        (s.page, s.at, s.scroll) = (page, at, scroll);
        if s.chosen().is_some() {
            s.sort_sources(); // others may have come meanwhile
        }
        page == Page::Shelf && (s.titles.is_empty() || s.lists.is_empty()) && !s.waits_shelf()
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
        let go_on = s.own == Some(BEGUN) && s.owns();
        s.go(Page::Title);
        let (kind, id) = (t.kind.clone(), t.id.clone());
        s.open = Open { of: t, go_on, ..Default::default() };
        s.tidy();
        s.ask(Want::Past, json!({ "do": "past", "kind": kind, "id": id }));
        s.ask(Want::Meta, json!({ "do": "meta", "kind": kind, "id": id }));
        if kind_of(&kind) == 0 {
            s.streams();
        }
    });
    arrange(h);
}

/// To the title of a download, where its file is the first source.
fn open_down(h: HWND, i: usize) {
    let Some((t, id)) = with(|s| s.downs.get(i).map(|d| (d.of.clone(), d.id.clone()))) else { return };
    if t.id.is_empty() {
        return;
    }
    let film = kind_of(&t.kind) == 0;
    // only one title is kept: there is no way back to another
    with(|s| s.left.retain(|l| l.0 == Page::Shelf));
    open_title(h, t);
    with(|s| s.open.goal = (!film).then_some(id));
}

/// An entry is clicked, or chosen by the keyboard.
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
        Page::Title if with(|s| s.open.all) => {
            with(|s| s.select(i));
            download(h);
        }
        Page::Title => {
            with(|s| {
                s.select(i);
                let Some(i) = s.chosen().filter(|_| !s.waits(Want::Play)) else { return };
                let o = &s.open;
                let name = match o.part.and_then(|i| o.parts.get(i)) {
                    Some(e) => format!("{} {}×{:02}", o.of.name, e.season, e.n),
                    None => o.of.name.clone(),
                };
                let v =
                    json!({ "do": "play", "of": o.asked, "at": i, "title": name, "work": s.work(), "show": s.show() });
                s.ask(Want::Play, v);
                s.open.sources.iter_mut().flatten().enumerate().for_each(|(at, x)| x.last = at == i);
            });
        }
        Page::Addons => {}
        Page::People => {
            let who = with(|s| s.people.get(i).map(|p| p.n));
            match who {
                Some(n) => drop(with(|s| s.ask(Want::Sit, json!({ "do": "sit", "who": n })))),
                None => edit_person(h, i),
            }
        }
        Page::Downs => {
            let ill =
                |d: &&Down| d.state == "bad" || matches!(d.state.as_str(), "wait" | "done") && !d.error.is_empty();
            match with(|s| s.downs.get(i).filter(ill).map(|d| d.n)) {
                Some(n) => drop(with(|s| s.ask(Want::Get, json!({ "do": "again", "job": n })))),
                None => open_down(h, i),
            }
        }
    }
}

/// From the chosen source, into the library; without one, to where it is connected.
fn download(h: HWND) {
    if !with(|s| s.library) {
        return open_downs(h);
    }
    with(|s| {
        if let Some(i) = s.chosen() {
            s.open.pick = Some(i);
            s.get(i);
        }
    });
}

/// The end of line `i` was clicked.
fn end_of(h: HWND, i: usize) {
    match with(|s| s.page) {
        Page::Addons => remove(h, i),
        Page::Downs => forget(h, i),
        Page::People => edit_person(h, i),
        Page::Shelf => with(|s| {
            let Some(t) = s.shown.get(i).and_then(|&i| s.titles.get(i)) else { return };
            let v = if !s.owns() {
                json!({ "do": "want", "card": card_of(t), "on": !s.keeps(t) })
            } else if s.own == Some(BEGUN) {
                json!({ "do": "leave", "kind": t.kind, "id": t.id })
            } else {
                json!({ "do": "want", "card": { "kind": t.kind, "id": t.id }, "on": false })
            };
            s.ask(Want::Own, v);
        }),
        Page::Title => download(h),
    }
}

fn forget(h: HWND, i: usize) {
    let Some((n, name, there)) = with(|s| s.downs.get(i).map(|d| (d.n, d.title.clone(), d.state == "sent"))) else {
        return;
    };
    let sure = tf!("Убрать «{}» из загрузок? Файл будет удалён.", "Take “{}” off the downloads? Its file is deleted.",
        pt: "Tirar “{}” dos downloads? O arquivo será apagado.", name);
    // what is in the Drive only leaves this list
    if there || confirm(h, &sure) {
        with(|s| s.ask(Want::Get, json!({ "do": "forget", "job": n })));
    }
}

/// The window of profile `i`; past the last one it is a new one.
fn edit_person(h: HWND, i: usize) {
    let (who, parts) = with(|s| match s.people.get(i) {
        Some(p) => (p.clone(), s.people.len() > 1),
        None => {
            let free = (0..people::COLOURS.len()).find(|c| !s.people.iter().any(|p| p.colour == *c));
            let face = s.people.len() % (face::FACES - 1) + 1;
            (Person { colour: free.unwrap_or(0), face, ..Default::default() }, false)
        }
    });
    let (n, name) = (who.n, who.name.clone());
    let v = match face::edit(h, who, parts) {
        Some(Said::Save(p)) if name.is_empty() => {
            json!({ "do": "join", "name": p.name, "colour": p.colour, "face": p.face })
        }
        Some(Said::Save(p)) => {
            json!({ "do": "edit", "who": n, "name": p.name, "colour": p.colour, "face": p.face })
        }
        Some(Said::Part) => {
            let sure = tf!("Удалить профиль «{}»? Его список и всё, что он смотрел, исчезнут.",
                "Delete the profile “{}”? Its list and all it has watched are gone then.",
                pt: "Apagar o perfil “{}”? A lista e o histórico dele somem junto.", name);
            if !confirm(h, &sure) {
                return;
            }
            crate::player::forget_person(n);
            json!({ "do": "part", "who": n })
        }
        None => return,
    };
    with(|s| s.ask(Want::People, v));
}

fn open_downs(h: HWND) {
    with(|s| {
        s.go(Page::Downs);
        s.ask(Want::Downs, json!({ "do": "downloads" }));
    });
    unsafe { SetFocus(h) };
    arrange(h);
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
        s.wait.retain(|x| !matches!(x.1, Want::Lists | Want::Shelf | Want::More));
        s.lists.clear();
        s.seen.clear();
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
        Page::Downs => arrange(h),
        Page::People => {
            with(|s| {
                s.error = None;
                s.ask(Want::People, json!({ "do": "people" }));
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
    let (mut seasons, mut open, mut added, mut seated) = (false, None, false, false);
    let only_pictures = news.iter().all(|n| matches!(n, News::Picture(..)));
    for n in news {
        match n {
            News::Picture(key, p) => with(|s| {
                let pic = p.as_ref().and_then(|p| {
                    Some(Pic::Here {
                        bmp: bitmap(p)?,
                        size: p.size,
                        since: motion::now(),
                        seen: motion::now(),
                        opaque: p.opaque,
                    })
                });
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
                        if matches!(want, Want::Play | Want::Drive) {
                            open = v["open"].as_str().map(String::from);
                        }
                        added |= want == Want::Get && v.is_u64() && s.page == Page::Title;
                        let (season, me) = (s.open.season, s.me);
                        s.learn(want, n, v);
                        seasons |= want == Want::Meta || season != s.open.season;
                        seated |= want == Want::Sit || s.me != me && s.page == Page::Shelf;
                    }
                    Err(e)
                        if matches!(want, Want::Play | Want::Get | Want::Drive)
                            || matches!(want, Want::People | Want::Sit) && !s.people.is_empty()
                            || want == Want::Addons && !s.addons.is_empty() =>
                    {
                        later.push(e)
                    }
                    Err(e) => s.fail(want, e),
                }
            }),
            News::Part(n, v) => with(|s| {
                if let Some(want) = s.wait.iter().find(|x| x.0 == n).map(|x| x.1) {
                    s.learn_part(want, n, &v);
                }
            }),
            News::Shelf => with(|s| {
                s.ask(Want::Lists, json!({ "do": "lists" }));
                if s.page == Page::Addons {
                    s.ask(Want::Addons, json!({ "do": "addons" }));
                }
            }),
            News::Own => with(|s| {
                s.ask(Want::Own, json!({ "do": "own" }));
                if s.page == Page::Title {
                    let (kind, id) = (s.open.of.kind.clone(), s.open.of.id.clone());
                    s.ask(Want::Past, json!({ "do": "past", "kind": kind, "id": id }));
                }
            }),
            News::Down(v) => with(|s| s.take_downs(&v)),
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
        with(|s| {
            let a = here(h, s);
            if s.page == Page::Title {
                reveal(s, &a);
            }
        });
    }
    if seated && !text(item(h, SEARCH)).is_empty() {
        set_text(item(h, SEARCH), "");
    }
    if only_pictures {
        return redraw(h);
    }
    if added {
        open_downs(h);
    }
    arrange(h);
    if let Some(a) = open {
        browse(h, &a);
    }
    for e in later {
        info(h, &e);
    }
}

/// The entry of the side at this place.
fn side_hit(s: &State, a: &RECT, at: (i32, i32)) -> Option<usize> {
    let is = |(r, e): &(RECT, Entry)| draw::inside(r, at) && !matches!(e, Entry::Head(_));
    side_places(s, a, s.side_scroll).0.iter().position(is).filter(|_| draw::inside(&side_area(a), at))
}

fn pointer(h: HWND, lp: LPARAM) {
    draw::track_leave(h);
    let at = draw::point(lp);
    let new = with(|s| {
        let hot = hit(h, s, at);
        let a = here(h, s);
        let over = hot.is_some_and(|i| s.mark(i).is_some() && draw::inside(&mark_place(s, &a, i), at));
        s.over_side = s.page == Page::Shelf && at.0 < a.left + px(EDGE - 8);
        let side = if s.over_side { side_hit(s, &a, at) } else { None };
        let new = (hot, over, side) != (s.hot, s.bin, s.side_hot) || s.keys && hot.is_some();
        s.side_hot = side;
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

/// A list or a genre of the side is opened; a search is over with it.
fn pick(h: HWND, i: usize) {
    let picked = with(|s| {
        match s.entries().get(i) {
            Some(Entry::List(l)) => (s.own, s.list) = (None, *l),
            Some(Entry::Genre(g)) => (s.own, s.genre) = (None, g.clone()),
            Some(Entry::Own(o)) => s.own = Some(*o),
            _ => return false,
        }
        s.query.clear();
        s.home();
        true
    });
    if picked {
        // also what is typed and was not looked for yet
        if !text(item(h, SEARCH)).is_empty() {
            set_text(item(h, SEARCH), "");
        }
        unsafe { KillTimer(h, TYPED) };
        arrange(h);
    }
}

/// The keyboard on the side; false when the key is not for it.
fn side_key(h: HWND, k: u16, held: bool) -> bool {
    let n = with(|s| s.entries().len());
    let Some(at) = with(|s| s.side_at.filter(|_| s.page == Page::Shelf && n > 0)) else { return false };
    let step = |by: isize| {
        with(|s| {
            let all = s.entries();
            let mut i = at as isize + by;
            while i >= 0 && i < n as isize && matches!(all[i as usize], Entry::Head(_)) {
                i += by;
            }
            if i >= 0 && i < n as isize {
                s.side_at = Some(i as usize);
            }
            let a = here(h, s);
            let (places, max) = side_places(s, &a, s.side_scroll);
            if let Some((r, _)) = s.side_at.and_then(|i| places.get(i)) {
                if r.top < a.top + px(40) {
                    s.side_scroll -= a.top + px(40) - r.top;
                } else if r.bottom > a.bottom {
                    s.side_scroll += r.bottom + px(8) - a.bottom;
                }
                s.side_scroll = s.side_scroll.clamp(0, max);
            }
        })
    };
    match k {
        VK_UP => step(-1),
        VK_DOWN => step(1),
        VK_RETURN | VK_SPACE if !held => pick(h, at),
        VK_RIGHT | VK_ESCAPE => with(|s| s.side_at = None),
        _ => {}
    }
    redraw(h);
    true
}

fn scroll_by(h: HWND, by: i32) {
    with(|s| {
        let a = here(h, s);
        if s.page == Page::Shelf && s.over_side {
            let max = side_places(s, &a, 0).1;
            s.side_scroll = (s.side_scroll + by).clamp(0, max);
            s.side_hot = None;
            return;
        }
        s.scroll = (s.scroll + by).clamp(0, most(s, &a));
        s.hot = None;
    });
    redraw(h);
}

fn key(h: HWND, k: u16, held: bool) {
    if side_key(h, k, held) {
        return;
    }
    // from the first column over to the lists
    if k == VK_LEFT
        && with(|s| {
            let over = s.page == Page::Shelf && s.keys && s.at % cols(h, s) == 0;
            let on = |e: &Entry| match s.own.filter(|_| s.owns()) {
                Some(o) => *e == Entry::Own(o),
                None => *e == Entry::Genre(s.genre.clone()) || *e == Entry::List(s.list),
            };
            if over {
                s.side_at = s.entries().iter().rposition(on);
            }
            over && s.side_at.is_some()
        })
    {
        return redraw(h);
    }
    match k {
        VK_RETURN | VK_SPACE if held => {}
        VK_RETURN | VK_SPACE => {
            let at = with(|s| (s.at < s.count()).then_some(s.at));
            return at.into_iter().for_each(|i| choose(h, i));
        }
        VK_ESCAPE | VK_BACK => return back(h),
        VK_DELETE | VK_APPS
            if with(|s| {
                s.at < s.count()
                    && (matches!(s.page, Page::Addons | Page::Downs | Page::People)
                        || s.page == Page::Shelf && s.owns())
            }) =>
        {
            return end_of(h, with(|s| s.at));
        }
        // D: downloads from the source the keyboard is on
        0x44 if !held && with(|s| s.chosen().is_some()) => return download(h),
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
        let high = if matches!(s.page, Page::Shelf | Page::People) { card_height() } else { px(LINE) };
        let rows = ((a.bottom - a.top) / high).max(1) as usize;
        // the first press only shows where the keyboard stands
        if s.keys || s.chosen().is_some() {
            s.at = walk(s.at, s.count(), n, k, rows);
            s.open.pick = s.chosen();
        }
        (s.keys, s.hot) = (true, None);
        reveal(s, &a);
    });
    // the buttons are those of the chosen source
    if with(|s| s.chosen().is_some()) { arrange(h) } else { redraw(h) }
}

fn cols(h: HWND, s: &State) -> usize {
    let a = here(h, s);
    match s.page {
        Page::Shelf => columns(a.right - a.left).0 as usize,
        Page::People => people::columns(&a) as usize,
        _ => 1,
    }
}

thread_local!(static CLICK: std::cell::Cell<(u64, Option<usize>)> = const { std::cell::Cell::new((0, None)) }); // the last source clicked

/// A source is only chosen by a click, and starts by two of them.
fn click_source(h: HWND, row: usize) {
    let twice = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() } as u64;
    let now = motion::now();
    // more may come between the two, and then another one stands there
    let source = with(|s| s.open.rows.get(row).copied());
    let (then, last) = CLICK.replace((now, source));
    if last.is_some() && last == source && now - then <= twice {
        CLICK.set((0, None));
        return choose(h, row);
    }
    with(|s| s.select(row));
    arrange(h);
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
                (
                    SUBTITLES,
                    t!("\u{E7F0}Субтитры OpenSubtitles", "\u{E7F0}OpenSubtitles subtitles", pt: "\u{E7F0}Legendas do OpenSubtitles"),
                    0,
                ),
                (DOWNS, t!("\u{E896}Загрузки", "\u{E896}Downloads", pt: "\u{E896}Downloads"), 0),
                (KEY, "", 0),
                (FILMS, "", 0),
                (SERIES, "", 0),
                (LEAVE, t!("Отключить", "Disconnect", pt: "Desconectar"), 0),
                (ALL, t!("\u{E896}Скачать сезон", "\u{E896}Download season", pt: "\u{E896}Baixar temporada"), 0),
                (ADD, t!("\u{E710}Добавить", "\u{E710}Add", pt: "\u{E710}Adicionar"), KIND_ACCENT),
                (RETRY, t!("Ещё раз", "Try again", pt: "Tentar de novo"), 0),
                (STOP, "", 0),
                (WHO, "\u{E77B}", 0),
                (WANT, "", 0),
                (PLAY, "", KIND_ACCENT),
                (GET, "", 0),
                (PARTS, t!("\u{E72B}Серии", "\u{E72B}Episodes", pt: "\u{E72B}Episódios"), 0),
            ] {
                button(h, id, label, kind);
            }
            set_active(item(h, GET), true);
            for id in [STOP, PLAY, GET] {
                unsafe { SetPropW(item(h, id), w("wr-card").as_ptr(), 1 as HANDLE) };
            }
            combo(h, SEASON, &[]);
            match Link::new(h) {
                Ok(l) => with(|s| s.link = Some(l)),
                Err(e) => with(|s| s.dead = Some(format!("cine.exe: {e}"))),
            }
            if with(|s| s.link.is_some()) {
                with(|s| {
                    s.page = Page::People;
                    s.ask(Want::People, json!({ "do": "people" }));
                    s.ask(Want::Downs, json!({ "do": "downloads" }));
                });
                load_shelf(h, false);
            } else {
                arrange(h);
            }
        }
        WM_SIZE if !item(h, SEASON).is_null() => arrange(h),
        WM_GETMINMAXINFO => unsafe {
            DefWindowProcW(h, msg, wp, lp);
            (*(lp as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: px(820), y: px(640) };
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
                let right = rim(s, &a, client(h).0);
                let t = thumb(&a, right, s.scroll, max);
                let wide = RECT { left: t.left - px(6), right, ..t };
                (max > 0 && s.fault().is_none() && draw::inside(&wide, at)).then(|| at.1 - t.top)
            });
            if taken.is_some() {
                DRAG.set(taken);
                unsafe { SetCapture(h) };
                return 0;
            }
            let on_side = with(|s| {
                s.side_at = None;
                let a = here(h, s);
                if s.page == Page::Shelf { side_hit(s, &a, at) } else { None }
            });
            if let Some(i) = on_side {
                pick(h, i);
                return 0;
            }
            let plot = |s: &State| {
                let on = s.page == Page::Title && s.open.cut.is_some_and(|r| draw::inside(&r, at));
                on.then(|| s.open.about.clone())
            };
            if let Some(all) = with(|s| plot(s)) {
                info(h, &all);
                return 0;
            }
            let row = with(|s| hit(h, s, at));
            if let Some(i) = row.filter(|_| with(|s| s.chosen().is_some())) {
                click_source(h, i);
            } else if let Some(i) = row {
                let over = with(|s| {
                    s.at = i;
                    let a = here(h, s);
                    s.mark(i).is_some() && draw::inside(&mark_place(s, &a, i), at)
                });
                if over { end_of(h, i) } else { choose(h, i) }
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
                    s.slide = motion::Chase::NEW;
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
            with(|s| (s.hot, s.side_hot) = (None, None));
            redraw(h);
        }
        WM_MOUSEWHEEL => scroll_by(h, -((wp >> 16) as i16 as i32) * px(150) / 120),
        WM_RBUTTONUP if with(|s| s.page == Page::People) => {
            let at = draw::point(lp);
            if let Some(i) = with(|s| hit(h, s, at)) {
                edit_person(h, i);
            }
        }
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
                (DOWNS, _) => open_downs(h),
                (KEY, _) => {
                    if let Some(f) = open_file(
                        h,
                        t!("Учётные данные (*.json)|*.json|", "Credential (*.json)|*.json|", pt: "Credencial (*.json)|*.json|"),
                    ) {
                        with(|s| s.ask(Want::Drive, json!({ "do": "key", "file": f })));
                    }
                    unsafe { SetFocus(h) };
                }
                (k @ (FILMS | SERIES), _) => {
                    let side = if k == FILMS { "films" } else { "series" };
                    with(|s| s.ask(Want::Drive, json!({ "do": "connect", "side": side })));
                    unsafe { SetFocus(h) };
                }
                (LEAVE, _) => {
                    let sure = t!(
                        "Отключить Google Диск? Файлы в нём останутся, но загрузки остановятся.",
                        "Disconnect the Google Drive? The files in it stay, but downloads stop.",
                        pt: "Desconectar o Google Drive? Os arquivos que estão lá ficam, mas os downloads param."
                    );
                    if confirm(h, sure) {
                        with(|s| s.ask(Want::Drive, json!({ "do": "disconnect" })));
                    }
                    unsafe { SetFocus(h) };
                }
                (ALL, _) if !with(|s| s.library) => open_downs(h),
                (ALL, _) => {
                    with(|s| {
                        let Some(&i) = s.lines().first() else { return };
                        (s.open.part, s.open.all) = (Some(i), true);
                        s.top();
                        s.streams();
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                (WHO, _) => {
                    with(|s| {
                        s.go(Page::People);
                        s.ask(Want::People, json!({ "do": "people" }));
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                (WANT, _) => {
                    with(|s| {
                        s.open.mine = !s.open.mine;
                        let v = json!({ "do": "want", "card": s.card(), "on": s.open.mine });
                        s.ask(Want::Own, v);
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                (PLAY, _) => {
                    let at = with(|s| s.chosen().map(|_| s.at));
                    at.into_iter().for_each(|i| choose(h, i));
                    unsafe { SetFocus(h) };
                }
                (GET, _) => {
                    unsafe { SetFocus(h) };
                    download(h);
                }
                (ADDONS, _) => {
                    with(|s| {
                        s.go(Page::Addons);
                        s.ask(Want::Addons, json!({ "do": "addons" }));
                    });
                    unsafe { SetFocus(h) };
                    arrange(h);
                }
                (SUBTITLES, _) => {
                    with(|s| s.ask(Want::Addons, json!({ "do": "add", "address": OPEN_SUBTITLES })));
                    changed();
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
                        if s.query.is_empty() {
                            s.own = None;
                            s.list = side::alike(&s.lists, s.kind, s.list).unwrap_or(s.list);
                            (s.side_scroll, s.side_at) = (0, None);
                            return s.browse();
                        }
                        s.picked = true;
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
        s.query = "x".into();
        s.learn(Want::Shelf, 1, json!([film("a", "movie"), film("b", "series"), film("c", "movie")]));
        assert_eq!((s.kind, s.shown.clone()), (0, vec![0, 2]));
        s.learn(Want::Shelf, 2, json!([film("b", "series"), film("d", "tv")]));
        assert_eq!((s.kind, s.shown.clone()), (1, vec![0]));
        s.learn(Want::Shelf, 3, json!([]));
        assert_eq!((s.kind, s.count()), (1, 0));
        assert!(nothing(&s).is_some());
    }

    #[test]
    fn years_are_said_once() {
        assert_eq!(
            ["2026–2026", "2026–", "2008-2013", "", "1999"].map(years),
            ["2026", "2026–", "2008-2013", "", "1999"]
        );
    }

    #[test]
    fn a_list_grows_until_nothing_new_comes() {
        let mut s = State::default();
        let list = |id: &str, kind: &str, must: bool| json!({ "id": id, "kind": kind, "name": id, "addon": "A", "genres": ["g", "h"], "must": must });
        s.learn(Want::Lists, 1, json!([list("top", "movie", false), list("year", "movie", true)]));
        assert_eq!(s.place(), Some(("top".into(), String::new())));
        s.learn(Want::Shelf, 2, json!([film("a", "movie"), film("b", "movie")]));
        s.learn(Want::More, 3, json!([film("b", "movie"), film("c", "movie")]));
        assert_eq!((s.count(), s.got, s.full), (3, 4, false));
        s.learn(Want::More, 4, json!([]));
        assert!(s.full);
        // the next ones fail: what is there stays, and they are not asked for at once
        s.full = false;
        assert!(s.wants_more());
        s.fail(Want::More, "no net".into());
        assert_eq!((s.wants_more(), s.count(), s.error.is_none()), (false, 3, true));
        // no list of series: no films under that name
        s.kind = 1;
        s.browse();
        assert_eq!((s.count(), s.wants_more()), (0, false));
        s.kind = 0;
        // another list, which wants a genre, and back: that one is remembered
        s.list = 1;
        s.browse();
        assert_eq!((s.genre.as_str(), s.count()), ("g", 0));
        (s.list, s.genre) = (0, String::new());
        s.browse();
        assert_eq!((s.count(), s.full), (3, true));
    }

    #[test]
    fn a_search_shows_the_kind_that_fits_best() {
        let hit = |name: &str, kind: &str, fit: u64| {
            let mut v = film(name, kind);
            v["fit"] = fit.into();
            v
        };
        let mut s = State { query: "breaking".into(), ..Default::default() };
        s.learn_part(Want::Shelf, 1, &json!([hit("El Camino", "movie", 5)]));
        assert_eq!((s.kind, s.count()), (0, 1));
        let all = json!([hit("breaking", "series", 0), hit("x", "series", 5), hit("El Camino", "movie", 5)]);
        s.learn_part(Want::Shelf, 1, &all);
        assert_eq!((s.kind, s.found()), (1, Some([1, 2, 0])));
        // chosen by hand
        (s.kind, s.picked) = (0, true);
        s.learn(Want::Shelf, 1, all);
        assert_eq!((s.kind, s.count()), (0, 1));
        s.picked = false;
        s.learn(Want::Shelf, 2, json!([hit("breaking", "series", 0), hit("breaking", "movie", 0)]));
        assert_eq!(s.kind, 0);
        // looked through already: what comes now stands at the end
        s.at = 1;
        s.learn(Want::Shelf, 2, json!([hit("new", "movie", 0), hit("breaking", "movie", 0)]));
        assert_eq!((s.titles.len(), s.titles.last().unwrap().name.as_str(), s.at), (3, "new", 1));
        s.query.clear();
        assert_eq!(s.found(), None);
    }

    #[test]
    fn sources_come_bit_by_bit() {
        let mut s = State { page: Page::Title, ..Default::default() };
        let one = |n: &str| json!({ "addon": n, "name": n, "about": "", "how": "torrent" });
        s.learn_part(Want::Streams, 7, &json!({ "list": [one("a")] }));
        s.learn_part(Want::Streams, 7, &json!({ "list": [one("b")] }));
        assert_eq!((s.count(), s.open.asked), (2, 7));
        s.learn(Want::Streams, 7, json!({ "list": [one("a"), one("b")], "bad": ["c: x"] }));
        assert_eq!((s.count(), s.open.bad.len()), (2, 1));
        // whoever has gone to one stays there when a better one comes
        s.select(1);
        let best = json!({ "addon": "c", "name": "1080p Dublado", "about": "👤 90", "how": "torrent" });
        s.learn_part(Want::Streams, 7, &json!({ "list": [best] }));
        assert_eq!((s.open.rows.clone(), s.at, s.chosen()), (vec![2, 0, 1], 2, Some(1)));
        s.open.pick = None;
        s.sort_sources();
        assert_eq!(s.chosen(), Some(2), "else it is the best");
        // the whole season cannot come from what only opens a site
        s.open.all = true;
        s.learn(Want::Streams, 7, json!({ "list": [json!({ "addon": "d", "how": "outside" }), one("a")], "bad": [] }));
        assert_eq!(s.open.rows, [1]);
    }

    #[test]
    fn whoever_sits_down_sees_their_own() {
        let mut s = State { page: Page::People, ..Default::default() };
        let who = |now: Value| json!({ "now": now, "all": [{ "n": 1, "name": "A", "colour": 0 }, { "n": 2, "name": "B", "colour": 1 }], "most": 8 });
        s.learn(Want::People, 1, who(Value::Null));
        assert_eq!((s.page, s.count(), s.me), (Page::People, 3, None), "it is asked");
        let mut again = State { page: Page::People, ..Default::default() };
        again.learn(Want::People, 1, who(json!(2)));
        assert_eq!((again.page, again.at, again.me), (Page::People, 1, Some(2)), "each time");
        s.learn(Want::Sit, 2, who(json!(2)));
        assert_eq!((s.page, s.me), (Page::Shelf, Some(2)));
        let mut begun = film("tt1", "series");
        (begun["part"], begun["pos"], begun["len"]) = (json!(["tt1:1:3", 1, 3]), json!(60), json!(600));
        s.learn(Want::Own, 3, json!({ "begun": [begun], "mine": [film("a", "movie"), film("b", "movie")] }));
        assert_eq!((s.own, s.count(), s.titles[0].part), (Some(BEGUN), 1, Some((1, 3))));
        assert!(s.mark(0).is_some() && !s.wants_more());
        // the lists of the addons come after it
        s.learn(Want::Lists, 4, json!([{ "id": "1", "kind": "movie", "name": "x", "addon": "A", "genres": [] }]));
        assert_eq!((s.own, s.count()), (Some(BEGUN), 1));
        s.own = Some(MINE);
        s.home();
        s.at = 1;
        s.learn(Want::Own, 5, json!({ "begun": [], "mine": [film("a", "movie")] }));
        assert_eq!((s.count(), s.at), (1, 0));
        // nothing is left to go on with
        s.own = Some(BEGUN);
        s.learn(Want::Own, 6, json!({ "begun": [], "mine": [] }));
        assert_eq!(s.own, None);
        // the one who sits there is removed by somebody else at the page of the people
        s.go(Page::People);
        s.learn(Want::People, 7, who(Value::Null));
        assert!(s.left.is_empty());
    }

    #[test]
    fn a_series_opens_where_it_was_left() {
        let parts = json!([["t:1:1", 1, 1, "a"], ["t:2:1", 2, 1, "b"], ["t:2:2", 2, 2, "c"]]);
        let past = json!({ "mine": true, "seen": ["t:1:1"], "part": ["t:2:1", 2, 1], "pos": 90, "len": 900 });
        // either may come first
        for turn in [false, true] {
            let mut s = State { page: Page::Title, ..Default::default() };
            s.open.of.kind = "series".into();
            s.open.go_on = turn;
            let told = [(Want::Meta, json!({ "parts": parts })), (Want::Past, past.clone())];
            for i in if turn { [1, 0] } else { [0, 1] } {
                s.learn(told[i].0, 1, told[i].1.clone());
            }
            assert_eq!((s.open.season, s.open.mine, s.open.part), (2, true, turn.then_some(1)));
        }
        let mut s = State { page: Page::Title, ..Default::default() };
        s.open.of.kind = "series".into();
        s.learn(Want::Meta, 1, json!({ "parts": parts }));
        s.learn(Want::Past, 1, past);
        s.open.part = Some(1);
        assert_eq!(s.chosen(), None);
        let one = |last: bool| json!({ "addon": "A", "name": "", "about": "", "how": "torrent", "last": last });
        s.learn(Want::Streams, 2, json!({ "list": [one(false), one(true)], "bad": [] }));
        assert_eq!((s.chosen(), s.left_at()), (Some(1), 90));
        assert_eq!(s.show()["next"], json!(["t:2:2", 2, 2]));
        s.open.part = Some(2);
        assert_eq!((s.left_at(), &s.show()["next"]), (0, &Value::Null));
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
            (vec![0, 1, 2], 1, "2010  ·  Драма")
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
            .map(|_| Addon {
                id: String::new(),
                name: String::new(),
                about: String::new(),
                ok: true,
                ill: String::new(),
                streams: false,
                subs: false,
            })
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
