//! Who watches: what each has begun, has seen and wants to see. No account and no password: a file on this computer,
//! from which someone is gone with everything about them once they are removed.
use crate::queue::Like;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

const MOST: usize = 8; // people
const BEGUN: usize = 60; // titles somebody watches at the same time
const MINE: usize = 1000;
pub const COLOURS: u64 = 8;
pub const FACES: u64 = 9; // the first is their initial

/// A title, as much of it as its card shows.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    pub kind: String,
    pub id: String,
    pub name: String,
    pub year: String,
    pub rating: String,
    pub poster: String,
}

/// An episode: its id, season and number.
pub type Part = (String, u64, u64);

/// What is played: of which title, and what comes after it.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Show {
    pub card: Card,
    pub part: Option<Part>,
    pub next: Option<Part>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Begun {
    card: Card,
    part: Option<Part>,
    /// In seconds; both 0 for an episode that is the next one to see.
    pos: u64,
    len: u64,
    /// The source it was seen from.
    like: Option<Like>,
    when: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Person {
    n: u64,
    name: String,
    colour: u64,
    face: u64,
    /// The latest first, both.
    begun: Vec<Begun>,
    mine: Vec<Card>,
    /// By title: the ids of its episodes, or its own.
    seen: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Book {
    /// The highest number ever given: none is given twice.
    last: u64,
    all: Vec<Person>,
}

pub struct People {
    file: PathBuf,
    /// Who sits there now. None: to be asked.
    now: Mutex<Option<u64>>,
}

fn name_of(name: &str) -> Result<String> {
    let n: String = name.split_whitespace().collect::<Vec<_>>().join(" ").chars().filter(|c| !c.is_control()).collect();
    ensure!(!n.is_empty(), "o perfil precisa de um nome");
    Ok(n.chars().take(24).collect())
}

fn key(kind: &str, id: &str) -> String {
    format!("{kind}:{id}")
}

/// Seen as good as whole: only the names of those who made it are left.
fn over(pos: u64, len: u64) -> bool {
    pos + (len / 20).max(20) >= len
}

impl People {
    pub fn new(home: &Path) -> Self {
        Self { file: home.join("perfis.json"), now: Mutex::new(None) }
    }

    /// An error when it is there but cannot be read now: that is not an empty one.
    fn read(&self) -> Result<Book> {
        let one = || Book { last: 1, all: vec![Person { n: 1, name: "Perfil 1".into(), ..Default::default() }] };
        let all = match std::fs::read(&self.file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(one()),
            r => r.context("não foi possível ler os perfis")?,
        };
        match serde_json::from_slice::<Book>(&all) {
            Ok(b) if !b.all.is_empty() => Ok(b),
            _ => {
                std::fs::rename(&self.file, self.file.with_extension("ruim"))?;
                Ok(one())
            }
        }
    }

    /// `f` tells whether there is something to write down.
    fn change<T>(&self, f: impl FnOnce(&mut Book) -> Result<(T, bool)>) -> Result<T> {
        // held: two changes at once would lose one
        let _one = self.now.lock().unwrap();
        // a film may still run under the engine of a window that was closed
        let lock = self.file.with_extension("lock");
        let lock = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(lock);
        let lock = lock.context("não foi possível abrir os perfis")?;
        lock.lock()?;
        let mut b = self.read()?;
        let (r, new) = f(&mut b)?;
        if new {
            use std::io::Write;
            let to = self.file.with_extension(format!("{}.new", crate::serve::token()));
            let write = || -> Result<()> {
                let mut f = std::fs::File::create(&to)?;
                f.write_all(&serde_json::to_vec(&b)?)?;
                f.sync_all()?;
                Ok(std::fs::rename(&to, &self.file)?)
            };
            write().inspect_err(|_| drop(std::fs::remove_file(&to))).context("o disco não aceitou os perfis")?;
        }
        Ok(r)
    }

    /// Who sits there; with one person alone there is nothing to ask.
    pub fn now(&self) -> Option<u64> {
        let b = self.read().ok()?;
        let now = *self.now.lock().unwrap();
        now.filter(|n| b.all.iter().any(|p| p.n == *n)).or_else(|| (b.all.len() == 1).then(|| b.all[0].n))
    }

    pub fn view(&self) -> Result<Value> {
        let b = self.read()?;
        let all: Vec<_> =
            b.all.iter().map(|p| json!({ "n": p.n, "name": p.name, "colour": p.colour, "face": p.face })).collect();
        Ok(json!({ "now": self.now(), "all": all, "most": MOST }))
    }

    pub fn sit(&self, n: u64) -> Result<()> {
        ensure!(self.read()?.all.iter().any(|p| p.n == n), "este perfil não existe mais");
        *self.now.lock().unwrap() = Some(n);
        Ok(())
    }

    pub fn add(&self, name: &str, colour: Option<u64>, face: u64) -> Result<()> {
        let name = name_of(name)?;
        // whoever sat there alone goes on sitting there
        let now = self.now();
        self.change(|b| {
            ensure!(b.all.len() < MOST, "já há {MOST} perfis");
            ensure!(
                !b.all.iter().any(|p| p.name.to_lowercase() == name.to_lowercase()),
                "já há um perfil com este nome"
            );
            b.last += 1;
            let free = || (0..COLOURS).find(|c| !b.all.iter().any(|p| p.colour == *c)).unwrap_or(0);
            let colour = colour.map_or_else(free, |c| c % COLOURS);
            b.all.push(Person { n: b.last, name, colour, face: face % FACES, ..Default::default() });
            Ok(((), true))
        })?;
        *self.now.lock().unwrap() = now;
        Ok(())
    }

    pub fn edit(&self, n: u64, name: Option<&str>, colour: Option<u64>, face: Option<u64>) -> Result<()> {
        let name = name.map(name_of).transpose()?;
        self.change(|b| {
            let twice = |x: &String| b.all.iter().any(|p| p.n != n && p.name.to_lowercase() == x.to_lowercase());
            ensure!(!name.as_ref().is_some_and(twice), "já há um perfil com este nome");
            let p = b.all.iter_mut().find(|p| p.n == n).context("este perfil não existe mais")?;
            if let Some(x) = name {
                p.name = x;
            }
            if let Some(c) = colour {
                p.colour = c % COLOURS;
            }
            if let Some(f) = face {
                p.face = f % FACES;
            }
            Ok(((), true))
        })
    }

    pub fn part(&self, n: u64) -> Result<()> {
        self.change(|b| {
            ensure!(b.all.len() > 1, "o último perfil não pode ser apagado");
            b.all.retain(|p| p.n != n);
            Ok(((), true))
        })
    }

    fn of<T>(&self, who: Option<u64>, f: impl FnOnce(&Person) -> T) -> Option<T> {
        let b = self.read().ok()?;
        b.all.iter().find(|p| Some(p.n) == who).map(f)
    }

    fn mine<T>(&self, who: Option<u64>, f: impl FnOnce(&mut Person) -> (T, bool)) -> Result<T> {
        self.change(|b| {
            Ok(f(b.all.iter_mut().find(|p| Some(p.n) == who).context("escolha primeiro quem está assistindo")?))
        })
    }

    /// The two lists of whoever sits there.
    pub fn own(&self) -> Value {
        let all = self.of(self.now(), |p| {
            let begun: Vec<_> = p
                .begun
                .iter()
                .map(|b| {
                    let mut v = serde_json::to_value(&b.card).unwrap_or_default();
                    v["part"] = json!(b.part);
                    v["pos"] = b.pos.into();
                    v["len"] = b.len.into();
                    v
                })
                .collect();
            json!({ "begun": begun, "mine": p.mine })
        });
        all.unwrap_or_else(|| json!({ "begun": [], "mine": [] }))
    }

    /// What there was between them and this title.
    pub fn past(&self, kind: &str, id: &str) -> Value {
        let all = self.of(self.now(), |p| {
            let b = p.begun.iter().find(|b| b.card.kind == kind && b.card.id == id);
            json!({
                "mine": p.mine.iter().any(|c| c.kind == kind && c.id == id),
                "seen": p.seen.get(&key(kind, id)),
                "part": b.and_then(|b| b.part.clone()),
                "pos": b.map_or(0, |b| b.pos),
                "len": b.map_or(0, |b| b.len),
            })
        });
        all.unwrap_or(Value::Null)
    }

    /// Onto the list, or off it.
    pub fn want(&self, card: Card, on: bool) -> Result<()> {
        ensure!(!card.id.is_empty() && !card.kind.is_empty(), "que título?");
        self.mine(self.now(), |p| {
            p.mine.retain(|c| (&c.kind, &c.id) != (&card.kind, &card.id));
            if on {
                p.mine.insert(0, card);
                p.mine.truncate(MINE);
            }
            ((), true)
        })
    }

    /// Not to be gone on with.
    pub fn leave(&self, kind: &str, id: &str) -> Result<()> {
        self.mine(self.now(), |p| {
            p.begun.retain(|b| b.card.kind != kind || b.card.id != id);
            ((), true)
        })
    }

    /// The source `id`, a film or an episode, was last seen from; for an episode never seen, the one of its series.
    pub fn like(&self, kind: &str, id: &str) -> Option<Like> {
        self.of(self.now(), |p| {
            let of = |b: &&Begun| {
                b.card.kind == kind
                    && (b.card.id == id || id.strip_prefix(&b.card.id).is_some_and(|rest| rest.starts_with(':')))
            };
            p.begun.iter().find(of).and_then(|b| b.like.clone())
        })?
    }

    /// Where `who` left it; 0 when it was not begun.
    pub fn place(&self, who: Option<u64>, show: &Show) -> u64 {
        let c = &show.card;
        let of = |b: &&Begun| b.card.kind == c.kind && b.card.id == c.id && b.part == show.part;
        self.of(who, |p| p.begun.iter().find(of).map_or(0, |b| b.pos)).unwrap_or(0)
    }

    /// The player is at `pos` of `len` seconds. Whether that is something new to tell.
    pub fn at(&self, who: Option<u64>, show: &Show, like: &Like, pos: u64, len: u64) -> Result<bool> {
        // a few seconds say nothing yet, and a trailer never does
        if len < 300 || pos < 30 || show.card.id.is_empty() {
            return Ok(false);
        }
        self.mine(who, |p| {
            let c = &show.card;
            let i = p.begun.iter().position(|b| b.card.kind == c.kind && b.card.id == c.id);
            let was = i.map(|i| p.begun.remove(i));
            let mut new = Begun {
                card: c.clone(),
                part: show.part.clone(),
                pos,
                len,
                like: Some(like.clone()),
                when: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            };
            let mut first = false;
            if over(pos, len) {
                let id = show.part.as_ref().map_or(&c.id, |x| &x.0);
                first = p.seen.entry(key(&c.kind, &c.id)).or_default().insert(id.clone());
                (new.part, new.pos, new.len) = (show.next.clone(), 0, 0);
            }
            if !over(pos, len) || show.next.is_some() {
                p.begun.insert(0, new);
                p.begun.truncate(BEGUN);
            }
            // the names at the end of the last one: it is off the list already
            let gone = i.is_none() && over(pos, len) && show.next.is_none() && !first;
            let same = i == Some(0)
                && was
                    .zip(p.begun.first())
                    .is_some_and(|(a, b)| a.part == b.part && a.pos == b.pos && a.card == b.card);
            (!same && !gone, !same && !gone)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        let d = std::env::temp_dir().join(format!("cine-people-{}", crate::serve::token()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn show(id: &str, n: u64, next: Option<u64>) -> Show {
        let part = |n: u64| (format!("{id}:1:{n}"), 1, n);
        let card = Card { kind: "series".into(), id: id.into(), name: id.into(), ..Default::default() };
        Show { card, part: Some(part(n)), next: next.map(part) }
    }

    #[test]
    fn each_has_their_own() {
        let home = home();
        let p = People::new(&home);
        let like = Like::default();
        assert_eq!(p.now(), Some(1), "one alone is not asked");
        assert!(p.at(p.now(), &show("tt1", 1, Some(2)), &like, 600, 3000).unwrap());
        assert!(!p.at(p.now(), &show("tt1", 1, Some(2)), &like, 600, 3000).unwrap(), "nothing new");
        p.add("  Ana  Maria ", None, 0).unwrap();
        assert!(p.add("ana maria", None, 0).is_err() && p.add(" ", None, 0).is_err());
        assert_eq!((p.now(), People::new(&home).now()), (Some(1), None), "with two it is asked at the next start");
        p.sit(2).unwrap();
        assert_eq!(p.own(), json!({ "begun": [], "mine": [] }));
        let film = Card { kind: "movie".into(), id: "tt9".into(), name: "Um".into(), ..Default::default() };
        p.want(film.clone(), true).unwrap();
        p.want(film.clone(), true).unwrap();
        assert_eq!((p.own()["mine"].as_array().unwrap().len(), &p.past("movie", "tt9")["mine"]), (1, &json!(true)));
        // the film of the one who sat there before goes on
        p.at(Some(1), &show("tt1", 1, Some(2)), &like, 900, 3000).unwrap();
        p.sit(1).unwrap();
        assert_eq!(p.own()["begun"][0]["pos"], 900);
        assert_eq!(p.own()["mine"], json!([]));
        p.edit(2, Some("Bia"), Some(9), Some(FACES + 2)).unwrap();
        assert_eq!(p.view().unwrap()["all"][1]["face"], 2);
        assert!(p.edit(2, Some("perfil 1"), None, None).is_err());
        assert_eq!(p.view().unwrap()["all"][1], json!({ "n": 2, "name": "Bia", "colour": 1, "face": 2 }));
        p.part(2).unwrap();
        assert!(p.part(1).is_err() && p.sit(2).is_err());
        p.add("Caio", Some(5), 3).unwrap();
        assert_eq!(p.view().unwrap()["all"][1]["n"], 3, "a number is not given twice");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_series_goes_on_with_the_next_episode() {
        let home = home();
        let p = People::new(&home);
        let like = Like::default();
        let at = |s: &Show, pos| p.at(Some(1), s, &like, pos, 3000).unwrap();
        assert!(!at(&show("tt1", 1, Some(2)), 10), "just begun");
        assert!(at(&show("tt1", 1, Some(2)), 1500) && at(&show("tt2", 7, None), 100));
        assert_eq!(p.own()["begun"][0]["id"], "tt2");
        assert!(at(&show("tt1", 1, Some(2)), 2900));
        let past = p.past("series", "tt1");
        assert_eq!((&past["part"][2], &past["pos"], &past["seen"]), (&json!(2), &json!(0), &json!(["tt1:1:1"])));
        assert_eq!((p.place(Some(1), &show("tt2", 7, None)), p.place(Some(1), &show("tt2", 8, None))), (100, 0));
        assert!(p.like("series", "tt1:1:2").is_some() && p.like("series", "tt11:1:2").is_none());
        // the last one: over
        at(&show("tt2", 7, None), 2990);
        assert_eq!(p.own()["begun"].as_array().unwrap().len(), 1);
        assert_eq!(p.past("series", "tt2")["seen"], json!(["tt2:1:7"]));
        p.leave("series", "tt1").unwrap();
        assert_eq!(p.own()["begun"], json!([]));
        // a file that is broken is put aside, not written over
        std::fs::write(home.join("perfis.json"), "{").unwrap();
        assert_eq!(p.now(), Some(1));
        assert!(home.join("perfis.ruim").is_file());
        std::fs::remove_dir_all(home).unwrap();
    }

    /// A film that outlives its window writes down its place while another window is open.
    #[test]
    fn two_programs_lose_nothing_of_each_other() {
        let home = home();
        let all: Vec<_> = (0..4)
            .map(|t| {
                let p = People::new(&home);
                std::thread::spawn(move || {
                    for i in 0..10 {
                        assert!(
                            p.at(Some(1), &show(&format!("tt{t}{i}"), 1, None), &Like::default(), 600, 1200).unwrap()
                        );
                    }
                })
            })
            .collect();
        all.into_iter().for_each(|t| t.join().unwrap());
        let n = People::new(&home).own()["begun"].as_array().unwrap().len();
        assert_eq!(n, 40.min(BEGUN));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn the_names_at_the_end_are_told_once() {
        let home = home();
        let p = People::new(&home);
        let last = show("tt1", 9, None);
        assert!(p.at(Some(1), &last, &Like::default(), 600, 1200).unwrap());
        assert!(p.at(Some(1), &last, &Like::default(), 1190, 1200).unwrap());
        assert!(!p.at(Some(1), &last, &Like::default(), 1195, 1200).unwrap(), "nothing new");
        std::fs::remove_dir_all(home).unwrap();
    }
}
