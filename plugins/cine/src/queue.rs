//! What is to be downloaded for good, one after another, and what already lies ready for the library: whole files under the
//! names the library knows them by, in `enviar`.
use crate::{
    addon::{Play, Stream},
    drive::{Drive, Side, library},
    told::{FEW, Size, Told},
    torrent::Wish,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

/// With longer and longer waits between them, half an hour in all: the line may be down.
const TRIES: u32 = 8;
const MANY: usize = 1000;
/// Of those already in the Drive.
const SHOWN: usize = 500;
/// The TV has room for films only on their way to the Drive; a computer keeps them until they are taken away.
pub const HERE: bool = !cfg!(target_os = "android");
/// There, with this word in it, all that is downloaded goes to the Drive by itself.
const SENDS: &str = "envio.txt";
const ALL: &str = "sozinho";
/// There: what was whole and is not to be found is downloaded once more.
const ANEW: &str = "denovo";
/// There: what was asked for one by one before is not to be sent any more, whoever has the queue.
const STAYS: &str = "fica";
/// So many sources are tried for one title, the chosen one among them.
const SOURCES: usize = 4;
const AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 20 });

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    #[default]
    Wait,
    Run,
    /// It lies in `enviar`.
    Done,
    /// It lies in the Drive, and no longer here.
    Sent,
    Bad,
}

/// By what the same offer is found again: for another episode, or later, when its address is another one. No address is
/// written down, as it may carry the user's key.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Like {
    addon: String,
    group: String,
    name: String,
    about: String,
    hash: String,
}

impl Like {
    pub fn new(addon: &str, s: &Stream) -> Self {
        let hash = if let Some(Play::Torrent(w)) = s.play() { w.hash } else { String::new() };
        Self { addon: addon.into(), group: s.group().into(), name: s.name.clone(), about: s.about().into(), hash }
    }

    pub fn torrent(hash: &str) -> Self {
        Self { hash: hash.into(), ..Default::default() }
    }

    /// Of a torrent.
    pub fn hash(&self) -> Option<&str> {
        Some(&*self.hash).filter(|h| !h.is_empty())
    }

    /// Another offer of the same addon.
    pub fn by(&self, s: &Stream) -> Self {
        Self::new(&self.addon, s)
    }

    /// The same source: a torrent is one whatever it is called.
    fn is(&self, o: &Like) -> bool {
        if self.hash.is_empty() { self == o } else { self.hash == o.hash }
    }

    /// The same offer, seen at another time: how many share it changes.
    fn looks(&self, o: &Like) -> bool {
        let told = |l: &Like| Told { people: None, ..Told::new(&l.name, &l.about) };
        let same = |a: &Like, b: &Like| (&a.addon, &a.group, &a.name) == (&b.addon, &b.group, &b.name);
        self.is(o) || self.hash.is_empty() && o.hash.is_empty() && same(self, o) && told(self) == told(o)
    }

    pub fn is_of(&self, addon: &str) -> bool {
        self.addon == addon
    }

    /// The offer that is most like it.
    pub fn find<'a>(&self, all: &'a [(String, Stream)]) -> Option<&'a Stream> {
        let same = |f: &dyn Fn(&Like) -> bool| {
            all.iter()
                .filter(|(a, s)| *a == self.addon && matches!(s.play(), Some(Play::Torrent(_) | Play::Address(_))))
                .find(|(a, s)| f(&Like::new(a, s)))
                .map(|x| &x.1)
        };
        same(&|l| l == self)
            .or_else(|| same(&|l| !l.hash.is_empty() && l.hash == self.hash))
            .or_else(|| same(&|l| !l.group.is_empty() && l.group == self.group))
            .or_else(|| same(&|l| !l.name.is_empty() && l.name == self.name))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Job {
    pub n: u64,
    pub kind: String,
    pub id: String,
    pub title: String,
    /// The film or the series, as the screen shows it.
    #[serde(default)]
    pub card: Value,
    /// How many episodes its season has, as far as the screen knew.
    #[serde(default)]
    pub whole: u64,
    /// Where it goes in the library, without its ending.
    pub stem: String,
    /// As the user chose it.
    pub like: Like,
    /// The one that took its place, as nothing came from it.
    #[serde(default)]
    pub now: Option<Like>,
    /// Those that were no good.
    #[serde(default)]
    pub gone: Vec<Like>,
    /// Once it is known; a direct address is asked for anew each time.
    pub wish: Option<Wish>,
    pub state: State,
    #[serde(default)]
    pub error: String,
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub total: u64,
    /// The files in `enviar`.
    #[serde(default)]
    pub files: Vec<String>,
    /// The user wants this one in the Drive.
    #[serde(default)]
    pub send: bool,
    /// By which sending the first of them goes on, sealed.
    #[serde(default)]
    pub link: Option<String>,
    /// Bytes of it that are there.
    #[serde(skip)]
    pub up: u64,
    #[serde(skip)]
    pub speed: f64,
    /// The most there was: past it, a failure is a new one.
    #[serde(skip)]
    pub best: u64,
    /// For how long nothing has come, over all its turns.
    #[serde(skip)]
    pub still: Duration,
    #[serde(skip)]
    pub tries: u32,
    #[serde(skip)]
    pub after: Option<Instant>,
}

impl Job {
    /// Where it comes from now.
    pub fn source(&self) -> &Like {
        self.now.as_ref().unwrap_or(&self.like)
    }

    /// Those among which its source may be looked for again. An offer that only has the same name may be another one: it
    /// must not have been no good before, nor lack the sound the user chose.
    pub fn fitting(&self, all: Vec<(String, Stream)>) -> Vec<(String, Stream)> {
        let dub = Told::new(&self.like.name, &self.like.about).dub;
        let sounds = |s: &Stream| Told::new(&s.name, s.about()).dub >= dub;
        let good = |l: &Like| !self.gone.iter().any(|g| g.is(l));
        // of those that belong together some may lack the sound, and say so
        let kin =
            |l: &Like| !l.group.is_empty() && (&l.addon, &l.group) == (&self.source().addon, &self.source().group);
        let better = all.iter().any(|(addon, s)| {
            let l = Like::new(addon, s);
            sounds(s) && kin(&l) && good(&l)
        });
        let fits = |(addon, s): &(String, Stream)| {
            let l = Like::new(addon, s);
            self.source().is(&l) || good(&l) && (sounds(s) || kin(&l) && !better)
        };
        all.into_iter().filter(fits).collect()
    }

    /// So many were no good that this one is the last.
    pub fn is_last(&self) -> bool {
        self.gone.len() + 1 >= SOURCES
    }

