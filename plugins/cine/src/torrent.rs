//! One file of a torrent, readable from any place while it still downloads.
use crate::keep::{Full, Keep, SETTLE};
use anyhow::{Context, Result, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ByteBufOwned, DhtSessionConfig, ListOnlyResponse,
    ManagedTorrent, ManagedTorrentState, Session, SessionOptions, SessionPersistenceConfig, TorrentStats,
    ValidatedTorrentMetaV1Info, api::TorrentIdOrHash,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Wish {
    pub hash: String,
    /// Never written down: those of a private tracker carry the user's key.
    #[serde(default, skip_serializing)]
    pub trackers: Vec<String>,
    /// The number of the file, and else its name; else the largest video is taken.
    pub file: Option<usize>,
    pub name: String,
}

impl Wish {
    /// The engine's own connection to the web cannot check certificates on Android and would fall over: see
    /// `addon::client`. The others and the DHT find people too.
    fn trackers(&self) -> Vec<String> {
        let can = |t: &&String| !cfg!(target_os = "android") || !t.to_ascii_lowercase().starts_with("https:");
        self.trackers.iter().filter(can).cloned().collect()
    }

    /// From a magnet link.
    pub fn magnet(s: &str) -> Result<Self> {
        let m = librqbit::Magnet::parse(s)?;
        let hash = m.as_id20().context("este tipo de magnet ainda não é aceito")?.as_string();
        Ok(Self { hash, trackers: m.trackers, file: None, name: String::new() })
    }
}

/// For whom a torrent is open. Each has one at a time, and both may want the same.
#[derive(Clone, Copy, PartialEq)]
pub enum Who {
    Watch,
    Fetch,
}

/// The source is no good. With `true` there is no use in asking it again; else it may be only for now.
#[derive(Debug)]
pub struct Dead(pub String, pub bool);

impl std::fmt::Display for Dead {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Dead {}

pub const NOBODY: &str = "ninguém está compartilhando este arquivo agora";
/// To find somebody who tells what is in a torrent.
const LOOK: Duration = Duration::from_secs(if cfg!(test) { 15 } else { 60 });

type Wants = [Option<(String, HashSet<usize>)>; 2];

/// The engine. What it downloads stays for some days with a `Keep`; else it lies in a folder of its own, which goes away
/// with it.
pub struct Engine {
    session: Arc<Session>,
    dir: PathBuf,
    keep: Option<Keep>,
    wants: Mutex<Wants>,
    /// Held while torrents come and go.
    turn: tokio::sync::Mutex<()>,
    /// The torrent last opened: stopped just then, the engine leaves half of it on the disk.
    last: Mutex<Option<(String, Vec<u8>)>>,
    lock: Mutex<Option<File>>,
}

pub struct Film {
    pub torrent: Arc<ManagedTorrent>,
    pub file: usize,
    pub name: String,
    pub len: u64,
    /// Where it lies, and its subtitles.
    pub dir: PathBuf,
    lens: Vec<(usize, u64)>,
    /// It is the one that was meant, and not just the largest one there.
    pub sure: bool,
    /// The subtitles that come with it.
    pub texts: Vec<(usize, String)>,
}

const VIDEO: [&str; 10] = ["mp4", "mkv", "avi", "m4v", "mov", "webm", "wmv", "ts", "mpg", "3gp"];

pub fn is_video(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| VIDEO.iter().any(|v| e.eq_ignore_ascii_case(v)))
}

pub fn is_text(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| ["srt", "vtt", "ass", "ssa"].iter().any(|v| e.eq_ignore_ascii_case(v)))
}

/// One name of a file or folder, and nothing Windows would read as something else.
fn is_plain(n: &str) -> bool {
    let first = n.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let port = |p: &str| first.strip_prefix(p).is_some_and(|d| d.chars().count() == 1);
    let device =
        matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || port("COM") || port("LPT");
    !n.is_empty() && n != "." && n != ".." && !device && !n.chars().any(|c| c.is_control() || r"/\:".contains(c))
}

