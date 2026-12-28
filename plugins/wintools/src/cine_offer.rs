//! What is known of a source. The addons say it in free text, each in its own way ("4K HDR", "👤 86 💾 14.2 GB"): here it
//! becomes numbers, and by them the best one comes first.
pub use crate::cine_told::{Dub, Size};
use crate::cine_told::{FEW, Told};
use std::cmp::Reverse;
use winrust_common::{t, tf};

#[derive(Clone, Default)]
pub struct Source {
    pub addon: String,
    pub name: String,
    pub about: String,
    pub how: String,
    /// The one it was seen from.
    pub last: bool,
    /// How much of it is on this disk, in percent.
    pub held: Option<u64>,
    /// Lines of the picture; 0: it does not say.
    pub lines: u32,
    pub hdr: &'static str,
    pub codec: &'static str,
    /// Filmed in a cinema, or for 3D glasses.
    pub poor: bool,
    pub dub: Dub,
    /// 0: it does not say.
    pub bytes: u64,
    /// Those who share it.
    pub people: Option<u32>,
}

impl Source {
    pub fn new(addon: String, name: String, about: String, how: String) -> Source {
        let Told { lines, hdr, codec, poor, dub, bytes, people } = Told::new(&name, &about);
        let people = people.filter(|_| how == "torrent");
        Source { addon, name, about, how, lines, hdr, codec, poor, dub, bytes, people, ..Default::default() }
    }

    /// A file of the user's own, whole: nobody else is needed for it.
    pub fn own(&self) -> bool {
        matches!(self.how.as_str(), "here" | "drive") || self.held == Some(100)
    }

    /// It can be downloaded for good.
    pub fn gets(&self) -> bool {
        matches!(self.how.as_str(), "torrent" | "address")
    }

    fn told(&self) -> Told {
        let Source { lines, hdr, codec, poor, dub, bytes, people, .. } = *self;
        Told { lines, hdr, codec, poor, dub, bytes, people }
    }

    /// 0: enough people share it.
    fn alive(&self) -> u8 {
        match self.people {
            Some(0) => 2,
            Some(n) if n < FEW => 1,
            _ => 0,
        }
    }

    /// The lower, the better.
    fn rank(&self, size: Size) -> impl Ord + use<> {
        let alive = self.alive();
        let picture = match self.lines {
            1081.. if size == Size::Small => 3,
            1080.. => 0,
            720.. => 1,
            _ => 2,
        };
        // who does not say stands behind those who do; a direct address needs nobody
        let people = if self.how == "address" { u32::MAX } else { self.people.unwrap_or(1) };
        (
            (self.how == "outside", !self.own(), self.poor, self.gets() && self.told().is_odd()),
            (if self.own() { 0 } else { alive }, !self.last, Reverse(self.dub)),
            picture,
            (Reverse(people), Reverse(self.lines)),
        )
    }

    /// The picture, in a few letters.
    pub fn picture(&self) -> String {
        let lines = match self.lines {
            0 => String::new(),
            2160 => "4K".into(),
            n => format!("{n}p"),
        };
        [lines.as_str(), self.hdr].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
    }

    /// What it is called in the list.
    pub fn title(&self) -> String {
        let first = match self.how.as_str() {
            "here" => t!("Файл на этом ПК", "The file on this PC", pt: "Arquivo neste PC").to_string(),
            "drive" => t!("Файл в Google Диске", "The file in the Google Drive", pt: "Arquivo no Google Drive").into(),
            _ => self.picture(),
        };
        let first = if first.is_empty() { self.name.replace('\n', " ") } else { first };
        let first = if first.trim().is_empty() { self.addon.clone() } else { first };
        if self.dub == Dub::No { first } else { format!("{first}  ·  {}", self.sound()) }
    }

    pub fn sound(&self) -> &'static str {
        match self.dub {
            Dub::Sure => t!("Португальский звук", "Portuguese sound", pt: "Dublado"),
            Dub::Maybe => t!("Два языка", "Two languages", pt: "Áudio duplo"),
            Dub::No => t!("Не указан", "Not said", pt: "Não informado"),
        }
    }

    pub fn size(&self) -> String {
        let point = if winrust_common::dot!() { "." } else { "," };
        match self.bytes {
            0 => String::new(),
            n if n >= 1 << 30 => tf!("{} ГБ", "{} GB", pt: "{} GB",
                format!("{:.1}", n as f64 / (1u64 << 30) as f64).replace('.', point)),
            n => tf!("{} МБ", "{} MB", pt: "{} MB", n >> 20),
        }
    }

    pub fn shared(&self) -> Option<String> {
        self.people.map(|n| match n {
            0 => t!("никто не раздаёт", "nobody shares it", pt: "ninguém compartilhando").into(),
            n => tf!("раздают: {n}", "{n} sharing", pt: "{n} compartilhando"),
        })
    }

    /// The line under its name.
    pub fn facts(&self) -> String {
        let held = self.held.filter(|&n| n > 0).map(|n| match n {
            100 => t!("уже на этом ПК", "already on this PC", pt: "já baixado neste PC").to_string(),
            n => tf!("{n}% на этом ПК", "{n}% on this PC", pt: "{n}% já neste PC"),
        });
        let file = match self.how.as_str() {
            "here" | "drive" => self.about.replace('\n', " "),
            _ => self.addon.clone(),
        };
        let all = [held, Some(self.size()), self.shared(), Some(self.codec.into()), Some(file)];
        all.into_iter().flatten().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ")
    }
}

