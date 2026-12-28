//! What the free text of an addon says of a source ("4K HDR", "👤 86 💾 14.2 GB"), as numbers. The Windows screen reads it
//! from here too, by the path of this file.

/// How sure it is that Portuguese is spoken in it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub enum Dub {
    #[default]
    No,
    /// Two languages, and nobody says which.
    Maybe,
    Sure,
}

/// Fewer than these and it may stop in the middle.
pub const FEW: u32 = 5;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Told {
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

/// What the user wants of downloads, and of the source that stands first.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Size {
    /// The one most people share, however large.
    Best,
    /// Of those with the same picture and sound a small one.
    #[default]
    Even,
    /// The same, and nothing finer than 1080p.
    Small,
}

impl Size {
    pub const ALL: [Size; 3] = [Size::Best, Size::Even, Size::Small];
    /// In the folder of Cine, and what stands in it.
    pub const FILE: &str = "tamanho.txt";
    const WORDS: [&str; 3] = ["melhor", "equilibrado", "economizar"];

    pub fn of(home: &std::path::Path) -> Size {
        let s = std::fs::read_to_string(home.join(Size::FILE)).unwrap_or_default();
        Size::WORDS.iter().position(|w| *w == s.trim()).map_or(Size::default(), |i| Size::ALL[i])
    }

    pub fn word(self) -> &'static str {
        Size::WORDS[self as usize]
    }
}

impl Told {
    /// Many a TV cannot show it, and what goes to the Drive is watched there too.
    pub fn is_odd(&self) -> bool {
        self.codec == "AV1"
    }

    /// Its bytes, as if all were made in the oldest way: the new ones need about half for the same picture.
    pub fn worth(&self) -> u64 {
        if matches!(self.codec, "HEVC" | "AV1") { self.bytes * 2 } else { self.bytes }
    }

    /// Among those with the same picture and sound; the lower, the better. One far below `than`, the worth of what is
    /// usual there, looks poor. `direct`: nobody has to share it.
    pub fn light(&self, direct: bool, than: u64, size: Size) -> (bool, bool, bool, u64) {
        let part = match size {
            Size::Best => return Default::default(),
            Size::Even => 2,
            Size::Small => 4,
        };
        let slow = !direct && self.people.is_none_or(|n| n < FEW * 4);
        let poor = self.worth() < than / part;
        // of the poor ones the largest is the least so
        (slow, self.bytes == 0, poor, if poor { u64::MAX - self.bytes } else { self.bytes })
    }

    pub fn new(name: &str, about: &str) -> Told {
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
        let bytes = all.split_once('💾').and_then(|x| size(x.1.trim_start())).or_else(|| anywhere(&all)).unwrap_or(0);
        Told { lines, hdr, codec, poor, dub, bytes, people: people(&all) }
    }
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
