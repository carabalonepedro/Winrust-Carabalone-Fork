//! The addons the user registered, asked all at once.
use crate::addon::{Addon, Catalog, Down, Meta, Play, Stream, Text, Web, base_of};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::Semaphore,
    task::JoinSet,
    time::{Instant, timeout, timeout_at},
};

const CATALOGS: usize = 40; // asked of one addon
const AT_ONCE: usize = 8; // of one addon: a slow one does not take the turns of the others
const FIRST: Duration = Duration::from_secs(5); // an addon never seen before is waited for
const SEARCH: Duration = Duration::from_secs(10);
const BETTER: Duration = Duration::from_millis(1500); // for the addon that stands before the one that answered

/// The official catalogue: titles, posters and episodes, no films.
pub const CINEMETA: &str = "https://v3-cinemeta.strem.io";
/// Subtitles in many languages, without an account.
pub const SUBTITLES: &str = "https://opensubtitles-v3.strem.io";

#[derive(Clone)]
pub struct Shelf {
    pub web: Web,
    pub addons: Vec<Addon>,
    /// Addons that did not answer: their address and why.
    pub silent: Vec<(String, String)>,
    /// Those whose newest answer was none, and why.
    ill: Arc<Mutex<HashMap<String, String>>>,
    file: PathBuf,
}

/// Answers, and the addons that gave none.
pub type Found<T> = (Vec<T>, Vec<String>);

/// An error when the list is there but cannot be read now: another one must not be written over it.
fn addresses(file: &Path) -> Result<Vec<String>> {
    use std::io::ErrorKind::*;
    match std::fs::read_to_string(file) {
        Ok(s) => return Ok(s.lines().filter_map(|l| base_of(l).ok()).collect()),
        Err(e) if e.kind() == NotFound => {}
        Err(e) if e.kind() == InvalidData => std::fs::rename(file, file.with_extension("ruim"))?,
        Err(e) => return Err(e).context("não foi possível ler a lista de complementos"),
    }
    Ok(vec![CINEMETA.into(), SUBTITLES.into()])
}

impl Shelf {
    /// What an addon said of itself is remembered. One never seen before is waited for when there is no other, or when `patient`;
    /// else it is silent until `renew`.
    pub async fn open(file: PathBuf, patient: bool) -> Result<Self> {
        let (web, all, mut known) = (Web::new()?, addresses(&file)?, known(&file));
        let new: Vec<_> = all.iter().filter(|b| !known.contains_key(*b)).cloned().collect();
        let mut why = HashMap::new();
        if patient || new.len() == all.len() {
            let asked = new.iter().map(|b| {
                let (web, b) = (web.clone(), b.clone());
                async move { timeout(FIRST, web.manifest(&b)).await.unwrap_or_else(|_| Err(late())) }
            });
            every(asked.enumerate(), |i, m| match m {
                Ok(m) => drop(known.insert(new[i].clone(), m)),
                Err(e) => drop(why.insert(new[i].clone(), format!("{e:#}"))),
            })
            .await;
        }
        let (mut addons, mut silent) = (vec![], vec![]);
        for b in &all {
            match known.get(b).map(|m| Addon::new(b, m.clone())) {
                Some(Ok(a)) => addons.push(a),
                Some(Err(e)) => silent.push((b.clone(), format!("{e:#}"))),
                None => silent.push((b.clone(), why.remove(b).unwrap_or_else(|| late().to_string()))),
            }
        }
        let s = Self { web, addons, silent, ill: Arc::default(), file };
        if !new.is_empty() {
            s.remember(known);
        }
        Ok(s)
    }

    /// Every address of the list, in its order.
    pub fn all(&self) -> Vec<String> {
        addresses(&self.file).unwrap_or_default()
    }

    /// An addon was asked anew what it is. Whether that changes anything.
    pub fn renew(&mut self, base: &str, said: Result<Value>) -> bool {
        let all = self.all();
        // it may have been removed meanwhile
        if !all.iter().any(|b| b == base) {
            return false;
        }
        let got = said.and_then(|m| Ok((Addon::new(base, m.clone())?, m)));
        self.health(base, got.as_ref().err());
        let (a, m) = match got {
            Ok(x) => x,
            Err(e) => {
                self.silent.iter_mut().filter(|s| s.0 == base).for_each(|s| s.1 = format!("{e:#}"));
                return false;
            }
        };
        let mut known = known(&self.file);
        let here = self.addons.iter().any(|a| a.base == base);
        if here && known.get(base) == Some(&m) {
            return false;
        }
        known.insert(base.into(), m);
        self.remember(known);
        self.silent.retain(|s| s.0 != base);
        self.addons.retain(|a| a.base != base);
        self.addons.push(a);
        self.addons.sort_by_key(|a| all.iter().position(|b| *b == a.base));
        true
    }

