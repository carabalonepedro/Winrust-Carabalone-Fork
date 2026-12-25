//! What a screen asks for and is told, one JSON object per line each way. The screen on Windows and the one on the TV
//! both speak it; neither ever sees an address that carries the user's key.
use crate::{
    addon::{Meta, Play, Stream},
    keep::Keep,
    serve::Server,
    shelf::Shelf,
    torrent::{Engine, Wish},
    words::{self, Words},
};
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    hash::{BuildHasher, RandomState},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex as Now},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt},
    sync::{Mutex, Semaphore, mpsc, oneshot},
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
    Streams {
        kind: String,
        id: String,
    },
    /// `at`: the place in the answer to the `Streams` with the number `of`.
    Play {
        of: u64,
        at: usize,
        title: String,
    },
    Stop,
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

type Showing = (oneshot::Sender<()>, JoinHandle<()>);

/// The newest answer to `Streams`: its number, what was asked and what there is.
#[derive(Default)]
struct Told {
    n: u64,
    kind: String,
    id: String,
    all: Vec<Stream>,
}

struct Desk {
    home: PathBuf,
    shelf: Mutex<Option<Shelf>>,
    streams: Now<Told>,
    /// One film at a time.
    film: Mutex<Option<Showing>>,
    playing: Now<bool>,
    engine: Mutex<Option<Engine>>,
    pictures: Semaphore,
    /// Makes names for the addons out of their addresses, which are not told.
    names: RandomState,
    out: mpsc::UnboundedSender<Value>,
}

/// Until the screen hangs up; a film that is being watched then still runs to its end.
pub async fn run(home: PathBuf, input: impl AsyncBufRead + Unpin, mut to: impl AsyncWrite + Unpin) -> Result<()> {
    let (out, mut said) = mpsc::unbounded_channel::<Value>();
    // also when no film is watched this time; not while another window of ours has them
    if let Some(k) = Keep::open(&home) {
        k.old().iter().for_each(|h| k.forget(h));
    }
    let desk = Arc::new(Desk {
        home,
        shelf: Mutex::default(),
        streams: Now::default(),
        film: Mutex::default(),
        playing: Now::default(),
        engine: Mutex::default(),
        pictures: Semaphore::new(16),
        names: RandomState::new(),
        out,
    });
    old_pictures(&desk.home.join("capas"));
    words::sweep(&desk.home.join("legendas"));
    let mut asked = JoinSet::new();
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
    asked.shutdown().await;
    let showing = desk.film.lock().await.take();
    if let Some((stop, done)) = showing {
        if !*desk.playing.lock().unwrap() {
            let _ = stop.send(());
            let _ = done.await;
        } else {
            let _ = done.await;
            drop(stop);
        }
    }
    if let Some(e) = desk.engine.lock().await.take() {
        e.stop().await;
    }
    Ok(())
}

fn short(m: &Meta) -> Value {
    json!({ "id": m.id, "kind": m.kind, "name": m.name, "year": m.year, "rating": m.rating, "poster": m.poster })
}

