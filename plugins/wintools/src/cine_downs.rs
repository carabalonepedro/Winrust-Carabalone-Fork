//! The downloads as one looks for them: films and series by their covers, a series with its seasons.
use crate::cine::Title;
use winrust_common::{t, tf};

/// Something that is downloaded for good.
#[derive(Clone, Default)]
pub struct Down {
    pub n: u64,
    pub title: String,
    pub state: String,
    pub error: String,
    /// The addon it comes from since the chosen source was no good; else empty.
    pub from: String,
    pub done: u64,
    pub total: u64,
    pub speed: f64,
    /// It could be sent to the Drive, if the user wants that.
    pub can: bool,
    /// It is on its way there.
    pub goes: bool,
    /// Bytes that are in the Drive.
    pub up: u64,
    /// The title it belongs to, and the number of the film or the episode.
    pub of: Title,
    pub id: String,
    /// Season and episode.
    pub part: Option<(u64, u64)>,
    /// How many episodes the season has; 0: not known.
    pub whole: u64,
    /// Nothing goes on for now.
    pub paused: bool,
}

impl Down {
    fn sends(&self) -> bool {
        self.state == "done" && self.up > 0
    }

    /// Something is left to do for it.
    pub fn is_left(&self) -> bool {
        matches!(self.state.as_str(), "wait" | "run") || self.state == "done" && self.goes
    }

    pub fn is_whole(&self) -> bool {
        matches!(self.state.as_str(), "sent" | "done")
    }

    /// Clicked, it is tried again.
    pub fn is_ill(&self) -> bool {
        self.state == "bad" || matches!(self.state.as_str(), "wait" | "done") && !self.error.is_empty()
    }

    /// How far it is: of what is downloaded, or of what is sent to the Drive.
    pub fn reached(&self) -> Option<(u64, u64)> {
        let n = match self.state.as_str() {
            "sent" => return None,
            "done" if self.up == 0 => return None,
            "done" => self.up,
            _ => self.done,
        };
        (self.total > 0).then_some((n, self.total))
    }

    fn percent(&self) -> Option<u64> {
        self.reached().map(|(n, all)| n.min(all) * 100 / all)
    }
}

/// A film, or all there is of a series.
#[derive(Clone, Default)]
pub struct Group {
    pub of: Title,
    pub series: bool,
    /// By their place among the downloads; episodes in their order.
    pub all: Vec<usize>,
}

impl Group {
    pub fn is(&self, kind: &str, id: &str) -> bool {
        self.of.kind == kind && self.of.id == id
    }

    /// The number of one of them, by which the cover is found again.
    pub fn first(&self, downs: &[Down]) -> u64 {
        self.all.first().and_then(|&i| downs.get(i)).map_or(0, |d| d.n)
    }

    /// Each season, with what there is of it.
    pub fn seasons(&self, downs: &[Down]) -> Vec<(u64, Vec<usize>)> {
        let mut all: Vec<(u64, Vec<usize>)> = vec![];
        for &i in &self.all {
            let n = downs[i].part.map_or(0, |p| p.0);
            match all.last_mut() {
                Some((s, of)) if *s == n => of.push(i),
                _ => all.push((n, vec![i])),
            }
        }
        all
    }
}

/// Those with something left to do come first, then the newest.
pub fn groups(downs: &[Down]) -> Vec<Group> {
    let mut all: Vec<Group> = vec![];
    for (i, d) in downs.iter().enumerate() {
        // one nobody knows the title of stands for itself
        let same = |g: &&mut Group| !d.of.id.is_empty() && g.is(&d.of.kind, &d.of.id);
        match all.iter_mut().find(same) {
            Some(g) => {
                g.all.push(i);
                g.series |= d.part.is_some();
                if g.of.poster.is_empty() {
                    g.of = d.of.clone(); // an older one may lack its cover
                }
            }
            None => {
                let mut of = d.of.clone();
                if of.name.is_empty() {
                    of.name = d.title.clone();
                }
                all.push(Group { of, series: d.part.is_some() || d.id != d.of.id, all: vec![i] });
            }
        }
    }
    for g in &mut all {
        g.all.sort_by_key(|&i| (downs[i].part, downs[i].n));
    }
    let newest = |g: &Group| g.all.iter().map(|&i| downs[i].n).max();
    all.sort_by_key(|g| (g.all.iter().all(|&i| downs[i].state == "sent"), std::cmp::Reverse(newest(g))));
    all
}