    fn remember(&self, mut known: HashMap<String, Value>) {
        let Ok(all) = addresses(&self.file) else { return };
        known.retain(|b, _| all.contains(b));
        let new = self.file.with_extension(format!("{}.new", crate::serve::token()));
        let done = std::fs::write(&new, serde_json::to_vec(&known).unwrap_or_default());
        if done.and_then(|()| std::fs::rename(&new, self.file.with_extension("json"))).is_err() {
            let _ = std::fs::remove_file(new);
        }
    }

    fn health(&self, base: &str, e: Option<&anyhow::Error>) {
        let mut ill = self.ill.lock().unwrap();
        match e.filter(|e| e.is::<Down>()) {
            Some(e) => drop(ill.insert(base.into(), format!("{e:#}"))),
            None => drop(ill.remove(base)),
        }
    }

    /// Why this one gave no answer the last time it was asked.
    pub fn ill(&self, base: &str) -> Option<String> {
        self.ill.lock().unwrap().get(base).cloned()
    }

    /// `add` in one go.
    pub async fn add(&mut self, pasted: &str) -> Result<&Addon> {
        let m = self.web.manifest(&self.is_new(pasted)?).await?;
        self.enter(pasted, m)
    }

    /// Its address, when it is not in the list yet.
    pub fn is_new(&self, pasted: &str) -> Result<String> {
        let base = base_of(pasted)?;
        ensure!(!self.addons.iter().any(|a| a.base == base), "este complemento já está na lista");
        Ok(base)
    }

    /// `m`: what it says of itself.
    pub fn enter(&mut self, pasted: &str, m: Value) -> Result<&Addon> {
        let base = self.is_new(pasted)?;
        let a = Addon::new(&base, m.clone())?;
        // it would be there and know nothing
        ensure!(
            m["behaviorHints"]["configurationRequired"] != true,
            "{} precisa ser configurado antes: abra o site dele, configure e cole aqui o endereço que ele der",
            a.manifest.name
        );
        let mut all = addresses(&self.file)?;
        if !all.contains(&base) {
            all.push(base.clone());
        }
        self.save(&all)?;
        let mut known = known(&self.file);
        known.insert(base.clone(), m);
        self.remember(known);
        self.silent.retain(|s| s.0 != base);
        self.addons.push(a);
        self.addons.last().context("vazio")
    }

    pub fn remove(&mut self, base: &str) -> Result<()> {
        let mut all = addresses(&self.file)?;
        all.retain(|b| b != base);
        self.save(&all)?;
        self.addons.retain(|a| a.base != base);
        self.silent.retain(|s| s.0 != base);
        self.remember(known(&self.file));
        Ok(())
    }