impl Desk {
    /// The addons are asked for their manifests once, at the first need of them.
    async fn shelf(&self, again: bool) -> Result<Shelf> {
        let mut s = self.shelf.lock().await;
        if s.as_ref().is_none_or(|s| again && !s.silent.is_empty()) {
            *s = Some(Shelf::open(self.home.join("complementos.txt")).await?);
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
                let s = self.shelf(false).await?;
                found(s.search(&text).await, &s)?
            }
            Ask::Meta { kind, id } => {
                let m = self.shelf(false).await?.meta(&kind, &id).await?;
                let mut v = short(&m);
                let parts: Vec<_> = m.videos.iter().map(|v| json!([v.id, v.season, v.episode, v.name])).collect();
                v["background"] = m.background.into();
                v["about"] = m.description.into();
                v["runtime"] = m.runtime.into();
                v["genres"] = m.genres.iter().map(|g| g.chars().take(40).collect::<String>()).collect();
                v["parts"] = parts.into();
                v
            }
            Ask::Streams { kind, id } => {
                let (all, bad) = self.shelf(false).await?.streams(&kind, &id).await;
                let list = all.iter().map(|(addon, s)| {
                    let how = match s.play() {
                        Some(Play::Torrent(_)) => "torrent",
                        Some(Play::Address(_)) => "address",
                        _ => "outside",
                    };
                    json!({ "addon": addon, "name": s.name, "about": s.about(), "how": how })
                });
                let v = json!({ "list": list.collect::<Vec<_>>(), "bad": bad });
                // a slow answer to an earlier question does not take the place of the newest
                let mut kept = self.streams.lock().unwrap();
                if n > kept.n {
                    *kept = Told { n, kind, id, all: all.into_iter().map(|x| x.1).collect() };
                }
                drop(kept);
                v
            }
            Ask::Play { of, at, title } => {
                let of = {
                    let s = self.streams.lock().unwrap();
                    let stream = s.all.get(at).filter(|_| s.n == of);
                    stream.and_then(|x| Some((x.play()?, x.clone(), s.kind.clone(), s.id.clone())))
                };
                let (play, stream, kind, id) = of.context("esta lista já mudou")?;
                match play {
                    Play::Outside(a) => json!({ "open": a }),
                    play => {
                        let words = Words {
                            shelf: self.shelf(false).await?,
                            kind,
                            id,
                            name: stream.file_name().into(),
                            own: stream.subtitles,
                            film: None,
                            dir: self.home.join("legendas"),
                        };
                        self.show(play, title, words).await;
                        Value::Null
                    }
                }
            }
            Ask::Stop => {
                self.stop().await;
                Value::Null
            }
            Ask::Addons => self.addons(&self.shelf(false).await?),
            Ask::Add { address } => {
                self.shelf(false).await?;
                let mut s = self.shelf.lock().await;
                let s = s.as_mut().context("sem complementos")?;
                s.add(&address).await?;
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

    fn name(&self, base: &str) -> String {
        format!("{:016x}", self.names.hash_one(base))
    }

    fn list(&self, a: &crate::addon::Addon, c: &crate::addon::Catalog) -> String {
        self.name(&format!("{}\n{}\n{}", a.base, c.kind, c.id))
    }

    /// Those that answered, then those that did not.
    fn addons(&self, s: &Shelf) -> Value {
        let good = s.addons.iter().map(|a| {
            json!({ "id": self.name(&a.base), "name": a.manifest.name, "about": a.manifest.description, "ok": true, "streams": a.offers("stream"), "subs": a.offers("subtitles") })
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

    async fn show(self: &Arc<Self>, play: Play, title: String, words: Words) {
        // held until the new one stands there: two asked for at once would otherwise clean up beside each other
        let mut f = self.film.lock().await;
        Self::end(&mut f).await;
        let (stop, stopped) = oneshot::channel();
        let desk = self.clone();
        let done = tokio::spawn(async move {
            let r = tokio::select! {
                r = desk.film(&play, &title, words) => r,
                // also when the desk itself is gone
                _ = stopped => Ok(()),
            };
            *desk.playing.lock().unwrap() = false;
            if let Some(e) = &*desk.engine.lock().await {
                e.clear().await;
            }
            match r {
                Ok(()) => desk.tell("ended", &title, Value::Null),
                Err(e) => desk.tell("failed", &title, json!({ "error": format!("{e:#}") })),
            }
        });
        *f = Some((stop, done));
    }

    async fn film(&self, play: &Play, title: &str, mut words: Words) -> Result<()> {
        let w: &Wish = match play {
            Play::Torrent(w) => w,
            Play::Address(a) => {
                *self.playing.lock().unwrap() = true;
                self.tell("playing", title, Value::Null);
                return player(a, Some(words)).await;
            }
            Play::Outside(_) => bail!("este abre no navegador"),
        };
        self.tell("searching", title, Value::Null);
        let film = {
            let mut e = self.engine.lock().await;
            // the window that had the films may be gone by now
            let keep = if e.as_ref().is_some_and(|e| e.keeps()) { None } else { Keep::open(&self.home) };
            if keep.is_some()
                && let Some(e) = e.take()
            {
                e.stop().await;
            }
            if e.is_none() {
                *e = Some(Engine::new(&self.home, keep).await?);
            }
            Arc::new(e.as_ref().context("sem motor")?.open(w).await?)
        };
        words.name = film.name.clone();
        words.film = Some(film.clone());
        let server = Server::new(film.clone()).await?;
        *self.playing.lock().unwrap() = true;
        let watch = async {
            loop {
                let s = film.stats();
                let speed = s.live.map(|l| l.download_speed.mbps).unwrap_or_default();
                self.tell(
                    "playing",
                    title,
                    json!({ "done": s.progress_bytes, "total": s.total_bytes, "speed": speed }),
                );
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        };
        tokio::select! {
            r = player(&server.address, Some(words)) => r,
            _ = watch => Ok(()),
        }
    }
}

/// An answer nobody could give is an error; one that only some could not give is an answer.
fn found((all, bad): crate::shelf::Found<Meta>, s: &Shelf) -> Result<Value> {
    if all.is_empty() && (!bad.is_empty() || !s.silent.is_empty()) {
        bail!("{}", bad.first().or(s.silent.first().map(|x| &x.1)).cloned().unwrap_or_default());
    }
    Ok(all.iter().map(short).collect())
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
        None => std::env::current_exe()?.with_file_name("wintools.exe"),
    };
    let mut c = tokio::process::Command::new(exe);
    // the address may carry the user's key: a command line can be read by anyone who lists the processes
    let line = || if words.is_some() { Stdio::piped() } else { Stdio::null() };
    c.args(["player", "-"])
        .env("CINE_ADDRESS", address)
        .env("CINE_TITLE", words.as_ref().map_or(String::new(), |w| format!("cine:{}:{}", w.kind, w.id)))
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
        std::future::pending::<()>().await
    };
    tokio::select! {
        r = c.wait() => r.map(drop)?,
        _ = talk => {}
    }
    Ok(())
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
                let film = r#"{"id":"tt1","type":"movie","name":"Um","releaseInfo":2010}"#;
                let r = match what {
                    "/k/manifest.json" => {
                        r#"{"id":"a","name":"Prova","types":["movie"],"resources":["catalog","meta","stream"],
                        "catalogs":[{"type":"movie","id":"top","extra":[{"name":"search"}]}]}"#
                            .replace('\n', "")
                    }
                    w if w.starts_with("/k/catalog/movie/top") => format!(r#"{{"metas":[{film}]}}"#),
                    "/k/meta/movie/tt1.json" => format!(r#"{{"meta":{film}}}"#),
                    "/k/stream/movie/tt1.json" => {
                        r#"{"streams":[{"name":"Loja","externalUrl":"https://loja/x"},{"url":"file:///c"}]}"#.into()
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
        async fn ask(&mut self, mut v: Value) -> Value {
            self.2 += 1;
            v["n"] = self.2.into();
            self.1.write_all(format!("nada\n{v}\n").as_bytes()).await.unwrap();
            let r: Value = serde_json::from_str(&self.0.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(r["n"], self.2);
            r
        }
    }

    #[tokio::test]
    async fn a_screen_is_answered() {
        let home = std::env::temp_dir().join(format!("cine-desk-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("complementos.txt"), "").unwrap();
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (from, to) = split(theirs);
        let desk = tokio::spawn(run(home.clone(), BufReader::new(from), to));
        let (from, to) = split(ours);
        let mut s = Screen(BufReader::new(from).lines(), to, 0);

        assert_eq!(s.ask(json!({"do":"lists"})).await["ok"], json!([]));
        assert!(s.ask(json!({"do":"add","address":"http://x.y/manifest.json"})).await["error"].is_string());
        let at = addon().await;
        let all = s.ask(json!({"do":"add","address":format!("{at}/k/manifest.json")})).await;
        assert_eq!((&all["ok"][0]["name"], &all["ok"][0]["streams"]), (&json!("Prova"), &json!(true)));
        assert!(!all.to_string().contains("/k"), "the address is not told");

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
        assert_eq!(list["ok"]["list"], json!([{"addon":"Prova","name":"Loja","about":"","how":"outside"}]));
        let of = list["n"].clone();
        let open = s.ask(json!({"do":"play","of":of,"at":0,"title":"Um"})).await;
        assert_eq!(open["ok"]["open"], "https://loja/x");
        assert!(s.ask(json!({"do":"play","of":of,"at":7,"title":"Um"})).await["error"].is_string());
        assert!(s.ask(json!({"do":"play","of":1,"at":0,"title":"Um"})).await["error"].is_string());
        for bad in [format!("{at}/k/x.png"), "file:///c:/x.png".into(), "https://192.168.0.1/x.png".into()] {
            assert!(s.ask(json!({"do":"picture","address":bad})).await["error"].is_string());
        }
        assert_eq!(s.ask(json!({"do":"stop"})).await["ok"], Value::Null);
        assert_eq!(s.ask(json!({"do":"remove","id":all["ok"][0]["id"]})).await["ok"], json!([]));
        assert!(s.ask(json!({"do":"remove","id":all["ok"][0]["id"]})).await["error"].is_string());

        drop(s);
        desk.await.unwrap().unwrap();
        std::fs::remove_dir_all(home).unwrap();
    }
}
