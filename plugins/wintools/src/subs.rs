//! Subtitles: the files they come in, whose they are, and what is said when.
use std::path::{Path, PathBuf};
use winrust_common::t;

pub const TICKS: i64 = 10_000_000; // times are in 100 ns

/// (start, end, text), times in TICKS.
pub type Cue = (i64, i64, String);

pub const EXTS: [&str; 5] = ["srt", "vtt", "ass", "ssa", "sub"];

pub fn is_subs(p: &Path) -> bool {
    p.extension().is_some_and(|e| EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Whatever of the known kinds it is; in the order of time.
pub fn parse(text: &str) -> Vec<Cue> {
    let text = text.trim_start_matches('\u{FEFF}');
    let mut all = if text.lines().any(|l| l.trim().eq_ignore_ascii_case("[events]")) { ass(text) } else { srt(text) };
    all.retain(|c| c.1 > c.0 && !c.2.trim().is_empty());
    all.sort_by_key(|c| c.0);
    all
}

/// `1:02:03,450`, `02:03.45` and the like.
fn time(t: &str) -> Option<i64> {
    let (hms, part) = t.trim().split_once([',', '.'])?;
    let s =
        hms.split(':').try_fold(0i64, |a, p| a.checked_mul(60)?.checked_add(p.trim().parse::<u32>().ok()?.into()))?;
    let digits: String = part.chars().take_while(char::is_ascii_digit).take(3).collect();
    let part = digits.parse::<i64>().ok()? * [0, TICKS / 10, TICKS / 100, TICKS / 1000][digits.len()];
    s.checked_mul(TICKS)?.checked_add(part)
}

/// Without <i> and {\an8}, and with the few signs that are written out.
fn plain(l: &str) -> String {
    let mut tag = None;
    let s: String = l
        .chars()
        .filter(|&c| match (tag, c) {
            (None, '<') => {
                tag = Some('>');
                false
            }
            (None, '{') => {
                tag = Some('}');
                false
            }
            (Some(end), c) => {
                if c == end {
                    tag = None;
                }
                false
            }
            _ => true,
        })
        .collect();
    // a lone < or { is no tag
    let s = if tag.is_some() { l.to_string() } else { s };
    [("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", " "), ("&lrm;", ""), ("&rlm;", ""), ("&amp;", "&")]
        .iter()
        .fold(s, |s, (a, b)| if s.contains(a) { s.replace(a, b) } else { s })
}

/// SubRip and WebVTT. Blocks without a readable time line are skipped.
fn srt(text: &str) -> Vec<Cue> {
    let lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    // some write -> for -->
    let times = |l: &str| {
        let (a, b) = l.split_once("->")?;
        Some((time(a.trim_end_matches('-'))?, time(b.split_whitespace().next()?)?))
    };
    let mut all = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some((a, b)) = times(lines[i]) else {
            i += 1;
            continue;
        };
        let from = i + 1;
        i = from;
        while i < lines.len() && !lines[i].is_empty() && times(lines[i]).is_none() {
            i += 1;
        }
        // the number of the next one, when the empty line between them is missing
        let to = if i < lines.len() && !lines[i].is_empty() && i > from { i - 1 } else { i };
        all.push((a, b, lines[from..to].iter().map(|l| plain(l)).collect::<Vec<_>>().join("\r\n")));
    }
    all
}

/// SubStation Alpha: only what is said, not where and how. Drawings are left out.
fn ass(text: &str) -> Vec<Cue> {
    let (mut on, mut at) = (false, (1, 2, 9));
    let mut all: Vec<Cue> = Vec::new();
    for l in text.lines().map(str::trim) {
        if l.starts_with('[') {
            on = l.eq_ignore_ascii_case("[events]");
        } else if let Some(names) = l.strip_prefix("Format:").filter(|_| on) {
            let find = |n: &str| names.split(',').position(|x| x.trim().eq_ignore_ascii_case(n));
            if let (Some(a), Some(b), Some(c)) = (find("Start"), find("End"), find("Text")) {
                at = (a, b, c);
            }
        } else if let Some(l) = l.strip_prefix("Dialogue:").filter(|_| on) {
            let part: Vec<&str> = l.splitn(at.2 + 1, ',').collect();
            let (Some(a), Some(b), Some(s)) = (part.get(at.0), part.get(at.1), part.get(at.2)) else { continue };
            let (Some(a), Some(b)) = (time(a), time(b)) else { continue };
            if ["\\p1", "\\p2", "\\p3", "\\p4"].iter().any(|d| s.contains(d)) {
                continue;
            }
            let s = plain(s).replace("\\N", "\r\n").replace("\\n", "\r\n").replace("\\h", " ");
            // the same words in several layers
            if !all.iter().rev().take(8).any(|c| (c.0, c.1) == (a, b) && c.2 == s) {
                all.push((a, b, s));
            }
        }
    }
    all
}

/// What is said at a moment: all that is up at once, one below the other.
pub fn line_at(cues: &[Cue], at: i64) -> String {
    let past = cues.partition_point(|c| c.0 <= at);
    let up = cues[..past].iter().rev().take(40).filter(|c| at < c.1).take(3).map(|c| c.2.as_str());
    let mut up: Vec<&str> = up.collect();
    up.reverse();
    up.join("\r\n")
}

/// The time in the file of what is shown at a moment of the film: `ratio` and then `late` lead from one to the other.
pub fn back(at: i64, ratio: f64, late: i64) -> i64 {
    ((at - late) as f64 / ratio) as i64
}

/// Two letters for a language, by any of its usual names; Portuguese of Brazil is one of its own: `pb`.
pub fn language(s: &str) -> Option<&'static str> {
    let s = s.trim().to_lowercase().replace('_', "-");
    const ALL: [(&str, &[&str]); 30] = [
        ("pb", &["pb", "pob", "pt-br", "por-br", "ptbr", "brazilian", "português (brasil)", "portuguese (brazil)"]),
        ("pt", &["pt", "por", "pt-pt", "portuguese", "português", "portugues"]),
        ("en", &["en", "eng", "english", "inglês", "ingles"]),
        ("es", &["es", "spa", "spanish", "español", "espanhol", "spl", "es-la", "es-419", "ea"]),
        ("fr", &["fr", "fre", "fra", "french", "français"]),
        ("de", &["de", "ger", "deu", "german", "deutsch"]),
        ("it", &["it", "ita", "italian", "italiano"]),
        ("ru", &["ru", "rus", "russian", "русский"]),
        ("uk", &["uk", "ukr", "ukrainian"]),
        ("ja", &["ja", "jpn", "jp", "japanese"]),
        ("ko", &["ko", "kor", "korean"]),
        ("zh", &["zh", "chi", "zho", "chinese", "zht", "ze", "zh-cn", "zh-tw", "zh-hans", "zh-hant"]),
        ("ar", &["ar", "ara", "arabic"]),
        ("tr", &["tr", "tur", "turkish"]),
        ("pl", &["pl", "pol", "polish"]),
        ("nl", &["nl", "dut", "nld", "dutch"]),
        ("sv", &["sv", "swe", "swedish"]),
        ("no", &["no", "nor", "nob", "nb", "norwegian"]),
        ("da", &["da", "dan", "danish"]),
        ("fi", &["fi", "fin", "finnish"]),
        ("cs", &["cs", "cze", "ces", "czech"]),
        ("hu", &["hu", "hun", "hungarian"]),
        ("ro", &["ro", "rum", "ron", "romanian"]),
        ("el", &["el", "ell", "gre", "greek"]),
        ("he", &["he", "heb", "hebrew"]),
        ("hi", &["hi", "hin", "hindi"]),
        ("vi", &["vi", "vie", "vietnamese"]),
        ("th", &["th", "tha", "thai"]),
        ("id", &["id", "ind", "indonesian"]),
        ("bg", &["bg", "bul", "bulgarian"]),
    ];
    let find = |s: &str| ALL.iter().find(|(_, names)| names.contains(&s)).map(|x| x.0);
    find(&s).or_else(|| find(s.split(['-', ' ', '(']).next()?))
}