    fn save(&self, all: &[String]) -> Result<()> {
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d)?;
        }
        // whole or not at all
        let new = self.file.with_extension(format!("{}.new", crate::serve::token()));
        let write = || {
            use std::io::Write;
            let mut f = std::fs::File::create(&new)?;
            f.write_all(all.iter().map(|b| format!("{b}\n")).collect::<String>().as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&new, &self.file)
        };
        Ok(write().inspect_err(|_| drop(std::fs::remove_file(&new)))?)
    }

    /// Titles by name, each once, those that fit best first. `tell`: all there are so far, whenever an addon answered.
    pub async fn search(&self, what: &str, mut tell: impl FnMut(&[Hit])) -> Found<Hit> {
        let of: Vec<_> = self
            .addons
            .iter()
            .enumerate()
            .flat_map(|(i, a)| a.found_in().take(CATALOGS).map(move |c| (i, a, c)))
            .collect();
        let asked = of.iter().map(|&(i, a, c)| {
            let (web, a, c, s) = (self.web.clone(), a.clone(), c.clone(), what.to_string());
            (i, async move {
                let got = timeout(SEARCH, web.catalog(&a, &c, &[("search", s.as_str())])).await;
                got.unwrap_or_else(|_| Err(late()))
            })
        });
        let (mut got, mut bad) = (vec![vec![]; of.len()], vec![]);
        every(asked, |i, r| {
            let a = of[i].1;
            self.health(&a.base, r.as_ref().err());
            match r {
                Ok(r) if r.is_empty() => {}
                Ok(r) => {
                    got[i] = r;
                    tell(&ranked(what, &got));
                }
                Err(e) => bad.push(format!("{}: {e:#}", a.manifest.name)),
            }
        })
        .await;
        (ranked(what, &got), bad)
    }

    /// The catalogs one can look through.
    pub fn lists(&self) -> impl Iterator<Item = (&Addon, &Catalog)> {
        self.addons.iter().flat_map(|a| a.lists().take(CATALOGS).map(move |c| (a, c)))
    }

    /// One of them from its title number `skip` on. Nothing when it has no more.
    pub async fn browse(&self, (a, c): (&Addon, &Catalog), genre: &str, skip: usize) -> Result<Vec<Meta>> {
        let from = skip.to_string();
        let mut extra = vec![];
        if !genre.is_empty() {
            extra.push(("genre", genre));
        }
        if skip > 0 {
            if !c.takes("skip") {
                return Ok(vec![]);
            }
            extra.push(("skip", &from));
        }
        self.web.catalog(a, c, &extra).await
    }

    /// By the first addon of the list that knows it, but for one that lets us wait while another has answered.
    pub async fn meta(&self, kind: &str, id: &str) -> Result<Meta> {
        let of: Vec<_> = self.addons.iter().filter(|a| a.knows("meta", kind, id)).collect();
        let mut set = JoinSet::new();
        for (i, a) in of.iter().enumerate() {
            let (web, a, kind, id) = (self.web.clone(), (*a).clone(), kind.to_string(), id.to_string());
            set.spawn(async move { (i, web.meta(&a, &kind, &id).await) });
        }
        let mut got: Vec<Option<Result<Meta>>> = of.iter().map(|_| None).collect();
        let mut until = None;
        while !matches!(got.iter().find(|g| !matches!(g, Some(Err(_)))), None | Some(Some(Ok(_)))) {
            let next = match until {
                Some(t) => timeout_at(t, set.join_next()).await.unwrap_or(None),
                None => set.join_next().await,
            };
            let Some(next) = next else { break };
            let Ok((i, r)) = next else { continue };
            self.health(&of[i].base, r.as_ref().err());
            if r.is_ok() {
                until.get_or_insert(Instant::now() + BETTER);
            }
            got[i] = Some(r);
        }
        let mut last = None;
        for r in got.into_iter().flatten() {
            match r {
                Ok(m) => return Ok(m),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("nenhum complemento conhece este título")))
    }

    /// Where it can be seen, with the name of the addon that says so; the same torrent only once. `tell`: what each
    /// addon adds, as they answer.
    pub async fn streams(
        &self,
        kind: &str,
        id: &str,
        mut tell: impl FnMut(&[(String, Stream)]),
    ) -> Found<(String, Stream)> {
        let mut seen = HashSet::new();
        let ask = |web: Web, a: Addon| {
            let (kind, id) = (kind.to_string(), id.to_string());
            async move { web.streams(&a, &kind, &id).await }
        };
        self.each("stream", kind, id, ask, |a, all| {
            let new: Vec<_> = all
                .into_iter()
                .filter(|s| match s.play() {
                    Some(Play::Torrent(w)) => seen.insert((w.hash, w.file)),
                    p => p.is_some(),
                })
                .map(|s| (a.manifest.name.clone(), s))
                .collect();
            if !new.is_empty() {
                tell(&new);
            }
            new
        })
        .await
    }

    /// Subtitles, each with the addon that tells of them; `tell` as with the streams.
    pub async fn texts(&self, kind: &str, id: &str, about: &[(&str, &str)], mut tell: impl FnMut(Vec<(Addon, Text)>)) {
        let about: Vec<_> = about.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let ask = |web: Web, a: Addon| {
            let (about, kind, id) = (about.clone(), kind.to_string(), id.to_string());
            async move {
                let about: Vec<_> = about.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                web.texts(&a, &kind, &id, &about).await
            }
        };
        self.each("subtitles", kind, id, ask, |a, all| {
            if !all.is_empty() {
                tell(all.into_iter().take(500).map(|t| (a.clone(), t)).collect());
            }
            Vec::<()>::new()
        })
        .await;
    }

    /// Asks every addon that knows `what`; what `hear` makes of the answers comes in the order of the addons.
    async fn each<T: Send + 'static, U, F: Future<Output = Result<Vec<T>>> + Send + 'static>(
        &self,
        what: &str,
        kind: &str,
        id: &str,
        ask: impl Fn(Web, Addon) -> F,
        mut hear: impl FnMut(&Addon, Vec<T>) -> Vec<U>,
    ) -> Found<U> {
        let of: Vec<_> = self.addons.iter().filter(|a| a.knows(what, kind, id)).collect();
        let asked = of.iter().map(|a| ask(self.web.clone(), (*a).clone()));
        let (mut got, mut bad) = (vec![], vec![]);
        every(asked.enumerate(), |i, r| {
            self.health(&of[i].base, r.as_ref().err());
            match r {
                Ok(r) => got.push((i, hear(of[i], r))),
                Err(e) => bad.push(format!("{}: {e:#}", of[i].manifest.name)),
            }
        })
        .await;
        got.sort_by_key(|x| x.0);
        (got.into_iter().flat_map(|x| x.1).collect(), bad)
    }
}