/// How many are there, and of how many: None when nobody knows how many there are.
fn tally(downs: &[Down], all: &[usize]) -> (u64, Option<u64>) {
    let there = all.iter().filter(|&&i| downs[i].is_whole()).count() as u64;
    let whole = all.iter().map(|&i| downs[i].whole).max().unwrap_or(0);
    (there, (whole > 0).then(|| whole.max(all.len() as u64)))
}

/// The state of a season, in words.
pub fn season_says(downs: &[Down], all: &[usize]) -> String {
    let (there, whole) = tally(downs, all);
    let n = all.len() as u64;
    let count = match whole {
        Some(w) if there == w => t!("Сезон целиком", "Complete", pt: "Completa").to_string(),
        Some(w) => tf!("{there} из {w} серий", "{there} of {w} episodes", pt: "{there} de {w} episódios"),
        None if there == n => tf!("серий: {n}", "{n} episodes", pt: "{n} episódios"),
        None => tf!("{there} из {n} серий", "{there} of {n} episodes", pt: "{there} de {n} episódios"),
    };
    format!("{count}  ·  {}", badge(downs, all).text)
}

/// All seasons of a series in one line.
pub fn series_says(downs: &[Down], g: &Group) -> String {
    let one = |(s, all): &(u64, Vec<usize>)| {
        let s = match s {
            0 => t!("Спец.", "Specials", pt: "Especiais").to_string(),
            s => tf!("С{s}", "S{s}", pt: "T{s}"),
        };
        match tally(downs, all) {
            (n, Some(w)) if n == w => format!("{s} ✓"),
            (n, Some(w)) => format!("{s} {n}/{w}"),
            (n, None) if n == all.len() as u64 => tf!("{s}: {n} сер.", "{s}: {n} ep.", pt: "{s}: {n} ep."),
            (n, None) => format!("{s} {n}/{}", all.len()),
        }
    };
    g.seasons(downs).iter().map(one).collect::<Vec<_>>().join("  ·  ")
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tone {
    Good,
    Busy,
    Rests,
    Bad,
}

pub struct Badge {
    pub glyph: &'static str,
    pub text: String,
    pub tone: Tone,
    /// Of the one that is under way.
    pub part: Option<(u64, u64)>,
}

/// What is to be known first about these.
pub fn badge(downs: &[Down], all: &[usize]) -> Badge {
    let find = |f: &dyn Fn(&Down) -> bool| all.iter().map(|&i| &downs[i]).find(|d| f(d));
    let of = |d: &Down| d.percent().map_or(String::new(), |n| format!(" {n}%"));
    let say = |glyph, text: String, tone, part| Badge { glyph, text, tone, part };
    if find(&|d| d.paused && d.is_left()).is_some() {
        return say("\u{E769}", t!("Пауза", "Paused", pt: "Pausado").into(), Tone::Rests, None);
    }
    if let Some(d) = find(&|d| d.state == "run") {
        let text = t!("Загрузка", "Downloading", pt: "Baixando").to_string() + &of(d);
        return say("\u{E896}", text, Tone::Busy, d.reached());
    }
    if let Some(d) = find(&|d| d.sends() && d.error.is_empty()) {
        let text = t!("Отправка", "Sending", pt: "Enviando").to_string() + &of(d);
        return say("\u{E898}", text, Tone::Busy, d.reached());
    }
    if find(&|d| d.state == "bad").is_some() {
        return say("\u{E783}", t!("Ошибка", "Failed", pt: "Falhou").into(), Tone::Bad, None);
    }
    if find(&|d| !d.is_whole()).is_some() {
        return say("\u{E823}", t!("В очереди", "In the queue", pt: "Na fila").into(), Tone::Rests, None);
    }
    if find(&|d| d.state == "done").is_some() && find(&|d| d.state == "sent").is_some() {
        let text = t!("На ПК и в Диске", "PC and Drive", pt: "PC e Drive");
        return say("\u{E73E}", text.into(), Tone::Good, None);
    }
    if find(&|d| d.state == "done").is_some() {
        return say("\u{E73E}", t!("На этом ПК", "On this PC", pt: "Neste PC").into(), Tone::Good, None);
    }
    say("\u{E753}", t!("В Диске", "In the Drive", pt: "No Drive").into(), Tone::Good, None)
}

/// What goes on, for the icon by the clock.
pub fn tray_says(downs: &[Down]) -> String {
    let left: Vec<&Down> = downs.iter().filter(|d| d.is_left()).collect();
    let n = left.len();
    if n == 0 {
        return t!("Загрузки завершены", "Downloads are finished", pt: "Downloads concluídos").into();
    }
    if left[0].paused {
        return tf!("Пауза  ·  осталось: {n}", "Paused  ·  {n} left", pt: "Pausado  ·  faltam {n}");
    }
    let part = |d: &Down| d.percent().map_or(String::new(), |n| format!("  ·  {n}%"));
    let now = if let Some(d) = left.iter().find(|d| d.state == "run") {
        tf!("Загрузка: {}{}", "Downloading: {}{}", pt: "Baixando: {}{}", d.title, part(d))
    } else if let Some(d) = left.iter().find(|d| d.sends()) {
        tf!("Отправка: {}{}", "Sending: {}{}", pt: "Enviando: {}{}", d.title, part(d))
    } else {
        return tf!("В очереди: {n}", "In the queue: {n}", pt: "Na fila: {n}");
    };
    if n == 1 { now } else { tf!("{now}\nещё {}", "{now}\n{} more", pt: "{now}\nmais {} na fila", n - 1) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn down(n: u64, kind: &str, id: &str, part: Option<(u64, u64)>, state: &str) -> Down {
        let of = Title { kind: kind.into(), id: id.into(), name: id.into(), ..Default::default() };
        let id = part.map_or(id.to_string(), |(s, e)| format!("{id}:{s}:{e}"));
        Down { n, of, id, part, state: state.into(), ..Default::default() }
    }

    #[test]
    fn a_series_is_one_cover_with_its_seasons() {
        let mut all = vec![
            down(1, "movie", "um", None, "sent"),
            down(2, "series", "dois", Some((2, 1)), "wait"),
            down(3, "series", "dois", Some((1, 2)), "sent"),
            down(4, "series", "dois", Some((1, 1)), "sent"),
            down(5, "movie", "tres", None, "sent"),
        ];
        all[2].whole = 2;
        let g = groups(&all);
        let ids: Vec<_> = g.iter().map(|g| (g.of.id.as_str(), g.series)).collect();
        assert_eq!(ids, [("dois", true), ("tres", false), ("um", false)], "what waits, then the newest");
        assert_eq!(g[0].seasons(&all), [(1, vec![3, 2]), (2, vec![1])]);
        let says = series_says(&all, &g[0]);
        assert!(says.contains("1 ✓") && says.contains("2 0/1"), "{says}");
        all[3].state = "bad".into();
        assert!(series_says(&all, &g[0]).contains("1 1/2"));
        // those without a title do not end up together
        assert_eq!(groups(&[Down::default(), Down::default()]).len(), 2);
    }

    #[test]
    fn the_icon_tells_what_goes_on() {
        let mut all: Vec<_> = ["sent", "done", "bad"].iter().map(|s| down(1, "movie", "a", None, s)).collect();
        let none = tray_says(&all);
        all.push(down(2, "movie", "b", None, "wait"));
        let queue = tray_says(&all);
        assert!(queue != none && queue.contains('1'), "{queue}");
        all.push(Down { title: "Um".into(), done: 1, total: 4, ..down(3, "movie", "c", None, "run") });
        let now = tray_says(&all);
        assert!(now.contains("Um  ·  25%") && now.contains('\n'), "{now}");
        all.iter_mut().for_each(|d| d.paused = true);
        assert!(tray_says(&all).contains('2') && badge(&all, &[3]).glyph == "\u{E769}");
        assert!(badge(&all, &[1]).glyph != "\u{E769}", "nothing is left to do for it");
    }

    #[test]
    fn what_goes_on_is_told_first() {
        let mut all: Vec<_> =
            ["sent", "done", "wait", "bad", "run"].iter().map(|s| down(1, "series", "a", Some((1, 1)), s)).collect();
        (all[4].done, all[4].total) = (30, 60);
        let tone = |n: usize| badge(&all, &(0..n).collect::<Vec<_>>()).tone;
        assert_eq!([1, 2, 3, 4, 5].map(tone), [Tone::Good, Tone::Good, Tone::Rests, Tone::Bad, Tone::Busy]);
        let b = badge(&all, &[0, 4]);
        assert!(b.text.contains("50%") && b.part == Some((30, 60)));
        assert_eq!(all[1].reached(), None, "nothing of it is sent yet");
    }
}
