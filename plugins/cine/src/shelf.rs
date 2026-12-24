//! The addons the user registered, asked all at once.
use crate::addon::{Addon, Meta, Stream, Web, base_of};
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
        Err(_) => vec![CINEMETA.into()],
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
        self.look(Some(what)).await
    }

    /// What the addons put forward by themselves.
    pub async fn front(&self) -> Found<Meta> {
        self.look(None).await
    }

    async fn look(&self, search: Option<&str>) -> Found<Meta> {
        let ask = self.addons.iter().flat_map(|a| a.catalogs(search.is_some()).take(CATALOGS).map(move |c| (a, c)));
        let (names, asked): (Vec<_>, Vec<_>) = ask
            .map(|(a, c)| {
                let (web, a, c, s) = (self.web.clone(), a.clone(), c.clone(), search.map(String::from));
                let name = a.manifest.name.clone();
                (name, async move {
                    let extra: Vec<_> = s.iter().map(|s| ("search", s.as_str())).collect();
                    web.catalog(&a, &c, &extra).await
                })
            })
            .unzip();
        let (all, bad) = joined(names, every(asked).await);
        let mut seen = HashSet::new();
        (all.into_iter().filter(|m| seen.insert((m.kind.clone(), m.id.clone()))).collect(), bad)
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