/// The film that is meant, and whether that is sure: else it is only the largest of several.
fn choose(files: &[(String, u64)], w: &Wish) -> Option<(usize, bool)> {
    let videos = || files.iter().enumerate().filter(|(_, f)| is_video(&f.0));
    let named =
        |f: &str| !w.name.is_empty() && f.rsplit('/').next().is_some_and(|n| n.to_lowercase() == w.name.to_lowercase());
    w.file
        .filter(|&i| files.get(i).is_some_and(|f| is_video(&f.0)))
        .or_else(|| videos().find(|(_, f)| named(&f.0)).map(|x| x.0))
        .map(|i| (i, true))
        .or_else(|| {
            let sample = |f: &str| f.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| w == "sample");
            let (samples, films): (Vec<_>, Vec<_>) = videos().partition(|(_, f)| sample(&f.0));
            let all = if films.is_empty() { samples } else { films };
            all.iter().max_by_key(|(_, f)| f.1).map(|x| (x.0, all.len() == 1))
        })
}

/// Takes away what a program that was ended by force left behind: a folder nobody holds the lock of.
fn sweep(root: &Path) {
    for d in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let free = File::open(d.path().join("lock")).is_ok_and(|f| f.try_lock().is_ok());
        if free {
            let _ = std::fs::remove_dir_all(d.path());
        }
    }
}

fn names(info: &ValidatedTorrentMetaV1Info<ByteBufOwned>) -> Vec<(String, u64)> {
    info.iter_file_details().map(|f| (f.filename.to_vec().join("/"), f.len)).collect()
}

impl Engine {
    pub async fn new(home: &Path, keep: Option<Keep>) -> Result<Self> {
        let root = home.join("cache");
        sweep(&root);
        // the local network is not told
        // and the tests ask nobody out there
        let dht = (!cfg!(test)).then(|| DhtSessionConfig { persistence: None, ..Default::default() });
        let mut o = SessionOptions { dht, disable_local_service_discovery: true, ..Default::default() };
        let (dir, lock) = match &keep {
            Some(k) => {
                k.old().iter().for_each(|h| k.forget(h));
                o.persistence = Some(SessionPersistenceConfig::Json { folder: Some(k.notes()) });
                o.fastresume = true;
                (k.files(), None)
            }
            None => {
                let dir = root.join(format!("{}-{}", std::process::id(), crate::serve::token()));
                std::fs::create_dir_all(&dir)?;
                let lock = File::create(dir.join("lock"))?;
                lock.lock()?;
                (dir, Some(lock))
            }
        };
        let files = if keep.is_some() { dir.clone() } else { dir.join("t") };
        let session = Session::new_with_opts(files, o).await?;
        Ok(Self {
            session,
            dir,
            keep,
            last: Mutex::default(),
            wants: Mutex::default(),
            turn: Default::default(),
            lock: Mutex::new(lock),
        })
    }

    /// What it downloads is there the next time.
    pub fn keeps(&self) -> bool {
        self.keep.is_some()
    }

    pub fn keep(&self) -> Option<&Keep> {
        self.keep.as_ref()
    }

    /// The files of this torrent that anyone wants.
    fn wanted(&self, hash: &str) -> HashSet<usize> {
        self.wants.lock().unwrap().iter().flatten().filter(|w| w.0 == hash).flat_map(|w| w.1.clone()).collect()
    }

    /// Its files, the torrent itself and who shares it.
    async fn look(&self, w: &Wish) -> Result<ListOnlyResponse> {
        let only_list = || Some(AddTorrentOptions { list_only: true, ..Default::default() });
        if let Some(b) = self.keep.as_ref().and_then(|k| k.torrent(&w.hash))
            && let Ok(AddTorrentResponse::ListOnly(l)) =
                self.session.add_torrent(AddTorrent::from_bytes(b), only_list()).await
            && l.info_hash.as_string() == w.hash
        {
            return Ok(l);
        }
        let mut magnet = format!("magnet:?xt=urn:btih:{}", w.hash);
        for t in &w.trackers() {
            magnet += "&tr=";
            magnet.extend(url::form_urlencoded::byte_serialize(t.as_bytes()));
        }
        let asked = self.session.add_torrent(AddTorrent::from_url(magnet), only_list());
        let got = tokio::time::timeout(LOOK, asked)
            .await
            .map_err(|_| Dead(NOBODY.into(), true))?
            .map_err(|_| Dead(NOBODY.into(), false))?;
        let AddTorrentResponse::ListOnly(l) = got else { anyhow::bail!("este torrent já está aberto") };
        Ok(l)
    }