    /// The best one to take the place of `used`: like the one the user chose, and first of all from the same addon. What
    /// was chosen dubbed stays dubbed, and none is much larger.
    pub fn another(&self, used: Option<&Like>, all: &[(String, Stream)], size: Size) -> Option<(Like, Option<Wish>)> {
        let of = Told::new(&self.like.name, &self.like.about);
        let step = |n: u32| [480, 720, 1080, 1440, 2160].iter().filter(|&&x| x <= n).count();
        let most = if size == Size::Small { 1080 } else { u32::MAX };
        let want = step(if of.lines == 0 { 1080 } else { of.lines.min(most) });
        let all = all.iter().filter_map(|(addon, s)| {
            let wish = match s.play()? {
                Play::Torrent(w) => Some(w),
                Play::Address(_) => None,
                _ => return None,
            };
            let like = Like::new(addon, s);
            if used.into_iter().chain(&self.gone).any(|g| g.is(&like)) {
                return None;
            }
            // of a whole season the largest file would be taken, which may be another episode
            if self.kind != "movie" && wish.as_ref().is_some_and(|w| w.file.is_none() && w.name.is_empty()) {
                return None;
            }
            let t = Told::new(&s.name, s.about());
            let people = if wish.is_some() { t.people } else { None };
            // a TV may not be able to show it
            let more =
                t.lines > of.lines.max(1080) || !t.hdr.is_empty() && of.hdr.is_empty() || t.is_odd() && !of.is_odd();
            let bad = t.poor && !of.poor
                || t.dub < of.dub
                || people == Some(0)
                || of.bytes > 0 && t.bytes / 2 > of.bytes
                || more && !HERE;
            if bad {
                return None;
            }
            let have = step(t.lines);
            let rank = (
                (t.is_odd() && !of.is_odd(), people.is_some_and(|n| n < FEW), *addon != self.like.addon),
                (t.dub != of.dub, more, want.abs_diff(have), have > want),
                t.light(wish.is_none(), of.worth(), size),
                Reverse(if wish.is_some() { people.unwrap_or(1) } else { u32::MAX }),
            );
            Some((rank, like, wish))
        });
        all.min_by_key(|x| x.0).map(|x| (x.1, x.2))
    }

    /// Those of earlier versions have no card: the number of a series is that of its episode without the end.
    fn shown(&self) -> Value {
        if self.card.is_object() {
            return self.card.clone();
        }
        let id = match self.id.split_once(':') {
            Some((id, _)) if id.starts_with("tt") => id,
            Some(_) if self.kind != "movie" => self.id.rsplit_once(':').map_or("", |x| x.0),
            _ => &self.id,
        };
        let name =
            self.title.rsplit_once(' ').filter(|x| self.id != id && x.1.contains('×')).map_or(&*self.title, |x| x.0);
        json!({ "kind": self.kind, "id": id, "name": name })
    }
}

/// A name for a file on Windows and in the Drive.
fn plain(name: &str) -> String {
    let s = name.replace(": ", " - ");
    let s: String = s.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { ' ' } else { c }).collect();
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(100).collect();
    let s = s.trim_matches(['.', ' ']);
    if s.is_empty() { "Sem nome".into() } else { s.into() }
}

/// "2008–2013" began in 2008.
fn dated(name: &str, year: &str) -> String {
    let year: String = year.chars().take(4).collect();
    let is = year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit());
    if is { format!("{} ({year})", plain(name)) } else { format!("{} ", plain(name)).trim_end().into() }
}

const FINE: &str = " 2160p";

/// As the library on the TV reads it. `part`: season and episode.
pub fn stem(name: &str, year: &str, part: Option<(u64, u64)>, about: &str) -> String {
    let title = dated(name, year);
    match part {
        Some((s, e)) => format!("Séries/{title}/Temporada {s:02}/{} S{s:02}E{e:02}", plain(name)),
        None => {
            format!("Filmes/{title}{}", fine(about))
        }
    }
}

fn fine(about: &str) -> &'static str {
    let about = about.to_lowercase();
    let is = about.contains("2160p") || about.split(|c: char| !c.is_alphanumeric()).any(|w| w == "4k");
    if is { FINE } else { "" }
}

/// Season and episode, from what `stem` made of them.
fn part_of(stem: &str) -> Option<(u64, u64)> {
    let name = stem.rsplit('/').next().filter(|_| stem.starts_with("Séries/"))?;
    name.split(' ').rev().find_map(|w| {
        let (s, e) = w.strip_prefix('S')?.split_once('E')?;
        Some((s.parse().ok()?, e.parse().ok()?))
    })
}

/// An error when the file is there but cannot be read now: that is not an empty queue.
fn read(home: &Path) -> Result<Vec<Job>> {
    let file = home.join("fila.json");
    let all = match std::fs::read(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        r => r.context("não foi possível ler a fila de downloads")?,
    };
    let Ok(mut all) = serde_json::from_slice::<Vec<Job>>(&all) else {
        std::fs::rename(file, home.join("fila.ruim"))?;
        return Ok(vec![]);
    };
    for j in all.iter_mut().filter(|j| j.state == State::Run) {
        j.state = State::Wait;
    }
    Ok(all)
}

/// Whole or not at all.
fn write(home: &Path, all: &[Job]) -> Result<()> {
    let new = home.join("fila.new");
    let mut f = std::fs::File::create(&new)?;
    f.write_all(&serde_json::to_vec(all)?)?;
    f.sync_all()?;
    drop(f);
    Ok(std::fs::rename(new, home.join("fila.json"))?)
}

/// The torrents that must not go away.
pub fn pins(home: &Path) -> Result<Vec<String>> {
    Ok(pinned(&read(home)?))
}

fn pinned(all: &[Job]) -> Vec<String> {
    // what lies ready may be no more than a pointer to it
    let gone = |s| s == State::Sent || s == State::Done && !cfg!(target_os = "android");
    let open = all.iter().filter(|j| !gone(j.state));
    open.filter_map(|j| j.wish.as_ref()).map(|w| w.hash.clone()).collect()
}

/// What may be sent now.
struct Goes {
    all: bool,
    /// Also those asked for one by one.
    each: bool,
    films: bool,
    series: bool,
}

impl Goes {
    /// It could go there.
    fn has_place(&self, j: &Job) -> bool {
        j.state == State::Done && if Side::of(&j.stem) == Side::Films { self.films } else { self.series }
    }

    fn goes(&self, j: &Job) -> bool {
        (self.all || self.each && j.send) && self.has_place(j)
    }
}

