//! One file of a torrent, readable from any place while it still downloads.
use anyhow::{Context, Result, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ManagedTorrent, Session, SessionOptions,
    TorrentStats, api::TorrentIdOrHash,
};
use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

#[derive(Clone, Debug, PartialEq)]
pub struct Wish {
    pub hash: String,
    pub trackers: Vec<String>,
    /// The number of the file, and else its name; else the largest video is taken.
    pub file: Option<usize>,
    pub name: String,
}

impl Wish {
    /// From a magnet link.
    pub fn magnet(s: &str) -> Result<Self> {
        let m = librqbit::Magnet::parse(s)?;
        let hash = m.as_id20().context("este tipo de magnet ainda não é aceito")?.as_string();
        Ok(Self { hash, trackers: m.trackers, file: None, name: String::new() })
    }
}

/// The engine. What it downloads lies in a folder of its own, which goes away with it.
pub struct Engine {
    session: Arc<Session>,
    dir: PathBuf,
    _lock: File,
}

pub struct Film {
    pub torrent: Arc<ManagedTorrent>,
    pub file: usize,
    pub name: String,
    pub len: u64,
    /// The subtitles that come with it.
    pub texts: Vec<(usize, String)>,
}

const VIDEO: [&str; 10] = ["mp4", "mkv", "avi", "m4v", "mov", "webm", "wmv", "ts", "mpg", "3gp"];

fn is_video(name: &str) -> bool {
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

fn choose(files: &[(String, u64)], w: &Wish) -> Option<usize> {
    let videos = || files.iter().enumerate().filter(|(_, f)| is_video(&f.0));
    w.file
        .filter(|&i| files.get(i).is_some_and(|f| is_video(&f.0)))
        .or_else(|| videos().find(|(_, f)| !w.name.is_empty() && f.0.rsplit('/').next() == Some(&w.name)).map(|x| x.0))
        .or_else(|| videos().max_by_key(|(_, f)| f.1).map(|x| x.0))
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

impl Engine {
    pub async fn new(root: &Path) -> Result<Self> {
        sweep(root);
        let dir = root.join(format!("{}-{}", std::process::id(), crate::serve::token()));
        std::fs::create_dir_all(&dir)?;
        let lock = File::create(dir.join("lock"))?;
        lock.lock()?;
        // nothing of it is kept elsewhere on the disk, and the local network is not told
        let dht = Some(DhtSessionConfig { persistence: None, ..Default::default() });
        let o = SessionOptions { dht, disable_local_service_discovery: true, ..Default::default() };
        let session = Session::new_with_opts(dir.join("t"), o).await?;
        Ok(Self { session, dir, _lock: lock })
    }

    pub async fn open(&self, w: &Wish) -> Result<Film> {
        let mut magnet = format!("magnet:?xt=urn:btih:{}", w.hash);
        for t in &w.trackers {
            magnet += "&tr=";
            magnet.extend(url::form_urlencoded::byte_serialize(t.as_bytes()));
        }
        let only_list = AddTorrentOptions { list_only: true, ..Default::default() };
        let asked = self.session.add_torrent(AddTorrent::from_url(magnet), Some(only_list));
        let got = tokio::time::timeout(Duration::from_secs(60), asked)
            .await
            .context("ninguém está compartilhando este arquivo agora")??;
        let AddTorrentResponse::ListOnly(l) = got else { anyhow::bail!("este torrent já está aberto") };
        // the names are somebody else's: none may lead out of our folder
        let safe = l.info.iter_file_details().all(|f| f.filename.to_vec().iter().all(|n| is_plain(n)));
        ensure!(safe && l.info.name().is_none_or(|n| is_plain(&n)), "este torrent tem nomes de arquivo suspeitos");
        let files: Vec<_> = l.info.iter_file_details().map(|f| (f.filename.to_vec().join("/"), f.len)).collect();
        let file = choose(&files, w).context("este torrent não tem vídeo")?;
        let films = files.iter().filter(|f| is_video(&f.0) && !f.0.to_lowercase().contains("sample")).count();
        let texts = crate::words::of_torrent(&files, file, films);
        let o = AddTorrentOptions {
            only_files: Some(texts.iter().map(|t| t.0).chain([file]).collect()),
            initial_peers: Some(l.seen_peers),
            overwrite: true,
            trackers: Some(w.trackers.clone()),
            ..Default::default()
        };
        let got = self.session.add_torrent(AddTorrent::from_bytes(l.torrent_bytes), Some(o)).await?;
        let torrent = got.into_handle().context("o torrent não abriu")?;
        torrent.wait_until_initialized().await?;
        let (name, len) = files[file].clone();
        Ok(Film { torrent, file, name: name.rsplit('/').next().unwrap_or_default().into(), len, texts })
    }

    /// Ends whatever is open, also what was still opening, and deletes what came of it.
    pub async fn clear(&self) {
        for id in self.session.with_torrents(|all| all.map(|t| t.0).collect::<Vec<_>>()) {
            let _ = self.session.delete(TorrentIdOrHash::Id(id), true).await;
        }
    }

    pub async fn stop(self) {
        self.session.stop().await;
        let Self { session, dir, _lock } = self;
        drop((session, _lock));
        // Windows lets go of the files a moment later
        for _ in 0..20 {
            if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_film_is_chosen() {
        let f = |n: &str, l| (n.to_string(), l);
        let files = [f("a/leia.txt", 900), f("a/e1.mkv", 50), f("a/e2.MKV", 60), f("a/x.exe", 999)];
        let w = |file, name: &str| Wish { hash: String::new(), trackers: vec![], file, name: name.into() };
        assert_eq!(choose(&files, &w(Some(1), "")), Some(1));
        assert_eq!(choose(&files, &w(None, "e1.mkv")), Some(1));
        for odd in [w(None, ""), w(Some(3), ""), w(Some(99), "z")] {
            assert_eq!(choose(&files, &odd), Some(2));
        }
        assert_eq!(choose(&files[..1], &w(Some(0), "")), None);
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