    pub async fn open(&self, w: &Wish, who: Who) -> Result<Film> {
        let l = self.look(w).await?;
        let turn = self.turn.lock().await;
        // the names are somebody else's: none may lead out of our folder
        let safe = l.info.iter_file_details().all(|f| f.filename.to_vec().iter().all(|n| is_plain(n)));
        ensure!(
            safe && l.info.name().is_none_or(|n| is_plain(&n)),
            Dead("este torrent tem nomes de arquivo suspeitos".into(), true)
        );
        let files = names(&l.info);
        let (file, sure) = choose(&files, w).ok_or_else(|| Dead("este torrent não tem vídeo".into(), true))?;
        let films = files.iter().filter(|f| is_video(&f.0) && !f.0.to_lowercase().contains("sample")).count();
        let texts = crate::words::of_torrent(&files, file, films);
        let wanted: HashSet<usize> = texts.iter().map(|t| t.0).chain([file]).collect();
        let (name, len) = files[file].clone();
        let lens = wanted.iter().map(|&i| (i, files[i].1)).collect();
        let open: Vec<String> = {
            let mut all = self.wants.lock().unwrap();
            all[who as usize] = Some((w.hash.clone(), wanted));
            all.iter().flatten().map(|x| x.0.clone()).collect()
        };
        let wanted = self.wanted(&w.hash);
        let mut old = self.session.get(TorrentIdOrHash::Hash(l.info_hash));
        if let Some(k) = &self.keep {
            let (need, gone, crowded) = k.plan(&w.hash, &name, len, &open);
            for hash in gone {
                if let Ok(id) = TorrentIdOrHash::parse(&hash) {
                    let _ = self.session.delete(id, false).await;
                }
                k.forget(&hash);
            }
            if crowded {
                // the other episodes make room too
                if old.take().is_some() {
                    self.session.delete(TorrentIdOrHash::Hash(l.info_hash), false).await?;
                }
                k.only(&w.hash, &name);
            }
            *self.last.lock().unwrap() = Some((w.hash.clone(), l.torrent_bytes.to_vec()));
            ensure!(k.fits(need, who == Who::Fetch), Full);
            k.begin(&w.hash, old.is_none())?;
        }
        let torrent = match old {
            // watched before, since this program runs
            Some(t) => {
                // not `is_paused`: that is the wish, and one that was still opening runs all the same
                if !t.with_state(|s| matches!(s, ManagedTorrentState::Live(_) | ManagedTorrentState::Initializing(_))) {
                    self.session.unpause(&t).await?;
                }
                t.wait_until_initialized().await?;
                self.session.update_only_files(&t, &wanted).await?;
                t
            }
            None => {
                let o = AddTorrentOptions {
                    only_files: Some(wanted.into_iter().collect()),
                    initial_peers: Some(l.seen_peers),
                    overwrite: true,
                    trackers: Some(w.trackers()),
                    output_folder: self.keep.as_ref().map(|_| self.dir.join(&w.hash).display().to_string()),
                    ..Default::default()
                };
                let got = self.session.add_torrent(AddTorrent::from_bytes(l.torrent_bytes), Some(o)).await?;
                got.into_handle().context("o torrent não abriu")?
            }
        };
        drop(turn); // a film that is looked through again takes minutes
        torrent.wait_until_initialized().await?;
        let dir = if self.keep.is_some() { self.dir.join(&w.hash) } else { self.dir.join("t") };
        Ok(Film {
            torrent,
            file,
            dir,
            lens,
            name: name.rsplit('/').next().unwrap_or_default().into(),
            len,
            sure,
            texts,
        })
    }