/// For the list. What is not known is shown as it came.
pub fn language_name(code: &str) -> String {
    match language(code) {
        Some("pb") => t!("Португальский (Бразилия)", "Portuguese (Brazil)", pt: "Português (Brasil)").into(),
        Some("pt") => t!("Португальский", "Portuguese", pt: "Português").into(),
        Some("en") => t!("Английский", "English", pt: "Inglês").into(),
        Some("es") => t!("Испанский", "Spanish", pt: "Espanhol").into(),
        Some("fr") => t!("Французский", "French", pt: "Francês").into(),
        Some("de") => t!("Немецкий", "German", pt: "Alemão").into(),
        Some("it") => t!("Итальянский", "Italian", pt: "Italiano").into(),
        Some("ru") => t!("Русский", "Russian", pt: "Russo").into(),
        Some("uk") => t!("Украинский", "Ukrainian", pt: "Ucraniano").into(),
        Some("ja") => t!("Японский", "Japanese", pt: "Japonês").into(),
        Some("ko") => t!("Корейский", "Korean", pt: "Coreano").into(),
        Some("zh") => t!("Китайский", "Chinese", pt: "Chinês").into(),
        Some("ar") => t!("Арабский", "Arabic", pt: "Árabe").into(),
        Some("tr") => t!("Турецкий", "Turkish", pt: "Turco").into(),
        Some("pl") => t!("Польский", "Polish", pt: "Polonês").into(),
        Some("nl") => t!("Нидерландский", "Dutch", pt: "Holandês").into(),
        Some("sv") => t!("Шведский", "Swedish", pt: "Sueco").into(),
        Some("no") => t!("Норвежский", "Norwegian", pt: "Norueguês").into(),
        Some("da") => t!("Датский", "Danish", pt: "Dinamarquês").into(),
        Some("fi") => t!("Финский", "Finnish", pt: "Finlandês").into(),
        Some("cs") => t!("Чешский", "Czech", pt: "Tcheco").into(),
        Some("hu") => t!("Венгерский", "Hungarian", pt: "Húngaro").into(),
        Some("ro") => t!("Румынский", "Romanian", pt: "Romeno").into(),
        Some("el") => t!("Греческий", "Greek", pt: "Grego").into(),
        Some("he") => t!("Иврит", "Hebrew", pt: "Hebraico").into(),
        Some("hi") => t!("Хинди", "Hindi", pt: "Hindi").into(),
        Some("vi") => t!("Вьетнамский", "Vietnamese", pt: "Vietnamita").into(),
        Some("th") => t!("Тайский", "Thai", pt: "Tailandês").into(),
        Some("id") => t!("Индонезийский", "Indonesian", pt: "Indonésio").into(),
        Some("bg") => t!("Болгарский", "Bulgarian", pt: "Búlgaro").into(),
        _ if code.is_empty() || code.eq_ignore_ascii_case("und") => {
            t!("Язык не указан", "Unknown language", pt: "Idioma não informado").into()
        }
        _ => code.chars().filter(|c| !c.is_control()).take(24).collect(),
    }
}

