//! The addons the user registered, asked all at once.
use crate::addon::{Addon, Catalog, Meta, Stream, Text, Web, base_of};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::{sync::Semaphore, task::JoinSet};

const CATALOGS: usize = 40; // asked of one addon
const AT_ONCE: usize = 32;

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
    file: PathBuf,
}

/// Answers, and the addons that gave none.
pub type Found<T> = (Vec<T>, Vec<String>);

fn addresses(file: &Path) -> Vec<String> {
    match std::fs::read_to_string(file) {
        Ok(s) => s.lines().filter_map(|l| base_of(l).ok()).collect(),
        Err(_) => vec![CINEMETA.into(), SUBTITLES.into()],
    }
}

impl Shelf {
    pub async fn open(file: PathBuf) -> Result<Self> {
        let (web, all) = (Web::new()?, addresses(&file));
        let got = every(all.iter().map(|b| {
            let (web, b) = (web.clone(), b.clone());
            async move { web.addon(&b).await }
        }))
        .await;
        let (mut addons, mut silent) = (vec![], vec![]);
        for (base, a) in all.into_iter().zip(got) {
            match a {
                Ok(a) => addons.push(a),
                Err(e) => silent.push((base, format!("{e:#}"))),
            }
        }
        Ok(Self { web, addons, silent, file })
    }

    pub async fn add(&mut self, pasted: &str) -> Result<&Addon> {
        let base = base_of(pasted)?;
        ensure!(!self.addons.iter().any(|a| a.base == base), "este complemento já está na lista");
        let a = self.web.addon(&base).await?;
        let mut all = addresses(&self.file);
        if !all.contains(&base) {
            all.push(base);
        }
        self.save(&all)?;
        self.addons.push(a);
        self.addons.last().context("vazio")
    }

    pub fn remove(&mut self, base: &str) -> Result<()> {
        let mut all = addresses(&self.file);
        all.retain(|b| b != base);
        self.save(&all)?;
        self.addons.retain(|a| a.base != base);
        self.silent.retain(|s| s.0 != base);
        Ok(())
    }

    fn save(&self, all: &[String]) -> Result<()> {
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d)?;
        }
        // whole or not at all
        let new = self.file.with_extension("new");
        std::fs::write(&new, all.iter().map(|b| format!("{b}\n")).collect::<String>())?;
        Ok(std::fs::rename(new, &self.file)?)
    }

    /// Titles by name, each once, in the order of the addons.
    pub async fn search(&self, what: &str) -> Found<Meta> {
        let ask = self.addons.iter().flat_map(|a| a.found_in().take(CATALOGS).map(move |c| (a, c)));
        let (names, asked): (Vec<_>, Vec<_>) = ask
            .map(|(a, c)| {
                let (web, a, c, s) = (self.web.clone(), a.clone(), c.clone(), what.to_string());
                let name = a.manifest.name.clone();
                (name, async move { web.catalog(&a, &c, &[("search", s.as_str())]).await })
            })
            .unzip();
        let (all, bad) = joined(names, every(asked).await);
        let mut seen = HashSet::new();
        (all.into_iter().filter(|m| seen.insert((m.kind.clone(), m.id.clone()))).collect(), bad)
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

    pub async fn meta(&self, kind: &str, id: &str) -> Result<Meta> {
        let mut last = None;
        for a in self.addons.iter().filter(|a| a.knows("meta", kind, id)) {
            match self.web.meta(a, kind, id).await {
                Ok(m) => return Ok(m),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("nenhum complemento conhece este título")))
    }

    /// Where it can be seen, with the name of the addon that says so.
    pub async fn streams(&self, kind: &str, id: &str) -> Found<(String, Stream)> {
        let (names, asked): (Vec<_>, Vec<_>) = self
            .addons
            .iter()
            .filter(|a| a.knows("stream", kind, id))
            .map(|a| {
                let (web, a, kind, id) = (self.web.clone(), a.clone(), kind.to_string(), id.to_string());
                let name = a.manifest.name.clone();
                (name.clone(), async move {
                    let s = web.streams(&a, &kind, &id).await?;
                    Ok(s.into_iter().filter(|s| s.play().is_some()).map(|s| (name.clone(), s)).collect())
                })
            })
            .unzip();
        joined(names, every(asked).await)
    }
}

impl Shelf {
    /// Subtitles, each with the addon that tells of them.
    pub async fn texts(&self, kind: &str, id: &str, about: &[(&str, &str)]) -> Found<(Addon, Text)> {
        let about: Vec<_> = about.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let (names, asked): (Vec<_>, Vec<_>) = self
            .addons
            .iter()
            .filter(|a| a.knows("subtitles", kind, id))
            .map(|a| {
                let (web, a, kind, id) = (self.web.clone(), a.clone(), kind.to_string(), id.to_string());
                let about = about.clone();
                (a.manifest.name.clone(), async move {
                    let about: Vec<_> = about.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
                    let t = web.texts(&a, &kind, &id, &about).await?;
                    Ok(t.into_iter().take(500).map(|t| (a.clone(), t)).collect())
                })
            })
            .unzip();
        joined(names, every(asked).await)
    }
}

fn joined<T>(names: Vec<String>, got: Vec<Result<Vec<T>>>) -> Found<T> {
    let (mut all, mut bad) = (vec![], vec![]);
    for (name, r) in names.into_iter().zip(got) {
        match r {
            Ok(r) => all.extend(r),
            Err(e) => bad.push(format!("{name}: {e:#}")),
        }
    }
    (all, bad)
}

/// All at the same time (within reason), the answers in the order of the questions.
async fn every<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(
    asked: impl IntoIterator<Item = F>,
) -> Vec<Result<T>> {
    let turns = Arc::new(Semaphore::new(AT_ONCE));
    let mut set = JoinSet::new();
    for (i, f) in asked.into_iter().enumerate() {
        let turns = turns.clone();
        set.spawn(async move {
            let _turn = turns.acquire().await;
            (i, f.await)
        });
    }
    let mut all: Vec<_> = set.join_all().await;
    all.sort_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}