    /// Ends what `who` has open, also what was still opening: it rests, or goes when nothing is to stay.
    pub async fn leave(&self, who: Who) {
        let _turn = self.turn.lock().await;
        self.wants.lock().unwrap()[who as usize] = None;
        for (id, t) in self.session.with_torrents(|all| all.map(|(i, t)| (i, t.clone())).collect::<Vec<_>>()) {
            let wanted = self.wanted(&t.info_hash().as_string());
            if !wanted.is_empty() {
                let _ = self.session.update_only_files(&t, &wanted).await;
                continue;
            }
            let Some(k) = &self.keep else {
                let _ = self.session.delete(TorrentIdOrHash::Id(id), true).await;
                continue;
            };
            if t.with_state(|s| matches!(s, ManagedTorrentState::Paused(_))) {
                continue;
            }
            // one that is still looked through cannot be paused; mostly that takes a moment
            let _ = tokio::time::timeout(Duration::from_secs(2), t.wait_until_initialized()).await;
            let hash = t.info_hash().as_string();
            let live = t.with_state(|s| matches!(s, ManagedTorrentState::Live(_)));
            if live && self.session.pause(&t).await.is_ok() {
                k.end(&hash);
                continue;
            }
            // the engine lets go of it; the files and the torrent stay
            let _ = self.session.delete(TorrentIdOrHash::Id(id), false).await;
        }
        if let (Some(k), Some((hash, b))) = (&self.keep, self.last.lock().unwrap().take())
            && k.torrent(&hash).as_ref() != Some(&b)
        {
            k.put_torrent(&hash, &b);
        }
    }

    /// Films that were watched go, but for those in use or to be downloaded for good.
    pub async fn clear(&self) {
        let Some(k) = &self.keep else { return };
        let _turn = self.turn.lock().await;
        let open: Vec<String> = self.wants.lock().unwrap().iter().flatten().map(|x| x.0.clone()).collect();
        let idle = k.idle(&open);
        for id in idle.iter().filter_map(|h| TorrentIdOrHash::parse(h).ok()) {
            let _ = self.session.delete(id, false).await;
        }
        // Windows lets go of the files a moment later
        for _ in 0..5 {
            tokio::time::sleep(SETTLE).await;
            idle.iter().for_each(|h| k.forget(h));
            if k.idle(&open).is_empty() {
                return;
            }
        }
    }

    /// Nothing more comes from this one: what there is of it only takes room, unless somebody else needs it.
    pub async fn let_go(&self, hash: &str) {
        let Some(k) = &self.keep else { return };
        let _turn = self.turn.lock().await;
        let open: Vec<String> = self.wants.lock().unwrap().iter().flatten().map(|x| x.0.clone()).collect();
        if !k.idle(&open).iter().any(|h| h == hash) {
            return;
        }
        if let Ok(id) = TorrentIdOrHash::parse(hash) {
            let _ = self.session.delete(id, false).await;
        }
        tokio::time::sleep(SETTLE).await;
        k.forget(hash);
    }

