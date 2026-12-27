//! The protocol of Stremio's addons: small JSON answers at addresses put together from the kind and the id.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;
use std::{path::Path, time::Duration};
use url::{Host, Url};

const MOST: usize = 8 << 20; // no honest answer is longer
const LONG: usize = 8000; // nor a text in it, in letters
const MANY: usize = 5000; // nor a list

/// An addon writes what it wants: a number where text belongs, null for nothing.
fn text<'d, D: Deserializer<'d>>(d: D) -> Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s.chars().filter(|c| !c.is_control() || *c == '\n').take(LONG).collect(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    })
}

fn number<'d, D: Deserializer<'d>>(d: D) -> Result<Option<u64>, D::Error> {
    let v = Value::deserialize(d)?;
    Ok(v.as_u64().or_else(|| v.as_str()?.parse().ok()))
}

/// One bad entry does not take the others with it.
fn list<'d, D: Deserializer<'d>, T: DeserializeOwned>(d: D) -> Result<Vec<T>, D::Error> {
    let Value::Array(all) = Value::deserialize(d)? else { return Ok(vec![]) };
    Ok(all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).take(MANY).collect())
}

/// Some addons write one name without a list around it, or all of them in one.
fn names<'d, D: Deserializer<'d>>(d: D) -> Result<Vec<String>, D::Error> {
    let of = |s: &str| s.split(',').map(|n| n.trim().chars().take(60).collect::<String>()).collect::<Vec<_>>();
    let all = match Value::deserialize(d)? {
        Value::String(s) => of(&s),
        Value::Array(a) => a.iter().filter_map(Value::as_str).take(20).flat_map(of).collect(),
        _ => vec![],
    };
    Ok(all.into_iter().filter(|n| !n.is_empty()).take(20).collect())
}

fn lenient<'d, D: Deserializer<'d>, T: DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(d)?).unwrap_or_default())
}

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    #[serde(deserialize_with = "text")]
    pub id: String,
    #[serde(deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    #[serde(default, deserialize_with = "list")]
    pub types: Vec<String>,
    #[serde(default, deserialize_with = "list")]
    resources: Vec<Resource>,
    #[serde(default, deserialize_with = "list", rename = "idPrefixes")]
    prefixes: Vec<String>,
    #[serde(default, deserialize_with = "list")]
    pub catalogs: Vec<Catalog>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
enum Resource {
    Name(String),
    Full {
        name: String,
        types: Option<Vec<String>>,
        #[serde(rename = "idPrefixes")]
        prefixes: Option<Vec<String>>,
    },
}

#[derive(Clone, Debug, Deserialize)]
pub struct Catalog {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "list")]
    extra: Vec<Extra>,
    #[serde(default, deserialize_with = "list", rename = "extraSupported")]
    takes: Vec<String>, // the older way to say it
    #[serde(default, deserialize_with = "list", rename = "extraRequired")]
    needs: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
struct Extra {
    name: String,
    #[serde(default, rename = "isRequired")]
    required: bool,
    #[serde(default, deserialize_with = "list")]
    options: Vec<String>,
}

