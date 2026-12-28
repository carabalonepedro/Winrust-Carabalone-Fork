//! What a screen asks for and is told, one JSON object per line each way. The screen on Windows and the one on the TV
//! both speak it. Neither ever sees an address that carries the user's key, but for that of the film where the screen
//! plays it by itself, as on the TV.
use crate::{
    addon::{Meta, Own, Play, Stream},
    drive::{Grant, Side},
    keep::Keep,
    people::{Card, People, Show},
    queue::{Job, Like, Queue, stem},
    serve::Server,
    shelf::{Hit, Shelf},
    torrent::{Engine, Who, Wish},
    words::{self, Words},
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex as Now,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Mutex, RwLock, Semaphore, mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
};

/// The answer carries the same `n`.
#[derive(Deserialize)]
struct Line {
    n: u64,
    #[serde(flatten)]
    ask: Ask,
}

#[derive(Deserialize)]
#[serde(tag = "do", rename_all = "lowercase")]
enum Ask {
    /// What can be looked through. `again`: addons that did not answer are asked once more.
    Lists {
        #[serde(default)]
        again: bool,
    },
    /// `list`: its id in the answer to `Lists`; an empty `genre` is all of them.
    Browse {
        list: String,
        genre: String,
        skip: usize,
    },
    Search {
        text: String,
    },
    Meta {
        kind: String,
        id: String,
    },
    /// `work`: what the library calls it, to be looked for there too.
    Streams {
        kind: String,
        id: String,
        #[serde(default)]
        work: Work,
    },
    /// `at`: the place in the answer to the `Streams` with the number `of`.
    Play {
        of: u64,
        at: usize,
        title: String,
        #[serde(default)]
        work: Work,
        /// Of whom watches it is kept how far they came.
        #[serde(default)]
        show: Show,
    },
    /// Who watches here, and who of them sits there now.
    People,
    Sit {
        who: u64,
    },
    Join {
        name: String,
        colour: Option<u64>,
        #[serde(default)]
        face: u64,
    },
    Edit {
        who: u64,
        name: Option<String>,
        colour: Option<u64>,
        face: Option<u64>,
    },
    /// With all that is known about them.
    Part {
        who: u64,
    },
    /// What whoever sits there has begun, and their list.
    Own,
    /// What there was between them and a title.
    Past {
        kind: String,
        id: String,
    },
    Want {
        card: Card,
        on: bool,
    },
    Leave {
        kind: String,
        id: String,
    },
    /// For good. `parts`: the episodes, all from offers like this one; none for a film.
    Download {
        of: u64,
        at: usize,
        work: Work,
        #[serde(default)]
        parts: Vec<(String, u64, u64)>,
        /// The title as the screen shows it: by it one comes back to it from the download.
        #[serde(default)]
        card: Value,
        /// How many episodes the season has.
        #[serde(default)]
        whole: u64,
    },
    Downloads,
    /// A download, with what there is of it.
    Forget {
        #[serde(default)]
        job: u64,
        /// Or several at once.
        #[serde(default)]
        jobs: Vec<u64>,
    },
    Again {
        job: u64,
    },
    /// These go to the Drive, and then no longer lie here.
    Send {
        jobs: Vec<u64>,
    },
    /// Nothing is downloaded or sent until it is taken back, or this program ends.
    Pause {
        on: bool,
    },
    /// Whether all that is downloaded goes there by itself.
    Auto {
        on: bool,
    },
    /// The credential of the program at Google: a file on this disk.
    Key {
        file: PathBuf,
    },
    /// The folder for these is to be picked in the browser, at the address of the answer.
    Connect {
        side: Side,
    },
    /// The TV: the folders and the access, for which `grant` may ask.
    Grant(Grant),
    /// The Drive is forgotten; what lies in it stays.
    Disconnect,
    /// Where the films lie, and how much room they take.
    Cache,
    /// Those that were only watched go.
    Clear,
    /// They lie in this folder from now on; none: where they did at first. Takes as long as it takes to copy them.
    Place {
        dir: Option<PathBuf>,
        /// The disk they lie on is away: they are left behind.
        #[serde(default)]
        lose: bool,
    },
    Stop,
    /// To the one that looks after the subtitles, from a screen that plays by itself: see `Desk::here`.
    Player {
        line: Value,
    },
    Addons,
    Add {
        address: String,
    },
    /// `id`: as told in the list of addons.
    Remove {
        id: String,
    },
    Picture {
        address: String,
    },
}

/// What a file is called in the library.
#[derive(Clone, Default, Deserialize)]
struct Work {
    name: String,
    year: String,
    /// Season and episode.
    part: Option<(u64, u64)>,
}

type Showing = (oneshot::Sender<()>, JoinHandle<()>);

/// The newest answer to `Streams`: its number, what was asked and what there is.
#[derive(Default)]
struct Told {
    n: u64,
    kind: String,
    id: String,
    /// With the addon each is from.
    all: Vec<(String, Stream)>,
}

pub(crate) struct Desk {
    pub(crate) home: PathBuf,
    people: Arc<People>,
    shelf: Mutex<Option<Shelf>>,
    streams: Now<Told>,
    /// The number of the newest search.
    sought: watch::Sender<u64>,
    /// One film at a time.
    film: Mutex<Option<Showing>>,
    playing: Now<bool>,
    /// The screen plays by itself: there is no player of ours to start.
    plays: bool,
    player: Now<Option<mpsc::UnboundedSender<Value>>>,
    pub(crate) engine: Mutex<Option<Arc<Engine>>>,
    pub(crate) queue: Queue,
    /// A film is watched that is not here yet.
    pub(crate) busy: watch::Sender<bool>,
    /// Held by whoever downloads or sends; all of it while the films change their place.
    pub(crate) hands: RwLock<()>,
    moving: AtomicBool,
    pictures: Semaphore,
    /// Makes names for the addons out of their addresses, which are not told.
    names: RandomState,
    out: mpsc::UnboundedSender<Value>,
}