pub struct Queue {
    home: PathBuf,
    pub drive: Arc<Drive>,
    /// None until this program is the one that has the films.
    jobs: Mutex<Option<Vec<Job>>>,
    /// Counts what was added, taken away or asked for again.
    pub turn: watch::Sender<u64>,
    /// When something last went on.
    moved: Mutex<Instant>,
    /// The number last given: none is given twice.
    last: AtomicU64,
    paused: AtomicBool,
    out: mpsc::UnboundedSender<Value>,
}

impl Queue {
    pub fn new(home: &Path, out: mpsc::UnboundedSender<Value>) -> Self {
        let turn = watch::Sender::new(0);
        Self {
            home: home.into(),
            drive: Arc::new(Drive::new(home, out.clone())),
            jobs: Mutex::default(),
            turn,
            moved: Mutex::new(Instant::now()),
            last: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            out,
        }
    }

    /// From now on it is ours. What failed is tried again.
    pub fn own(&self) -> Result<()> {
        let mut jobs = self.jobs.lock().unwrap();
        if jobs.is_none() {
            let mut all = read(&self.home)?;
            all.iter_mut().filter(|j| j.state == State::Bad).for_each(|j| {
                j.state = State::Wait;
                j.gone.clear();
            });
            let stays = !self.each();
            if stays {
                all.iter_mut().for_each(|j| (j.send, j.link) = (false, None));
            }
            let sorted = self.sort_out(&mut all) || stays;
            // halves nobody goes on with
            for f in std::fs::read_dir(self.ready()).into_iter().flatten().flatten() {
                let name = f.file_name();
                let n = name.to_str().and_then(|n| n.strip_suffix(".parte")).and_then(|n| n.parse::<u64>().ok());
                if n.is_some_and(|n| all.iter().all(|j| j.n != n)) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
            if sorted {
                write(&self.home, &all)?;
            }
            // only once it is written down
            let _ = std::fs::remove_file(self.home.join(ANEW));
            let _ = std::fs::remove_file(self.home.join(STAYS));
            *jobs = Some(all);
        }
        drop(jobs);
        self.turn.send_modify(|n| *n += 1);
        Ok(())
    }

    /// Those that are whole, but whose files are not there. Whether anything changed.
    fn sort_out(&self, all: &mut Vec<Job>) -> bool {
        let gone = |f: &String| matches!(self.ready().join(f).try_exists(), Ok(false));
        // what was left behind on a disk that is away is downloaded once more, and what the user deleted is not
        let anew = !HERE || self.home.join(ANEW).exists();
        let there = self.ready().is_dir();
        let (mut some, mut deleted) = (false, vec![]);
        for j in all.iter_mut().filter(|j| j.state == State::Done && j.files.iter().any(gone)) {
            if j.files.iter().any(|f| crate::torrent::is_video(f) && gone(f)) {
                if anew {
                    (j.state, j.done, j.link) = (State::Wait, 0, None);
                    j.files.clear();
                } else if there {
                    deleted.push(j.n);
                } else {
                    continue;
                }
            } else {
                // only a subtitle: the film may be in the Drive by now
                if gone(&j.files[0]) {
                    j.link = None;
                }
                j.files.retain(|f| !gone(f));
                if j.files.is_empty() {
                    j.state = State::Sent;
                }
            }
            some = true;
        }
        for j in all.extract_if(.., |j| deleted.contains(&j.n)) {
            j.files.iter().for_each(|f| self.away(f)); // its subtitle
        }
        some
    }

    /// What was deleted by hand leaves the list, if it is ours. False: somebody has to take it over for that.
    pub fn tidy(&self) -> bool {
        if !HERE {
            return true;
        }
        let mut jobs = self.jobs.lock().unwrap();
        match jobs.as_mut() {
            Some(all) => {
                if self.sort_out(all) {
                    let _ = write(&self.home, all);
                }
                true
            }
            None => {
                let there = self.ready().is_dir();
                let gone = |f: &String| matches!(self.ready().join(f).try_exists(), Ok(false));
                let all = read(&self.home).unwrap_or_default();
                !(there && all.iter().any(|j| j.state == State::Done && j.files.iter().any(gone)))
            }
        }
    }

    /// Before the films are left behind on a disk that is away. Whether it was not said already.
    pub fn anew(&self) -> Result<bool> {
        let f = self.home.join(ANEW);
        let new = !f.exists();
        std::fs::write(f, "")?;
        Ok(new)
    }

    /// That did not come to pass.
    pub fn not_anew(&self) {
        let _ = std::fs::remove_file(self.home.join(ANEW));
    }

    /// Not ours any more, as the films are not.
    pub fn leave(&self) {
        *self.jobs.lock().unwrap() = None;
        self.turned();
    }

    /// The time without anything going on counts from now.
    pub fn touch(&self) {
        *self.moved.lock().unwrap() = Instant::now();
    }

    /// Something is left to do, now or by the one who has it.
    pub fn waits(&self) -> bool {
        let g = self.goes();
        let is = |all: &[Job]| all.iter().any(|j| matches!(j.state, State::Wait | State::Run) || g.goes(j));
        self.may()
            && self
                .jobs
                .lock()
                .unwrap()
                .as_ref()
                .map_or_else(|| read(&self.home).map_or(true, |all| is(&all)), |all| is(all))
    }

    pub fn still(&self) -> Duration {
        self.moved.lock().unwrap().elapsed()
    }

    /// The torrents that must not go away; None while it is not ours.
    pub fn pins(&self) -> Option<Vec<String>> {
        self.jobs.lock().unwrap().as_ref().map(|all| pinned(all))
    }

    fn change<T>(&self, f: impl FnOnce(&mut Vec<Job>) -> T) -> Result<T> {
        let mut jobs = self.jobs.lock().unwrap();
        let all = jobs.as_mut().ok_or_else(|| crate::place::theirs(&self.home))?;
        let r = f(all);
        write(&self.home, all)?;
        Ok(r)
    }

    /// How many of them were not there yet.
    pub fn add(&self, new: Vec<Job>) -> Result<usize> {
        self.touch();
        let mut gone = vec![];
        let one = new.len() == 1;
        let n = self.change(|all| {
            let mut n = 0;
            for mut j in new {
                all.retain(|o| {
                    // one that has trouble makes way only for another source that was chosen for it alone
                    let ill = matches!(o.state, State::Wait | State::Run) && !o.error.is_empty();
                    let failed = o.state == State::Bad || one && ill && !o.source().looks(&j.like);
                    let stays = (&o.kind, &o.id) != (&j.kind, &j.id) || !failed;
                    if !stays {
                        gone.push(o.n);
                        j.send |= o.send;
                    }
                    stays
                });
                if all.iter().filter(|o| o.state != State::Sent).count() >= MANY
                    || all.iter().any(|o| (&o.kind, &o.id) == (&j.kind, &j.id))
                {
                    continue;
                }
                j.n = all.iter().map(|j| j.n).max().unwrap_or(0).max(self.last.load(Relaxed)) + 1;
                self.last.store(j.n, Relaxed);
                // two episodes without a number, say, must not take the place of each other
                let name = j.stem.clone();
                let mut i = 2;
                while all.iter().any(|o| o.stem.to_lowercase() == j.stem.to_lowercase()) {
                    j.stem = format!("{name} ({i})");
                    i += 1;
                }
                all.push(j);
                n += 1;
            }
            n
        })?;
        for n in gone {
            let _ = std::fs::remove_file(self.part(n));
        }
        self.turned();
        Ok(n)
    }

    pub fn remove(&self, these: &[u64]) -> Result<()> {
        let gone = self.change(|all| all.extract_if(.., |j| these.contains(&j.n)).collect::<Vec<_>>())?;
        self.turned();
        for j in gone {
            let _ = std::fs::remove_file(self.part(j.n));
            j.files.iter().for_each(|f| self.away(f));
        }
        Ok(())
    }

    /// Nothing is to be sent any more: all that waits goes.
    pub fn clear(&self) -> Result<()> {
        let all = self.change(|all| all.iter().filter(|j| j.state != State::Sent).map(|j| j.n).collect::<Vec<_>>())?;
        if all.is_empty() { Ok(()) } else { self.remove(&all) }
    }

    /// Now, also one that would wait a while.
    pub fn again(&self, n: u64) -> Result<()> {
        self.touch();
        self.change(|all| {
            if let Some(j) =
                all.iter_mut().find(|j| j.n == n && matches!(j.state, State::Bad | State::Wait | State::Done))
            {
                (j.tries, j.after) = (0, None);
                if j.state == State::Bad {
                    j.state = State::Wait;
                    j.gone.clear();
                }
                j.still = Duration::ZERO;
                j.error.clear();
            }
        })?;
        self.turned();
        Ok(())
    }

    /// Something changed for those who wait.
    pub fn moved(&self) {
        self.touch();
        self.turned();
    }

    fn turned(&self) {
        self.turn.send_modify(|n| *n += 1);
        self.tell();
    }

    fn goes(&self) -> Goes {
        Goes {
            all: self.auto(),
            each: self.each(),
            films: self.drive.ready(Side::Films),
            series: self.drive.ready(Side::Series),
        }
    }

    /// Something can be downloaded for good.
    pub fn may(&self) -> bool {
        HERE || library(&self.home)
    }

    /// Nothing is downloaded or sent for now. Forgotten with this program.
    pub fn paused(&self) -> bool {
        self.paused.load(Relaxed)
    }

    pub fn pause(&self, on: bool) {
        self.paused.store(on, Relaxed);
        self.moved();
    }

    /// All of it goes to the Drive by itself. Not known, nothing leaves this computer.
    pub fn auto(&self) -> bool {
        !HERE || std::fs::read_to_string(self.home.join(SENDS)).is_ok_and(|s| s.trim() == ALL)
    }

    pub fn set_auto(&self, on: bool) -> Result<()> {
        std::fs::write(self.home.join(SENDS), if on { ALL } else { "" })?;
        if !on {
            self.stay(false)?;
        }
        self.moved();
        Ok(())
    }

    /// Nothing is under way to the Drive any more, `all`: nor what was asked for one by one.
    fn stay(&self, all: bool) -> Result<()> {
        let is = |j: &Job| j.state == State::Done && (all || !j.send);
        if !HERE || !self.jobs.lock().unwrap().iter().flatten().any(is) {
            return Ok(());
        }
        self.change(|jobs| {
            for j in jobs.iter_mut().filter(|j| is(j)) {
                (j.send, j.link, j.up, j.tries, j.after) = (false, None, 0, 0, None);
                j.error.clear();
            }
        })
    }

    /// The Drive is forgotten: what is here stays, whichever is connected next.
    /// Also when another window has the queue, or its disk is away.
    pub fn stay_all(&self) -> Result<()> {
        if !HERE {
            return Ok(());
        }
        std::fs::write(self.home.join(STAYS), "")?;
        std::fs::write(self.home.join(SENDS), "")?;
        if self.jobs.lock().unwrap().is_some() { self.forget() } else { Ok(()) }
    }

    /// What was asked for one by one counts.
    fn each(&self) -> bool {
        !self.home.join(STAYS).exists()
    }

    /// Writes down that nothing was asked for.
    fn forget(&self) -> Result<()> {
        self.change(|jobs| jobs.iter_mut().for_each(|j| j.send = false))?;
        self.stay(true)?;
        let _ = std::fs::remove_file(self.home.join(STAYS));
        Ok(())
    }

    /// The user still wants it there, as far as it is still a download at all.
    pub fn wanted(&self, n: u64) -> bool {
        self.auto() || self.each() && self.jobs.lock().unwrap().iter().flatten().any(|j| j.n == n && j.send)
    }

    /// These go to the Drive once they are whole.
    pub fn send(&self, these: &[u64]) -> Result<()> {
        let is = |j: &Job| these.contains(&j.n) && j.state != State::Sent;
        let all: Vec<_> =
            self.jobs.lock().unwrap().iter().flatten().filter(|j| is(j)).map(|j| Side::of(&j.stem)).collect();
        all.into_iter().try_for_each(|side| self.drive.needs(side))?;
        if !self.each() {
            self.forget()?;
        }
        self.change(|all| {
            all.iter_mut().filter(|j| is(j)).for_each(|j| (j.send, j.tries, j.after) = (true, 0, None));
        })?;
        self.moved();
        Ok(())
    }

    /// Some of what is here will make room soon.
    pub fn sends(&self) -> bool {
        let g = self.goes();
        self.jobs.lock().unwrap().iter().flatten().any(|j| g.goes(j))
    }

    pub fn next_to_send(&self) -> Option<Job> {
        let g = self.goes();
        let jobs = self.jobs.lock().unwrap();
        let now = Instant::now();
        jobs.iter().flatten().find(|j| g.goes(j) && j.after.is_none_or(|t| t <= now)).cloned()
    }

    /// `link`: a new one, or that the old one is of no use.
    pub fn sending(&self, n: u64, up: u64, link: Option<Option<String>>) -> Result<()> {
        if let Some(l) = link {
            self.change(|all| all.iter_mut().filter(|j| j.n == n).for_each(|j| j.link = l.clone()))?;
        }
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().flatten().find(|j| j.n == n) {
            if up > j.up {
                self.touch();
                j.tries = 0;
                j.error.clear();
            }
            j.up = up;
        }
        self.tell();
        Ok(())
    }

    /// The file is in the Drive: ours goes. With the last of them the job is done.
    pub fn sent(&self, n: u64, file: Option<&String>) {
        self.touch();
        let r = self.change(|all| {
            let Some(j) = all.iter_mut().find(|j| j.n == n) else { return };
            j.files.retain(|f| Some(f) != file);
            (j.link, j.up, j.tries, j.after) = (None, 0, 0, None);
            j.error.clear();
            if j.files.is_empty() {
                j.state = State::Sent;
            }
            let old = all.iter().filter(|j| j.state == State::Sent).count().saturating_sub(SHOWN);
            let mut i = 0;
            all.retain(|j| {
                i += (j.state == State::Sent) as usize;
                j.state != State::Sent || i > old
            });
        });
        // only once it is written down
        if let (Ok(()), Some(f)) = (r, file) {
            self.away(f);
        }
        self.tell();
    }

    /// Another time; the line may be down, or the Drive full.
    pub fn unsent(&self, n: u64, why: String) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().flatten().find(|j| j.n == n) {
            j.tries += 1;
            (j.error, j.after) = (why, Some(Instant::now() + AGAIN * (1 << (j.tries - 1).min(5))));
        }
        self.tell();
    }