impl Catalog {
    /// What it can be narrowed to: mostly genres, years for some.
    pub fn genres(&self) -> &[String] {
        self.extra.iter().find(|e| e.name == "genre").map_or(&[], |e| &e.options)
    }
    /// It says nothing without one of them.
    pub fn needs_genre(&self) -> bool {
        !self.enough(&[])
    }
    pub fn takes(&self, extra: &str) -> bool {
        self.extra.iter().any(|e| e.name == extra) || self.takes.iter().any(|e| e == extra)
    }
    /// Answers when asked with these extras alone.
    fn enough(&self, given: &[&str]) -> bool {
        let needs = self.extra.iter().filter(|e| e.required).map(|e| &e.name).chain(&self.needs);
        needs.into_iter().all(|n| given.contains(&n.as_str()))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Meta {
    #[serde(deserialize_with = "text")]
    pub id: String,
    #[serde(rename = "type", deserialize_with = "text")]
    pub kind: String,
    #[serde(deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "text")]
    pub poster: String,
    #[serde(default, deserialize_with = "text")]
    pub background: String,
    #[serde(default, deserialize_with = "text")]
    pub description: String,
    #[serde(default, deserialize_with = "text", rename = "releaseInfo")]
    pub year: String,
    #[serde(default, deserialize_with = "text", rename = "imdbRating")]
    pub rating: String,
    #[serde(default, deserialize_with = "text")]
    pub runtime: String,
    #[serde(default, deserialize_with = "list")]
    pub genres: Vec<String>,
    #[serde(default, deserialize_with = "names")]
    pub cast: Vec<String>,
    #[serde(default, deserialize_with = "names")]
    pub director: Vec<String>,
    #[serde(default, deserialize_with = "list")]
    pub videos: Vec<Video>,
}

/// An episode.
#[derive(Clone, Debug, Deserialize)]
pub struct Video {
    #[serde(deserialize_with = "text")]
    pub id: String,
    #[serde(default, deserialize_with = "text", alias = "title")]
    pub name: String,
    #[serde(default, deserialize_with = "number")]
    pub season: Option<u64>,
    #[serde(default, deserialize_with = "number")]
    pub episode: Option<u64>,
    /// A picture of it.
    #[serde(default, deserialize_with = "text")]
    pub thumbnail: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Stream {
    #[serde(default, deserialize_with = "text")]
    pub name: String,
    #[serde(default, deserialize_with = "text")]
    title: String,
    #[serde(default, deserialize_with = "text")]
    description: String,
    #[serde(default, deserialize_with = "text")]
    url: String,
    #[serde(default, deserialize_with = "text", rename = "externalUrl")]
    outside: String,
    #[serde(default, deserialize_with = "text", rename = "infoHash")]
    hash: String,
    #[serde(default, deserialize_with = "number", rename = "fileIdx")]
    file: Option<u64>,
    #[serde(default, deserialize_with = "list")]
    sources: Vec<String>,
    #[serde(default, deserialize_with = "lenient", rename = "behaviorHints")]
    hints: Hints,
    #[serde(default, deserialize_with = "list")]
    pub subtitles: Vec<Text>,
    /// It is the user's already. Never from an addon.
    #[serde(skip)]
    own: Option<Own>,
}

/// A file of the library: downloaded, and here still or in the Google Drive.
#[derive(Clone, Debug, PartialEq)]
pub enum Own {
    Here { file: std::path::PathBuf, len: u64 },
    Drive { side: crate::drive::Side, id: String, name: String, len: u64 },
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "RawText")]
pub struct Text {
    pub url: String,
    pub lang: String,
    pub name: String,
}

/// The addons name them each in their own way.
#[derive(Deserialize)]
struct RawText {
    #[serde(deserialize_with = "text")]
    url: String,
    #[serde(default, deserialize_with = "text")]
    lang: String,
    #[serde(default, deserialize_with = "text", rename = "movieReleaseName")]
    release: String,
    #[serde(default, deserialize_with = "text", rename = "subtitleFileName")]
    file: String,
    #[serde(default, deserialize_with = "text")]
    title: String,
    #[serde(default, deserialize_with = "text")]
    label: String,
}
impl From<RawText> for Text {
    fn from(r: RawText) -> Self {
        let name = [r.title, r.label, r.release, r.file].into_iter().find(|n| !n.trim().is_empty()).unwrap_or_default();
        let name = name.replace('\n', " ").chars().take(200).collect();
        Text { url: r.url, lang: r.lang.chars().take(40).collect(), name }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Hints {
    #[serde(default, deserialize_with = "text")]
    filename: String,
    #[serde(default, deserialize_with = "text", rename = "bingeGroup")]
    group: String,
}

/// What to do with a stream.
#[derive(Clone, Debug, PartialEq)]
pub enum Play {
    Torrent(crate::torrent::Wish),
    /// The player opens the address itself.
    Address(String),
    /// A service with its own app or site: it opens in the browser.
    Outside(String),
    Own(Own),
}

impl Stream {
    pub fn own(about: String, own: Own) -> Self {
        Self { title: about, own: Some(own), ..Default::default() }
    }

    pub fn file_name(&self) -> &str {
        &self.hints.filename
    }
    /// The same for the offer of the same kind for other episodes.
    pub fn group(&self) -> &str {
        &self.hints.group
    }
    pub fn about(&self) -> &str {
        if self.title.is_empty() { &self.description } else { &self.title }
    }

    /// None for what is not understood (or not safe to open).
    pub fn play(&self) -> Option<Play> {
        if let Some(o) = &self.own {
            return Some(Play::Own(o.clone()));
        }
        let web = |s: &str| Url::parse(s).ok().filter(|u| matches!(u.scheme(), "http" | "https")).map(String::from);
        if self.hash.len() == 40 && self.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            let trackers = self.sources.iter().filter_map(|s| s.strip_prefix("tracker:")).map(Into::into).collect();
            return Some(Play::Torrent(crate::torrent::Wish {
                hash: self.hash.to_lowercase(),
                trackers,
                file: self.file.map(|f| f as usize),
                name: self.hints.filename.clone(),
            }));
        }
        web(&self.url).map(Play::Address).or_else(|| web(&self.outside).map(Play::Outside))
    }
}

#[derive(Clone, Debug)]
pub struct Addon {
    /// Without the "manifest.json" at its end. It may carry the user's key: never shown whole.
    pub base: String,
    pub manifest: Manifest,
}

/// The address an addon is kept by, from what the user pastes.
pub fn base_of(pasted: &str) -> Result<String> {
    let s = pasted.trim();
    let s = s.strip_prefix("stremio://").map_or_else(|| s.to_string(), |rest| format!("https://{rest}"));
    let u = Url::parse(&s).context("isso não é um endereço")?;
    let here = match u.host() {
        Some(Host::Domain(d)) => d == "localhost",
        Some(Host::Ipv4(a)) => a.is_loopback() || a.is_private(),
        Some(Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    };
    ensure!(u.scheme() == "https" || u.scheme() == "http" && here, "o complemento precisa de um endereço https");
    ensure!(u.query().is_none() && u.fragment().is_none(), "o endereço precisa terminar em manifest.json");
    let s = u.as_str();
    Ok(s.strip_suffix("manifest.json").unwrap_or(s).trim_end_matches('/').to_string())
}

/// As JavaScript's encodeURIComponent, which the addons expect.
fn encoded(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) => (b as char).to_string(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

/// JPEG, PNG or WebP: what the posters are, and nothing rarer for Windows to decode.
fn is_picture(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF])
        || b.starts_with(b"\x89PNG\r\n\x1a\n")
        || b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP")
}

/// In words for the screen. The errors of reqwest name the address, and with it the user's key: only the site is told.
fn plain(e: &reqwest::Error, address: &str) -> anyhow::Error {
    let site = Url::parse(address).ok().and_then(|u| u.host_str().map(String::from)).unwrap_or_default();
    let why = if e.is_timeout() {
        format!("{site} demorou demais para responder")
    } else {
        format!("sem conexão com {site}")
    };
    Down(why).into()
}

/// The addon itself is out of order; anything else only says that it does not know what was asked.
#[derive(Debug)]
pub struct Down(pub String);
impl std::fmt::Display for Down {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Down {}

/// Not one of the local network.
fn is_public(i: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match i.to_canonical() {
        IpAddr::V4(i) => {
            let shared = i.octets()[0] == 100 && i.octets()[1] & 0xC0 == 64;
            !(i.is_private()
                || i.is_loopback()
                || i.is_link_local()
                || i.is_unspecified()
                || i.is_broadcast()
                || shared)
        }
        IpAddr::V6(i) => !(i.is_loopback() || i.is_unspecified() || i.is_unique_local() || i.is_unicast_link_local()),
    }
}

fn is_outside(u: &Url) -> bool {
    let open = match u.host() {
        Some(Host::Domain(d)) => {
            let d = d.trim_end_matches('.');
            let inside = [".localhost", ".local", ".lan", ".home.arpa", ".internal"];
            d.contains('.') && !inside.iter().any(|e| d.ends_with(e))
        }
        Some(Host::Ipv4(i)) => is_public(i.into()),
        Some(Host::Ipv6(i)) => is_public(i.into()),
        None => false,
    };
    open && matches!(u.scheme(), "http" | "https")
}

/// A film may come from the open internet, by its name at least; an addon must not make us ask around in the local
/// network.
pub fn is_open(address: &str) -> bool {
    Url::parse(address).is_ok_and(|u| is_outside(&u))
}

/// And it may come from the computer an addon is on.
pub fn is_of(address: &str, mut addons: impl Iterator<Item = impl AsRef<str>>) -> bool {
    let Some(u) = Url::parse(address).ok().filter(|u| matches!(u.scheme(), "http" | "https")) else { return false };
    addons.any(|a| Url::parse(a.as_ref()).is_ok_and(|a| a.host() == u.host()))
}

/// A name of the open internet may still lead into the local network: such an answer counts for nothing. One of the local
/// network by its name only gets here when `is_of` let it.
struct Outside;

fn may_lead(name: &str, to: std::net::IpAddr) -> bool {
    is_public(to) || Url::parse(&format!("https://{name}")).is_ok_and(|u| !is_outside(&u))
}

impl reqwest::dns::Resolve for Outside {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let all = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let all: Vec<_> = all.filter(|a| may_lead(name.as_str(), a.ip())).collect();
            if all.is_empty() {
                return Err("endereço da rede local".into());
            }
            Ok(Box::new(all.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Every connection of ours to the web starts from here.
pub fn client() -> reqwest::ClientBuilder {
    let c = reqwest::Client::builder().user_agent("cine");
    // the ones of Android are only told to a program with Java inside, which this one is not
    #[cfg(target_os = "android")]
    let c = c.tls_certs_only(
        webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok()),
    );
    c
}

#[derive(Clone)]
pub struct Web {
    any: reqwest::Client,
    /// Not led into the local network by a name of the open internet.
    outside: reqwest::Client,
}

impl Web {
    pub fn new() -> Result<Self> {
        let c = || {
            client()
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(20))
                .referer(false) // the address may carry the user's key
                .redirect(reqwest::redirect::Policy::custom(|a| {
                    let safe = |u: &Url| u.scheme() == "https";
                    // nor from the open internet into the local network
                    let moved = a.previous().last().is_some_and(|u| u.host() != a.url().host());
                    if moved && !is_outside(a.url())
                        || a.previous().len() > 5
                        || a.previous().iter().any(safe) && !safe(a.url())
                    {
                        return a.stop();
                    }
                    a.follow()
                }))
        };
        Ok(Self { any: c().build()?, outside: c().dns_resolver(std::sync::Arc::new(Outside)).build()? })
    }

    async fn json(&self, address: &str) -> Result<Value> {
        let all = self.bytes(address, MOST).await?;
        serde_json::from_slice(&all).context("a resposta não é de um complemento")
    }

    /// A poster. Only from the open internet: an addon must not make us ask around in the local network.
    pub async fn picture(&self, address: &str) -> Result<Vec<u8>> {
        let u = Url::parse(address)?;
        ensure!(u.scheme() == "https" && matches!(u.host(), Some(Host::Domain(d)) if d != "localhost"), "sem capa");
        let all = self.bytes(address, 6 << 20).await?;
        ensure!(is_picture(&all), "sem capa");
        Ok(all)
    }

    /// Subtitles: from the open internet too, or from where the addon that told of them is itself.
    pub async fn text(&self, address: &str, addon: &str, most: usize) -> Result<Vec<u8>> {
        let u = Url::parse(address).context("esta legenda não tem endereço")?;
        let open = u.scheme() == "https" && matches!(u.host(), Some(Host::Domain(d)) if d != "localhost");
        ensure!(open || Url::parse(addon).is_ok_and(|a| a.origin() == u.origin()), "endereço de legenda recusado");
        self.bytes(address, most).await
    }

    async fn bytes(&self, address: &str, most: usize) -> Result<Vec<u8>> {
        let mut r = self.any.get(address).send().await.map_err(|e| plain(&e, address))?;
        if r.status().is_server_error() {
            return Err(Down(format!("o endereço respondeu {}", r.status().as_u16())).into());
        }
        if !r.status().is_success() {
            bail!("o endereço respondeu {}", r.status().as_u16());
        }
        let mut all = Vec::new();
        while let Some(part) = r.chunk().await.map_err(|e| plain(&e, address))? {
            ensure!(all.len() + part.len() <= most, "a resposta é grande demais");
            all.extend_from_slice(&part);
        }
        Ok(all)
    }

    /// Downloads a film into `file`, from where it stops. `tell`: how much there is, and of how much.
    pub async fn film(&self, address: &str, file: &Path, mut tell: impl FnMut(u64, u64) -> Result<()>) -> Result<()> {
        use std::io::{Read, Seek, SeekFrom, Write};
        const SAME: u64 = 1 << 16;
        const QUIET: Duration = Duration::from_secs(60);
        let ask = |from: u64| {
            let ask = self.outside.get(address).timeout(Duration::from_secs(7 * 24 * 3600));
            let ask = if from > 0 { ask.header("Range", format!("bytes={from}-")) } else { ask };
            // one that lets us in and then says nothing would hold up all the others
            async move {
                let r = tokio::time::timeout(QUIET, ask.send()).await.context("a conexão parou")?;
                r.map_err(|e| plain(&e, address))
            }
        };
        let head = |r: &reqwest::Response, n: &str| {
            r.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or_default().to_ascii_lowercase()
        };
        // the end of what is there comes once more: only when it is the same, the file still is
        let mut had = file.metadata().map_or(0, |m| m.len());
        let from = had.saturating_sub(SAME);
        let mut r = ask(from).await?;
        let mut first = vec![];
        if from > 0 {
            let code = r.status();
            // busy just now: what is there is not thrown away for that
            ensure!(code.is_success() || code.as_u16() == 416, "o endereço respondeu {}", code.as_u16());
            let mut same = false;
            if r.status().as_u16() == 206 && head(&r, "content-range").starts_with(&format!("bytes {from}-")) {
                while first.len() < SAME as usize {
                    let part = tokio::time::timeout(QUIET, r.chunk()).await.context("a conexão parou")?;
                    let Some(part) = part.map_err(|e| plain(&e, address))? else { break };
                    first.extend_from_slice(&part);
                }
                let mut end = vec![];
                let mut f = std::fs::File::open(file)?;
                f.seek(SeekFrom::Start(from))?;
                f.take(SAME).read_to_end(&mut end)?;
                same = first.starts_with(&end);
            }
            if same {
                first.drain(..SAME as usize);
            } else {
                (had, first) = (0, vec![]);
                r = ask(0).await?;
            }
        } else {
            had = 0;
        }
        let whole = |r: &reqwest::Response| head(r, "content-range").rsplit('/').next().and_then(|n| n.parse().ok());
        if !r.status().is_success() {
            bail!("o endereço respondeu {}", r.status().as_u16());
        }
        let kind = head(&r, "content-type");
        ensure!(!kind.contains("mpegurl") && !kind.contains("dash+xml"), "este só dá para assistir, não para baixar");
        ensure!(!kind.starts_with("text/") && !kind.contains("json"), "o endereço não trouxe um filme");
        let total = whole(&r).or(head(&r, "content-length").parse().ok()).unwrap_or(0);
        tell(had, total)?;
        let mut to = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(file)?;
        to.set_len(had)?;
        to.seek(SeekFrom::Start(had))?;
        to.write_all(&first)?;
        had += first.len() as u64;
        loop {
            let part = tokio::time::timeout(Duration::from_secs(60), r.chunk()).await.context("a conexão parou")?;
            let Some(part) = part.map_err(|e| plain(&e, address))? else { break };
            ensure!(total == 0 || had + part.len() as u64 <= total, "o endereço mandou mais do que disse");
            to.write_all(&part)?;
            had += part.len() as u64;
            tell(had, total)?;
        }
        ensure!(total == 0 || had == total, "a conexão caiu antes do fim");
        Ok(to.sync_all()?)
    }

    /// What the addon says of itself.
    pub async fn manifest(&self, base: &str) -> Result<Value> {
        self.json(&format!("{base}/manifest.json")).await
    }

    pub async fn catalog(&self, a: &Addon, c: &Catalog, extra: &[(&str, &str)]) -> Result<Vec<Meta>> {
        self.part(a.address("catalog", &c.kind, &c.id, extra), "metas").await
    }

    pub async fn meta(&self, a: &Addon, kind: &str, id: &str) -> Result<Meta> {
        self.part(a.address("meta", kind, id, &[]), "meta").await
    }

    pub async fn streams(&self, a: &Addon, kind: &str, id: &str) -> Result<Vec<Stream>> {
        self.part(a.address("stream", kind, id, &[]), "streams").await
    }

    /// `about` tells the file, by which some addons put the fitting ones first; others know no such question.
    pub async fn texts(&self, a: &Addon, kind: &str, id: &str, about: &[(&str, &str)]) -> Result<Vec<Text>> {
        match self.part(a.address("subtitles", kind, id, about), "subtitles").await {
            Err(_) if !about.is_empty() => self.part(a.address("subtitles", kind, id, &[]), "subtitles").await,
            r => r,
        }
    }

    async fn part<T: Answer>(&self, address: String, name: &str) -> Result<T> {
        T::from(self.json(&address).await?.get_mut(name).map(Value::take).unwrap_or_default())
    }
}

trait Answer: Sized {
    fn from(v: Value) -> Result<Self>;
}
impl<T: DeserializeOwned> Answer for Vec<T> {
    fn from(v: Value) -> Result<Self> {
        Ok(list(v)?)
    }
}
impl Answer for Meta {
    fn from(v: Value) -> Result<Self> {
        serde_json::from_value(v).context("o complemento não conhece este título")
    }
}

impl Addon {
    pub fn new(base: &str, manifest: Value) -> Result<Self> {
        let manifest = serde_json::from_value(manifest).context("a resposta não é de um complemento")?;
        Ok(Self { base: base.into(), manifest })
    }

    fn address(&self, what: &str, kind: &str, id: &str, extra: &[(&str, &str)]) -> String {
        let extra: Vec<_> = extra.iter().map(|(k, v)| format!("{}={}", encoded(k), encoded(v))).collect();
        let extra = if extra.is_empty() { String::new() } else { format!("/{}", extra.join("&")) };
        format!("{}/{what}/{}/{}{extra}.json", self.base, encoded(kind), encoded(id))
    }

    /// Whether it says that it knows this about such an id.
    pub fn knows(&self, what: &str, kind: &str, id: &str) -> bool {
        let m = &self.manifest;
        m.resources.iter().any(|r| {
            let (name, types, prefixes) = match r {
                Resource::Name(n) => (n, None, None),
                Resource::Full { name, types, prefixes } => (name, types.as_ref(), prefixes.as_ref()),
            };
            let prefixes = prefixes.unwrap_or(&m.prefixes);
            name == what
                && types.unwrap_or(&m.types).iter().any(|t| t == kind)
                && (prefixes.is_empty() || prefixes.iter().any(|p| id.starts_with(p.as_str())))
        })
    }

    /// For any of its kinds.
    pub fn offers(&self, what: &str) -> bool {
        self.manifest.types.iter().any(|t| self.knows(what, t, "tt1"))
    }

    /// Its catalogs that answer to a search.
    pub fn found_in(&self) -> impl Iterator<Item = &Catalog> {
        self.manifest.catalogs.iter().filter(|c| c.enough(&["search"]) && c.takes("search"))
    }

    /// Those to look through.
    pub fn lists(&self) -> impl Iterator<Item = &Catalog> {
        self.manifest.catalogs.iter().filter(|c| c.enough(&[]) || c.enough(&["genre"]) && !c.genres().is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addon() -> Addon {
        let manifest = serde_json::from_str(
            r#"{"id":"a","name":"A\u0007","types":["movie","series"],"idPrefixes":["tt"],
                "resources":["meta",{"name":"stream","types":["movie"],"idPrefixes":["yt:"]},{"name":"subtitles"},7],
                "catalogs":[{"type":"movie","id":"top","extra":[{"name":"search"},{"name":"skip"}]},
                            {"type":"movie","id":"find","extra":[{"name":"search","isRequired":true}]},
                            {"type":"movie","id":"old","extraSupported":["genre"],"extraRequired":["genre"]},{"id":3},
                            {"type":"movie","id":"year","extra":[{"name":"genre","isRequired":true,"options":["2026","2025"]}]}]}"#,
        );
        Addon { base: "https://x.y/chave".into(), manifest: manifest.unwrap() }
    }

    #[test]
    fn addon_says_what_it_knows() {
        let a = addon();
        assert_eq!(a.manifest.name, "A");
        assert!(a.knows("meta", "series", "tt1") && !a.knows("meta", "series", "kitsu:1"));
        assert!(a.knows("stream", "movie", "yt:1") && !a.knows("stream", "movie", "tt1"));
        assert!(!a.knows("stream", "series", "yt:1") && a.knows("subtitles", "movie", "tt1"));
        let ids = |c: Vec<&Catalog>| c.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(a.found_in().collect()), ["top", "find"]);
        // "old" wants a genre and names none
        assert_eq!(ids(a.lists().collect()), ["top", "year"]);
        let year = a.lists().nth(1).unwrap();
        assert!(year.needs_genre() && year.genres() == ["2026", "2025"]);
    }

    #[test]
    fn films_do_not_come_from_the_local_network() {
        let home = ["http://192.168.0.5:7000/k", "https://a.b/k"];
        let may = |a: &str| is_open(a) || is_of(a, home.iter());
        for a in ["https://x.y/a.mkv", "http://x.y:8080/a", "http://8.8.8.8/a", "http://192.168.0.5:9/a"] {
            assert!(may(a), "{a}");
        }
        for a in [
            "http://192.168.0.1/",
            "http://localhost/",
            "http://roteador/",
            "http://127.0.0.1:80/",
            "http://[::1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://169.254.169.254/x",
            "http://tv.local/",
            "file:///c:/x",
            "x",
        ] {
            assert!(!may(a), "{a}");
        }
    }

    #[test]
    fn a_name_does_not_lead_into_the_local_network() {
        let may = |name: &str, ip: &str| may_lead(name, ip.parse().unwrap());
        assert!(may("x.y", "8.8.8.8") && may("localhost", "127.0.0.1") && may("tv.local", "192.168.0.7"));
        assert!(!may("x.y", "127.0.0.1") && !may("x.y", "192.168.0.1") && !may("x.y", "::ffff:10.0.0.1"));
        assert!(!may("", "127.0.0.1"));
    }

    #[test]
    fn addresses() {
        let a = addon();
        assert_eq!(a.address("stream", "series", "tt1:2:3", &[]), "https://x.y/chave/stream/series/tt1%3A2%3A3.json");
        assert_eq!(
            a.address("catalog", "movie", "top", &[("search", "a&b/ç"), ("skip", "100")]),
            "https://x.y/chave/catalog/movie/top/search=a%26b%2F%C3%A7&skip=100.json"
        );
        assert_eq!(base_of(" stremio://x.y/k/manifest.json ").unwrap(), "https://x.y/k");
        assert_eq!(base_of("http://127.0.0.1:7000/manifest.json").unwrap(), "http://127.0.0.1:7000");
        for bad in ["http://x.y/manifest.json", "file:///c:/x", "nada", "https://x.y/manifest.json?a=1"] {
            assert!(base_of(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn answers_are_read_leniently() {
        let m: Vec<Meta> = Answer::from(serde_json::json!([
            {"id":"tt1","type":"movie","name":"Um","releaseInfo":2010,"poster":null},
            {"nada":1},
            {"id":"tt2","type":"series","name":"Dois","videos":[{"id":"tt2:1:1","title":"E","season":"1","episode":1},{}]}
        ]))
        .unwrap();
        assert_eq!((m.len(), m[0].year.as_str(), m[0].poster.as_str()), (2, "2010", ""));
        assert_eq!((m[1].videos.len(), m[1].videos[0].season, m[1].videos[0].name.as_str()), (1, Some(1), "E"));
        assert!(<Vec<Meta> as Answer>::from(Value::Null).unwrap().is_empty());
        assert!(<Meta as Answer>::from(Value::Null).is_err());
    }

    #[test]
    fn subtitles_are_read() {
        let t: Vec<Text> = Answer::from(serde_json::json!([
            {"id":1,"url":"https://a/1.srt","lang":"pob","movieReleaseName":"Um.1080p","subtitleFileName":"um.srt"},
            {"lang":"eng"}, {"url":"https://a/2","lang":"eng","label":""}
        ]))
        .unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!((t[0].lang.as_str(), t[0].name.as_str(), t[1].name.as_str()), ("pob", "Um.1080p", ""));
    }

    #[test]
    fn streams_become_something_to_play() {
        let s = |t: &str| serde_json::from_str::<Stream>(t).unwrap().play();
        let hash = "08ADA5A7A6183AAE1E09D831DF6748D566095A10";
        let t = s(&format!(
            r#"{{"infoHash":"{hash}","fileIdx":2,"sources":["tracker:udp://t:1","dht:x"],"behaviorHints":[]}}"#
        ));
        let Some(Play::Torrent(w)) = t else { panic!("{t:?}") };
        assert_eq!((w.hash, w.file, w.trackers), (hash.to_lowercase(), Some(2), vec!["udp://t:1".to_string()]));
        assert_eq!(s(r#"{"url":"https://a/b.mp4"}"#), Some(Play::Address("https://a/b.mp4".into())));
        assert_eq!(s(r#"{"externalUrl":"https://loja/x"}"#), Some(Play::Outside("https://loja/x".into())));
        for bad in [r#"{"url":"file:///c:/x.exe"}"#, r#"{"externalUrl":"ms-settings:"}"#, r#"{"infoHash":"xyz"}"#, "{}"]
        {
            assert_eq!(s(bad), None, "{bad}");
        }
    }
}