/// Until the screen hangs up; a film that is being watched then still runs to its end.
/// `plays`: the screen plays by itself, and a film ends with it.
pub async fn run(
    home: PathBuf,
    plays: bool,
    input: impl AsyncBufRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
) -> Result<()> {
    let (out, mut said) = mpsc::unbounded_channel::<Value>();
    let desk = Arc::new(Desk {
        queue: Queue::new(&home, out.clone()),
        busy: watch::Sender::new(false),
        people: Arc::new(People::new(&home)),
        home,
        shelf: Mutex::default(),
        streams: Now::default(),
        sought: watch::Sender::new(0),
        film: Mutex::default(),
        playing: Now::default(),
        plays,
        player: Now::default(),
        engine: Mutex::default(),
        hands: RwLock::default(),
        moving: AtomicBool::new(false),
        pictures: Semaphore::new(16),
        names: RandomState::new(),
        out,
    });
    old_pictures(&desk.home.join("capas"));
    words::sweep(&desk.home.join("legendas"));
    let mut asked = JoinSet::new();
    let start = tokio::spawn({
        let desk = desk.clone();
        async move { desk.settle_in().await }
    });
    let fetching = tokio::spawn({
        let desk = desk.clone();
        async move { desk.fetch_all().await }
    });
    let sending = tokio::spawn({
        let desk = desk.clone();
        async move { desk.send_all().await }
    });
    let fresh = tokio::spawn({
        let desk = desk.clone();
        async move { desk.freshen().await }
    });
    let mut lines = input.lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(Line { n, ask }) = serde_json::from_str(&line) else { continue };
                let desk = desk.clone();
                asked.spawn(async move {
                    let said = match desk.answer(n, ask).await {
                        Ok(v) => json!({ "n": n, "ok": v }),
                        Err(e) => json!({ "n": n, "error": format!("{e:#}") }),
                    };
                    let _ = desk.out.send(said);
                });
            }
            Some(v) = said.recv() => {
                if to.write_all(format!("{v}\n").as_bytes()).await.is_err() || to.flush().await.is_err() {
                    break;
                }
            }
            Some(_) = asked.join_next() => {}
        }
    }
    said.close();
    asked.shutdown().await;
    fresh.abort();
    let _ = fresh.await;
    let showing = desk.film.lock().await.take();
    if let Some((stop, done)) = showing {
        if plays || !*desk.playing.lock().unwrap() {
            let _ = stop.send(());
            let _ = done.await;
        } else {
            let _ = done.await;
            drop(stop);
        }
    }
    // what is to be downloaded goes on without a window, until another one takes it over
    // the one that had them may be letting go of them right now
    for _ in 0..40 {
        if !desk.queue.waits() || desk.queue.paused() || desk.engine.lock().await.as_ref().is_some_and(|e| e.keeps()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let mine = {
        // not in the middle of taking them over
        let e = desk.engine.lock().await;
        start.abort();
        let _ = start.await;
        e.as_ref().is_some_and(|e| e.keeps())
    };
    if !mine {
        Keep::no_more(&desk.home);
    }
    // a film may have held them up until now
    desk.queue.touch();
    let end = End::new();
    let goes_on = || desk.queue.waits() && !desk.queue.paused();
    while mine && goes_on() && !Keep::asked_for(&desk.home) && !end.asked() && desk.queue.still() < ALONE {
        let at = std::time::Instant::now();
        tokio::time::sleep(Duration::from_millis(300)).await;
        // the computer slept: that is not the time in which nothing came
        if at.elapsed() > Duration::from_secs(10) {
            desk.queue.touch();
        }
    }
    sending.abort();
    let _ = sending.await;
    fetching.abort();
    let _ = fetching.await;
    if let Some(e) = desk.engine.lock().await.take() {
        e.stop().await;
    }
    Ok(())
}

/// By this the installer, which runs with other rights and so writes nothing into the user's folders, tells the one
/// without a window to end. The name is also in `src/install/tools.rs`.
struct End(#[cfg(windows)] windows_sys::Win32::Foundation::HANDLE);

// a handle may be used from any thread
unsafe impl Send for End {}
unsafe impl Sync for End {}

impl End {
    #[cfg(windows)]
    fn new() -> Self {
        let name: Vec<u16> = "Local\\WinRustCineEnd\0".encode_utf16().collect();
        Self(unsafe { windows_sys::Win32::System::Threading::CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) })
    }
    #[cfg(not(windows))]
    fn new() -> Self {
        Self()
    }

    #[cfg(windows)]
    fn asked(&self) -> bool {
        !self.0.is_null() && unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(self.0, 0) } == 0
    }
    #[cfg(not(windows))]
    fn asked(&self) -> bool {
        false
    }
}

#[cfg(windows)]
impl Drop for End {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        }
    }
}

/// Without a window, and nothing comes.
const ALONE: Duration = Duration::from_secs(30 * 60);

fn short(m: &Meta) -> Value {
    json!({ "id": m.id, "kind": m.kind, "name": m.name, "year": m.year, "rating": m.rating, "poster": m.poster })
}

fn hit(h: &Hit) -> Value {
    let mut v = short(&h.meta);
    v["fit"] = h.fit.into();
    v
}

/// `last`: the one they saw it from. `held`: how much of it is on this disk, in percent.
fn offer((addon, s): &(String, Stream), last: bool, home: &Path) -> Value {
    let how = match s.play() {
        Some(Play::Torrent(_)) => "torrent",
        Some(Play::Address(_)) => "address",
        Some(Play::Own(Own::Here { .. })) => "here",
        Some(Play::Own(Own::Drive { .. })) => "drive",
        _ => "outside",
    };
    let held = match s.play() {
        Some(Play::Torrent(w)) => crate::keep::held(home, &w),
        _ => None,
    };
    json!({ "addon": addon, "name": s.name, "about": s.about(), "how": how, "last": last, "held": held })
}

impl Desk {
    /// The addons are asked for their manifests once, at the first need of them.
    pub(crate) async fn shelf(&self, again: bool) -> Result<Shelf> {
        let mut s = self.shelf.lock().await;
        if s.as_ref().is_none_or(|s| again && !s.silent.is_empty()) {
            *s = Some(Shelf::open(self.home.join("complementos.txt"), again).await?);
        }
        s.clone().context("sem complementos")
    }