    pub async fn stop(&self) {
        self.leave(Who::Fetch).await;
        self.leave(Who::Watch).await;
        tokio::time::sleep(SETTLE).await;
        self.session.stop().await;
        drop(self.lock.lock().unwrap().take());
        let dir = &self.dir;
        if self.keep.is_some() {
            return;
        }
        // Windows lets go of the files a moment later
        for _ in 0..20 {
            if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

impl Film {
    pub fn stats(&self) -> TorrentStats {
        self.torrent.stats()
    }

    /// Bytes of the film itself that are there, and whether all is, with the subtitles.
    pub fn there(&self) -> (u64, bool) {
        let all = self.stats().file_progress;
        let of = |i: usize| all.get(i).copied().unwrap_or(0);
        (of(self.file), self.lens.iter().all(|&(i, len)| of(i) >= len))
    }

    /// By its number in the torrent.
    pub fn path(&self, file: usize) -> Option<PathBuf> {
        let name = self.torrent.with_metadata(|m| names(&m.info).get(file).map(|f| f.0.clone())).ok()??;
        Some(self.dir.join(name))
    }
}

/// Somebody on this computer who shares films, and a tracker that knows it.
#[cfg(test)]
pub(crate) mod trial {
    use super::*;
    use librqbit::{CreateTorrentOptions, ListenerOptions, create_torrent, spawn_utils::BlockingSpawner};
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    pub struct Seeder {
        pub session: Arc<Session>,
        pub wish: Wish,
        tracker: tokio::task::JoinHandle<()>,
    }

    impl Seeder {
        /// `files`: name and size.
        pub async fn new(dir: &Path, files: &[(&str, usize)]) -> Self {
            let from = dir.join("de");
            std::fs::create_dir_all(&from).unwrap();
            for (name, len) in files {
                std::fs::write(from.join(name), body(name, *len)).unwrap();
            }
            let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let tracker = format!("http://{}/announce", l.local_addr().unwrap());
            let o = CreateTorrentOptions { name: Some("pacote"), trackers: vec![], piece_length: Some(1 << 16) };
            let made = create_torrent(&from, o, &BlockingSpawner::new(1)).await.unwrap();
            let listen =
                ListenerOptions { listen_addr: "127.0.0.1:0".parse().unwrap(), ipv4_only: true, ..Default::default() };
            let o = SessionOptions {
                dht: None,
                disable_local_service_discovery: true,
                listen: Some(listen),
                ..Default::default()
            };
            let session = Session::new_with_opts(dir.join("nada"), o).await.unwrap();
            let port = session.listen_addr().unwrap().port();
            let o = AddTorrentOptions {
                overwrite: true,
                output_folder: Some(from.display().to_string()),
                ..Default::default()
            };
            let add = AddTorrent::from_bytes(made.as_bytes().unwrap());
            let t = session.add_torrent(add, Some(o)).await.unwrap().into_handle().unwrap();
            t.wait_until_completed().await.unwrap();
            let task = tokio::spawn(async move {
                while let Ok((mut s, _)) = l.accept().await {
                    let _ = s.read(&mut [0; 4096]).await;
                    let mut b = b"d8:intervali60e5:peers6:\x7f\0\0\x01".to_vec();
                    b.extend(port.to_be_bytes());
                    b.push(b'e');
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len());
                    let _ = s.write_all(&[head.as_bytes(), &b].concat()).await;
                }
            });
            let hash = made.info_hash().as_string();
            let wish = Wish { hash, trackers: vec![tracker], file: None, name: String::new() };
            Self { session, wish, tracker: task }
        }

        pub async fn stop(self) {
            self.tracker.abort();
            self.session.stop().await;
        }
    }

    pub fn body(name: &str, len: usize) -> Vec<u8> {
        let mut n = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
        (0..len)
            .map(|_| {
                n = n.wrapping_mul(1664525).wrapping_add(1013904223);
                (n >> 24) as u8
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    async fn read(f: &Film) -> Vec<u8> {
        let mut all = vec![];
        let from = f.torrent.clone().stream(f.file).await.unwrap();
        let get = async { from.take(f.len).read_to_end(&mut all).await.unwrap() };
        tokio::time::timeout(Duration::from_secs(60), get).await.expect("the film does not come");
        all
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_film_can_be_gone_back_to() {
        let dir = std::env::temp_dir().join(format!("cine-film-{}", crate::serve::token()));
        let home = dir.join("casa");
        let files = [("a.mkv", 900_000), ("b.mkv", 1_200_000), ("b.srt", 300)];
        let seeder = trial::Seeder::new(&dir, &files).await;
        let w = |name: &str| Wish { name: name.into(), ..seeder.wish.clone() };
        let (a, b) = (w("a.mkv"), w("b.mkv"));

        let e = Engine::new(&home, Keep::open(&home)).await.unwrap();
        let f = e.open(&b, Who::Watch).await.unwrap();
        assert_eq!((f.name.as_str(), f.texts.len()), ("b.mkv", 1));
        assert!(read(&f).await == trial::body("b.mkv", 1_200_000));
        drop(f);
        e.leave(Who::Watch).await;
        // another part of the same torrent, and back
        assert!(read(&e.open(&a, Who::Watch).await.unwrap()).await == trial::body("a.mkv", 900_000));
        e.leave(Who::Watch).await;
        assert!(read(&e.open(&b, Who::Watch).await.unwrap()).await == trial::body("b.mkv", 1_200_000));
        e.leave(Who::Watch).await;
        // the other files make room; a piece they shared with this one comes again
        let id = TorrentIdOrHash::parse(&b.hash).unwrap();
        e.session.delete(id, false).await.unwrap();
        e.keep.as_ref().unwrap().only(&b.hash, "b.mkv");
        assert!(!home.join("filmes/t").join(&a.hash).join("a.mkv").exists());
        assert!(read(&e.open(&b, Who::Watch).await.unwrap()).await == trial::body("b.mkv", 1_200_000));
        // a second window has nothing to do with it
        assert!(Keep::open(&home).is_none());
        e.stop().await;
        drop(e);
        let nobody = Wish { trackers: vec![], ..b.clone() };
        seeder.stop().await;

        // nobody shares it any more
        let e = Engine::new(&home, Keep::open(&home)).await.unwrap();
        let f = e.open(&nobody, Who::Watch).await.unwrap();
        let torrent = e.keep.as_ref().unwrap().torrent(&b.hash).unwrap();
        assert!(read(&f).await == trial::body("b.mkv", 1_200_000));
        drop(f);
        // stopped while it is still opening: it neither goes on by itself nor refuses to come back
        for wait in [0, 1, 5, 20] {
            e.leave(Who::Watch).await;
            e.session.delete(TorrentIdOrHash::parse(&b.hash).unwrap(), false).await.unwrap();
            e.keep.as_ref().unwrap().put_torrent(&b.hash, &torrent);
            let _ = tokio::time::timeout(Duration::from_millis(wait), e.open(&nobody, Who::Watch)).await;
            e.leave(Who::Watch).await;
            let runs = |t: &Arc<ManagedTorrent>| !t.with_state(|s| matches!(s, ManagedTorrentState::Paused(_)));
            assert!(e.session.with_torrents(|all| all.filter(|x| runs(x.1)).count()) == 0);
            assert!(read(&e.open(&nobody, Who::Watch).await.unwrap()).await == trial::body("b.mkv", 1_200_000));
        }
        e.stop().await;
        assert!(home.join("filmes/t").join(&a.hash).join("b.mkv").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_film_is_chosen() {
        let f = |n: &str, l| (n.to_string(), l);
        let files = [f("a/leia.txt", 900), f("a/e1.mkv", 50), f("a/e2.MKV", 60), f("a/x.exe", 999)];
        let w = |file, name: &str| Wish { hash: String::new(), trackers: vec![], file, name: name.into() };
        assert_eq!(choose(&files, &w(Some(1), "")), Some((1, true)));
        assert_eq!(choose(&files, &w(None, "E1.mkv")), Some((1, true)));
        for odd in [w(None, ""), w(Some(3), ""), w(Some(99), "z")] {
            assert_eq!(choose(&files, &odd), Some((2, false)));
        }
        assert_eq!(choose(&files[..1], &w(Some(0), "")), None);
        let sample = [("a/Sample/x.mkv".to_string(), 9), ("a/x.mkv".to_string(), 5)];
        assert_eq!(choose(&sample, &w(None, "")), Some((1, true)));
        assert_eq!(choose(&sample[..1], &w(None, "")), Some((0, true)));
    }

    #[test]
    fn names_that_lead_elsewhere_are_refused() {
        for good in ["Um filme (2010).mkv", "...e o vento.mp4", "ação", "console.mkv", "COM10.mkv"] {
            assert!(is_plain(good), "{good}");
        }
        for bad in ["", ".", "..", "a/b", r"a\b", "C:", "a:b", "nul.mkv", "COM1", "lpt9.txt", "a\0", r"\\srv"] {
            assert!(!is_plain(bad), "{bad}");
        }
    }

    #[test]
    fn only_folders_nobody_holds_are_swept() {
        let root = std::env::temp_dir().join(format!("cine-sweep-{}", crate::serve::token()));
        for d in ["held", "left", "other"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let held = File::create(root.join("held/lock")).unwrap();
        held.lock().unwrap();
        drop(File::create(root.join("left/lock")).unwrap());
        sweep(&root);
        let there = |d| root.join(d).exists();
        assert_eq!((there("held"), there("left"), there("other")), (true, false, true));
        drop(held);
        std::fs::remove_dir_all(root).unwrap();
    }
}