/// How well a language suits someone who reads `mine`: 0 best, None not at all.
pub fn suits(code: &str, mine: &str) -> Option<u8> {
    match (language(code)?, mine) {
        (a, b) if a == b => Some(0),
        ("pt", "pb") | ("pb", "pt") => Some(1),
        _ => None,
    }
}

/// The language in a file's name: `Film.pt-BR.srt`, `Film.forced.eng.srt`, `2_Portuguese.srt`.
pub fn named(file: &Path) -> Option<&'static str> {
    let stem = file.file_stem()?.to_string_lossy().into_owned();
    if let Some(l) = stem.rsplit('.').take(3).find_map(language).filter(|_| stem.contains('.')) {
        return Some(l);
    }
    // the whole name, or the piece after the last sign: a word in a title says nothing
    stem.rsplit(['_', '-', '[', ']', '(', ')', ' '])
        .filter(|p| p.len() > 1)
        .take(2)
        .find_map(|p| language(p).filter(|_| p.len() > 2 || stem.len() < 6))
}

/// The same, when it is known for which film the file is: what its name has more than the film's tells the language.
/// `Film.srt` says nothing, even when the title looks like one.
pub fn of_film(file: &Path, film: &Path) -> Option<&'static str> {
    let name = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    let (mine, film) = (name(file), name(film));
    match mine.strip_prefix(&film).filter(|_| !film.is_empty()) {
        Some("") => None,
        Some(more) => language(more.trim_matches(|c: char| !c.is_alphanumeric())).or_else(|| named(file)),
        None => named(file),
    }
}