    async fn answer(self: &Arc<Self>, n: u64, ask: Ask) -> Result<Value> {
        Ok(match ask {
            Ask::Lists { again } => {
                let s = self.shelf(again).await?;
                let all = s.lists().map(|(a, c)| {
                    json!({ "id": self.list(a, c), "kind": c.kind, "name": c.name, "addon": a.manifest.name,
                        "genres": c.genres().iter().filter(|g| g.len() < 80).take(200).collect::<Vec<_>>(), "must": c.needs_genre() })
                });
                let all: Vec<_> = all.collect();
                if let (true, Some((_, why))) = (all.is_empty(), s.silent.first()) {
                    bail!("{why}");
                }
                all.into()
            }
            Ask::Browse { list, genre, skip } => {
                let s = self.shelf(false).await?;
                let of = s.lists().find(|(a, c)| self.list(a, c) == list).context("esta lista não existe mais")?;
                s.browse(of, &genre, skip).await?.iter().map(short).collect()
            }
            Ask::Search { text } => {
                self.sought.send_if_modified(|s| {
                    n > *s && {
                        *s = n;
                        true
                    }
                });
                let s = self.shelf(false).await?;
                let mut newest = self.sought.subscribe();
                tokio::select! {
                    // each time all there is: what comes later may fit better
                    r = s.search(&text, |all| self.part(n, all.iter().map(hit).collect())) => found(r, &s)?,
                    // nobody waits for this one any more
                    _ = newest.wait_for(|s| *s > n) => Value::Null,
                }
            }
            Ask::Meta { kind, id } => {
                let m = self.shelf(false).await?.meta(&kind, &id).await?;
                let mut v = short(&m);
                let parts: Vec<_> =
                    m.videos.iter().map(|v| json!([v.id, v.season, v.episode, v.name, v.thumbnail])).collect();
                v["background"] = m.background.into();
                v["about"] = m.description.into();
                v["runtime"] = m.runtime.into();
                v["genres"] = m.genres.iter().map(|g| g.chars().take(40).collect::<String>()).collect();
                v["parts"] = parts.into();
                v["cast"] = m.cast.into();
                v["director"] = m.director.into();
                v
            }
            Ask::Streams { kind, id, work } => {
                {
                    // a slow answer to an earlier question does not take the place of the newest
                    let mut kept = self.streams.lock().unwrap();
                    if n > kept.n {
                        *kept = Told { n, kind: kind.clone(), id: id.clone(), all: vec![] };
                    }
                }
                let s = self.shelf(false).await?;
                let like = self.people.like(&kind, &id);
                let list = std::sync::Mutex::new(vec![]);
                // as they come: a place in the list stays what it is
                let tell = |new: &[(String, Stream)]| {
                    // all of one addon: what is most like the last one is among them, or not there
                    let last = like.as_ref().and_then(|l| l.find(new));
                    let of = |x: &(String, Stream)| offer(x, last.is_some_and(|l| std::ptr::eq(l, &x.1)), &self.home);
                    let told: Vec<_> = new.iter().map(of).collect();
                    let mut kept = self.streams.lock().unwrap();
                    if kept.n == n {
                        kept.all.extend_from_slice(new);
                        self.part(n, json!({ "list": told }));
                    }
                    // in the same order as there
                    list.lock().unwrap().extend(told);
                };
                let ((_, mut bad), owned) =
                    tokio::join!(s.streams(&kind, &id, &tell), async { self.owned(&kind, &id, &work, &tell).await });
                bad.extend(owned.err().map(|e| format!("Google Drive: {e:#}")));
                json!({ "list": list.into_inner().unwrap(), "bad": bad })
            }
            Ask::Play { of, at, title, work, show } => {
                self.rests()?;
                let of = {
                    let s = self.streams.lock().unwrap();
                    let stream = s.all.get(at).filter(|_| s.n == of);
                    stream.and_then(|x| Some((x.1.play()?, x.clone(), s.kind.clone(), s.id.clone())))
                };
                let (play, (addon, stream), kind, id) = of.context("esta lista já mudou")?;
                match play {
                    Play::Outside(a) => json!({ "open": a }),
                    play => {
                        let job = Job {
                            kind: kind.clone(),
                            id: id.clone(),
                            title: title.clone(),
                            stem: stem(
                                &work.name,
                                &work.year,
                                work.part,
                                &format!("{} {}", stream.name, stream.about()),
                            ),
                            like: Like::new(&addon, &stream),
                            wish: if let Play::Torrent(w) = &play { Some(w.clone()) } else { None },
                            ..Default::default()
                        };
                        let who = self.people.now();
                        // an own file is no addon's: the next episode is looked for where the last one came from
                        let own = matches!(play, Play::Own(_));
                        let like = self.people.like(&kind, &id).filter(|_| own).unwrap_or(job.like.clone());
                        let words = Words {
                            who: who.filter(|&w| w > 1),
                            from: self.people.place(who, &show),
                            at: Some(self.follow(who, show, like)),
                            shelf: self.shelf(false).await?,
                            kind,
                            id,
                            name: stream.file_name().into(),
                            own: stream.subtitles,
                            film: None,
                            dir: self.home.join("legendas"),
                        };
                        self.show(play, title, words, (!work.name.is_empty()).then_some(job)).await;
                        Value::Null
                    }
                }
            }
            Ask::Download { of, at, work, parts, card, whole } => {
                self.rests()?;
                if !crate::queue::HERE {
                    self.queue.drive.needs(if parts.is_empty() { Side::Films } else { Side::Series })?;
                }
                let of = {
                    let s = self.streams.lock().unwrap();
                    s.all.get(at).filter(|_| s.n == of).map(|x| (x.clone(), s.kind.clone(), s.id.clone()))
                };
                let ((addon, stream), kind, told) = of.context("esta lista já mudou")?;
                let like = Like::new(&addon, &stream);
                let wish = match stream.play() {
                    Some(Play::Torrent(w)) => Some(w),
                    Some(Play::Address(_)) => None,
                    _ => bail!("este só abre no site do serviço"),
                };
                let about = format!("{} {}", stream.name, stream.about());
                let job = |id: String, part: Option<(u64, u64)>| Job {
                    title: part.map_or(work.name.clone(), |(s, n)| format!("{} {s}×{n:02}", work.name)),
                    stem: stem(&work.name, &work.year, part, &about),
                    // of the others it is not known yet
                    wish: wish.clone().filter(|_| id == told),
                    kind: kind.clone(),
                    like: like.clone(),
                    card: card.clone(),
                    whole,
                    id,
                    ..Default::default()
                };
                let new = match parts.is_empty() {
                    true => vec![job(told.clone(), None)],
                    false => parts.into_iter().map(|(id, s, n)| job(id, Some((s, n)))).collect(),
                };
                ensure!(self.engine().await?.keeps(), crate::place::theirs(&self.home));
                self.queue.tidy();
                let n = self.queue.add(new)?;
                self.pin().await;
                ensure!(n > 0, "já está nos downloads ou no Drive");
                n.into()
            }
            Ask::Downloads => {
                if self.rests().is_ok() && !self.queue.tidy() {
                    let _ = self.engine().await;
                }
                self.queue.view()
            }
            Ask::People => self.people.view()?,
            Ask::Sit { who } => {
                self.people.sit(who)?;
                self.people.view()?
            }
            Ask::Join { name, colour, face } => {
                self.people.add(&name, colour, face)?;
                self.people.view()?
            }
            Ask::Edit { who, name, colour, face } => {
                self.people.edit(who, name.as_deref(), colour, face)?;
                self.people.view()?
            }
            Ask::Part { who } => {
                self.people.part(who)?;
                self.people.view()?
            }
            Ask::Own => self.people.own(),
            Ask::Past { kind, id } => self.people.past(&kind, &id),
            Ask::Want { card, on } => {
                self.people.want(card, on)?;
                self.people.own()
            }
            Ask::Leave { kind, id } => {
                self.people.leave(&kind, &id)?;
                self.people.own()
            }
            Ask::Forget { job, mut jobs } => {
                self.rests()?;
                self.engine().await?;
                if jobs.is_empty() {
                    jobs.push(job);
                }
                self.queue.remove(&jobs)?;
                self.pin().await;
                Value::Null
            }
            Ask::Again { job } => {
                self.rests()?;
                self.engine().await?;
                self.queue.again(job)?;
                Value::Null
            }
            Ask::Send { jobs } => {
                self.rests()?;
                self.engine().await?;
                self.queue.send(&jobs)?;
                Value::Null
            }
            Ask::Pause { on } => {
                self.queue.pause(on);
                Value::Null
            }
            Ask::Auto { on } => {
                self.queue.set_auto(on)?;
                Value::Null
            }
            Ask::Key { file } => {
                self.queue.drive.key(&file)?;
                self.queue.tell();
                Value::Null
            }
            Ask::Connect { side } => {
                let desk = Arc::downgrade(self);
                let tell = move || {
                    if let Some(d) = desk.upgrade() {
                        d.queue.moved();
                    }
                };
                let page = self.queue.drive.connect(side, tell).await?;
                self.queue.tell();
                json!({ "open": page })
            }
            Ask::Grant(g) => {
                self.queue.drive.grant(g)?;
                self.queue.moved();
                Value::Null
            }
            Ask::Disconnect => {
                // the screen of the TV has no list to take them out of, and they would fill the card
                if self.plays {
                    self.engine().await?;
                    self.queue.clear()?;
                    self.pin().await;
                }
                self.queue.stay_all()?;
                self.queue.drive.leave()?;
                self.queue.moved();
                Value::Null
            }
            Ask::Cache => self.cache().await?,
            Ask::Clear => {
                self.rests()?;
                let e = self.engine().await?;
                ensure!(e.keeps(), crate::place::theirs(&self.home));
                // with what was asked for just now
                self.pin().await;
                e.clear().await;
                self.cache().await?
            }
            Ask::Place { dir, lose } => {
                self.shift(n, dir, lose).await?;
                self.cache().await?
            }
            Ask::Stop => {
                self.stop().await;
                Value::Null
            }
            Ask::Player { line } => {
                let to = self.player.lock().unwrap().clone().context("não há filme aberto")?;
                let _ = to.send(line);
                Value::Null
            }
            Ask::Addons => self.addons(&self.shelf(false).await?),
            Ask::Add { address } => {
                // it may take its time to answer: the others are not held up
                let shelf = self.shelf(false).await?;
                let m = shelf.web.manifest(&shelf.is_new(&address)?).await?;
                let mut s = self.shelf.lock().await;
                let s = s.as_mut().context("sem complementos")?;
                s.enter(&address, m)?;
                self.addons(s)
            }
            Ask::Remove { id } => {
                let mut s = self.shelf.lock().await;
                let s = s.as_mut().context("sem complementos")?;
                let base =
                    s.addons.iter().map(|a| &a.base).chain(s.silent.iter().map(|x| &x.0)).find(|b| self.name(b) == id);
                let base = base.context("não há esse complemento")?.clone();
                s.remove(&base)?;
                self.addons(s)
            }
            Ask::Picture { address } => self.picture(&address).await?.display().to_string().into(),
        })
    }

