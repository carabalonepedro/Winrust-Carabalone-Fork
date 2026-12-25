//! Subtitles for the film that is shown: from the addons, from the stream itself and from its torrent. The player hears
//! what there is and asks for one, a JSON object per line each way; it never sees an address.
use crate::{
    addon::{Addon, Text},
    shelf::Shelf,
    torrent::{Film, is_text},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::mpsc,
    task::JoinSet,
};

const MOST: usize = 4 << 20; // no subtitles are longer

pub struct Words {
    pub shelf: Shelf,
    pub kind: String,
    pub id: String,
    /// What the stream brings along, and the name of its file.
    pub own: Vec<Text>,
    pub name: String,
    pub film: Option<Arc<Film>>,
    pub dir: PathBuf,
    /// Who watches, when that is not the first: the player keeps a place for each.
    pub who: Option<u64>,
    /// Where they left it, in seconds.
    pub from: u64,
    /// Hears where the player is, and how long the film: in seconds.
    pub at: Option<At>,
}

pub type At = Arc<dyn Fn(u64, u64) + Send + Sync>;

#[derive(Clone)]
enum Place {
    /// `base` of the addon that told it.
    Web(String, String),
    /// By its number in the torrent.
    File(usize),
}

impl Words {
    /// Until the player closes its end.
    pub async fn talk(self, to: impl AsyncWrite + Unpin, from: impl AsyncRead + Unpin) {
        let _ = self.talk_on(to, from).await;
    }

    async fn talk_on(self, mut to: impl AsyncWrite + Unpin, from: impl AsyncRead + Unpin) -> Result<()> {
        let (me, all) = (Arc::new(self), Arc::new(Mutex::new(Vec::<Place>::new())));
        let (out, mut said) = mpsc::unbounded_channel::<Value>();
        let mut jobs = JoinSet::new();
        // the number of each is its place in `all`
        let tell = {
            let (all, out) = (all.clone(), out.clone());
            move |some: Vec<(Place, String, String, String)>| {
                let mut all = all.lock().unwrap();
                let list = some.into_iter().map(|(place, lang, name, by)| {
                    all.push(place);
                    json!({ "id": all.len() - 1, "lang": lang, "name": name, "from": by })
                });
                let list: Vec<_> = list.collect();
                let _ = out.send(json!({ "subs": list }));
            }
        };
        if let Some(f) = &me.film {
            tell(f.texts.iter().map(|(i, n)| (Place::File(*i), String::new(), n.clone(), "torrent".into())).collect());
        }
        let web = |t: Text, base: &str, by: String| (Place::Web(t.url, base.into()), t.lang, t.name, by);
        tell(me.own.iter().map(|t| web(t.clone(), "", String::new())).collect());
        jobs.spawn({
            let (me, out) = (me.clone(), out.clone());
            async move {
                let mut about = vec![];
                let len = me.film.as_ref().map(|f| f.len.to_string());
                if let Some(l) = &len {
                    about.push(("videoSize", l.as_str()));
                }
                if !me.name.is_empty() {
                    about.push(("filename", me.name.as_str()));
                }
                let hear = |new: Vec<_>| {
                    tell(new.into_iter().map(|(a, t): (Addon, _)| web(t, &a.base, a.manifest.name)).collect())
                };
                me.shelf.texts(&me.kind, &me.id, &about, hear).await;
                let _ =
                    out.send(json!({ "all": true, "addons": me.shelf.addons.iter().any(|a| a.offers("subtitles")) }));
            }
        });
        let mut asked = BufReader::new(from).lines();
        loop {
            tokio::select! {
                l = asked.next_line() => {
                    let Some(l) = l? else { return Ok(()) };
                    let v = serde_json::from_str::<Value>(&l).unwrap_or_default();
                    if let (Some(tell), Some(at), Some(of)) = (&me.at, v["at"].as_u64(), v["of"].as_u64()) {
                        tell(at, of);
                    }
                    let Some(n) = v["want"].as_u64() else { continue };
                    let place = all.lock().unwrap().get(n as usize).cloned();
                    let (me, out) = (me.clone(), out.clone());
                    jobs.spawn(async move {
                        let r = me.fetch(place).await;
                        let _ = out.send(match r {
                            Ok(f) => json!({ "id": n, "file": f.display().to_string() }),
                            Err(e) => json!({ "id": n, "error": format!("{e:#}") }),
                        });
                    });
                }
                Some(v) = said.recv() => {
                    // a player that is closing hears nothing any more, but still says where it was
                    let _ = to.write_all(format!("{v}\n").as_bytes()).await;
                    let _ = to.flush().await;
                }
                Some(_) = jobs.join_next() => {}
            }
        }
    }

    async fn fetch(&self, place: Option<Place>) -> Result<PathBuf> {
        let all = match place.context("esta legenda não existe mais")? {
            Place::Web(address, base) => self.shelf.web.text(&address, &base, MOST).await?,
            Place::File(i) => {
                let f = self.film.as_ref().context("sem torrent")?;
                let read = async {
                    let mut all = vec![];
                    f.torrent.clone().stream(i).await?.take(MOST as u64).read_to_end(&mut all).await?;
                    anyhow::Ok(all)
                };
                tokio::time::timeout(Duration::from_secs(60), read)
                    .await
                    .context("a legenda do torrent ainda não chegou")??
            }
        };
        ensure!(!all.starts_with(b"PK") && !all.starts_with(&[0x1f, 0x8b]), "a legenda veio compactada");
        std::fs::create_dir_all(&self.dir)?;
        let file = self.dir.join(format!("{}.srt", crate::serve::token()));
        std::fs::write(&file, all)?;
        Ok(file)
    }
}