fn late() -> anyhow::Error {
    Down("demorou demais para responder".into()).into()
}

/// What the addons of the list said of themselves the last time. It may carry keys, as the list does.
fn known(file: &Path) -> HashMap<String, Value> {
    std::fs::read(file.with_extension("json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// All at the same time (within reason: each comes with whose turn it takes). `hear` is told every answer as it comes,
/// with the place of its question.
async fn every<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(
    asked: impl IntoIterator<Item = (usize, F)>,
    mut hear: impl FnMut(usize, Result<T>),
) {
    let mut turns = HashMap::new();
    let mut set = JoinSet::new();
    for (i, (whose, f)) in asked.into_iter().enumerate() {
        let turns = turns.entry(whose).or_insert_with(|| Arc::new(Semaphore::new(AT_ONCE))).clone();
        set.spawn(async move {
            let _turn = turns.acquire().await;
            (i, f.await)
        });
    }
    while let Some(r) = set.join_next().await {
        if let Ok((i, r)) = r {
            hear(i, r);
        }
    }
}

/// A title that was found, and how well its name fits: 0 is the very name.
#[derive(Clone)]
pub struct Hit {
    pub meta: Meta,
    pub fit: usize,
}

/// Small letters without accents, one space between words.
fn bare(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        let c = match c {
            'à'..='å' => 'a',
            'ç' => 'c',
            'è'..='ë' => 'e',
            'ì'..='ï' => 'i',
            'ñ' => 'n',
            'ò'..='ö' | 'ø' => 'o',
            'ù'..='ü' => 'u',
            'ý' | 'ÿ' => 'y',
            '\'' | '’' => continue,
            c if c.is_alphanumeric() => c,
            _ => ' ',
        };
        if c != ' ' || !out.is_empty() && !out.ends_with(' ') {
            out.push(c);
        }
    }
    out.trim_end().into()
}

/// Without "The" at its start.
fn core(s: &str) -> &str {
    let first = ["the ", "a ", "an ", "o ", "os ", "as ", "um ", "uma ", "el ", "la "];
    first.iter().find_map(|a| s.strip_prefix(a)).unwrap_or(s)
}

/// Both `bare`.
fn fit(what: &str, name: &str) -> usize {
    let starts = |n: &str, w: &str| n.strip_prefix(w).map(|rest| rest.starts_with(' '));
    let either = |is: &dyn Fn(&str, &str) -> bool| is(name, what) || is(core(name), core(what));
    if either(&|n, w| n == w) {
        0
    } else if either(&|n, w| starts(n, w) == Some(true)) {
        1
    } else if either(&|n, w| starts(n, w).is_some()) {
        2
    } else if format!(" {name}").contains(&format!(" {what}")) {
        3
    } else if what.split(' ').all(|w| name.split(' ').any(|n| n.starts_with(w))) {
        4
    } else {
        5
    }
}

/// `got`: the answer of each catalog. Those that fit alike stand as their catalogs have them, one of each in turn.
/// Nobody looks through more, and each answer of an addon sends them all anew.
const FOUND: usize = 600;

fn ranked(what: &str, got: &[Vec<Meta>]) -> Vec<Hit> {
    let what = bare(what);
    let mut all: Vec<_> = got
        .iter()
        .enumerate()
        .flat_map(|(c, l)| l.iter().enumerate().map(move |(at, m)| (at, c, m)))
        .map(|(at, c, m)| (fit(&what, &bare(&m.name)), at, c, m))
        .collect();
    all.sort_by_key(|x| (x.0, x.1, x.2));
    all.truncate(FOUND);
    let group = |m: &Meta| if m.kind == "anime" { "series".to_string() } else { m.kind.clone() };
    let own = |m: &Meta| m.id.starts_with("tt");
    let (mut ids, mut works) = (HashSet::new(), HashMap::<_, usize>::new());
    let mut out: Vec<Hit> = vec![];
    for (fit, _, _, m) in all {
        if !ids.insert((m.kind.clone(), m.id.clone())) {
            continue;
        }
        let year: String = m.year.chars().take(4).collect();
        let work = (group(m), bare(&m.name), year);
        // the same under the name of another service: the one of IMDb is what most addons know
        if !work.2.is_empty()
            && let Some(&i) = works.get(&work)
            && !(own(m) && own(&out[i].meta))
        {
            let was = &mut out[i].meta;
            let poster = if was.poster.is_empty() { m.poster.clone() } else { was.poster.clone() };
            if own(m) {
                *was = m.clone();
            }
            was.poster = poster;
            continue;
        }
        works.entry(work).or_insert(out.len());
        out.push(Hit { meta: m.clone(), fit });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, kind: &str, name: &str, year: &str) -> Meta {
        Meta { id: id.into(), kind: kind.into(), name: name.into(), year: year.into(), ..Default::default() }
    }

    #[test]
    fn the_very_name_comes_first() {
        let films = vec![m("tt1", "movie", "El Camino", "2019"), m("tt2", "movie", "The Bad News: Breaking", "1977")];
        let series =
            vec![m("tt3", "series", "Fixing Breaking Bad", "2013"), m("tt4", "series", "Breaking Bad", "2008")];
        let of = |w: &str, g: &[Vec<Meta>]| ranked(w, g).iter().map(|h| (h.meta.id.clone(), h.fit)).collect::<Vec<_>>();
        let is = |a: &[(&str, usize)]| a.iter().map(|x| (x.0.to_string(), x.1)).collect::<Vec<_>>();
        let all = [films, series];
        assert_eq!(of("breaking  BAD", &all), is(&[("tt4", 0), ("tt3", 3), ("tt2", 4), ("tt1", 5)]));
        assert_eq!(of("breaking b", &all)[0], ("tt4".into(), 2));
        assert_eq!(fit("matrix", "the matrix"), 0);
        assert_eq!((fit("batman", "batman begins"), fit("batm", "the batman")), (1, 2));
        assert_eq!(bare("  Homem-Aranha: Através do CORAÇÃO’s "), "homem aranha atraves do coracaos");
    }

    #[test]
    fn a_title_of_two_services_is_there_once() {
        let mut one = m("tmdb:603", "movie", "Matrix", "1999");
        one.poster = "p".into();
        let got = [vec![one, m("tmdb:9", "movie", "Matrix", "")], vec![m("tt1", "movie", "Matrix", "1999-")]];
        let all = ranked("matrix", &got);
        assert_eq!(all.iter().map(|h| h.meta.id.as_str()).collect::<Vec<_>>(), ["tt1", "tmdb:9"]);
        assert_eq!(all[0].meta.poster, "p");
        // two films may well have the same name in the same year
        let got =
            [vec![m("tt1", "movie", "Um", "2001"), m("tt2", "movie", "Um", "2001"), m("tt1", "movie", "Um", "2001")]];
        assert_eq!(ranked("um", &got).len(), 2);
    }

    /// The addresses may carry keys nobody has written down elsewhere.
    #[test]
    fn a_list_that_cannot_be_read_is_not_written_over() {
        let file = std::env::temp_dir().join(format!("cine-list-{}.txt", crate::serve::token()));
        assert_eq!(addresses(&file).unwrap(), [CINEMETA, SUBTITLES], "there is none yet");
        std::fs::create_dir(&file).unwrap();
        assert!(addresses(&file).is_err());
        std::fs::remove_dir(&file).unwrap();
    }
}