    /// Out of `enviar`, with the folders of its season once they are empty.
    fn away(&self, f: &str) {
        let f = self.ready().join(f);
        let _ = std::fs::remove_file(&f);
        for d in f.ancestors().skip(1).take_while(|d| *d != self.ready()) {
            if std::fs::remove_dir(d).is_err() {
                break;
            }
        }
    }

    /// The video of this film or episode, as long as it lies here whole.
    pub fn here(&self, kind: &str, id: &str) -> Option<(PathBuf, u64)> {
        let jobs = self.jobs.lock().unwrap();
        let other = if jobs.is_none() { read(&self.home).ok()? } else { vec![] };
        let j =
            jobs.as_ref().unwrap_or(&other).iter().find(|j| j.state == State::Done && j.kind == kind && j.id == id)?;
        let f = self.ready().join(j.files.iter().find(|f| crate::torrent::is_video(f))?);
        let len = f.metadata().ok()?.len();
        Some((f, len))
    }

    /// What it is called in the Drive, when it was sent there from here.
    pub fn sent_as(&self, kind: &str, id: &str) -> Option<String> {
        let jobs = self.jobs.lock().unwrap();
        let other = if jobs.is_none() { read(&self.home).ok()? } else { vec![] };
        let of = |j: &&Job| j.state == State::Sent && j.kind == kind && j.id == id;
        jobs.as_ref().unwrap_or(&other).iter().find(of).map(|j| j.stem.clone())
    }