    /// While the films move, what needs them would wait until they are there, without a word.
    fn rests(&self) -> Result<()> {
        ensure!(!self.moving.load(Relaxed), "o cache está mudando de pasta: espere terminar");
        Ok(())
    }

    async fn cache(&self) -> Result<Value> {
        let home = self.home.clone();
        Ok(tokio::task::spawn_blocking(move || crate::place::view(&home)).await?)
    }

    /// The films go to another folder. Nothing is watched, downloaded or sent until they are there.
    async fn shift(&self, n: u64, dir: Option<PathBuf>, lose: bool) -> Result<()> {
        /// However this ends, also when the screen is gone.
        struct Over<'a>(&'a Desk, Arc<AtomicBool>);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                self.1.store(true, Relaxed);
                self.0.busy.send_replace(false);
                self.0.moving.store(false, Relaxed);
            }
        }
        let film = self.film.try_lock().ok().filter(|f| f.as_ref().is_none_or(|x| x.1.is_finished()));
        let _film = film.context("feche o filme que está aberto antes de mudar a pasta")?;
        ensure!(!self.moving.swap(true, Relaxed), "o cache já está mudando de pasta");
        let stop = Arc::new(AtomicBool::new(false));
        let _over = Over(self, stop.clone());
        self.busy.send_replace(true);
        let _hands = self.hands.write().await;
        let mut i = 0;
        let mut e = loop {
            let e = self.engine.lock().await;
            if e.as_ref().is_none_or(|e| Arc::strong_count(e) == 1) {
                break e;
            }
            drop(e);
            i += 1;
            ensure!(i < 100, "os filmes estão em uso: tente de novo daqui a pouco");
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        // never let go of in between: another window would take over the films and the downloads
        let mut lock = e.as_ref().and_then(|e| e.keep()?.lock());
        // the queue is ours again only with the films, also when the window is closed in the middle of this
        self.queue.leave();
        if let Some(old) = e.take() {
            old.stop().await;
        }
        lock = lock.or_else(|| crate::keep::alone(&self.home));
        let mut new = false;
        let (moved, lock) = match lock {
            None => (Err(anyhow::anyhow!("outra janela do Cine está aberta ou terminando um download")), None),
            Some(lock) => {
                let (home, out) = (self.home.clone(), self.out.clone());
                let mut told = std::time::Instant::now();
                let mut tell = move |done, total| {
                    if done == total || told.elapsed() > Duration::from_millis(250) {
                        told = std::time::Instant::now();
                        let _ = out.send(json!({ "n": n, "part": { "done": done, "total": total } }));
                    }
                };
                let lose = lose && crate::place::lost(&home);
                new = lose && self.queue.anew()?;
                let work = tokio::task::spawn_blocking(move || {
                    (crate::place::shift(&home, dir.as_deref(), lose, &stop, &mut tell), Some(lock))
                });
                work.await.unwrap_or_else(|e| (Err(e.into()), None))
            }
        };
        // the downloads are ours only together with the films
        if moved.is_err() && new {
            self.queue.not_anew();
        }
        let again = self.made(&mut e, lock.and_then(|l| Keep::with(l, &self.home))).await;
        self.queue.moved();
        moved?;
        again.map(drop)
    }

    /// Tells of the file the user has of it already: here, or in the Drive.
    async fn owned(&self, kind: &str, id: &str, work: &Work, tell: &impl Fn(&[(String, Stream)])) -> Result<()> {
        if work.name.is_empty() {
            return Ok(());
        }
        if let Some((file, len)) = self.queue.here(kind, id) {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            tell(&[("WinRust".into(), Stream::own(name, Own::Here { file, len }))]);
            return Ok(());
        }
        // first by the name it was sent with: a catalogue may call it something else by now
        let now = stem(&work.name, &work.year, work.part, "");
        let sent = self.queue.sent_as(kind, id).filter(|s| *s != now);
        for stem in sent.into_iter().chain([now]) {
            let side = Side::of(&stem);
            if !self.queue.drive.ready(side) {
                continue;
            }
            let found = tokio::time::timeout(Duration::from_secs(15), self.queue.drive.film(&stem)).await;
            if let Some((id, name, len)) = found.context("não respondeu")?? {
                tell(&[("Google Drive".into(), Stream::own(name.clone(), Own::Drive { side, id, name, len }))]);
                break;
            }
        }
        Ok(())
    }

    /// Writes down where the player is.
    fn follow(&self, who: Option<u64>, show: Show, like: Like) -> crate::words::At {
        let (people, out) = (self.people.clone(), self.out.clone());
        Arc::new(move |pos, len| {
            if people.at(who, &show, &like, pos, len).unwrap_or(false) {
                let _ = out.send(json!({ "own": true }));
            }
        })
    }

    /// Of an answer that is still coming.
    fn part(&self, n: u64, v: Value) {
        let _ = self.out.send(json!({ "n": n, "part": v }));
    }

    /// What is remembered of the addons is made sure of, and those that were silent get another chance. The screen is
    /// told when that changes what there is.
    async fn freshen(&self) {
        let mut done = std::collections::HashSet::new();
        for wait in [0, 10, 40, 120, 600] {
            tokio::time::sleep(Duration::from_secs(wait)).await;
            let Ok(s) = self.shelf(false).await else { return };
            let mut asked = JoinSet::new();
            for b in s.all().into_iter().filter(|b| !done.contains(b)) {
                let web = s.web.clone();
                asked.spawn(async move { (web.manifest(&b).await, b) });
            }
            let mut all = true;
            while let Some(r) = asked.join_next().await {
                let Ok((said, b)) = r else { continue };
                all &= said.is_ok();
                if said.is_ok() {
                    done.insert(b.clone());
                }
                if self.shelf.lock().await.as_mut().is_some_and(|s| s.renew(&b, said)) {
                    let _ = self.out.send(json!({ "shelf": true }));
                }
            }
            if all {
                return;
            }
        }
    }

    fn name(&self, base: &str) -> String {
        format!("{:016x}", self.names.hash_one(base))
    }

    fn list(&self, a: &crate::addon::Addon, c: &crate::addon::Catalog) -> String {
        self.name(&format!("{}\n{}\n{}", a.base, c.kind, c.id))
    }

    /// Those that answered, then those that did not.
    fn addons(&self, s: &Shelf) -> Value {
        let good = s.addons.iter().map(|a| {
            json!({ "id": self.name(&a.base), "name": a.manifest.name, "about": a.manifest.description, "ok": true, "ill": s.ill(&a.base), "streams": a.offers("stream"), "subs": a.offers("subtitles") })
        });
        // only the name of the site: the rest may be a key
        let site = |b: &str| url::Url::parse(b).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
        let bad =
            s.silent.iter().map(|(b, why)| json!({ "id": self.name(b), "name": site(b), "about": why, "ok": false }));
        good.chain(bad).collect()
    }

    /// Where the picture lies on this disk.
    async fn picture(&self, address: &str) -> Result<PathBuf> {
        use std::hash::{Hash, Hasher};
        let mut h = std::hash::DefaultHasher::new();
        address.hash(&mut h);
        let dir = self.home.join("capas");
        let file = dir.join(format!("{:016x}", h.finish()));
        if file.is_file() {
            return Ok(file);
        }
        let _turn = self.pictures.acquire().await?;
        let web = self.shelf(false).await?.web;
        let all = web.picture(address).await?;
        std::fs::create_dir_all(&dir)?;
        // whole or not at all
        let new = dir.join(format!("{}.new", crate::serve::token()));
        std::fs::write(&new, all)?;
        std::fs::rename(new, &file)?;
        Ok(file)
    }

    fn tell(&self, state: &str, title: &str, more: Value) {
        let mut v = json!({ "state": state, "title": title });
        if let (Value::Object(v), Value::Object(more)) = (&mut v, more) {
            v.extend(more);
        }
        let _ = self.out.send(json!({ "film": v }));
    }

    async fn stop(&self) {
        Self::end(&mut *self.film.lock().await).await;
    }

    async fn end(f: &mut Option<Showing>) {
        if let Some((stop, done)) = f.take() {
            let _ = stop.send(());
            let _ = done.await;
        }
    }

    async fn show(self: &Arc<Self>, play: Play, title: String, words: Words, job: Option<Job>) {
        // held until the new one stands there: two asked for at once would otherwise clean up beside each other
        let mut f = self.film.lock().await;
        Self::end(&mut f).await;
        self.busy.send_replace(true);
        let (stop, stopped) = oneshot::channel();
        let desk = self.clone();
        let done = tokio::spawn(async move {
            let r = tokio::select! {
                r = desk.film(&play, &title, words, job) => r,
                // also when the desk itself is gone
                _ = stopped => Ok(()),
            };
            *desk.playing.lock().unwrap() = false;
            *desk.player.lock().unwrap() = None;
            let engine = desk.engine.lock().await.clone();
            if let Some(e) = engine {
                e.leave(Who::Watch).await;
            }
            desk.busy.send_replace(false);
            match r {
                Ok(()) => desk.tell("ended", &title, Value::Null),
                Err(e) => desk.tell("failed", &title, json!({ "error": format!("{e:#}") })),
            }
        });
        *f = Some((stop, done));
    }

    async fn play(&self, address: &str, title: &str, words: Words) -> Result<()> {
        if self.plays { self.here(address, title, words).await } else { player(address, Some(words)).await }
    }

    /// The screen plays it until it says `stop`. What our own player would hear and say goes over the same line, each
    /// under `player`.
    async fn here(&self, address: &str, title: &str, words: Words) -> Result<()> {
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(theirs);
        let (heard, mut say) = tokio::io::split(ours);
        let mut heard = tokio::io::BufReader::new(heard).lines();
        let (send, mut asked) = mpsc::unbounded_channel::<Value>();
        *self.player.lock().unwrap() = Some(send);
        let _ = self.out.send(json!({ "open": { "address": address, "title": title, "from": words.from } }));
        let hear = async {
            while let Ok(Some(l)) = heard.next_line().await {
                let v = serde_json::from_str::<Value>(&l).unwrap_or_default();
                let _ = self.out.send(json!({ "player": v }));
            }
        };
        let tell = async {
            while let Some(v) = asked.recv().await {
                if say.write_all(format!("{v}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        };
        tokio::join!(words.talk(to, from), hear, tell);
        std::future::pending().await
    }

    async fn film(&self, play: &Play, title: &str, mut words: Words, mut job: Option<Job>) -> Result<()> {
        let w: &Wish = match play {
            Play::Torrent(w) => w,
            Play::Address(a) => {
                *self.playing.lock().unwrap() = true;
                self.tell("playing", title, Value::Null);
                return self.play(a, title, words).await;
            }
            Play::Outside(_) => bail!("este abre no navegador"),
            Play::Own(own) => {
                let (from, name, len) = match own.clone() {
                    Own::Here { file, len } => {
                        ensure!(file.is_file(), "o arquivo já foi para o Google Drive: abra o título de novo");
                        let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                        (crate::serve::From::File(file), name, len)
                    }
                    Own::Drive { side, id, name, len } => {
                        (crate::serve::From::Drive(self.queue.drive.clone(), side, id), name, len)
                    }
                };
                words.name = name.clone();
                let server = Server::of(from, name, len).await?;
                *self.playing.lock().unwrap() = true;
                self.tell("playing", title, Value::Null);
                return self.play(&server.address, title, words).await;
            }
        };
        self.tell("searching", title, Value::Null);
        // kept to the end: an engine that is in use is not changed for another
        let e = self.engine().await?;
        let film = Arc::new(e.open(w, Who::Watch).await?);
        words.name = film.name.clone();
        words.film = Some(film.clone());
        let server = Server::new(film.clone()).await?;
        *self.playing.lock().unwrap() = true;
        let watch = async {
            loop {
                let (done, all) = film.there();
                let speed = film.stats().live.map(|l| l.download_speed.mbps).unwrap_or_default();
                self.tell("playing", title, json!({ "done": done, "total": film.len, "speed": speed }));
                self.busy.send_replace(!all);
                // seen to be whole: the library gets it too, when it is to get all there is
                let goes = |j: &mut Job| self.queue.auto() && self.queue.drive.needs(Side::of(&j.stem)).is_ok();
                if all && let Some(j) = job.take_if(goes) {
                    let _ = self.queue.add(vec![j]);
                    self.pin().await;
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            r = self.play(&server.address, title, words) => r,
            _ = watch => Ok(()),
        }
    }
}

/// An answer nobody could give is an error; one that only some could not give is an answer.
fn found((all, bad): crate::shelf::Found<Hit>, s: &Shelf) -> Result<Value> {
    if all.is_empty() && (!bad.is_empty() || !s.silent.is_empty()) {
        bail!("{}", bad.first().or(s.silent.first().map(|x| &x.1)).cloned().unwrap_or_default());
    }
    Ok(all.iter().map(hit).collect())
}

/// Posters nobody has looked at for a month.
fn old_pictures(dir: &Path) {
    let old = SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < old) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

/// Our own player, which lies next to this program once installed; it ends with us.
/// It remembers where a film was left by its kind and id, as the address is another one each time.
pub async fn player(address: &str, words: Option<Words>) -> Result<()> {
    let exe = match std::env::var_os("CINE_PLAYER") {
        Some(p) => p.into(),
        None => std::env::current_exe()?.with_file_name("winrust-cine.exe"),
    };
    let mut c = tokio::process::Command::new(exe);
    // the address may carry the user's key: a command line can be read by anyone who lists the processes
    let line = || if words.is_some() { Stdio::piped() } else { Stdio::null() };
    c.args(["player", "-"])
        .env("CINE_ADDRESS", address)
        .env("CINE_TITLE", words.as_ref().map_or(String::new(), known_as))
        .stdin(line())
        .stdout(line())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut c = c.spawn().context("o Player não abriu")?;
    let ends = c.stdin.take().zip(c.stdout.take());
    let talk = async {
        if let (Some(w), Some((to, from))) = (words, ends) {
            w.talk(to, from).await;
        }
    };
    tokio::pin!(talk);
    tokio::select! {
        r = c.wait() => {
            // the last it said is where it was left
            let _ = tokio::time::timeout(Duration::from_secs(1), &mut talk).await;
            r?;
        }
        _ = &mut talk => drop(c.wait().await?),
    }
    Ok(())
}

/// By what the player keeps the place.
fn known_as(w: &Words) -> String {
    let who = w.who.map(|n| format!("@{n}")).unwrap_or_default();
    format!("cine:{}:{}{who}", w.kind, w.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf, split},
        net::TcpListener,
    };

    /// An addon on this computer that knows one film.
    async fn addon() -> String {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = vec![0; 4096];
                let n = s.read(&mut b).await.unwrap_or(0);
                let ask = String::from_utf8_lossy(&b[..n]).into_owned();
                let what = ask.split(' ').nth(1).unwrap_or_default();
                // one that takes its time, but for telling what it is
                let slow = what.starts_with("/lento/");
                if slow && !what.ends_with("manifest.json") {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        drop(s);
                    });
                    continue;
                }
                let what = &what.replacen("/lento/", "/k/", 1);
                let film = r#"{"id":"tt1","type":"movie","name":"Um","releaseInfo":2010}"#;
                let r = match what.as_str() {
                    "/k/manifest.json" => {
                        r#"{"id":"a","name":"Prova","types":["movie"],"resources":["catalog","meta","stream"],
                        "catalogs":[{"type":"movie","id":"top","extra":[{"name":"search"}]}]}"#
                            .replace('\n', "")
                    }
                    "/cru/manifest.json" => {
                        r#"{"id":"c","name":"Cru","behaviorHints":{"configurationRequired":true}}"#.into()
                    }
                    w if w.starts_with("/k/catalog/movie/top") => format!(r#"{{"metas":[{film}]}}"#),
                    "/k/meta/movie/tt1.json" => format!(r#"{{"meta":{film}}}"#),
                    "/k/stream/movie/tt1.json" => {
                        r#"{"streams":[{"name":"Loja","externalUrl":"https://loja/x"},{"url":"file:///c"}]}"#.into()
                    }
                    "/k/stream/movie/tt3.json" => {
                        r#"{"streams":[{"name":"Um","url":"https://x.y/chave/um.mp4"}]}"#.into()
                    }
                    _ => String::new(),
                };
                let code = if r.is_empty() { "404 Not Found" } else { "200 OK" };
                let out = format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{r}", r.len());
                let _ = s.write_all(out.as_bytes()).await;
            }
        });
        at
    }

    struct Screen(Lines<BufReader<ReadHalf<DuplexStream>>>, WriteHalf<DuplexStream>, u64);

    impl Screen {
        async fn say(&mut self, mut v: Value) {
            self.2 += 1;
            v["n"] = self.2.into();
            self.1.write_all(format!("nada\n{v}\n").as_bytes()).await.unwrap();
        }

        async fn until(&mut self, is: impl Fn(&Value) -> bool) -> Value {
            let look = async {
                loop {
                    let r = serde_json::from_str(&self.0.next_line().await.unwrap().unwrap()).unwrap();
                    if is(&r) {
                        return r;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(20), look).await.expect("it was never said")
        }

        async fn ask(&mut self, v: Value) -> Value {
            self.say(v).await;
            loop {
                let r: Value = serde_json::from_str(&self.0.next_line().await.unwrap().unwrap()).unwrap();
                // the state of the downloads and of the film comes unasked, and the answers to `say` are nobody's
                if r["n"] == self.2 && r["part"].is_null() {
                    return r;
                }
            }
        }
    }

    #[tokio::test]
    async fn a_screen_is_answered() {
        let home = std::env::temp_dir().join(format!("cine-desk-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("complementos.txt"), "").unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (from, to) = split(theirs);
        let desk = tokio::spawn(run(home.clone(), true, BufReader::new(from), to));
        let (from, to) = split(ours);
        let mut s = Screen(BufReader::new(from).lines(), to, 0);

        assert_eq!(s.ask(json!({"do":"lists"})).await["ok"], json!([]));
        assert!(s.ask(json!({"do":"add","address":"http://x.y/manifest.json"})).await["error"].is_string());
        let at = addon().await;
        let all = s.ask(json!({"do":"add","address":format!("{at}/k/manifest.json")})).await;
        assert_eq!((&all["ok"][0]["name"], &all["ok"][0]["streams"]), (&json!("Prova"), &json!(true)));
        assert!(!all.to_string().contains("/k"), "the address is not told");

        let raw = s.ask(json!({"do":"add","address":format!("{at}/cru/manifest.json")})).await;
        assert!(raw["error"].as_str().unwrap().contains("configurado"), "{raw}");

        let lists = s.ask(json!({"do":"lists"})).await;
        assert_eq!((&lists["ok"][0]["kind"], &lists["ok"][0]["must"]), (&json!("movie"), &json!(false)));
        let of = lists["ok"][0]["id"].clone();
        // this one has no pages: nothing comes after the first
        assert_eq!(s.ask(json!({"do":"browse","list":of,"genre":"","skip":1})).await["ok"], json!([]));
        assert!(s.ask(json!({"do":"browse","list":"x","genre":"","skip":0})).await["error"].is_string());
        for ask in [json!({"do":"browse","list":of,"genre":"","skip":0}), json!({"do":"search","text":"u m"})] {
            assert_eq!(s.ask(ask).await["ok"][0]["name"], "Um");
        }
        assert_eq!(s.ask(json!({"do":"meta","kind":"movie","id":"tt1"})).await["ok"]["year"], "2010");
        assert!(s.ask(json!({"do":"meta","kind":"movie","id":"tt2"})).await["error"].is_string());
        let list = s.ask(json!({"do":"streams","kind":"movie","id":"tt1"})).await;
        assert_eq!(
            list["ok"]["list"],
            json!([{"addon":"Prova","name":"Loja","about":"","how":"outside","last":false,"held":null}])
        );
        let of = list["n"].clone();
        let open = s.ask(json!({"do":"play","of":of,"at":0,"title":"Um"})).await;
        assert_eq!(open["ok"]["open"], "https://loja/x");
        assert!(s.ask(json!({"do":"play","of":of,"at":7,"title":"Um"})).await["error"].is_string());
        assert!(s.ask(json!({"do":"play","of":1,"at":0,"title":"Um"})).await["error"].is_string());
        for bad in [format!("{at}/k/x.png"), "file:///c:/x.png".into(), "https://192.168.0.1/x.png".into()] {
            assert!(s.ask(json!({"do":"picture","address":bad})).await["error"].is_string());
        }
        assert_eq!(s.ask(json!({"do":"stop"})).await["ok"], Value::Null);

        // a film in a screen that plays by itself
        assert!(s.ask(json!({"do":"player","line":{"want":0}})).await["error"].is_string(), "none is open");
        let of = s.ask(json!({"do":"streams","kind":"movie","id":"tt3"})).await["n"].clone();
        let card = json!({"kind":"movie","id":"tt3","name":"Um"});
        s.say(json!({"do":"play","of":of,"at":0,"title":"Um","show":{"card":card}})).await;
        let open = s.until(|r| !r["open"].is_null()).await;
        assert_eq!(open["open"], json!({"address":"https://x.y/chave/um.mp4","title":"Um","from":0}));
        s.until(|r| r["player"]["all"] == true).await;
        s.say(json!({"do":"player","line":{"at":700,"of":3000}})).await;
        s.until(|r| r["own"] == true).await;
        s.say(json!({"do":"player","line":{"want":9}})).await;
        assert!(s.until(|r| r["player"]["id"] == 9).await["player"]["error"].is_string(), "there is no such subtitle");
        s.say(json!({"do":"stop"})).await;
        s.until(|r| r["film"]["state"] == "ended").await;
        assert_eq!(s.ask(json!({"do":"own"})).await["ok"]["begun"][0]["pos"], 700);
        let list = s.ask(json!({"do":"streams","kind":"movie","id":"tt3"})).await;
        assert_eq!(list["ok"]["list"][0]["last"], true, "the one it was seen from");
        s.say(json!({"do":"play","of":list["n"],"at":0,"title":"Um","show":{"card":card}})).await;
        assert_eq!(s.until(|r| !r["open"].is_null()).await["open"]["from"], 700);
        s.ask(json!({"do":"stop"})).await;
        // somebody else
        assert_eq!(s.ask(json!({"do":"join","name":"Ana"})).await["ok"]["now"], 1);
        assert_eq!(s.ask(json!({"do":"sit","who":2})).await["ok"]["now"], 2);
        assert_eq!(s.ask(json!({"do":"past","kind":"movie","id":"tt3"})).await["ok"]["pos"], 0);
        assert_eq!(s.ask(json!({"do":"want","card":card,"on":true})).await["ok"]["mine"][0]["id"], "tt3");
        assert_eq!(s.ask(json!({"do":"part","who":2})).await["ok"]["now"], 1);
        assert_eq!(s.ask(json!({"do":"remove","id":all["ok"][0]["id"]})).await["ok"], json!([]));
        assert!(s.ask(json!({"do":"remove","id":all["ok"][0]["id"]})).await["error"].is_string());

        drop(s);
        desk.await.unwrap().unwrap();
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test]
    async fn a_slow_addon_does_not_hold_up_the_others() {
        let home = std::env::temp_dir().join(format!("cine-slow-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        let at = addon().await;
        std::fs::write(home.join("complementos.txt"), format!("{at}/lento\n{at}/k\nhttp://127.0.0.1:1\n")).unwrap();
        let open = async || {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let (from, to) = split(theirs);
            let desk = tokio::spawn(run(home.clone(), true, BufReader::new(from), to));
            let (from, to) = split(ours);
            (Screen(BufReader::new(from).lines(), to, 0), desk)
        };
        let (mut s, desk) = open().await;
        let began = std::time::Instant::now();
        s.say(json!({"do":"search","text":"um"})).await;
        let some = s.until(|r| r["n"] == 1).await;
        assert_eq!((&some["part"][0]["name"], &some["part"][0]["fit"]), (&json!("Um"), &json!(0)));
        // a newer one ends it
        s.say(json!({"do":"search","text":"u"})).await;
        assert_eq!(s.until(|r| r["n"] == 1).await["ok"], Value::Null);
        s.until(|r| r["n"] == 2 && r["part"][0]["fit"] == 2).await;
        s.say(json!({"do":"streams","kind":"movie","id":"tt1"})).await;
        assert_eq!(s.until(|r| r["n"] == 3).await["part"]["list"][0]["name"], "Loja");
        // what is there can be opened already
        let open_it = s.ask(json!({"do":"play","of":3,"at":0,"title":"Um"})).await;
        assert_eq!(open_it["ok"]["open"], "https://loja/x");
        assert_eq!(s.ask(json!({"do":"meta","kind":"movie","id":"tt1"})).await["ok"]["name"], "Um");
        assert!(began.elapsed() < Duration::from_secs(8), "{:?}", began.elapsed());
        let all = s.ask(json!({"do":"addons"})).await["ok"].clone();
        assert_eq!(all.as_array().unwrap().iter().map(|a| a["ok"] == true).collect::<Vec<_>>(), [true, true, false]);
        drop(s);
        desk.await.unwrap().unwrap();

        // what was heard once is known at once, also when nobody answers any more
        let known = std::fs::read_to_string(home.join("complementos.json")).unwrap();
        std::fs::write(home.join("complementos.json"), known.replace(&at, "http://127.0.0.1:2")).unwrap();
        std::fs::write(home.join("complementos.txt"), "http://127.0.0.1:2/k\n").unwrap();
        let (mut s, desk) = open().await;
        assert_eq!(s.ask(json!({"do":"lists"})).await["ok"].as_array().unwrap().len(), 1);
        assert!(s.ask(json!({"do":"search","text":"um"})).await["error"].is_string());
        assert!(s.ask(json!({"do":"addons"})).await["ok"][0]["ill"].is_string());
        drop(s);
        desk.await.unwrap().unwrap();
        std::fs::remove_dir_all(home).unwrap();
    }
}