/// The best first. `whole`: for a season, which only what can be downloaded is good for.
pub fn order(all: &[Source], whole: bool, size: Size) -> Vec<usize> {
    let mut at: Vec<usize> = (0..all.len()).filter(|&i| !whole || all[i].gets()).collect();
    at.sort_by_cached_key(|&i| all[i].rank(size));
    if size == Size::Best {
        return at;
    }
    // each kind stays where its best one stands, and within it the light ones come first
    let kind =
        |s: &Source| (s.how == "outside", s.own(), s.poor, s.alive(), s.last, s.dub, s.told().is_odd(), s.lines, s.hdr);
    let mut kinds: Vec<Vec<usize>> = vec![];
    for i in at {
        match kinds.iter_mut().find(|k| kind(&all[k[0]]) == kind(&all[i])) {
            Some(k) => k.push(i),
            None => kinds.push(vec![i]),
        }
    }
    for k in kinds.iter_mut().filter(|k| !all[k[0]].own()) {
        let mut worth: Vec<u64> = k.iter().map(|&i| all[i].told().worth()).filter(|&n| n > 0).collect();
        worth.sort_unstable();
        let usual = worth.get(worth.len() / 2).copied().unwrap_or(0);
        k.sort_by_key(|&i| all[i].told().light(all[i].how == "address", usual, size));
    }
    kinds.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(name: &str, about: &str) -> Source {
        Source::new("A".into(), name.into(), about.into(), "torrent".into())
    }

    #[test]
    fn free_text_is_understood() {
        let a = of("Torrentio\n4k HDR", "Um.Filme.2023.2160p.WEB.x265.DV.HDR\n👤 86 💾 14.5 GB ⚙️ Site");
        assert_eq!((a.lines, a.hdr, a.codec, a.people, a.bytes), (2160, "HDR", "HEVC", Some(86), 29 << 29));
        assert_eq!((a.dub, a.poor, a.picture()), (Dub::No, false, "4K HDR".into()));
        let b = of("1080p", "Um filme dublado H.264, Seeders: 9, 850 MB");
        assert_eq!((b.lines, b.codec, b.people, b.bytes, b.dub), (1080, "H.264", Some(9), 850 << 20, Dub::Sure));
        let c = Source::new("Loja".into(), "Loja".into(), String::new(), "address".into());
        assert_eq!((c.lines, c.bytes, c.people, c.title()), (0, 0, None, "Loja".into()));
        assert!(of("x", "Um.Filme.HDCAM.720p").poor && of("x", "Um Filme TS 1080p").poor);
        assert!(!of("x", "video.ts 1080p").poor && !of("x", "DTS 1080p").poor);
        assert_eq!(of("x", "12.5 MB/s 5.1 2 GB").bytes, 2 << 30);
        assert_eq!(of("x", "").people, None);
        assert_eq!(of("x", "720p HDRip").picture(), "720p");
    }

    #[test]
    fn portuguese_is_heard_of() {
        let dub = |s: &str| of("1080p", s).dub;
        assert_eq!([dub("DUAL ÁUDIO"), dub("Dual Audio Hindi")], [Dub::Maybe, Dub::No]);
        assert_eq!([dub("🇬🇧 / 🇧🇷"), dub("🇵🇹"), dub("PT-BR"), dub("Português")], [Dub::Sure; 4]);
        assert_eq!([dub("Legendado PT-BR"), dub("🇬🇧"), dub("")], [Dub::No; 3]);
    }

    #[test]
    fn the_best_comes_first() {
        let mut all = vec![
            of("a", "1080p 👤 900"),
            of("b", "1080p Dublado 👤 40"),
            of("c", "2160p Dublado 👤 12"),
            of("d", "720p Dublado 👤 300"),
            of("e", "1080p Dublado 👤 2"),
            of("f", "1080p CAM Dublado 👤 999"),
            Source::new("A".into(), "g".into(), String::new(), "outside".into()),
        ];
        let names = |all: &[Source], whole| {
            order(all, whole, Size::Best).iter().map(|&i| all[i].name.as_str()).collect::<String>()
        };
        assert_eq!(names(&all, false), "bcdaefg");
        // what was seen, as long as somebody still shares it
        all[0].last = true;
        assert_eq!(names(&all, false), "abcdefg");
        (all[0].last, all[4].last) = (false, true);
        assert_eq!(names(&all, false), "bcdaefg");
        // what the user has already, here or in the Drive
        all[3].held = Some(100);
        all.push(Source::new("Google Drive".into(), "h".into(), "Um.mkv".into(), "drive".into()));
        assert_eq!(&names(&all, false)[..3], "dhb");
        assert_eq!(names(&all, true), "dbcaef");
    }

    #[test]
    fn a_small_one_can_come_first() {
        let all = [
            of("a", "2160p 👤 900 💾 20 GB"),
            of("b", "2160p x265 👤 90 💾 14 GB"),
            of("c", "1080p 👤 800 💾 8 GB"),
            of("d", "1080p x265 👤 70 💾 4 GB"),
            of("e", "1080p 👤 60 💾 2.5 GB"),
            of("f", "1080p x265 👤 6 💾 3 GB"),
            of("g", "1080p 👤 99 💾 700 MB"),
        ];
        let names = |size| order(&all, false, size).iter().map(|&i| all[i].name.as_str()).collect::<String>();
        assert_eq!(names(Size::Best), "acgbdef");
        // too small looks poor, and one shared by few is slow
        assert_eq!(names(Size::Even), "badcegf");
        assert_eq!(names(Size::Small), "edcgfba");
        // the TV does not know AV1
        let all =
            [of("a", "1080p AV1 👤 900 💾 2 GB"), of("b", "720p 👤 30 💾 2 GB"), of("c", "1080p HEVC 👤 40 💾 4 GB")];
        for size in Size::ALL {
            assert_eq!(order(&all, false, size), [2, 1, 0]);
        }
    }
}