    pub fn has(&self, n: u64) -> bool {
        self.jobs.lock().unwrap().iter().flatten().any(|j| j.n == n)
    }

    pub fn others(&self, n: u64) -> bool {
        self.jobs.lock().unwrap().iter().flatten().any(|j| j.n != n && j.state == State::Wait)
    }

    /// The one whose turn it is; it runs now.
    pub fn next(&self) -> Option<Job> {
        let mut jobs = self.jobs.lock().unwrap();
        let now = Instant::now();
        let j = jobs.iter_mut().flatten().find(|j| j.state == State::Wait && j.after.is_none_or(|t| t <= now))?;
        (j.state, j.speed) = (State::Run, 0.0);
        let j = j.clone();
        drop(jobs);
        self.tell();
        Some(j)
    }

    pub fn wish(&self, n: u64, w: &Wish) -> Result<()> {
        self.change(|all| all.iter_mut().filter(|j| j.n == n).for_each(|j| j.wish = Some(w.clone())))
    }

    pub fn progress(&self, n: u64, done: u64, total: u64, speed: f64) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().flatten().find(|j| j.n == n) {
            if done > j.done {
                *self.moved.lock().unwrap() = Instant::now();
            }
            if done > j.best {
                (j.best, j.tries, j.still) = (done, 0, Duration::ZERO);
            }
            (j.done, j.total, j.speed) = (done, total, speed);
        }
        self.tell();
    }

    pub fn finish(&self, n: u64, files: Vec<String>) {
        self.touch();
        let _ = self.change(|all| {
            if let Some(j) = all.iter_mut().find(|j| j.n == n) {
                (j.state, j.files, j.done) = (State::Done, files, j.total);
                (j.tries, j.after) = (0, None);
                j.error.clear();
            }
        });
        self.tell();
    }

    /// It goes on another time: at once when it was only interrupted, else after the others and after a while.
    pub fn rest(&self, n: u64, why: Option<String>) {
        let _ = self.change(|all| {
            let Some(i) = all.iter().position(|j| j.n == n) else { return };
            all[i].state = State::Wait;
            let Some(why) = why else { return };
            let mut j = all.remove(i);
            if !why.is_empty() {
                j.tries += 1;
                if j.tries >= TRIES {
                    j.state = State::Bad;
                }
            }
            let wait = AGAIN * (1 << j.tries.saturating_sub(1).min(5));
            (j.error, j.after) = (why, Some(Instant::now() + wait));
            all.push(j);
        });
        self.tell();
    }

    /// Nothing has come for so long, all in all.
    pub fn stood(&self, n: u64, still: Duration) {
        self.jobs.lock().unwrap().iter_mut().flatten().filter(|j| j.n == n).for_each(|j| j.still = still);
    }

    /// `used` was no good: it begins anew from another source, at once.
    pub fn swap(&self, n: u64, used: Option<Like>, to: Like, wish: Option<Wish>) {
        let _ = self.change(|all| {
            let Some(i) = all.iter().position(|j| j.n == n) else { return };
            // the name tells how fine the picture is
            let was = &all[i].stem;
            let new = was.strip_suffix(FINE).unwrap_or(was).to_string() + fine(&format!("{} {}", to.name, to.about));
            let taken = all.iter().any(|o| o.n != n && o.stem.to_lowercase() == new.to_lowercase());
            let j = &mut all[i];
            if j.stem.starts_with("Filmes/") && !taken {
                j.stem = new;
            }
            let used = used.unwrap_or_else(|| j.source().clone());
            j.gone.push(used);
            (j.now, j.wish, j.state) = (Some(to), wish, State::Wait);
            (j.done, j.total, j.best, j.tries, j.after, j.still) = (0, 0, 0, 0, None, Duration::ZERO);
            j.error.clear();
        });
        let _ = std::fs::remove_file(self.part(n));
        self.tell();
    }

    /// It waits until there is a line again, however long that takes.
    pub fn hold(&self, n: u64, why: String) {
        self.rest(n, Some(String::new()));
        let _ = self.change(|all| {
            all.iter_mut().filter(|j| j.n == n).for_each(|j| {
                (j.error, j.after, j.still) = (why.clone(), Some(Instant::now() + AGAIN * 3), Duration::ZERO)
            });
        });
        self.tell();
    }

    /// It is given up until the user says otherwise. The others go on.
    pub fn fail(&self, n: u64, why: String) {
        let _ = self.change(|all| {
            all.iter_mut().filter(|j| j.n == n).for_each(|j| (j.state, j.error) = (State::Bad, why.clone()));
        });
        self.tell();
    }

    /// On the TV it is with the films, as these lie on the card.
    pub fn ready(&self) -> PathBuf {
        crate::place::place(&self.home).join(if cfg!(target_os = "android") { "filmes/enviar" } else { "enviar" })
    }

    /// What is there so far of one that comes from a direct address.
    pub fn part(&self, n: u64) -> PathBuf {
        self.ready().join(format!("{n}.parte"))
    }

    pub fn view(&self) -> Value {
        let g = self.goes();
        let jobs = self.jobs.lock().unwrap();
        let theirs = jobs.is_none();
        let other = if theirs { read(&self.home).unwrap_or_default() } else { vec![] };
        let all = jobs.as_ref().unwrap_or(&other).iter().map(|j| {
            // of one that stays it does not matter any more what became of sending it
            let stays = HERE && j.state == State::Done && !g.all && !(g.each && j.send);
            let (error, up) = if stays { ("", 0) } else { (&*j.error, j.up) };
            json!({ "n": j.n, "title": j.title, "state": j.state, "error": error, "done": j.done, "total": j.total,
                "speed": j.speed, "up": up, "id": j.id, "card": j.shown(),
                "part": part_of(&j.stem), "whole": j.whole, "from": j.now.as_ref().map(|l| &l.addon), "goes": g.goes(j), "can": g.has_place(j) && !g.goes(j) })
        });
        json!({ "on": self.may(), "paused": self.paused(), "auto": g.all, "drive": self.drive.view(), "jobs": all.collect::<Vec<_>>() })
    }

    pub fn tell(&self) {
        let _ = self.out.send(json!({ "down": self.view() }));
    }
}

