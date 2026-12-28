//! Downloads what is in the queue, one after another, whenever no film needs the line for itself.
use crate::{
    addon::Play,
    desk::Desk,
    keep::{Full, Keep},
    queue::{Job, Like, put},
    told::Size,
    torrent::{Dead, Engine, Film, NOBODY, Who, Wish},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

const TICK: Duration = Duration::from_secs(1);
/// Nobody sends anything: the next one has its turn.
const STILL: Duration = Duration::from_secs(5 * 60);
/// Nothing at all came yet: the source is dead.
const QUIET: Duration = Duration::from_secs(2 * 60);
/// So it is after this long also with a part of it here.
const LOST: Duration = Duration::from_secs(15 * 60);
/// A turn that took this long: the computer slept, and no source is to blame for that.
const SLEPT: Duration = Duration::from_secs(15);

/// Whether a torrent is given up: `still` is how long nothing new was whole, `silent` how long nobody has sent anything.
/// A large piece from slow people takes its time.
fn is_lost(done: u64, still: Duration, silent: Duration) -> bool {
    silent >= QUIET && (done == 0 || still >= LOST) || still >= LOST * 4
}

/// As much as a film may need whose size is not known yet.
const LARGE: u64 = 8 << 30;

enum End {
    Done(Vec<String>),
    /// All of the torrent's that is wanted.
    Whole(Film),
    /// Nobody shares it now.
    Later,
    /// This source is no good (None: it was not even found), and that one takes its place.
    Other(Option<Like>, Like, Option<Wish>),
    /// None of so many was any good.
    Over(String),
    /// Nobody can be reached at all.
    Offline(String),
}

/// The one that is in our language, and else the first.
fn best(texts: &[(usize, String)]) -> Option<&(usize, String)> {
    let ours = |n: &str| {
        let n = n.to_lowercase();
        n.split(|c: char| !c.is_alphanumeric())
            .any(|w| matches!(w, "pt" | "ptbr" | "pob" | "por" | "br" | "portuguese"))
    };
    texts.iter().find(|t| ours(&t.1)).or(texts.first())
}

/// Where the addon is that offers it. Addons name themselves: of two with the same name neither is believed.
fn maker<'a>(mut all: impl Iterator<Item = (&'a str, &'a str)>, is: impl Fn(&str) -> bool) -> Option<&'a str> {
    let one = all.find(|a| is(a.0))?.1;
    all.all(|a| !is(a.0)).then_some(one)
}

fn ending(name: &str) -> Option<String> {
    let e = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    (e.len() <= 4 && e.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(e)
}

/// The film, and one of its subtitles, under the names of the library.
fn settle(film: &Film, stem: &str, ready: &Path) -> Result<Vec<String>> {
    let mut all = vec![];
    for (i, name) in std::iter::once(&(film.file, film.name.clone())).chain(best(&film.texts)) {
        let to = format!("{stem}.{}", ending(name).context("um arquivo sem tipo")?);
        put(&film.path(*i).context("o arquivo sumiu")?, ready, &to)?;
        all.push(to);
    }
    Ok(all)
}

impl Desk {
    /// The engine, made at the first need of it; it has the films unless another program does.
    pub(crate) async fn engine(&self) -> Result<Arc<Engine>> {
        let mut e = self.engine.lock().await;
        // the window that had the films may be gone by now
        let keep = if e.as_ref().is_some_and(|e| e.keeps()) { None } else { Keep::open(&self.home) };
        self.made(&mut e, keep).await
    }

    pub(crate) async fn made(&self, e: &mut Option<Arc<Engine>>, keep: Option<Keep>) -> Result<Arc<Engine>> {
        // clones are only made under the lock: one more, and a film is watched with it. Another time, then
        if let Some(e) = e.as_ref().filter(|e| Arc::strong_count(e) > 1) {
            return Ok(e.clone());
        }
        if keep.is_some()
            && let Some(e) = e.take()
        {
            e.stop().await;
        }
        if e.is_none() {
            let ours = keep.is_some();
            let new = Engine::new(&self.home, keep).await?;
            // the queue is only ours along with the films: without them another window has both
            if ours && let Err(why) = self.queue.own() {
                new.stop().await;
                return Err(why);
            }
            *e = Some(Arc::new(new));
        }
        e.clone().context("sem motor")
    }

    /// At the start films past their days go, and the downloads go on. While another one of us has them they are asked for
    /// again and again: one without a window hands them over, and one with a window may be closed later. Never ends.
    pub(crate) async fn settle_in(&self) {
        let (mut swept, mut i) = (false, 0u32);
        loop {
            let waits = self.queue.waits();
            let ours = {
                let mut e = self.engine.lock().await;
                let ours = e.as_ref().is_some_and(|e| e.keeps());
                // opened only with something to do: another one might need it just then
                if !ours
                    && (waits || !swept)
                    && let Some(k) = Keep::open(&self.home)
                {
                    if !swept {
                        k.old().iter().for_each(|h| k.forget(h));
                        swept = true;
                    }
                    if waits {
                        let _ = self.made(&mut e, Some(k)).await;
                        self.queue.tell();
                    }
                }
                ours || e.as_ref().is_some_and(|e| e.keeps())
            };
            if waits && !ours && i.is_multiple_of(10) {
                Keep::ask_for(&self.home);
            }
            tokio::time::sleep(Duration::from_millis(if i < 20 { 500 } else { 2000 })).await;
            i = i.wrapping_add(1);
        }
    }

    pub(crate) async fn pin(&self) {
        if let (Some(k), Some(all)) = (self.engine.lock().await.as_ref().and_then(|e| e.keep()), self.queue.pins()) {
            k.pin(all);
        }
    }

    /// Never ends by itself.
    pub(crate) async fn fetch_all(&self) {
        let (mut turn, mut busy) = (self.queue.turn.subscribe(), self.busy.subscribe());
        loop {
            turn.borrow_and_update();
            if *busy.borrow_and_update() {
                let _ = busy.changed().await;
                continue;
            }
            // the films do not change their place meanwhile
            let hands = self.hands.read().await;
            if *self.busy.borrow() {
                continue;
            }
            let job = if self.queue.may() && !self.queue.paused() { self.queue.next() } else { None };
            let Some(job) = job else {
                drop(hands);
                tokio::select! {
                    _ = turn.changed() => {}
                    _ = tokio::time::sleep(TICK * 5) => {}
                }
                continue;
            };
            let r = tokio::select! {
                r = self.attempt(&job) => Some(r),
                _ = busy.wait_for(|b| *b) => None,
                _ = async {
                    // another window may take the Drive away, which is only seen by looking
                    while self.queue.has(job.n) && self.queue.may() && !self.queue.paused() {
                        let _ = tokio::time::timeout(TICK * 3, turn.changed()).await;
                    }
                } => None,
            };
            // not to be broken off: files nobody knows of would stay
            let r = match r {
                Some(Ok(End::Whole(film))) => {
                    let (stem, ready) = (job.stem.clone(), self.queue.ready());
                    let all = tokio::task::spawn_blocking(move || settle(&film, &stem, &ready)).await;
                    Some(all.map_err(Into::into).flatten().map(End::Done))
                }
                r => r,
            };
            let engine = self.engine.lock().await.clone();
            if let Some(e) = &engine {
                e.leave(Who::Fetch).await;
            }
            let dead = match &r {
                // a torrent makes room for itself, a file from an address does not
                Some(Ok(End::Other(Some(l), _, None))) => l.hash().map(String::from),
                _ => None,
            };
            match r {
                Some(Ok(End::Done(files))) if self.queue.has(job.n) => self.queue.finish(job.n, files),
                Some(Ok(End::Done(files))) => {
                    files.iter().for_each(|f| drop(std::fs::remove_file(self.queue.ready().join(f))));
                }
                Some(Ok(End::Other(used, to, wish))) => self.queue.swap(job.n, used, to, wish),
                Some(Ok(End::Over(why))) => self.queue.fail(job.n, why),
                Some(Ok(End::Offline(why))) => self.queue.hold(job.n, why),
                Some(Ok(End::Later | End::Whole(_))) => self.queue.rest(job.n, Some(String::new())),
                // what is sent to the Drive makes room
                Some(Err(e)) if e.is::<Full>() && self.queue.sends() => self.queue.rest(job.n, Some(String::new())),
                Some(Err(e)) => self.queue.rest(job.n, Some(format!("{e:#}"))),
                None => self.queue.rest(job.n, None),
            }
            self.pin().await;
            if let (Some(e), Some(hash)) = (&engine, dead)
                && e.keep().is_some_and(|k| !k.fits(job.total.max(LARGE), true))
            {
                e.let_go(&hash).await;
            }
        }
    }

    /// From the source it has; when that is no good, another one is looked for.
    async fn attempt(&self, job: &Job) -> Result<End> {
        let mut used = None;
        let e = match self.fetch(job, &mut used).await {
            Err(e) => e,
            r => return r,
        };
        // what is here already would be lost
        let patience = if job.done > 0 { 6 } else { 3 };
        if !e.downcast_ref::<Dead>().is_some_and(|d| d.1 || job.tries + 1 >= patience) {
            return Err(e);
        }
        let Ok(shelf) = self.shelf(false).await else { return Err(e) };
        let (all, _) = shelf.streams(&job.kind, &job.id, |_| ()).await;
        // none of them can be reached: it is the line that is down, and no source is to blame
        let mut asked = shelf.addons.iter().filter(|a| a.knows("stream", &job.kind, &job.id)).peekable();
        let some = asked.peek().is_some() || !shelf.silent.is_empty();
        if all.is_empty() && some && asked.all(|a| shelf.ill(&a.base).is_some()) {
            return Ok(End::Offline(format!("{e:#}")));
        }
        if job.is_last() {
            return Ok(End::Over(format!("nenhuma fonte funcionou: {e:#}")));
        }
        match job.another(used.as_ref(), &all, Size::of(&self.home)) {
            Some((to, wish)) => Ok(End::Other(used, to, wish)),
            None => Err(e),
        }
    }

    /// What the addon has for it now. One that was silent when the addons were asked is asked anew.
    async fn offer(&self, job: &Job) -> Result<(Play, Like)> {
        let mut why = None;
        for again in [false, true] {
            let shelf = self.shelf(again).await?;
            let (all, bad) = shelf.streams(&job.kind, &job.id, |_| ()).await;
            let all = job.fitting(all);
            let found = job.source().find(&all);
            if let Some((s, p)) = found.and_then(|s| Some((s, s.play()?))) {
                return Ok((p, job.source().by(s)));
            }
            why = bad.first().or(shelf.silent.first().map(|x| &x.1)).cloned();
            if shelf.silent.is_empty() {
                break;
            }
        }
        // an addon that does not answer now may do so later
        let sure = why.is_none() && job.done == 0;
        bail!(Dead(why.unwrap_or("esta fonte não tem este título".into()), sure))
    }

    /// `used`: the source it is, once that is known.
    async fn fetch(&self, job: &Job, used: &mut Option<Like>) -> Result<End> {
        let play = match &job.wish {
            Some(w) if !w.trackers.is_empty() => Play::Torrent(w.clone()),
            // where to ask is not written down; without an answer there is still the open network
            Some(w) => {
                let mut w = w.clone();
                if let Ok((Play::Torrent(now), _)) = self.offer(job).await
                    && now.hash == w.hash
                {
                    w.trackers = now.trackers;
                }
                Play::Torrent(w)
            }
            None => {
                let (play, like) = self.offer(job).await?;
                *used = Some(like);
                play
            }
        };
        if let Play::Torrent(w) = &play {
            *used = Some(Like::torrent(&w.hash));
        }
        let e = self.engine().await?;
        ensure!(e.keeps(), crate::place::theirs(&self.home));
        let ready = self.queue.ready();
        match play {
            Play::Torrent(w) => {
                self.queue.wish(job.n, &w)?;
                self.pin().await;
                let mut film = e.open(&w, Who::Fetch).await?;
                let sure = film.sure || job.kind == "movie";
                ensure!(sure, Dead("este torrent não diz qual arquivo é o episódio".into(), true));
                let (mut had, mut before) = (None, job.still);
                let (mut since, mut heard, mut turn) = (Instant::now(), Instant::now(), Instant::now());
                loop {
                    let (done, all) = film.there();
                    let speed = film.stats().live.map(|l| l.download_speed.mbps).unwrap_or_default();
                    self.queue.progress(job.n, done, film.len, speed);
                    if all {
                        return Ok(End::Whole(film));
                    }
                    ensure!(film.stats().error.is_none(), "não foi possível gravar o filme: veja o espaço no disco");
                    // what was there before its turn is no news
                    if had.is_some_and(|had| done > had) {
                        (since, before) = (Instant::now(), Duration::ZERO);
                    }
                    had = Some(done);
                    if speed > 0.005 {
                        heard = Instant::now();
                    }
                    if turn.elapsed() > SLEPT {
                        (since, heard) = (Instant::now(), Instant::now());
                    }
                    turn = Instant::now();
                    // the film is whole, and nobody has its subtitles
                    if done >= film.len && heard.elapsed() >= QUIET {
                        film.texts.clear();
                        return Ok(End::Whole(film));
                    }
                    let still = before + since.elapsed();
                    ensure!(!is_lost(done, still, heard.elapsed()), Dead(NOBODY.into(), true));
                    // a large piece may be on its way
                    if since.elapsed() > STILL && heard.elapsed() >= QUIET && self.queue.others(job.n) {
                        self.queue.stood(job.n, still);
                        return Ok(End::Later);
                    }
                    tokio::time::sleep(TICK).await;
                }
            }
            Play::Address(a) => {
                std::fs::create_dir_all(&ready)?;
                let part = self.queue.part(job.n);
                let keep = e.keep().context("sem pasta")?;
                let (mut at, mut had) = (Instant::now(), None);
                let shelf = self.shelf(false).await?;
                let named = shelf.addons.iter().map(|a| (a.manifest.name.as_str(), a.base.as_str()));
                let from = maker(named, |n| job.source().is_of(n));
                let ours = crate::addon::is_of(&a, from.into_iter());
                ensure!(crate::addon::is_open(&a) || ours, Dead("endereço de filme recusado".into(), true));
                let web = shelf.web;
                web.film(&a, &part, |done, total| {
                    let Some(before) = had else {
                        // of an unknown size, any more of it
                        let need = if total == 0 { 1 } else { total.saturating_sub(done) };
                        ensure!(keep.fits(need, true), Full);
                        had = Some(done);
                        self.queue.progress(job.n, done, total, 0.0);
                        return Ok(());
                    };
                    let past = at.elapsed();
                    if past >= TICK {
                        // the size may be told wrong, or not at all
                        ensure!(keep.fits(1, true), Full);
                        let speed = (done - before) as f64 / past.as_secs_f64() / 1048576.0;
                        self.queue.progress(job.n, done, total, speed);
                        (at, had) = (Instant::now(), Some(done));
                    }
                    Ok(())
                })
                .await
                .map_err(|e| {
                    if e.is::<Full>() || e.is::<std::io::Error>() { e } else { Dead(format!("{e:#}"), false).into() }
                })?;
                let path = url::Url::parse(&a).map(|u| u.path().to_string()).unwrap_or_default();
                let end = ending(&path).filter(|e| crate::torrent::is_video(&format!("x.{e}"))).unwrap_or("mkv".into());
                let to = format!("{}.{end}", job.stem);
                let whole = ready.join(&to);
                std::fs::create_dir_all(whole.parent().unwrap_or(&ready))?;
                std::fs::rename(part, whole)?;
                Ok(End::Done(vec![to]))
            }
            Play::Outside(_) => bail!(Dead("este só abre no site do serviço".into(), true)),
            Play::Own(_) => bail!("este já foi baixado"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{desk::run, torrent::trial};
    use serde_json::{Value, json};
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, split},
        net::TcpListener,
    };

    /// An addon that knows a series, two episodes of it in one torrent and the third at an address, whose line breaks
    /// once in the middle.
    async fn addon(w: &crate::torrent::Wish) -> String {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let (hash, tracker, base) = (w.hash.clone(), w.trackers[0].clone(), at.clone());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = vec![0; 4096];
                let n = s.read(&mut b).await.unwrap_or(0);
                let ask = String::from_utf8_lossy(&b[..n]).into_owned();
                let what = ask.split(' ').nth(1).unwrap_or_default();
                let torrent = |i: usize, name: &str| {
                    json!({ "streams": [{ "name": "outra", "url": "https://x.y/z.mkv" }, { "name": "T", "title": name, "infoHash": hash,
                        "fileIdx": i, "sources": [format!("tracker:{tracker}")] }] })
                };
                let film = trial::body("c", 700_000);
                if what == "/c.mp4" {
                    let from = ask
                        .to_lowercase()
                        .split("range: bytes=")
                        .nth(1)
                        .map(|r| r.split('-').next().unwrap().parse::<usize>().unwrap());
                    let (code, from, to) = match from {
                        Some(f) => ("206 Partial Content", f, film.len()),
                        None => ("200 OK", 0, 300_000),
                    };
                    let range = format!("Content-Range: bytes {from}-{}/{}\r\n", film.len() - 1, film.len());
                    let head = format!(
                        "HTTP/1.1 {code}\r\nContent-Type: video/mp4\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
                        if from > 0 { range.as_str() } else { "" },
                        film.len() - from
                    );
                    let _ = s.write_all(head.as_bytes()).await;
                    let _ = s.write_all(&film[from..to]).await;
                    continue;
                }
                let r = match what {
                    "/manifest.json" => json!({ "id": "a", "name": "P", "types": ["series"], "resources": ["stream"] }),
                    w if w.ends_with("1.json") => torrent(0, "E1"),
                    w if w.ends_with("2.json") => torrent(1, "E2"),
                    _ => json!({ "streams": [{ "name": "T", "url": format!("{base}/c.mp4") }] }),
                }
                .to_string();
                let out = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{r}", r.len());
                let _ = s.write_all(out.as_bytes()).await;
            }
        });
        at
    }

    #[test]
    fn a_dead_torrent_is_given_up() {
        let m = |n: u64| Duration::from_secs(n * 60);
        assert!(is_lost(0, m(2), m(2)) && !is_lost(0, m(1), m(1)));
        assert!(!is_lost(0, m(6), m(0)), "its first piece is on its way");
        assert!(!is_lost(9, m(30), m(0)) && is_lost(0, m(60), m(0)), "but not for ever");
        assert!(!is_lost(9, m(14), m(14)) && is_lost(9, m(15), m(15)), "with a part of it here there is more patience");
    }

    /// The chosen source has the first episode only at an address that fails, and does not have the second one; for the
    /// third there is a torrent nobody shares, and no other source.
    #[tokio::test(flavor = "multi_thread")]
    async fn another_source_goes_on() {
        let dir = std::env::temp_dir().join(format!("cine-other-{}", crate::serve::token()));
        let home = dir.join("casa");
        std::fs::create_dir_all(&home).unwrap();
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        std::fs::write(home.join("complementos.txt"), format!("{base}/manifest.json\n")).unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = vec![0; 4096];
                let n = s.read(&mut b).await.unwrap_or(0);
                let ask = String::from_utf8_lossy(&b[..n]).into_owned();
                let one = |name: &str, at: &str| json!({ "name": name, "url": format!("{base}/{at}") });
                let dead = json!({ "name": "1080p", "infoHash": "a".repeat(40), "fileIdx": 0 });
                let (code, body) = match ask.split(' ').nth(1).unwrap_or_default() {
                    "/manifest.json" => (
                        200,
                        json!({ "id": "a", "name": "P", "types": ["series"], "resources": ["stream"] }).to_string(),
                    ),
                    w if w.ends_with("1.json") => {
                        (200, json!({ "streams": [one("1080p", "no.mp4"), one("720p", "yes.mp4")] }).to_string())
                    }
                    w if w.ends_with("2.json") => (200, json!({ "streams": [one("720p", "yes.mp4")] }).to_string()),
                    w if w.ends_with("3.json") => (200, json!({ "streams": [dead] }).to_string()),
                    "/yes.mp4" => (200, "filme".repeat(1000)),
                    _ => (404, String::new()),
                };
                let kind = if body.starts_with("filme") { "video/mp4" } else { "application/json" };
                let head = format!(
                    "HTTP/1.1 {code} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all((head + &body).as_bytes()).await;
            }
        });
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (from, to) = split(theirs);
        let desk = tokio::spawn(run(home.clone(), false, BufReader::new(from), to));
        let (from, mut to) = split(ours);
        let mut lines = BufReader::new(from).lines();
        for v in [
            json!({ "n": 1, "do": "streams", "kind": "series", "id": "tt1:1:1" }),
            json!({ "n": 2, "do": "download", "of": 1, "at": 0, "work": { "name": "Um", "year": "2020" },
                "parts": [["tt1:1:1", 1, 1], ["tt1:1:2", 1, 2], ["tt1:1:3", 1, 3]] }),
        ] {
            to.write_all(format!("{v}\n").as_bytes()).await.unwrap();
            loop {
                let r: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                if r["n"] == v["n"] && r["part"].is_null() {
                    assert!(r["error"].is_null(), "{r}");
                    break;
                }
            }
        }
        let wait = async {
            loop {
                let r: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                let Some(jobs) = r["down"]["jobs"].as_array() else { continue };
                let of = |n: u64| jobs.iter().find(|j| j["n"] == n).cloned().unwrap_or_default();
                if of(1)["state"] == "done" && of(2)["state"] == "done" && of(3)["error"] == NOBODY {
                    break [of(1), of(2), of(3)];
                }
            }
        };
        let all = tokio::time::timeout(Duration::from_secs(90), wait).await.expect("it goes on");
        assert!(all[0]["from"] == "P" && all[1]["from"] == "P" && all[2]["from"].is_null(), "{all:?}");
        assert_eq!(all[2]["state"], "wait", "there may be somebody later");
        // else it would go on without a window
        to.write_all(b"{\"n\":33,\"do\":\"forget\",\"job\":3}\n").await.unwrap();
        while !lines.next_line().await.unwrap().unwrap().contains("\"n\":33") {}
        drop((lines, to));
        desk.await.unwrap().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_addon_cannot_pass_for_another() {
        let of = |all: &[(&'static str, &'static str)]| maker(all.iter().copied(), |n| n == "X");
        assert_eq!(of(&[("Y", "http://192.168.0.5"), ("X", "https://x.y")]), Some("https://x.y"));
        assert_eq!(of(&[("X", "http://192.168.0.5"), ("X", "https://x.y")]), None);
        assert_eq!(of(&[]), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_season_is_downloaded() {
        let dir = std::env::temp_dir().join(format!("cine-fetch-{}", crate::serve::token()));
        let home = dir.join("casa");
        std::fs::create_dir_all(&home).unwrap();
        let files = [("a.mkv", 900_000), ("b.mkv", 1_200_000), ("b.pt.srt", 300)];
        let seeder = trial::Seeder::new(&dir, &files).await;
        std::fs::write(home.join("complementos.txt"), format!("{}/manifest.json\n", addon(&seeder.wish).await))
            .unwrap();

        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (from, to) = split(theirs);
        let desk = tokio::spawn(run(home.clone(), false, BufReader::new(from), to));
        let (from, mut to) = split(ours);
        let mut lines = BufReader::new(from).lines();
        let mut n = 0;
        let mut ask = async |v: Value| {
            n += 1;
            let mut v = v;
            v["n"] = n.into();
            to.write_all(format!("{v}\n").as_bytes()).await.unwrap();
            loop {
                let r: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                if r["n"] == n && r["part"].is_null() {
                    return r;
                }
            }
        };
        let list = ask(json!({ "do": "streams", "kind": "series", "id": "tt1:1:1" })).await;
        assert_eq!(list["ok"]["list"][1]["how"], "torrent", "{list}");
        let get = json!({ "do": "download", "of": list["n"], "at": 1, "work": { "name": "Um", "year": "2020-" },
            "parts": [["tt1:1:1", 1, 1], ["tt1:1:2", 1, 2], ["tt1:1:3", 1, 3]] });
        assert!(ask(json!({ "do": "pause", "on": true })).await["error"].is_null());
        assert_eq!(ask(get.clone()).await["ok"], 3);
        tokio::time::sleep(Duration::from_millis(600)).await;
        let v = ask(json!({ "do": "downloads" })).await;
        assert!(v["ok"]["paused"] == true && v["ok"]["jobs"][0]["state"] == "wait", "{v}");
        assert!(ask(json!({ "do": "pause", "on": false })).await["error"].is_null());
        assert!(ask(get).await["error"].is_string(), "twice");
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            let v = ask(json!({ "do": "downloads" })).await;
            assert_eq!(v["ok"]["on"], true);
            let jobs = v["ok"]["jobs"].as_array().unwrap().clone();
            if jobs.iter().all(|j| j["state"] == "done") {
                break;
            }
            assert!(Instant::now() < end, "{v}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        let at = home.join("enviar/Séries/Um (2020)/Temporada 01");
        let is = |name: &str, body: Vec<u8>| assert!(std::fs::read(at.join(name)).unwrap() == body, "{name}");
        is("Um S01E01.mkv", trial::body("a.mkv", 900_000));
        is("Um S01E02.mkv", trial::body("b.mkv", 1_200_000));
        is("Um S01E02.srt", trial::body("b.pt.srt", 300));
        is("Um S01E03.mp4", trial::body("c", 700_000));
        assert_eq!(std::fs::read_dir(home.join("enviar")).unwrap().count(), 1, "nothing half is left");
        // all of it goes to another folder and is still known there
        let new = dir.join("outro");
        std::fs::create_dir_all(&new).unwrap();
        let v = ask(json!({ "do": "place", "dir": new })).await;
        assert!(v["error"].is_null() && v["ok"]["chosen"] == true && v["ok"]["n"] == 0, "{v}");
        assert!(!at.exists() && !home.join("filmes/t").exists());
        let at = new.join("WinRust Cine/enviar/Séries/Um (2020)/Temporada 01");
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 4);
        let v = ask(json!({ "do": "downloads" })).await;
        assert_eq!((&v["ok"]["jobs"][1]["part"], &v["ok"]["jobs"][1]["state"]), (&json!([1, 2]), &json!("done")));
        // the downloads stay when what was watched goes
        let v = ask(json!({ "do": "clear" })).await;
        assert!(v["ok"]["n"] == 0 && v["ok"]["films"] == 0 && v["ok"]["downloads"].as_u64() > Some(2_000_000), "{v}");
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 4);
        assert!(ask(json!({ "do": "forget", "job": 2 })).await["error"].is_null());
        assert_eq!(std::fs::read_dir(&at).unwrap().count(), 2);
        // there is nothing left to do: they stay, and nobody waits for the Drive
        drop((lines, to));
        desk.await.unwrap().unwrap();
        seeder.stop().await;
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn half_a_film_is_gone_on_with_only_when_it_is_the_same() {
        let wish = crate::torrent::Wish { hash: "a".repeat(40), trackers: vec![String::new()], ..Default::default() };
        let at = format!("{}/c.mp4", addon(&wish).await);
        let file = std::env::temp_dir().join(format!("cine-half-{}", crate::serve::token()));
        let web = crate::addon::Web::new().unwrap();
        // of another film
        std::fs::write(&file, trial::body("x", 400_000)).unwrap();
        assert!(web.film(&at, &file, |_, _| Ok(())).await.is_err(), "the line breaks");
        assert!(std::fs::read(&file).unwrap() == trial::body("c", 300_000));
        for _ in 0..2 {
            // the second time all of it is there
            web.film(&at, &file, |_, _| Ok(())).await.unwrap();
            assert!(std::fs::read(&file).unwrap() == trial::body("c", 700_000));
        }
        std::fs::remove_file(file).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_window_takes_the_downloads_over() {
        let home = std::env::temp_dir().join(format!("cine-turn-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        for (name, text) in [
            ("complementos.txt", ""),
            (
                "fila.json",
                r#"[{"n":1,"kind":"movie","id":"tt1","title":"Um","stem":"Filmes/Um","state":"wait","wish":null,
                "like":{"addon":"A","group":"","name":"x","about":"","hash":""}}]"#,
            ),
        ] {
            std::fs::write(home.join(name), text).unwrap();
        }
        crate::drive::chosen(&home);
        let open = || {
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let (from, to) = split(theirs);
            (tokio::spawn(run(home.clone(), false, BufReader::new(from), to)), ours)
        };
        let ends = async |t: tokio::task::JoinHandle<anyhow::Result<()>>| {
            tokio::time::timeout(Duration::from_secs(20), t).await.expect("it goes on").unwrap().unwrap()
        };
        let had = || Keep::open(&home).is_none();
        let (a, screen) = open();
        while !had() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        drop(screen);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!a.is_finished(), "there is something left to do");
        let (b, screen) = open();
        ends(a).await;
        while !had() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        drop(screen);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!b.is_finished(), "its own asking does not end it");
        Keep::ask_for(&home);
        ends(b).await;
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn our_subtitles_come_first() {
        let t = |n: &str| (0, n.to_string());
        assert_eq!(best(&[t("a.eng.srt"), t("a.pt-BR.srt")]).unwrap().1, "a.pt-BR.srt");
        assert_eq!(best(&[t("a.eng.srt"), t("a.report.srt")]).unwrap().1, "a.eng.srt");
        assert!(best(&[]).is_none());
        assert_eq!((ending("a/B.MKV"), ending("x"), ending("a.b/c")), (Some("mkv".into()), None, None));
    }
}
