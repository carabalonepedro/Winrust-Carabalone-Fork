//! What is known of a source. The addons say it in free text, each in its own way ("4K HDR", "👤 86 💾 14.2 GB"): here it
//! becomes numbers, and by them the best one comes first.
use std::cmp::Reverse;
use winrust_common::{t, tf};

/// How sure it is that Portuguese is spoken in it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub enum Dub {
    #[default]
    No,
    /// Two languages, and nobody says which.
    Maybe,
    Sure,
}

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

/// Fewer than these and it may stop in the middle.
const FEW: u32 = 5;

impl Source {
    pub fn new(addon: String, name: String, about: String, how: String) -> Source {
        let all = format!("{name}\n{about}");
        let words: Vec<&str> = all.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        let low: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
        let has = |any: &[&str]| low.iter().any(|w| any.contains(&w.as_str()));
        let pair = |a: &[&str], b: &str| low.windows(2).any(|w| a.contains(&w[0].as_str()) && w[1] == b);
        let starts = |any: &[&str]| low.iter().any(|w| any.iter().any(|a| w.starts_with(a)));
        let lines = match () {
            _ if has(&["2160p", "4k", "uhd"]) => 2160,
            _ if has(&["1440p", "2k"]) => 1440,
            _ if has(&["1080p", "1080i", "fullhd", "fhd"]) || pair(&["full"], "hd") => 1080,
            _ if has(&["720p"]) => 720,
            _ if has(&["480p", "576p", "360p", "dvdrip"]) => 480,
            _ => 0,
        };
        let hdr = match () {
            _ if low.iter().any(|w| w.starts_with("hdr") && w != "hdrip") => "HDR",
            _ if has(&["dovi", "dv"]) || pair(&["dolby"], "vision") => "Dolby Vision",
            _ => "",
        };
        let codec = match () {
            _ if has(&["av1"]) => "AV1",
            _ if has(&["hevc", "x265", "h265"]) || pair(&["x", "h"], "265") => "HEVC",
            _ if has(&["avc", "x264", "h264"]) || pair(&["x", "h"], "264") => "H.264",
            _ => "",
        };
        let poor = starts(&["hdcam", "camrip", "telesync", "telecine", "hdts", "hdtc"])
            || pair(&["hd"], "cam")
            || pair(&["cam"], "rip")
            || has(&["3d", "hsbs"])
            || pair(&["h", "half"], "sbs")
            // in small letters these are words, or the end of a file's name
            || words.iter().any(|w| matches!(*w, "CAM" | "TS"));
        let dub = match () {
            _ if starts(&["dublad"]) => Dub::Sure,
            _ if starts(&["legendad"]) && !has(&["dual"]) => Dub::No,
            _ if starts(&["portugu"]) || has(&["ptbr"]) || pair(&["pt"], "br") => Dub::Sure,
            _ if all.contains("🇧🇷") || all.contains("🇵🇹") => Dub::Sure,
            _ if has(&["dual"]) && !has(&["hindi", "tamil", "telugu"]) => Dub::Maybe,
            _ => Dub::No,
        };
        let people = if how == "torrent" { people(&all) } else { None };
        let bytes = all.split_once('💾').and_then(|x| size(x.1.trim_start())).or_else(|| anywhere(&all)).unwrap_or(0);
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

    /// The lower, the better.
    fn rank(&self) -> impl Ord + use<> {
        let alive = match self.people {
            Some(0) => 2,
            Some(n) if n < FEW => 1,
            _ => 0,
        };
        let picture = match self.lines {
            1080.. => 0,
            720.. => 1,
            _ => 2,
        };
        // who does not say stands behind those who do; a direct address needs nobody
        let people = if self.how == "address" { u32::MAX } else { self.people.unwrap_or(1) };
        (
            (self.how == "outside", !self.own(), self.poor),
            (if self.own() { 0 } else { alive }, !self.last, Reverse(self.dub), picture),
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
pub fn order(all: &[Source], whole: bool) -> Vec<usize> {
    let mut at: Vec<usize> = (0..all.len()).filter(|&i| !whole || all[i].gets()).collect();
    at.sort_by_cached_key(|&i| all[i].rank());
    at
}

/// "14.2 GB", at the very start.
fn size(s: &str) -> Option<u64> {
    let end = s.find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')?;
    let n: f64 = s[..end].replace(',', ".").parse().ok()?;
    let rest = s[end..].trim_start_matches([' ', '\u{a0}']);
    let mut c = rest.chars();
    let by = match c.next()?.to_ascii_uppercase() {
        'K' => 10,
        'M' => 20,
        'G' => 30,
        'T' => 40,
        _ => return None,
    };
    let rest = c.as_str().strip_prefix('i').unwrap_or(c.as_str());
    let after = rest.strip_prefix(['B', 'b'])?.chars().next();
    // so many a second is no size
    let ends = after.is_none_or(|c| !c.is_alphanumeric() && c != '/');
    (ends && n < 1e5).then_some((n * (1u64 << by) as f64) as u64)
}

fn anywhere(s: &str) -> Option<u64> {
    let mut before = ' ';
    s.char_indices().find_map(|(i, c)| {
        let starts = c.is_ascii_digit() && !before.is_alphanumeric() && !matches!(before, '.' | ',');
        before = c;
        if starts { size(&s[i..]).filter(|&n| n >= 1 << 20) } else { None }
    })
}

fn people(s: &str) -> Option<u32> {
    let number = |s: &str| {
        let s = s.trim_start_matches([' ', ':', '\u{fe0f}', '\u{a0}']);
        let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        s[..end].parse().ok()
    };
    if let Some(n) = ['👤', '👥', '🌱'].iter().find_map(|&g| number(s.split_once(g)?.1)) {
        return Some(n);
    }
    let low = s.to_ascii_lowercase();
    ["seeders", "seeds", "seed"].iter().find_map(|w| number(low.split_once(w)?.1))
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
        let names = |all: &[Source], whole| order(all, whole).iter().map(|&i| all[i].name.as_str()).collect::<String>();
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
}