/// A whole file takes its place in `ready`: as a second name of the same file where the disk can do that. Android lets no
/// app do so, and a copy would not fit there: it is pointed to, and `pinned` keeps it.
pub fn put(from: &Path, ready: &Path, to: &str) -> Result<()> {
    let to = ready.join(to);
    std::fs::create_dir_all(to.parent().unwrap_or(ready))?;
    let _ = std::fs::remove_file(&to);
    #[cfg(target_os = "android")]
    std::os::unix::fs::symlink(from, &to)?;
    #[cfg(not(target_os = "android"))]
    if std::fs::hard_link(from, &to).is_err() {
        // half of it must not look like the whole
        let new = to.with_extension("copia");
        std::fs::copy(from, &new)?;
        std::fs::rename(new, &to)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit_the_library() {
        assert_eq!(stem("Duna: Parte Dois", "2024", None, "x 4K HDR"), "Filmes/Duna - Parte Dois (2024) 2160p");
        assert_eq!(stem("Um", "", None, "1080p"), "Filmes/Um");
        assert_eq!(
            stem("Ruptura", "2022–", Some((1, 2)), "2160p"),
            "Séries/Ruptura (2022)/Temporada 01/Ruptura S01E02"
        );
        let of = |s: &str| part_of(s);
        assert_eq!(of(&stem("SOS S1", "2022", Some((1, 12)), "")), Some((1, 12)));
        assert_eq!(of("Séries/Um/Temporada 02/Um S02E03 (2)"), Some((2, 3)));
        assert_eq!((of("Filmes/Um S02E03"), of("x")), (None, None));
        assert_eq!([r"..\..\a?", "...", "a\0b"].map(plain), ["a", "Sem nome", "a b"]);
    }

    fn offer(name: &str, about: &str, group: &str, hash: char) -> (String, Stream) {
        let v = json!({ "name": name, "title": about, "infoHash": hash.to_string().repeat(40),
            "behaviorHints": { "bingeGroup": group } });
        ("A".into(), serde_json::from_value(v).unwrap())
    }

    #[test]
    fn an_old_download_leads_back_to_its_title() {
        let of = |kind: &str, id: &str, title: &str| {
            Job { kind: kind.into(), id: id.into(), title: title.into(), ..Default::default() }.shown()
        };
        assert_eq!(
            of("series", "tt7:1:2", "A série 1×02"),
            json!({ "kind": "series", "id": "tt7", "name": "A série" })
        );
        assert_eq!(of("anime", "kitsu:9:3", "B 1×03")["id"], "kitsu:9");
        assert_eq!(of("movie", "tt8", "Um 2×2"), json!({ "kind": "movie", "id": "tt8", "name": "Um 2×2" }));
    }

    #[test]
    fn the_same_offer_is_found_for_another_episode() {
        let first = offer("1080p", "E1", "g1", 'a');
        let l = Like::new("A", &first.1);
        let at =
            |all: &[(String, Stream)]| l.find(all).map(|s| all.iter().position(|x| std::ptr::eq(&x.1, s)).unwrap());
        assert_eq!(at(&[offer("4K", "E2", "g2", 'b'), offer("1080p", "E2", "g1", 'c')]), Some(1));
        // the whole season in one torrent
        assert_eq!(at(&[offer("1080p", "E2", "g1", 'c'), offer("x", "E2", "", 'a')]), Some(1));
        assert_eq!(at(&[offer("4K", "", "", 'b'), offer("1080p", "", "", 'c')]), Some(1));
        assert_eq!(at(&[offer("4K", "", "", 'b')]), None);
        assert_eq!(at(&[("B".into(), first.1.clone())]), None, "another addon");
    }

    #[test]
    fn another_source_takes_the_place_of_a_dead_one() {
        let of = |addon: &str, name: &str, about: &str, hash: char| {
            let v = json!({ "name": name, "title": about, "infoHash": hash.to_string().repeat(40), "fileIdx": 0 });
            (addon.to_string(), serde_json::from_value::<Stream>(v).unwrap())
        };
        let first = of("A", "1080p Dublado", "👤 90 💾 2 GB", 'a');
        let mut j = Job { kind: "series".into(), like: Like::new("A", &first.1), ..Default::default() };
        let all = [
            first,
            of("B", "1080p Dublado", "👤 500 💾 2 GB", 'b'),
            of("A", "1080p", "👤 900 💾 2 GB", 'c'),
            of("A", "1080p Dublado", "👤 0 💾 2 GB", 'd'),
            of("A", "1080p Dublado", "👤 80 💾 9 GB", 'e'),
            of("A", "720p Dublado", "👤 30 💾 1 GB", 'f'),
            of("A", "1080p Dublado", "👤 2 💾 2 GB", '1'),
            of("A", "CAM Dublado", "👤 99 💾 2 GB", '2'),
        ];
        let mut order = String::new();
        let mut used = j.like.clone();
        while let Some((l, w)) = j.another(Some(&used), &all, Size::Best) {
            assert_eq!(w.unwrap().hash, l.hash);
            order += &l.hash[..1];
            j.gone.push(std::mem::replace(&mut used, l));
        }
        assert_eq!(order, "fb1", "dubbed, not much larger, shared by somebody; few come last");
        // by its name alone it is not found among those without the sound
        j.now = Some(used);
        let named = |about: &str, hash| offer("1080p Dublado", about, "", hash);
        let texts = vec![offer("1080p", "", "", '4'), named("", '5'), named("👤 1", 'a')];
        assert_eq!(j.fitting(texts).len(), 1, "one lacks the sound, the other was no good");
        // nobody says which episode of it is meant
        let vague = [offer("1080p Dublado", "👤 80", "", '3')];
        assert!(j.another(None, &vague, Size::Best).is_none());
        j.kind = "movie".into();
        assert!(j.another(None, &vague, Size::Best).is_some());
    }

    #[test]
    fn a_small_one_is_taken_when_that_is_wanted() {
        let j = Job {
            kind: "movie".into(),
            like: Like::new("A", &offer("1080p", "👤 90 💾 8 GB", "", 'a').1),
            ..Default::default()
        };
        let all = [
            offer("1080p", "👤 900 💾 9 GB", "", 'b'),
            offer("1080p x265", "👤 50 💾 4 GB", "", 'c'),
            offer("1080p", "👤 60 💾 3 GB", "", 'd'),
            offer("1080p x265", "👤 6 💾 3 GB", "", 'e'),
        ];
        let first = |size| j.another(Some(&j.like), &all, size).unwrap().0.hash[..1].to_string();
        assert_eq!([Size::Best, Size::Even, Size::Small].map(first), ["b", "c", "d"]);
        let odd = [offer("1080p AV1", "👤 900 💾 4 GB", "", 'f'), offer("1080p", "👤 3 💾 8 GB", "", '1')];
        assert_eq!(j.another(None, &odd, Size::Even).unwrap().0.hash[..1], *"1", "a TV may not know it");
    }

    #[test]
    fn what_lacks_the_sound_is_the_last_resort() {
        let dubbed = offer("1080p Dublado", "", "g", 'a');
        let mut j = Job { like: Like::new(&dubbed.0, &dubbed.1), ..Default::default() };
        j.like.hash.clear();
        let (plain, other) = (offer("1080p", "", "g", 'b'), offer("720p Dublado", "", "g", 'c'));
        assert_eq!(j.fitting(vec![plain.clone(), other.clone()]).len(), 1);
        assert_eq!(j.fitting(vec![plain]).len(), 1);
        // how many share it is not what it is
        let at = |about: &str| Like { hash: String::new(), ..Like::new("A", &offer("x", about, "", 'a').1) };
        assert!(at("👤 8 💾 2 GB").looks(&at("👤 9 💾 2 GB")) && !at("💾 3 GB").looks(&at("💾 2 GB")));
    }

    #[test]
    fn a_job_changes_its_source() {
        let home = std::env::temp_dir().join(format!("cine-swap-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        let q = Queue::new(&home, mpsc::unbounded_channel().0);
        q.own().unwrap();
        let like = |c: char, name: &str| Like::new("B", &offer(name, "", "", c).1);
        q.add(vec![Job {
            id: "1".into(),
            stem: "Filmes/Um 2160p".into(),
            like: like('a', "4K"),
            ..Default::default()
        }])
        .unwrap();
        let at = |f: &dyn Fn(&Job)| f(&q.jobs.lock().unwrap().as_ref().unwrap()[0]);
        std::fs::create_dir_all(q.ready()).unwrap();
        std::fs::write(q.part(1), "x").unwrap();
        q.progress(1, 5, 10, 0.0);
        q.stood(1, Duration::from_secs(9));
        at(&|j| assert!(!j.still.is_zero()));
        q.swap(1, None, like('b', "1080p"), None);
        at(&|j| {
            assert_eq!((j.stem.as_str(), j.state, j.done, j.best), ("Filmes/Um", State::Wait, 0, 0));
            assert!(j.gone == [j.like.clone()] && j.source().name == "1080p" && j.still.is_zero() && !j.is_last());
        });
        assert!(!q.part(1).exists() && q.view()["jobs"][0]["from"] == "B");
        q.swap(1, None, like('c', "4K"), None);
        q.swap(1, None, like('d', "4K"), None);
        at(&|j| assert!(j.is_last() && j.stem == "Filmes/Um 2160p"));
        q.fail(1, "não".into());
        assert!(q.next().is_none() && q.view()["jobs"][0]["state"] == "bad");
        q.again(1).unwrap();
        at(&|j| assert!(j.gone.is_empty() && j.state == State::Wait));
        let one =
            |l: char| Job { id: "1".into(), stem: "Filmes/Um".into(), like: like(l, "1080p"), ..Default::default() };
        assert_eq!(q.add(vec![one('e')]).unwrap(), 0, "it goes on as it is");
        for _ in 0..TRIES * 2 {
            q.hold(1, "sem conexão".into());
        }
        at(&|j| assert!(j.state == State::Wait && j.error == "sem conexão" && j.tries == 0, "the line was down"));
        q.change(|all| all[0].send = true).unwrap();
        assert_eq!(q.add(vec![one('d')]).unwrap(), 0, "the same source");
        assert_eq!(q.add(vec![one('e'), Job { id: "2".into(), ..one('e') }]).unwrap(), 1, "a season leaves it alone");
        assert_eq!(q.add(vec![one('e')]).unwrap(), 1, "the source chosen now is taken");
        assert!(q.jobs.lock().unwrap().as_ref().unwrap().iter().any(|j| j.n == 3 && j.now.is_none() && j.send));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn jobs_take_turns_and_are_remembered() {
        let home = std::env::temp_dir().join(format!("cine-queue-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        let q = || Queue::new(&home, mpsc::unbounded_channel().0);
        let job = |id: &str| Job { id: id.into(), stem: format!("Filmes/{id}"), ..Default::default() };
        let a = q();
        assert!(a.add(vec![job("1")]).is_err(), "not ours");
        a.own().unwrap();
        assert_eq!(a.add(vec![job("1"), job("2"), job("1")]).unwrap(), 2);
        let one = a.next().unwrap();
        assert_eq!((one.id.as_str(), one.n), ("1", 1));
        // interrupted: it stays the first
        a.rest(1, None);
        assert_eq!(a.next().unwrap().n, 1);
        // failed: the next one has its turn, and this one waits a little
        a.rest(1, Some("não".into()));
        // however slow the computer is
        a.jobs.lock().unwrap().iter_mut().flatten().find(|j| j.n == 1).unwrap().after =
            Some(Instant::now() + AGAIN * 900);
        assert_eq!(a.next().unwrap().n, 2);
        assert!(a.next().is_none() && a.waits(), "also without a library");
        crate::drive::chosen(&home);
        std::fs::create_dir_all(a.ready().join("Filmes")).unwrap();
        std::fs::write(home.join("f"), "x").unwrap();
        put(&home.join("f"), &a.ready(), "Filmes/2.mkv").unwrap();
        a.finish(2, vec!["Filmes/2.mkv".into()]);
        for _ in 0..TRIES - 1 {
            a.rest(1, Some("não".into()));
        }
        assert!(!a.sends() && a.next_to_send().is_none(), "it stays here");
        assert!(a.view()["jobs"].as_array().unwrap().iter().any(|j| j["can"] == true && j["goes"] == false));
        a.set_auto(true).unwrap();
        assert!(a.sends() && a.view()["auto"] == true);
        a.set_auto(false).unwrap();
        assert!(!a.sends());
        a.send(&[2]).unwrap();
        assert!(a.wanted(2) && !a.wanted(1));
        a.stay_all().unwrap();
        assert!(!a.wanted(2) && !a.sends());
        a.send(&[2]).unwrap();
        // from a window that does not have the queue
        q().stay_all().unwrap();
        assert!(!a.wanted(2) && !a.sends());
        a.send(&[2]).unwrap();
        assert!(a.wanted(2) && a.each());
        q().stay_all().unwrap();
        let c = q();
        c.own().unwrap();
        assert!(c.each() && !c.sends(), "nor for the next one that has it");
        a.send(&[2]).unwrap();
        assert!(a.waits() && a.sends(), "one of them goes to the Drive");
        let b = q();
        assert_eq!(b.view()["jobs"][1]["state"], "bad");
        std::fs::write(b.part(1), "x").unwrap();
        std::fs::write(b.part(9), "x").unwrap();
        b.own().unwrap();
        assert_eq!(b.view()["jobs"][1]["state"], "wait", "another program tries it again");
        assert!(b.part(1).exists() && !b.part(9).exists());
        assert_eq!(b.add(vec![job("2")]).unwrap(), 0);
        assert_eq!(b.next().unwrap().n, 1);
        // what goes on is not given up
        for i in 1..20 {
            b.progress(1, i, 100, 0.0);
            b.rest(1, Some("não".into()));
        }
        assert_eq!(b.view()["jobs"][1]["state"], "wait");
        for _ in 0..TRIES {
            b.rest(1, Some("não".into()));
        }
        // another source for it: neither its half nor its number are those of the old one
        assert_eq!(b.add(vec![job("1")]).unwrap(), 1);
        assert!(!b.part(1).exists() && !b.has(1) && b.has(3));
        // another title of the same name has a file of its own
        b.add(vec![Job { stem: "filmes/1".into(), ..job("4") }]).unwrap();
        assert_eq!(b.jobs.lock().unwrap().as_ref().unwrap()[2].stem, "filmes/1 (2)");
        assert_eq!(b.sent_as("", "4"), None, "it is not there yet");
        b.change(|all| all.iter_mut().filter(|j| j.id == "4").for_each(|j| j.state = State::Sent)).unwrap();
        assert_eq!(b.sent_as("", "4").as_deref(), Some("filmes/1 (2)"));
        b.change(|all| all.iter_mut().filter(|j| j.id == "4").for_each(|j| j.state = State::Wait)).unwrap();
        b.wish(
            4,
            &Wish { hash: "a".repeat(40), trackers: vec!["http://t/chave".into()], file: None, name: String::new() },
        )
        .unwrap();
        assert!(!std::fs::read_to_string(home.join("fila.json")).unwrap().contains("chave"));
        assert_eq!(pins(&home).unwrap(), ["a".repeat(40)]);
        b.remove(&[2]).unwrap();
        assert!(!a.ready().join("Filmes").exists() && home.join("f").exists());
        b.remove(&[2]).unwrap();
        b.clear().unwrap();
        assert!(b.view()["jobs"].as_array().unwrap().is_empty() && pins(&home).unwrap().is_empty());
        // whole, and then deleted by hand
        let mut one = Job { n: 7, state: State::Done, files: vec!["Filmes/7.mkv".into()], ..job("7") };
        one.wish = None;
        std::fs::write(home.join("fila.json"), serde_json::to_vec(&[one]).unwrap()).unwrap();
        std::fs::remove_dir_all(b.ready()).unwrap();
        let one = std::fs::read(home.join("fila.json")).unwrap();
        let list = |anew| {
            std::fs::write(home.join("fila.json"), &one).unwrap();
            let c = q();
            if anew {
                assert!(c.anew().unwrap() && !c.anew().unwrap());
            }
            c.own().unwrap();
            c.view()["jobs"].as_array().unwrap().iter().map(|j| j["state"].clone()).collect::<Vec<_>>()
        };
        assert_eq!(list(false), ["done"], "the whole folder is away: perhaps another disk");
        assert_eq!(list(true), ["wait"], "left behind");
        std::fs::create_dir_all(b.ready()).unwrap();
        assert!(list(false).is_empty());
        std::fs::write(home.join("fila.json"), "[{").unwrap();
        assert!(read(&home).unwrap().is_empty() && home.join("fila.ruim").exists());
        std::fs::create_dir(home.join("fila.json")).unwrap();
        assert!(q().own().is_err() && crate::keep::Keep::open(&home).is_none(), "not known is not empty");
        std::fs::remove_dir_all(home).unwrap();
    }
}