/// The subtitles of a torrent that belong to its film: number and name. All of them when there is one film only.
pub fn of_torrent(files: &[(String, u64)], film: usize, films: usize) -> Vec<(usize, String)> {
    let stem = |p: &str| {
        let n = p.rsplit('/').next().unwrap_or(p);
        n.rsplit_once('.').map_or(n, |x| x.0).to_lowercase()
    };
    let ours = stem(&files[film].0);
    let begins = |n: &str| n.strip_prefix(&ours).is_some_and(|r| !r.starts_with(char::is_alphanumeric));
    let fits =
        |p: &str| films == 1 || begins(&stem(p)) || p.split('/').rev().skip(1).any(|d| begins(&d.to_lowercase()));
    let all = files.iter().enumerate().filter(|(_, f)| is_text(&f.0) && f.1 <= MOST as u64 && fits(&f.0));
    all.take(40).map(|(i, f)| (i, f.0.rsplit('/').next().unwrap_or_default().to_string())).collect()
}

/// Those of films seen before.
pub fn sweep(dir: &Path) {
    let old = std::time::SystemTime::now() - Duration::from_secs(24 * 3600);
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t < old) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The addon is on this computer; so may its files be, but not those of others.
    #[tokio::test]
    async fn the_player_is_told_and_served() {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let at = format!("http://{}", l.local_addr().unwrap());
        let own = at.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = vec![0; 4096];
                let n = s.read(&mut b).await.unwrap_or(0);
                let ask = String::from_utf8_lossy(&b[..n]).into_owned();
                let r = match ask.split(' ').nth(1).unwrap_or_default() {
                    "/manifest.json" => {
                        r#"{"id":"a","name":"Prova","types":["movie"],"resources":["subtitles"]}"#.into()
                    }
                    // it knows no questions about the file
                    "/subtitles/movie/tt1.json" => format!(
                        r#"{{"subtitles":[{{"id":1,"url":"{own}/a.srt","lang":"pob"}},{{"id":2,"url":"http://127.0.0.1:1/b","lang":"eng"}}]}}"#
                    ),
                    "/a.srt" => "1\n00:00:01,000 --> 00:00:02,000\nOi\n".into(),
                    _ => String::new(),
                };
                let code = if r.is_empty() { "404 Not Found" } else { "200 OK" };
                let out = format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{r}", r.len());
                let _ = s.write_all(out.as_bytes()).await;
            }
        });
        let dir = std::env::temp_dir().join(format!("cine-words-{}", crate::serve::token()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("c.txt"), &at).unwrap();
        let shelf = Shelf::open(dir.join("c.txt"), true).await.unwrap();
        let (kind, id, name) = ("movie".into(), "tt1".into(), "Um.mkv".into());
        let words =
            Words { shelf, kind, id, name, own: vec![], film: None, dir: dir.clone(), who: None, from: 0, at: None };
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (from, to) = tokio::io::split(theirs);
        let job = tokio::spawn(words.talk(to, from));
        let (from, mut to) = tokio::io::split(ours);
        let mut said = BufReader::new(from).lines();
        let mut next = async || serde_json::from_str::<Value>(&said.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(next().await, json!({ "subs": [] }));
        let list = next().await;
        assert_eq!((&list["subs"][0]["lang"], &list["subs"][0]["from"]), (&json!("pob"), &json!("Prova")));
        assert!(!list.to_string().contains("http"), "no address is told");
        assert_eq!(next().await, json!({ "all": true, "addons": true }));
        to.write_all(b"{\"want\":0}\n").await.unwrap();
        let file = next().await;
        assert!(std::fs::read_to_string(file["file"].as_str().unwrap()).unwrap().contains("Oi"));
        for bad in [1, 9] {
            to.write_all(format!("{{\"want\":{bad}}}\n").as_bytes()).await.unwrap();
            assert!(next().await["error"].is_string());
        }
        drop((to, said));
        job.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn subtitles_of_the_right_part_are_taken() {
        let f = |n: &str| (n.to_string(), 100);
        let one = [f("F/filme.mkv"), f("F/Subs/2_Portuguese.srt"), f("F/leia.txt"), ("F/x.srt".into(), 9 << 20)];
        assert_eq!(of_torrent(&one, 0, 1), [(1, "2_Portuguese.srt".to_string())]);
        let many =
            [f("S/a.e1.mkv"), f("S/a.e10.mkv"), f("S/a.e1.pt.srt"), f("S/a.e10.srt"), f("S/Subs/a.e1/3_Eng.srt")];
        assert_eq!(of_torrent(&many, 0, 2).iter().map(|x| x.0).collect::<Vec<_>>(), [2, 4]);
        assert_eq!(of_torrent(&many, 1, 2).iter().map(|x| x.0).collect::<Vec<_>>(), [3]);
    }
}