/// The subtitles lying with a film: beside it under its name, and all in a folder made for them.
pub fn beside(film: &Path) -> Vec<PathBuf> {
    let (Some(dir), Some(stem)) = (film.parent(), film.file_stem()) else { return vec![] };
    let stem = stem.to_string_lossy().to_lowercase();
    let read = |d: &Path| -> Vec<PathBuf> {
        let all = std::fs::read_dir(d).into_iter().flatten().flatten().take(5000).map(|e| e.path());
        all.filter(|p| is_subs(p)).collect()
    };
    let name = |p: &Path| p.file_stem().unwrap_or_default().to_string_lossy().to_lowercase();
    let ours = |p: &PathBuf| {
        name(p).strip_prefix(&stem).is_some_and(|r| r.is_empty() || !r.starts_with(char::is_alphanumeric))
    };
    let mut all: Vec<PathBuf> = read(dir).into_iter().filter(ours).collect();
    for sub in ["Subs", "Subtitles", "Legendas"] {
        let d = dir.join(sub);
        let own = read(&d.join(film.file_stem().unwrap_or_default()));
        if !own.is_empty() {
            all.extend(own); // of a series: a folder for each part
            continue;
        }
        let there = read(&d);
        let named: Vec<_> = there.iter().filter(|p| ours(p)).cloned().collect();
        all.extend(if named.is_empty() { there } else { named });
    }
    all.sort();
    all.truncate(100);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_subrip_and_webvtt() {
        let cues = parse(
            "\u{FEFF}1\r\n00:00:01,500 --> 00:00:02,000\r\n<i>Привет</i>\r\n{\\an8}мир\r\n\r\nbroken\r\n\r\n2\r\n01:00:00.000 --> 01:00:01.000 X1:10\r\na < b",
        );
        let want = [(15 * TICKS / 10, 2 * TICKS, "Привет\r\nмир".into()), (3600 * TICKS, 3601 * TICKS, "a < b".into())];
        assert_eq!(cues, want);
        assert!(parse("9999999999999999999:00:00,000 --> 1,0").is_empty());
        let vtt = "WEBVTT\n\nSTYLE\n::cue {}\n\nid\n00:01.500 --> 00:02.000 align:start\n<v Ana>Tom &amp; Jerry\n";
        assert_eq!(parse(vtt), [(15 * TICKS / 10, 2 * TICKS, "Tom & Jerry".to_string())]);
        // a short arrow, no line between, and one without words
        let odd = "1\n00:00:01,000 -> 00:00:02,000\num\n2\n00:00:03,000 --> 00:00:04,000\ndois\n\n3\n00:00:05,000 --> 00:00:06,000\n\n";
        assert_eq!(parse(odd).iter().map(|c| c.2.as_str()).collect::<Vec<_>>(), ["um", "dois"]);
    }

    #[test]
    fn reads_substation() {
        let s = "[Script Info]\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n\
                 Dialogue: 0,0:00:03.00,0:00:04.00,D,,0,0,0,,depois\n\
                 Dialogue: 0,0:00:01.00,0:00:02.50,D,,0,0,0,,{\\i1}Oi{\\i0}, tudo\\Nbem?\n\
                 Dialogue: 1,0:00:01.00,0:00:02.50,D,,0,0,0,,Oi, tudo\\Nbem?\n\
                 Dialogue: 0,0:00:01.00,0:00:02.50,D,,0,0,0,,{\\p1}m 0 0 l 1 1\n";
        let want = [(TICKS, 25 * TICKS / 10, "Oi, tudo\r\nbem?".into()), (3 * TICKS, 4 * TICKS, "depois".to_string())];
        assert_eq!(parse(s), want);
    }

    #[test]
    fn what_is_up_at_once_is_shown_together() {
        let c = [(0, 10, "a".into()), (5, 20, "b".into()), (30, 40, "c".to_string())];
        assert_eq!([0, 7, 15, 25, 35].map(|t| line_at(&c, t)), ["a", "a\r\nb", "b", "", "c"]);
        assert_eq!(back(1100, 1.0, 100), 1000);
        assert_eq!(back(2000, 2.0, 0), 1000);
    }

    #[test]
    fn languages_are_known_by_many_names() {
        for (s, want) in [("pob", "pb"), ("pt-BR", "pb"), ("por", "pt"), ("Portuguese (Brazil)", "pb"), ("en-US", "en")]
        {
            assert_eq!(language(s), Some(want), "{s}");
        }
        assert_eq!(language("xx"), None);
        assert_eq!((suits("por", "pb"), suits("pob", "pb"), suits("eng", "pb")), (Some(1), Some(0), None));
        for (s, want) in [
            ("Um.Filme.pt-BR.srt", Some("pb")),
            ("Um.Filme.eng.forced.srt", Some("en")),
            ("2_Portuguese.srt", Some("pt")),
            ("Filme No.srt", None),
            ("filme.srt", None),
            ("Let It Be.srt", None),
        ] {
            assert_eq!(named(Path::new(s)), want, "{s}");
        }
        for (s, want) in
            [("Tos-PT-BR.srt", Some("pb")), ("tos-en.srt", Some("en")), ("tos.srt", None), ("x.ita.srt", Some("it"))]
        {
            assert_eq!(of_film(Path::new(s), Path::new("TOS.mkv")), want, "{s}");
        }
        assert_eq!(of_film(Path::new("Spanish.srt"), Path::new("Spanish.mkv")), None);
    }

    #[test]
    fn subtitles_lying_with_the_film_are_found() {
        let d = std::env::temp_dir().join(format!("wintools-subs-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Subs")).unwrap();
        for f in ["Um.mkv", "Um.srt", "um.pt-BR.ass", "Um2.srt", "Um.txt", "Subs/2_English.srt"] {
            std::fs::write(d.join(f), "").unwrap();
        }
        let got: Vec<_> = beside(&d.join("Um.mkv")).iter().map(|p| p.strip_prefix(&d).unwrap().to_owned()).collect();
        std::fs::remove_dir_all(&d).unwrap();
        assert_eq!(got.len(), 3, "{got:?}");
        assert!(!got.contains(&"Um2.srt".into()));
    }
}
