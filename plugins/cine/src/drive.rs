//! The library in the user's Google Drive: one folder for films and one for series, picked by them, and nothing else is
//! seen (`drive.file`). What is told to nobody lies sealed for this user of Windows. On the TV the box's own account signs
//! in: the screen brings the folders and, each hour, what Google takes (`Drive::grant`), and that is not written down.
use crate::desk::Desk;
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, watch},
    task::JoinHandle,
};
use url::Url;

const SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const FOLDER: &str = "application/vnd.google-apps.folder";
/// In multiples of 256 KB.
const PIECE: usize = if cfg!(test) { 256 << 10 } else { 8 << 20 };
const NO_LINE: &str = "sem conexão com o Google Drive";
/// To choose in the browser.
const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// For the screen to bring a new access, and how long one is used: Google gives an hour, some of which may be over.
const BRING: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });
const BROUGHT: Duration = Duration::from_secs(50 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Films,
    Series,
}

impl Side {
    /// Of a name in the library.
    pub fn of(stem: &str) -> Self {
        if stem.starts_with("Séries/") { Side::Series } else { Side::Films }
    }

    fn name(self) -> &'static str {
        if self == Side::Films { "filmes" } else { "séries" }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Folder {
    id: String,
    name: String,
    /// Sealed. Empty when the screen brings the access.
    #[serde(default)]
    token: String,
    /// Google does not take the token any more: the user has to sign in again.
    #[serde(default)]
    lost: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    films: Option<Folder>,
    series: Option<Folder>,
}

impl Saved {
    fn side(&self, s: Side) -> Option<&Folder> {
        if s == Side::Films { self.films.as_ref() } else { self.series.as_ref() }
    }

    fn all(&mut self) -> impl Iterator<Item = &mut Folder> {
        self.films.iter_mut().chain(self.series.iter_mut())
    }
}

/// A folder the screen knows of.
#[derive(Deserialize)]
pub struct Picked {
    id: String,
    name: String,
}

/// What the screen brings. Without a `token`: why there is none.
#[derive(Deserialize)]
pub struct Grant {
    token: Option<String>,
    films: Option<Picked>,
    series: Option<Picked>,
    /// The user has just asked for it; else it only goes on with what there was.
    #[serde(default)]
    new: bool,
    /// The user has to sign in again.
    #[serde(default)]
    lost: bool,
    #[serde(default)]
    error: String,
}

/// Of the program at Google, brought in by the user.
#[derive(Serialize, Deserialize)]
struct Key {
    id: String,
    /// Sealed.
    secret: String,
}

/// Where Google is; the tests have one of their own.
struct Google {
    sign: String,
    token: String,
    api: String,
    upload: String,
}

impl Google {
    fn new() -> Self {
        // only this computer can stand in for it
        let own = std::env::var("CINE_GOOGLE").ok().and_then(|a| Url::parse(&a).ok()).filter(|a| a.scheme() == "http");
        let own = own.filter(|a| a.host_str() == Some("127.0.0.1"));
        let own = own.and_then(|a| Some(format!("http://127.0.0.1:{}", a.port()?)));
        match own.or(cfg!(test).then(|| "http://127.0.0.1:9".into())) {
            Some(a) => Self::at(&a),
            None => Self {
                sign: "https://accounts.google.com/o/oauth2/v2/auth".into(),
                token: "https://oauth2.googleapis.com/token".into(),
                api: "https://www.googleapis.com/drive/v3/files".into(),
                upload: "https://www.googleapis.com/upload/drive/v3/files".into(),
            },
        }
    }

    fn at(a: &str) -> Self {
        let on = |p: &str| format!("{a}{p}");
        Self { sign: on("/sign"), token: on("/token"), api: on("/files"), upload: on("/upload") }
    }
}

#[derive(Default)]
struct Live {
    /// The browser is open for this one.
    wait: Option<(Side, JoinHandle<()>)>,
    error: String,
    /// By the sealed token: what Google takes for the next hour.
    access: HashMap<String, (String, Instant)>,
    /// The folders inside of ours, by their parent and name.
    dirs: HashMap<(String, String), String>,
    /// The credential is of no use: another one is needed.
    refused: bool,
    /// Counts the choices of a folder: one that was given up changes nothing any more.
    turn: u64,
}

pub struct Drive {
    home: PathBuf,
    web: Option<Client>,
    google: Google,
    live: Mutex<Live>,
    /// Counts what the screen brought.
    brought: watch::Sender<u64>,
    out: mpsc::UnboundedSender<Value>,
}

// ---- secrets ----

/// Only this user of this Windows can open it.
#[cfg(windows)]
fn seal(open: bool, all: &[u8]) -> Result<Vec<u8>> {
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
    };
    let from = CRYPT_INTEGER_BLOB { cbData: all.len().try_into()?, pbData: all.as_ptr().cast_mut() };
    let mut to = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let (none, flags) = (std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN);
    unsafe {
        let ok = if open {
            CryptUnprotectData(&from, std::ptr::null_mut(), none, none.cast(), none.cast(), flags, &mut to)
        } else {
            CryptProtectData(&from, none.cast(), none, none.cast(), none.cast(), flags, &mut to)
        };
        ensure!(ok != 0 && !to.pbData.is_null(), "o Windows não abriu a chave guardada");
        let all = std::slice::from_raw_parts(to.pbData, to.cbData as usize).to_vec();
        LocalFree(to.pbData.cast());
        Ok(all)
    }
}
/// The folder of the app is closed to all others there.
#[cfg(target_os = "android")]
fn seal(_: bool, all: &[u8]) -> Result<Vec<u8>> {
    Ok(all.into())
}
#[cfg(not(any(windows, target_os = "android")))]
fn seal(_: bool, _: &[u8]) -> Result<Vec<u8>> {
    bail!("ainda não há onde guardar a chave neste sistema")
}

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as TEXT};

pub fn close(s: &str) -> Result<String> {
    Ok(TEXT.encode(seal(false, s.as_bytes())?))
}

pub fn open(s: &str) -> Result<String> {
    Ok(String::from_utf8(seal(true, &TEXT.decode(s)?)?)?)
}

fn chance() -> Result<String> {
    let mut b = [0; 32];
    aws_lc_rs::rand::fill(&mut b).ok().context("sem números ao acaso")?;
    Ok(TEXT.encode(b))
}

// ---- what is written down ----

fn write(home: &Path, name: &str, v: &impl Serialize) -> Result<()> {
    let new = home.join(format!("{name}.new"));
    let mut f = std::fs::File::create(&new)?;
    std::io::Write::write_all(&mut f, &serde_json::to_vec(v)?)?;
    f.sync_all()?;
    drop(f);
    Ok(std::fs::rename(new, home.join(name))?)
}

/// An error when it is there but cannot be read now: that is not "no folder".
fn read(home: &Path) -> Result<Saved> {
    match std::fs::read(home.join("drive.json")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Saved::default()),
        r => {
            Ok(serde_json::from_slice(&r.context("não foi possível ler as pastas do Google Drive")?)
                .unwrap_or_default())
        }
    }
}

fn saved(home: &Path) -> Saved {
    read(home).unwrap_or_default()
}

/// One window at a time. Never held while something is waited for.
fn alone(home: &Path) -> Result<std::fs::File> {
    let f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(home.join("drive.lock"))?;
    f.lock()?;
    Ok(f)
}

fn change(home: &Path, f: impl FnOnce(&mut Saved)) -> Result<()> {
    let _alone = alone(home)?;
    let mut s = read(home)?;
    f(&mut s);
    write(home, "drive.json", &s)
}

/// There is a folder to keep films in: only then are they downloaded for good.
pub fn library(home: &Path) -> bool {
    // what cannot be read just now stops nothing
    read(home).map_or(true, |s| s.films.is_some() || s.series.is_some())
}

/// The answer to an error of Google's, in words. Never an address: that of an upload lets anyone write.
fn why(code: StatusCode, v: &Value) -> &'static str {
    let reason = v["error"]["errors"][0]["reason"].as_str().unwrap_or_default();
    match (code.as_u16(), reason) {
        (_, "storageQuotaExceeded") => "não há mais espaço no seu Google Drive",
        (429, _)
        | (_, "userRateLimitExceeded" | "rateLimitExceeded" | "dailyLimitExceeded" | "uploadLimitExceeded") => {
            "o Google pediu para esperar: o limite de envio de hoje acabou"
        }
        (_, "accessNotConfigured") => "a Google Drive API não está ativada no projeto do Google Cloud",
        (401, _) => "entre de novo no Google",
        (403 | 404, _) => "o Google não deixou usar esta pasta; escolha a pasta de novo",
        (500.., _) => "o Google Drive não respondeu agora",
        _ => "o Google Drive recusou o pedido",
    }
}

async fn said(r: Response) -> (StatusCode, Value) {
    let code = r.status();
    (code, r.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default())
}

/// What has arrived, by the answer to a piece.
fn arrived(r: &Response) -> u64 {
    let range = r.headers().get("range").and_then(|v| v.to_str().ok());
    range.and_then(|v| v.rsplit('-').next()?.parse::<u64>().ok()).map_or(0, |n| n + 1)
}

impl Drive {
    pub fn new(home: &Path, out: mpsc::UnboundedSender<Value>) -> Self {
        let web = crate::addon::client()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build();
        Self {
            home: home.into(),
            web: web.ok(),
            google: Google::new(),
            live: Mutex::default(),
            brought: watch::Sender::new(0),
            out,
        }
    }

    fn web(&self) -> Result<&Client> {
        self.web.as_ref().context(NO_LINE)
    }

    /// Something can be sent there now.
    pub fn ready(&self, side: Side) -> bool {
        saved(&self.home).side(side).is_some_and(|f| !f.lost)
    }

    /// The folder things go to.
    fn root(&self, side: Side) -> Result<Option<String>> {
        Ok(read(&self.home)?.side(side).map(|f| f.id.clone()))
    }

    /// Whether `root` is still where things go. One that cannot be read just now is.
    fn stays(&self, side: Side, root: &str) -> bool {
        self.root(side).map_or(true, |r| r.as_deref() == Some(root))
    }

    pub fn needs(&self, side: Side) -> Result<()> {
        let s = saved(&self.home);
        ensure!(s.side(side).is_some(), "escolha em Downloads a pasta de {} do Google Drive", side.name());
        Ok(())
    }

    pub fn view(&self) -> Value {
        let s = saved(&self.home);
        let of = |f: &Option<Folder>| f.as_ref().map(|f| json!({ "name": f.name, "lost": f.lost }));
        let l = self.live.lock().unwrap();
        json!({ "key": !l.refused && self.home.join("google.json").is_file(), "films": of(&s.films), "series": of(&s.series),
            "wait": l.wait.as_ref().map(|w| w.0), "error": l.error })
    }

    /// Takes in the file the user got from the Google Cloud. It may be deleted afterwards.
    pub fn key(&self, file: &Path) -> Result<()> {
        let small = file.metadata().is_ok_and(|m| m.len() < 64 << 10);
        let all = if small { std::fs::read(file)? } else { vec![] };
        let v: Value = serde_json::from_slice(&all).unwrap_or_default();
        let of = |n: &str| v["installed"][n].as_str().filter(|s| !s.is_empty());
        let (Some(id), Some(secret)) = (of("client_id"), of("client_secret")) else {
            ensure!(v["web"].is_null(), "esta credencial é de site: crie uma do tipo \"App para computador\"");
            bail!("este arquivo não é uma credencial do Google do tipo \"App para computador\"");
        };
        std::fs::create_dir_all(&self.home)?;
        let new = Key { id: id.into(), secret: close(secret)? };
        let mut l = self.live.lock().unwrap();
        {
            let _alone = alone(&self.home)?;
            let old = std::fs::read(self.home.join("google.json")).ok();
            let old = old.and_then(|a| serde_json::from_slice::<Key>(&a).ok());
            write(&self.home, "google.json", &new)?;
            // what Google gave to one program is of no use to another
            let mut s = read(&self.home)?;
            if old.is_none_or(|o| o.id != new.id) && s.all().next().is_some() {
                s.all().for_each(|f| f.lost = true);
                write(&self.home, "drive.json", &s)?;
            }
        }
        l.refused = false;
        l.error.clear();
        l.access.clear();
        Ok(())
    }

    fn own_key(&self) -> Result<(String, String)> {
        let get = || {
            let k: Key = serde_json::from_slice(&std::fs::read(self.home.join("google.json"))?)?;
            Ok::<_, anyhow::Error>((k.id, open(&k.secret)?))
        };
        get().ok().with_context(|| self.refuse())
    }

    fn refuse(&self) -> &'static str {
        self.live.lock().unwrap().refused = true;
        "a credencial do Google não serve mais; traga outra em Downloads"
    }

    /// The folders and the access the screen has got.
    pub fn grant(&self, g: Grant) -> Result<()> {
        let r = self.take(g);
        // also those who wait for one that did not come
        self.brought.send_modify(|n| *n += 1);
        r
    }

    fn take(&self, g: Grant) -> Result<()> {
        let mut l = self.live.lock().unwrap();
        // forgotten in the meantime
        if !g.new && !library(&self.home) {
            return Ok(());
        }
        l.error = g.error;
        let Some(token) = g.token else {
            l.access.remove("");
            if g.lost {
                change(&self.home, |s| s.all().for_each(|f| f.lost = true))?;
            }
            return Ok(());
        };
        let of = |p: Picked| Folder { id: p.id, name: p.name, token: String::new(), lost: false };
        change(&self.home, |s| *s = Saved { films: g.films.map(of), series: g.series.map(of) })?;
        l.dirs.clear();
        l.access.insert(String::new(), (token, Instant::now() + BROUGHT));
        Ok(())
    }

    /// Asks the screen for the access when there is none any more. The folders may be others afterwards.
    async fn bring(&self, side: Side) -> Result<(String, Folder)> {
        let mut news = self.brought.subscribe();
        for again in [false, true] {
            let f = read(&self.home)?.side(side).cloned();
            let f = f.with_context(|| format!("escolha a pasta de {}", side.name()))?;
            ensure!(!f.lost, Lost);
            {
                let l = self.live.lock().unwrap();
                if let Some((a, till)) = l.access.get("")
                    && *till > Instant::now()
                {
                    return Ok((a.clone(), f));
                }
                if again && !l.error.is_empty() {
                    bail!("{}", l.error);
                }
            }
            if !again {
                self.out.send(json!({ "grant": true })).ok().context(NO_LINE)?;
                let _ = tokio::time::timeout(BRING, news.changed()).await;
            }
        }
        bail!(NO_LINE)
    }

    /// Forgets the folders. Google is not asked to take the leave back: that would also shut out the TV app, which is
    /// of the same project.
    pub fn leave(&self) -> Result<()> {
        let mut l = self.live.lock().unwrap();
        if let Some((_, t)) = l.wait.take() {
            t.abort();
        }
        *l = Live { turn: l.turn + 1, refused: l.refused, ..Default::default() };
        let _alone = alone(&self.home)?;
        match std::fs::remove_file(self.home.join("drive.json")) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// The page at which the user signs in and picks the folder. `tell` is called when that is over.
    pub async fn connect(self: &Arc<Self>, side: Side, tell: impl Fn() + Send + Sync + 'static) -> Result<String> {
        let (id, _) = self.own_key()?;
        let door = TcpListener::bind(("127.0.0.1", 0)).await?;
        let back = format!("http://127.0.0.1:{}", door.local_addr()?.port());
        let (state, proof) = (chance()?, chance()?);
        let hash = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, proof.as_bytes());
        let page = Url::parse_with_params(
            &self.google.sign,
            &[
                ("client_id", id.as_str()),
                ("scope", SCOPE),
                ("redirect_uri", &back),
                ("response_type", "code"),
                ("access_type", "offline"),
                ("prompt", "consent"),
                ("trigger_onepick", "true"),
                ("allow_folder_selection", "true"),
                ("mimetypes", FOLDER),
                ("state", &state),
                ("code_challenge", &TEXT.encode(hash)),
                ("code_challenge_method", "S256"),
            ],
        )?;
        let me = self.clone();
        let mut l = self.live.lock().unwrap();
        if let Some((_, old)) = l.wait.take() {
            old.abort();
        }
        l.error.clear();
        l.turn += 1;
        let turn = l.turn;
        let task = tokio::spawn(async move {
            let got = tokio::time::timeout(PATIENCE, me.answer(door, side, turn, &back, &state, &proof)).await;
            let r = got.unwrap_or_else(|_| Err(anyhow::anyhow!("a escolha da pasta demorou demais; tente de novo")));
            {
                let mut l = me.live.lock().unwrap();
                if l.turn != turn {
                    return;
                }
                l.wait = None;
                l.error = r.err().map(|e| format!("{e:#}")).unwrap_or_default();
            }
            tell();
        });
        l.wait = Some((side, task));
        Ok(page.into())
    }

    /// Waits for the browser to come back.
    async fn answer(
        &self,
        door: TcpListener,
        side: Side,
        turn: u64,
        back: &str,
        state: &str,
        proof: &str,
    ) -> Result<()> {
        let (to, mut from) = mpsc::channel(4);
        // browsers open lines ahead and say nothing on them
        let guests = async {
            let mut open = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    Ok((s, _)) = door.accept(), if open.len() < 32 => {
                        let to = to.clone();
                        open.spawn(async move {
                            if let Ok(Some(x)) = tokio::time::timeout(Duration::from_secs(60), guest(s)).await {
                                let _ = to.send(x).await;
                            }
                        });
                    }
                    Some(_) = open.join_next() => {}
                    else => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        };
        let right = async {
            while let Some((mut s, page)) = from.recv().await {
                let of = |n: &str| page.query_pairs().find(|p| p.0 == n).map(|p| p.1.into_owned());
                if of("state").as_deref() != Some(state) {
                    let _ =
                        s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    continue;
                }
                let r = match (of("error"), of("code"), of("picked_file_ids")) {
                    (None, Some(code), Some(ids)) if !ids.is_empty() => {
                        self.picked(side, turn, back, &code, &ids, proof).await
                    }
                    (Some(e), ..) if e != "access_denied" => Err(anyhow::anyhow!("o Google recusou o acesso")),
                    (None, Some(_), _) => Err(anyhow::anyhow!("nenhuma pasta foi escolhida")),
                    _ => Err(anyhow::anyhow!("a escolha da pasta foi cancelada")),
                };
                let what = if r.is_ok() { "Pasta conectada." } else { "A pasta não foi conectada." };
                let page = format!(
                    "<!doctype html><html lang=pt-BR><meta charset=utf-8><title>Cine</title><body style=\"font:18px \
                     system-ui;display:grid;place-content:center;height:90vh;text-align:center;color-scheme:light \
                     dark\"><h1>{what}</h1><p>Pode fechar esta página e voltar ao Cine."
                );
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nReferrer-Policy: no-referrer\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n",
                    page.len()
                );
                let _ = s.write_all((head + &page).as_bytes()).await;
                let _ = s.shutdown().await;
                return r;
            }
            bail!("a escolha da pasta foi cancelada")
        };
        tokio::select! { r = right => r, _ = guests => unreachable!() }
    }

    async fn picked(&self, side: Side, turn: u64, back: &str, code: &str, ids: &str, proof: &str) -> Result<()> {
        let v = self
            .token(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", back),
                ("code_verifier", proof),
            ])
            .await?;
        let (Some(access), Some(stays)) = (v["access_token"].as_str(), v["refresh_token"].as_str()) else {
            bail!("o Google não deu acesso duradouro; tente de novo");
        };
        let look = async |id: &str| -> Result<Value> {
            let mut a = Url::parse(&self.google.api)?;
            a.path_segments_mut().ok().context("endereço")?.push(id);
            a.query_pairs_mut()
                .append_pair("fields", "id,name,mimeType,trashed,capabilities(canAddChildren)")
                .append_pair("supportsAllDrives", "true");
            let r = self.web()?.get(a).bearer_auth(access).send().await.ok().context(NO_LINE)?;
            let (code, v) = said(r).await;
            ensure!(code.is_success(), "{}", why(code, &v));
            Ok(v)
        };
        let v = look(ids.split(',').next().unwrap_or_default()).await?;
        ensure!(v["mimeType"] == FOLDER && v["trashed"] != true, "escolha uma pasta, e não um arquivo");
        ensure!(v["capabilities"]["canAddChildren"] != false, "você não pode gravar nesta pasta");
        let (Some(id), Some(name)) = (v["id"].as_str(), v["name"].as_str()) else { bail!("a pasta não tem nome") };
        let token = close(stays)?;
        let new = Folder { id: id.into(), name: name.chars().take(100).collect(), token: token.clone(), lost: false };
        // signed in anew once is enough for both, when both are of one account
        let mut too = vec![];
        for f in read(&self.home)?.all() {
            if look(&f.id).await.is_ok() {
                too.push(f.id.clone());
            }
        }
        let mut l = self.live.lock().unwrap();
        ensure!(l.turn == turn, "a escolha da pasta foi cancelada");
        change(&self.home, |s| {
            s.all().filter(|f| too.contains(&f.id)).for_each(|f| (f.token, f.lost) = (token.clone(), false));
            *(if side == Side::Films { &mut s.films } else { &mut s.series }) = Some(new);
        })?;
        l.dirs.clear();
        Ok(())
    }

    async fn token(&self, more: &[(&str, &str)]) -> Result<Value> {
        let (id, secret) = self.own_key()?;
        let form = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("client_id", &id)
            .append_pair("client_secret", &secret)
            .extend_pairs(more)
            .finish();
        let ask = self.web()?.post(&self.google.token).header("Content-Type", "application/x-www-form-urlencoded");
        let r = ask.body(form).send().await.ok().context(NO_LINE)?;
        let (code, v) = said(r).await;
        if v["error"] == "invalid_grant" {
            return Err(Lost.into());
        }
        if matches!(
            v["error"].as_str(),
            Some("invalid_client" | "unauthorized_client" | "deleted_client" | "disabled_client")
        ) {
            bail!(self.refuse());
        }
        ensure!(code.is_success(), "{}", why(code, &v));
        Ok(v)
    }

    /// For the next hour or less.
    async fn access(&self, side: Side) -> Result<(String, Folder)> {
        let f = read(&self.home)?.side(side).cloned();
        let f = f.with_context(|| format!("escolha a pasta de {}", side.name()))?;
        ensure!(!f.lost, Lost);
        if f.token.is_empty() {
            return self.bring(side).await;
        }
        if let Some((a, till)) = self.live.lock().unwrap().access.get(&f.token)
            && *till > Instant::now()
        {
            return Ok((a.clone(), f));
        }
        let stays = open(&f.token)?;
        let v = match self.token(&[("grant_type", "refresh_token"), ("refresh_token", &stays)]).await {
            Err(e) if e.is::<Lost>() => {
                change(&self.home, |s| s.all().filter(|x| x.token == f.token).for_each(|x| x.lost = true))?;
                return Err(e);
            }
            r => r?,
        };
        let a = v["access_token"].as_str().context("o Google não deu acesso")?.to_string();
        let till = Instant::now() + Duration::from_secs(v["expires_in"].as_u64().unwrap_or(3600).saturating_sub(120));
        self.live.lock().unwrap().access.insert(f.token.clone(), (a.clone(), till));
        Ok((a, f))
    }

    /// One question; a token that has run out is changed for a new one.
    async fn ask(&self, side: Side, of: impl Fn(&Client) -> RequestBuilder) -> Result<Response> {
        for again in [false, true] {
            let (access, f) = self.access(side).await?;
            let r = of(self.web()?).bearer_auth(access).send().await.ok().context(NO_LINE)?;
            if r.status().as_u16() == 401 && !again {
                self.live.lock().unwrap().access.remove(&f.token);
                continue;
            }
            if r.status().is_success() {
                return Ok(r);
            }
            let (code, v) = said(r).await;
            if code.as_u16() == 404 {
                self.live.lock().unwrap().dirs.clear();
            }
            bail!("{}", why(code, &v));
        }
        bail!(Lost)
    }

    /// Of what we made ourselves: the rest of the Drive is not shown to us.
    async fn find(&self, side: Side, parent: &str, name: &str, folder: bool) -> Result<Vec<Value>> {
        let is = if folder { "=" } else { "!=" };
        let q = format!(
            "name = '{}' and '{}' in parents and mimeType {is} '{FOLDER}' and trashed = false",
            quote(name),
            quote(parent)
        );
        let a = Url::parse_with_params(
            &self.google.api,
            &[
                ("q", q.as_str()),
                ("fields", "files(id,size,trashed,sha256Checksum)"),
                ("supportsAllDrives", "true"),
                ("includeItemsFromAllDrives", "true"),
            ],
        )?;
        let (_, mut v) = said(self.ask(side, |w| w.get(a.clone())).await?).await;
        Ok(v["files"].as_array_mut().map(std::mem::take).unwrap_or_default())
    }

    /// The video that lies in the library as `stem`, or as `stem` with what we add to a name: its id, name and size.
    pub async fn film(&self, stem: &str) -> Result<Option<(String, String, u64)>> {
        let side = Side::of(stem);
        let mut parent = self.root(side)?.context("sem pasta")?;
        let (dirs, name) = stem.rsplit_once('/').context("sem pasta")?;
        for d in dirs.split('/').skip(1) {
            let there = self.find(side, &parent, d, true).await?;
            let Some(id) = there.first().and_then(|f| f["id"].as_str()) else { return Ok(None) };
            parent = id.into();
        }
        let q = format!("'{}' in parents and mimeType != '{FOLDER}' and trashed = false", quote(&parent));
        let (mut page, mut best) = (String::new(), None);
        // a folder of more films than this is nobody's
        for _ in 0..10 {
            let mut a = Url::parse_with_params(
                &self.google.api,
                &[
                    ("q", q.as_str()),
                    ("fields", "nextPageToken,files(id,name,size)"),
                    ("pageSize", "1000"),
                    ("supportsAllDrives", "true"),
                    ("includeItemsFromAllDrives", "true"),
                ],
            )?;
            if !page.is_empty() {
                a.query_pairs_mut().append_pair("pageToken", &page);
            }
            let (_, v) = said(self.ask(side, |w| w.get(a.clone())).await?).await;
            for f in v["files"].as_array().into_iter().flatten() {
                let (Some(id), Some(n)) = (f["id"].as_str(), f["name"].as_str()) else { continue };
                let len = f["size"].as_str().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
                // the largest is the best picture
                if len > 0 && is_called(n, name) && best.as_ref().is_none_or(|b: &(_, _, u64)| b.2 < len) {
                    best = Some((id.to_string(), n.to_string(), len));
                }
            }
            page = v["nextPageToken"].as_str().unwrap_or_default().into();
            if page.is_empty() {
                break;
            }
        }
        Ok(best)
    }

    /// The part `r` of a file goes to `to` as it comes. A line that breaks is picked up where it was.
    pub async fn pour(
        &self,
        side: Side,
        id: &str,
        r: std::ops::Range<u64>,
        to: &mut (impl AsyncWriteExt + Unpin),
    ) -> Result<()> {
        let mut a = Url::parse(&self.google.api)?;
        a.path_segments_mut().ok().context("endereço")?.push(id);
        a.query_pairs_mut().append_pair("alt", "media").append_pair("supportsAllDrives", "true");
        let (mut at, mut idle) = (r.start, 0);
        while at < r.end {
            let from = at;
            let part = format!("bytes={at}-{}", r.end - 1);
            let ask = self.ask(side, |w| {
                w.get(a.clone())
                    .header("Range", &part)
                    .header("Accept-Encoding", "identity")
                    .timeout(Duration::from_secs(12 * 3600))
            });
            match tokio::time::timeout(Duration::from_secs(30), ask).await {
                Ok(Ok(mut s)) => {
                    ensure!(s.status().as_u16() == 206 || at == 0, "o Google Drive não respondeu agora");
                    while let Ok(Ok(Some(b))) = tokio::time::timeout(Duration::from_secs(30), s.chunk()).await {
                        let b = &b[..b.len().min((r.end - at) as usize)];
                        to.write_all(b).await?;
                        at += b.len() as u64;
                        if at >= r.end {
                            return Ok(());
                        }
                    }
                }
                Ok(Err(e)) if e.is::<Lost>() => return Err(e),
                _ => {}
            }
            idle = if at > from { 0 } else { idle + 1 };
            ensure!(idle < 5, NO_LINE);
            tokio::time::sleep(Duration::from_secs(idle)).await;
        }
        Ok(())
    }

    async fn dir(&self, side: Side, parent: &str, name: &str) -> Result<String> {
        let at = (parent.to_string(), name.to_string());
        if let Some(id) = self.live.lock().unwrap().dirs.get(&at) {
            return Ok(id.clone());
        }
        let id = match self.find(side, parent, name, true).await?.first().and_then(|f| f["id"].as_str()) {
            Some(id) => id.to_string(),
            None => {
                let a = format!("{}?fields=id&supportsAllDrives=true", self.google.api);
                let what = json!({ "name": name, "mimeType": FOLDER, "parents": [parent] }).to_string();
                let r = self.ask(side, |w| {
                    w.post(&a).header("Content-Type", "application/json; charset=UTF-8").body(what.clone())
                });
                said(r.await?).await.1["id"].as_str().context("o Google não criou a pasta")?.into()
            }
        };
        self.live.lock().unwrap().dirs.insert(at, id.clone());
        Ok(id)
    }

    async fn about(&self, side: Side, id: &str) -> Result<Value> {
        let mut a = Url::parse(&self.google.api)?;
        a.path_segments_mut().ok().context("endereço")?.push(id);
        a.query_pairs_mut()
            .append_pair("fields", "id,size,trashed,sha256Checksum")
            .append_pair("supportsAllDrives", "true");
        Ok(said(self.ask(side, |w| w.get(a.clone())).await?).await.1)
    }

    /// What lies in the bin would be gone in a month, and our file with it.
    async fn in_use(&self, side: Side, id: &str) -> Result<()> {
        if self.about(side, id).await?["trashed"] != false {
            self.live.lock().unwrap().dirs.clear();
            bail!("a pasta está na lixeira do Google Drive; restaure ou escolha outra");
        }
        Ok(())
    }

    /// Only what is whole there may go here. `v`: what Google said at the end.
    async fn check(&self, side: Side, v: Value, f: &mut tokio::fs::File, len: u64) -> Result<()> {
        let v = self.about(side, v["id"].as_str().context("o Google não confirmou o envio")?).await?;
        if v["trashed"] != false {
            self.live.lock().unwrap().dirs.clear();
            bail!("a pasta está na lixeira do Google Drive; restaure ou escolha outra");
        }
        let there = v["size"].as_str().and_then(|n| n.parse::<u64>().ok());
        let sum = v["sha256Checksum"].as_str();
        ensure!(there == Some(len), "o arquivo chegou incompleto ao Drive; vai de novo");
        // Google may not have counted it yet
        ensure!(sum.is_none() || sum == Some(&sum_of(f).await?), "o arquivo chegou com erro ao Drive; vai de novo");
        Ok(())
    }

    /// Puts `file` where `to` says. `link`: of an upload that was broken off, sealed; `tell` gets the bytes that are
    /// there, and the link when it is a new one: None when the old one is of no use.
    pub async fn send(
        &self,
        to: &str,
        file: &Path,
        link: Option<&str>,
        tell: impl Fn(u64, Option<Option<String>>) -> Result<()>,
    ) -> Result<()> {
        let side = Side::of(to);
        let mut f = tokio::fs::File::open(file).await.context("o arquivo baixado sumiu")?;
        let len = f.metadata().await?.len();
        ensure!(len > 0, "o arquivo baixado está vazio");
        let mut at = None;
        let root = self.access(side).await?.1.id;
        let gone = "a pasta do Google Drive mudou";
        // one that goes to another folder is of no use
        let old = link.and_then(|l| open(l).ok());
        let old = old.as_ref().and_then(|l| l.split_once(' ')).filter(|l| l.0 == root).map(|l| l.1.to_string());
        if link.is_some() && old.is_none() {
            tell(0, Some(None))?;
        }
        if let Some(l) = old {
            let ask =
                self.web()?.put(&l).header("Content-Range", format!("bytes */{len}")).header("Content-Length", "0");
            let r = ask.send().await.ok().context(NO_LINE)?;
            match r.status().as_u16() {
                200 | 201 => {
                    let v = said(r).await.1;
                    tell(0, Some(None))?;
                    // else it is looked for below
                    if v["id"].is_string() {
                        self.check(side, v, &mut f, len).await?;
                        ensure!(self.stays(side, &root), gone);
                        return Ok(());
                    }
                }
                308 => at = Some((l, arrived(&r))),
                // it is of no use any more
                400 | 404 | 410 => tell(0, Some(None))?,
                _ => {
                    let (code, v) = said(r).await;
                    bail!("{}", why(code, &v));
                }
            }
        }
        let (link, mut at) = match at {
            Some(x) => x,
            None => {
                let (dirs, name) = to.rsplit_once('/').context("sem pasta")?;
                self.in_use(side, &root).await?;
                let mut parent = root.clone();
                for d in dirs.split('/').skip(1) {
                    parent = self.dir(side, &parent, d).await?;
                }
                // sent before, only we were not told so
                self.in_use(side, &parent).await?;
                let mut there = self.find(side, &parent, name, false).await?;
                there.retain(|f| f["size"].as_str().and_then(|n| n.parse().ok()) == Some(len));
                if !there.is_empty() {
                    let sum = sum_of(&mut f).await?;
                    if there.iter().any(|f| f["sha256Checksum"] == sum.as_str()) {
                        ensure!(self.stays(side, &root), gone);
                        return Ok(());
                    }
                }
                let a = format!("{}?uploadType=resumable&supportsAllDrives=true&fields=id", self.google.upload);
                let what = json!({ "name": name, "parents": [parent] }).to_string();
                let r = self.ask(side, |w| {
                    w.post(&a)
                        .header("Content-Type", "application/json; charset=UTF-8")
                        .header("X-Upload-Content-Length", len)
                        .body(what.clone())
                });
                let r = r.await?;
                let l =
                    r.headers().get("location").and_then(|v| v.to_str().ok()).context("o Google não abriu o envio")?;
                let at = |a: &str| Url::parse(a).map(|u| u.origin()).ok();
                ensure!(at(l).is_some() && at(l) == at(&self.google.upload), "o Google não abriu o envio");
                tell(0, Some(Some(close(&format!("{root} {l}"))?)))?;
                (l.to_string(), 0)
            }
        };
        let mut idle = 0;
        loop {
            ensure!(self.stays(side, &root), gone);
            tell(at, None)?;
            ensure!(at < len, "o Google não confirmou o envio");
            f.seek(std::io::SeekFrom::Start(at)).await?;
            let mut piece = vec![0; PIECE.min((len - at) as usize)];
            f.read_exact(&mut piece).await?;
            let end = at + piece.len() as u64 - 1;
            let ask = self.web()?.put(&link).header("Content-Range", format!("bytes {at}-{end}/{len}"));
            let r = ask.timeout(Duration::from_secs(600)).body(piece).send().await.ok().context(NO_LINE)?;
            match r.status().as_u16() {
                200 | 201 => {
                    let v = said(r).await.1;
                    // when only the question fails, the link still answers with the file
                    self.check(side, v, &mut f, len).await?;
                    ensure!(self.stays(side, &root), gone);
                    return Ok(());
                }
                308 => {
                    let now = arrived(&r);
                    idle = if now > at { 0 } else { idle + 1 };
                    ensure!(idle < 3, "o Google Drive não respondeu agora");
                    at = now;
                }
                400 | 404 | 410 => {
                    tell(0, Some(None))?;
                    bail!("o envio foi interrompido e vai recomeçar");
                }
                _ => {
                    let (code, v) = said(r).await;
                    bail!("{}", why(code, &v));
                }
            }
        }
    }
}

fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Whether `file` is the video that was sent as `name`: with its ending, "2160p", or the number of a second one.
fn is_called(file: &str, name: &str) -> bool {
    let Some((stem, _)) = file.rsplit_once('.').filter(|_| crate::torrent::is_video(file)) else { return false };
    let Some(rest) = stem.strip_prefix(name) else { return false };
    let rest = rest.strip_prefix(" 2160p").unwrap_or(rest);
    let number =
        |r: &str| r.strip_prefix(" (").and_then(|r| r.strip_suffix(')')).is_some_and(|n| n.parse::<u8>().is_ok());
    rest.is_empty() || number(rest)
}

/// As Google tells it.
async fn sum_of(f: &mut tokio::fs::File) -> Result<String> {
    f.seek(std::io::SeekFrom::Start(0)).await?;
    let mut sum = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
    let mut piece = vec![0; 1 << 20];
    loop {
        match f.read(&mut piece).await? {
            0 => break,
            n => sum.update(&piece[..n]),
        }
    }
    Ok(sum.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// The first line of what a browser asks, as an address.
async fn guest(mut s: TcpStream) -> Option<(TcpStream, Url)> {
    let mut all = vec![];
    while !all.ends_with(b"\r\n\r\n") {
        if all.len() > 16 << 10 {
            return None;
        }
        all.push(s.read_u8().await.ok()?);
    }
    let all = String::from_utf8_lossy(&all);
    let page = all.strip_prefix("GET ")?.split(' ').next()?;
    let page = Url::parse("http://127.0.0.1").ok()?.join(page).ok()?;
    Some((s, page))
}

/// The user has to sign in again.
#[derive(Debug)]
pub struct Lost;

impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("o acesso ao Google venceu; escolha a pasta de novo em Downloads")
    }
}

impl std::error::Error for Lost {}

impl Desk {
    /// Sends what is ready, one file after another. Never ends by itself.
    pub(crate) async fn send_all(&self) {
        let (mut turn, mut busy) = (self.queue.turn.subscribe(), self.busy.subscribe());
        loop {
            turn.borrow_and_update();
            if *busy.borrow_and_update() {
                let _ = busy.changed().await;
                continue;
            }
            // the files do not change their place meanwhile
            let hands = self.hands.read().await;
            if *self.busy.borrow() {
                continue;
            }
            let job = if self.queue.paused() { None } else { self.queue.next_to_send() };
            let Some(job) = job else {
                drop(hands);
                tokio::select! {
                    _ = turn.changed() => {}
                    _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                }
                continue;
            };
            let Some(name) = job.files.first() else {
                self.queue.sent(job.n, None);
                continue;
            };
            let file = self.queue.ready().join(name);
            let (side, drive) = (Side::of(&job.stem), &self.queue.drive);
            let Ok(Some(root)) = drive.root(side) else {
                drop(hands);
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let tell = |done: u64, link| self.queue.sending(job.n, done, link);
            let r = tokio::select! {
                r = drive.send(name, &file, job.link.as_deref(), tell) => r,
                _ = busy.wait_for(|b| *b) => continue,
                _ = async {
                    // another window may change its mind, which is only seen by looking
                    while self.queue.has(job.n)
                        && self.queue.wanted(job.n)
                        && drive.stays(side, &root)
                        && !self.queue.paused()
                    {
                        let _ = tokio::time::timeout(Duration::from_secs(1), turn.changed()).await;
                    }
                } => Err(anyhow::anyhow!("")),
            };
            if !drive.stays(side, &root) || self.queue.has(job.n) && !self.queue.wanted(job.n) {
                // from the beginning, into the folder there is then
                let _ = self.queue.sending(job.n, 0, Some(None));
                continue;
            }
            match r {
                Ok(()) => self.queue.sent(job.n, Some(name)),
                // it goes on from there
                Err(_) if self.queue.paused() => continue,
                Err(e) => self.queue.unsent(job.n, format!("{e:#}")),
            }
            // the film it pointed to may go now
            self.pin().await;
        }
    }
}

/// Both folders chosen, at a Google that does not answer.
#[cfg(test)]
pub(crate) fn chosen(home: &Path) {
    let f = || Some(Folder { id: "p".into(), name: "P".into(), token: close("t").unwrap(), lost: false });
    write(home, "drive.json", &Saved { films: f(), series: f() }).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Google of our own.
    #[derive(Default)]
    struct There {
        /// Id, name, parent, and what is in it; None is a folder.
        files: Vec<(String, String, String, Option<Vec<u8>>)>,
        /// Ids of what lies in the bin.
        bin: Vec<String>,
        /// What is being sent: name, parent, size, what has come.
        open: Vec<(String, String, usize, Vec<u8>)>,
        /// The pieces that are answered with this instead.
        fail: Vec<u16>,
        challenge: String,
        grants: u32,
        over: bool,
        /// The token that was given last.
        good: String,
    }

    type Shared = Arc<Mutex<There>>;

    fn sum(b: &[u8]) -> String {
        let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, b);
        d.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn answer(
        t: &Shared,
        base: &str,
        how: &str,
        what: &Url,
        head: &HashMap<String, String>,
        body: &[u8],
    ) -> (u16, String, String) {
        let mut t = t.lock().unwrap();
        let of = |n: &str| what.query_pairs().find(|p| p.0 == n).map(|p| p.1.into_owned()).unwrap_or_default();
        let json = |c: u16, v: Value| (c, String::new(), v.to_string());
        if what.path() == "/token" {
            let f: HashMap<String, String> = url::form_urlencoded::parse(body).into_owned().collect();
            assert_eq!((f["client_id"].as_str(), f["client_secret"].as_str()), ("eu", "segredo"));
            if t.over {
                return json(400, json!({ "error": "invalid_grant" }));
            }
            t.grants += 1;
            t.good = format!("a{}", t.grants);
            let mut v = json!({ "access_token": t.good, "expires_in": 3600 });
            if f["grant_type"] == "authorization_code" {
                let d = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, f["code_verifier"].as_bytes());
                assert_eq!((TEXT.encode(d), f["code"].as_str()), (t.challenge.clone(), "c"));
                v["refresh_token"] = "r".into();
            } else {
                assert_eq!(f["refresh_token"], "r");
            }
            return json(200, v);
        }
        let range = head.get("content-range").cloned().unwrap_or_default();
        if how == "PUT" {
            let i: usize = of("id").parse().unwrap();
            if range.starts_with("bytes */") {
                let n = t.open[i].3.len();
                let r = if n > 0 { format!("Range: bytes=0-{}\r\n", n - 1) } else { String::new() };
                return (308, r, String::new());
            }
            if let Some(c) = t.fail.pop().filter(|c| *c != 0) {
                return json(c, json!({}));
            }
            let (name, parent, size, had) = &mut t.open[i];
            assert_eq!(range, format!("bytes {}-{}/{size}", had.len(), had.len() + body.len() - 1));
            had.extend_from_slice(body);
            if had.len() < *size {
                return (308, format!("Range: bytes=0-{}\r\n", had.len() - 1), String::new());
            }
            let new = (format!("f{i}"), name.clone(), parent.clone(), Some(had.clone()));
            t.files.push(new);
            return json(200, json!({ "id": format!("f{i}") }));
        }
        if head.get("authorization") != Some(&format!("Bearer {}", t.good)) {
            return json(401, json!({}));
        }
        if how == "POST" {
            let v: Value = serde_json::from_slice(body).unwrap();
            let (name, parent) =
                (v["name"].as_str().unwrap().to_string(), v["parents"][0].as_str().unwrap().to_string());
            if what.path() == "/upload" {
                t.open.push((name, parent, head["x-upload-content-length"].parse().unwrap(), vec![]));
                return (200, format!("Location: {base}/upload?id={}\r\n", t.open.len() - 1), String::new());
            }
            let id = format!("d{}", t.files.len());
            t.files.push((id.clone(), name, parent, None));
            return json(200, json!({ "id": id }));
        }
        if let Some(id) = what.path().strip_prefix("/files/") {
            let bin = t.bin.iter().any(|b| b == id);
            let broken = of("alt") == "media" && t.fail.pop().is_some();
            if let Some(Some(b)) = t.files.iter().find(|f| f.0 == id).map(|f| &f.3) {
                if of("alt") == "media" {
                    let r = head["range"].strip_prefix("bytes=").unwrap().split_once('-').unwrap();
                    let (a, z): (usize, usize) = (r.0.parse().unwrap(), r.1.parse().unwrap());
                    // the line breaks once in the middle
                    let whole = format!("Content-Length: {}\r\n", z + 1 - a);
                    let end = if broken { a + (z - a) / 2 } else { z };
                    return (206, whole, b[a..=end].iter().map(|b| *b as char).collect());
                }
                return json(
                    200,
                    json!({ "id": id, "trashed": bin, "size": b.len().to_string(), "sha256Checksum": sum(b) }),
                );
            }
            return json(200, json!({ "id": id, "name": format!("Pasta {id}"), "mimeType": FOLDER, "trashed": bin }));
        }
        let q = of("q");
        if !q.contains("name = ") {
            let all = t.files.iter().filter(|f| f.3.is_some() && q.starts_with(&format!("'{}' in parents", f.2)));
            let all = all.map(|f| json!({ "id": f.0, "name": f.1, "size": f.3.as_ref().unwrap().len().to_string() }));
            return json(200, json!({ "files": all.collect::<Vec<_>>() }));
        }
        let is = |f: &&(String, String, String, Option<Vec<u8>>)| {
            q.starts_with(&format!("name = '{}' and '{}' in parents", f.1.replace('\'', "\\'"), f.2))
                && q.contains("mimeType = ") == f.3.is_none()
        };
        let all = t.files.iter().filter(is).filter(|f| !t.bin.contains(&f.0)).map(|f| {
            json!({ "id": f.0, "size": f.3.as_ref().map(|b| b.len().to_string()), "sha256Checksum": f.3.as_ref().map(|b| sum(b)) })
        });
        json(200, json!({ "files": all.collect::<Vec<_>>() }))
    }

    async fn google() -> (String, Shared) {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let t = Shared::default();
        let (there, at) = (t.clone(), base.clone());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let (there, at) = (there.clone(), at.clone());
                tokio::spawn(async move {
                    let mut all = vec![];
                    while !all.ends_with(b"\r\n\r\n") {
                        let Ok(b) = s.read_u8().await else { return };
                        all.push(b);
                    }
                    let all = String::from_utf8(all).unwrap();
                    let head: HashMap<_, _> = all
                        .lines()
                        .filter_map(|l| l.split_once(": "))
                        .map(|(a, b)| (a.to_lowercase(), b.to_string()))
                        .collect();
                    let mut body = vec![0; head.get("content-length").map_or(0, |n| n.parse().unwrap())];
                    s.read_exact(&mut body).await.unwrap();
                    let mut first = all.split(' ');
                    let how = first.next().unwrap();
                    let what = Url::parse(&at).unwrap().join(first.next().unwrap()).unwrap();
                    let (code, more, text) = answer(&there, &at, how, &what, &head, &body);
                    // each letter is a byte of a film
                    let text: Vec<u8> = if code == 206 { text.chars().map(|c| c as u8).collect() } else { text.into() };
                    let long = match code {
                        206 => String::new(),
                        _ => format!("Content-Length: {}\r\n", text.len()),
                    };
                    let r = format!("HTTP/1.1 {code} X\r\n{more}{long}Connection: close\r\n\r\n");
                    let _ = s.write_all(r.as_bytes()).await;
                    let _ = s.write_all(&text).await;
                });
            }
        });
        (base, t)
    }

    /// The browser comes back with this.
    async fn back(page: &str, more: &str, right: bool) -> String {
        let page = Url::parse(page).unwrap();
        let of = |n: &str| page.query_pairs().find(|p| p.0 == n).unwrap().1.into_owned();
        assert_eq!((of("scope").as_str(), of("trigger_onepick").as_str()), (SCOPE, "true"));
        let at = Url::parse(&of("redirect_uri")).unwrap();
        let mut idle = TcpStream::connect(("127.0.0.1", at.port().unwrap())).await.unwrap();
        idle.write_all(b"GET").await.unwrap();
        let mut s = TcpStream::connect(("127.0.0.1", at.port().unwrap())).await.unwrap();
        let state = if right { of("state") } else { "outro".into() };
        s.write_all(format!("GET /?state={state}&{more} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
        let mut all = String::new();
        s.read_to_string(&mut all).await.unwrap();
        all
    }

    #[test]
    fn a_film_is_known_by_its_name() {
        let is = |f: &str| is_called(f, "Um (2010)");
        assert!(is("Um (2010).mkv") && is("Um (2010) 2160p.mp4") && is("Um (2010) (2).mkv"));
        assert!(!is("Um (2010).srt") && !is("Um (2010) e Dois.mkv") && !is("Um (2011).mkv") && !is("Um (2010)"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_folder_is_picked_and_filled() {
        let home = std::env::temp_dir().join(format!("cine-drive-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        let (base, there) = google().await;
        let mut d = Drive::new(&home, mpsc::unbounded_channel().0);
        d.google = Google::at(&base);
        let d = Arc::new(d);
        let quiet = || ();
        assert!(d.connect(Side::Films, quiet).await.is_err(), "no credential");
        std::fs::write(home.join("k"), r#"{"web":{"client_id":"eu","client_secret":"x"}}"#).unwrap();
        assert!(d.key(&home.join("k")).unwrap_err().to_string().contains("site"));
        std::fs::write(home.join("k"), r#"{"installed":{"client_id":"eu","client_secret":"segredo"}}"#).unwrap();
        d.key(&home.join("k")).unwrap();

        let over = async || {
            while !d.view()["wait"].is_null() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let page = d.connect(Side::Series, quiet).await.unwrap();
        assert_eq!(d.view()["wait"], "series");
        assert!(back(&page, "code=c&picked_file_ids=S", false).await.starts_with("HTTP/1.1 404"), "a stranger");
        assert!(back(&page, "error=access_denied", true).await.contains("não foi conectada"));
        over().await;
        assert!(d.view()["error"].as_str().unwrap().contains("cancelada") && !library(&home));
        let page = d.connect(Side::Series, quiet).await.unwrap();
        there.lock().unwrap().challenge =
            Url::parse(&page).unwrap().query_pairs().find(|p| p.0 == "code_challenge").unwrap().1.into_owned();
        assert!(back(&page, "code=c&picked_file_ids=S", true).await.contains("Pasta conectada"));
        over().await;
        let v = d.view();
        assert_eq!((&v["series"]["name"], &v["films"], &v["error"]), (&json!("Pasta S"), &Value::Null, &json!("")));
        assert!(library(&home) && d.ready(Side::Series) && d.needs(Side::Films).is_err());
        for f in ["drive.json", "google.json"] {
            let all = std::fs::read_to_string(home.join(f)).unwrap();
            assert!(!all.contains("segredo") && !all.contains("\"r\""), "{all}");
        }

        // the line breaks in the middle, and another time the token has run out
        let film = crate::torrent::trial::body("f", PIECE * 2 + 1000);
        std::fs::write(home.join("f"), &film).unwrap();
        let link: Mutex<Option<String>> = Mutex::default();
        let most = Mutex::new(0);
        let tell = |n: u64, l: Option<Option<String>>| {
            *most.lock().unwrap() = n;
            if let Some(l) = l {
                *link.lock().unwrap() = l;
            }
            Ok(())
        };
        let to = "Séries/D'Um (2020)/Temporada 01/Um S01E01.mkv";
        there.lock().unwrap().fail = vec![503, 0];
        assert!(d.send(to, &home.join("f"), None, tell).await.is_err());
        let l = link.lock().unwrap().clone().unwrap();
        assert!(!l.contains("http") && *most.lock().unwrap() == PIECE as u64);
        d.send(to, &home.join("f"), Some(&l), tell).await.unwrap();
        assert_eq!(there.lock().unwrap().open.len(), 1, "it goes on");
        there.lock().unwrap().good = "outro".into();
        d.send(to, &home.join("f"), None, tell).await.unwrap();
        assert_eq!(there.lock().unwrap().open.len(), 1, "it is there already");
        // an upload Google knows nothing of any more begins anew
        there.lock().unwrap().fail = vec![404];
        std::fs::write(home.join("g"), "legenda").unwrap();
        let sub = to.replace("mkv", "srt");
        assert!(d.send(&sub, &home.join("g"), None, tell).await.is_err() && link.lock().unwrap().is_none());
        d.send(&sub, &home.join("g"), None, tell).await.unwrap();
        {
            let t = there.lock().unwrap();
            let names: Vec<_> = t.files.iter().map(|f| (f.1.as_str(), f.2.as_str())).collect();
            assert_eq!(names[..2], [("D'Um (2020)", "S"), ("Temporada 01", "d0")]);
            assert_eq!(names[2..], [("Um S01E01.mkv", "d1"), ("Um S01E01.srt", "d1")]);
            assert!(t.files[2].3.as_ref() == Some(&film));
        }

        // it is found again, and any part of it can be read, also when the line breaks
        let stem = to.strip_suffix(".mkv").unwrap();
        let (id, name, len) = d.film(stem).await.unwrap().unwrap();
        assert_eq!((name.as_str(), len), ("Um S01E01.mkv", film.len() as u64));
        assert!(d.film(&stem.replace("E01", "E09")).await.unwrap().is_none());
        assert!(d.film(&stem.replace("D'Um", "Outro")).await.unwrap().is_none());
        for (broken, r) in [(false, 0..len), (true, 5..len - 7), (false, len - 1..len)] {
            there.lock().unwrap().fail = if broken { vec![1] } else { vec![] };
            let mut got = vec![];
            d.pour(Side::Series, &id, r.clone(), &mut got).await.unwrap();
            assert!(got == film[r.start as usize..r.end as usize], "{r:?}");
        }
        {
            use tokio::io::AsyncReadExt;
            let from = crate::serve::From::Drive(d.clone(), Side::Series, id.clone());
            let server = crate::serve::Server::of(from, name.clone(), len).await.unwrap();
            let u = Url::parse(&server.address).unwrap();
            let mut s = TcpStream::connect(("127.0.0.1", u.port().unwrap())).await.unwrap();
            let ask = format!("GET {} HTTP/1.1\r\nRange: bytes=10-19\r\n\r\n", u.path());
            s.write_all(ask.as_bytes()).await.unwrap();
            let mut all = vec![];
            while !all.ends_with(b"\r\n\r\n") {
                all.push(s.read_u8().await.unwrap());
            }
            let head = String::from_utf8(all).unwrap();
            assert!(head.contains("206") && head.contains(&format!("bytes 10-19/{len}")), "{head}");
            let mut ten = [0; 10];
            s.read_exact(&mut ten).await.unwrap();
            assert_eq!(ten, film[10..20]);
        }

        // another text of the same size is another file
        std::fs::write(home.join("g"), "LEGENDA").unwrap();
        d.send(&sub, &home.join("g"), None, tell).await.unwrap();
        assert_eq!(there.lock().unwrap().files.len(), 5);

        // into the bin nothing goes: the folder of the season is made anew, that of the user is not
        there.lock().unwrap().bin = vec!["d1".into()];
        std::fs::write(home.join("h"), "outra").unwrap();
        let more = to.replace("E01", "E02");
        assert!(d.send(&more, &home.join("h"), None, tell).await.unwrap_err().to_string().contains("lixeira"));
        d.send(&more, &home.join("h"), None, tell).await.unwrap();
        there.lock().unwrap().bin = vec!["S".into()];
        let n = there.lock().unwrap().files.len();
        let e = d.send(&to.replace("E01", "E03"), &home.join("h"), None, tell).await.unwrap_err();
        assert!(e.to_string().contains("lixeira") && there.lock().unwrap().files.len() == n);
        there.lock().unwrap().bin.clear();

        // half of it went to one folder, and then another one is picked: all of it goes there
        there.lock().unwrap().fail = vec![503, 0];
        let to = to.replace("E01", "E04");
        assert!(d.send(&to, &home.join("f"), None, tell).await.is_err());
        let l = link.lock().unwrap().clone().unwrap();
        change(&home, |s| s.series.as_mut().unwrap().id = "T".into()).unwrap();
        d.send(&to, &home.join("f"), Some(&l), tell).await.unwrap();
        {
            let t = there.lock().unwrap();
            let of = |id: &str| t.files.iter().find(|f| f.0 == id).unwrap().2.clone();
            let last = t.files.last().unwrap();
            assert!(last.3.as_ref() == Some(&film) && of(&of(&last.0)) != "S" && of(&of(&of(&last.0))) == "T");
        }
        // it is taken away while something goes there: that does not count as sent
        let gone = |n: u64, l: Option<Option<String>>| {
            if n > 0 {
                let _ = std::fs::remove_file(home.join("drive.json"));
            }
            tell(n, l)
        };
        let kept = std::fs::read(home.join("drive.json")).unwrap();
        let e = d.send(&to.replace("E04", "E05"), &home.join("f"), None, gone).await.unwrap_err();
        assert!(e.to_string().contains("mudou"), "{e:#}");
        std::fs::write(home.join("drive.json"), kept).unwrap();

        // Google takes the leave back
        there.lock().unwrap().over = true;
        d.live.lock().unwrap().access.clear();
        let e = d.send("Séries/a/b.mkv", &home.join("f"), None, tell).await.unwrap_err();
        assert!(e.is::<Lost>() && !d.ready(Side::Series) && d.view()["series"]["lost"] == true);
        // a credential that is of no use can be changed; the folders are to be picked anew when it is another program's
        d.refuse();
        assert_eq!(d.view()["key"], false);
        change(&home, |s| s.all().for_each(|f| f.lost = false)).unwrap();
        d.key(&home.join("k")).unwrap();
        assert!(d.view()["key"] == true && d.ready(Side::Series));
        std::fs::write(home.join("k"), r#"{"installed":{"client_id":"tu","client_secret":"segredo"}}"#).unwrap();
        d.key(&home.join("k")).unwrap();
        assert!(!d.ready(Side::Series));
        d.leave().unwrap();
        assert!(!library(&home) && d.view()["key"] == true);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_screen_brings_the_access() {
        let home = std::env::temp_dir().join(format!("cine-grant-{}", crate::serve::token()));
        std::fs::create_dir_all(&home).unwrap();
        let (base, there) = google().await;
        there.lock().unwrap().good = "a".into();
        let (out, mut asked) = mpsc::unbounded_channel();
        let mut d = Drive::new(&home, out);
        d.google = Google::at(&base);
        let d = Arc::new(d);
        let grant = |v: Value| d.grant(serde_json::from_value(v).unwrap()).unwrap();
        let films = |id: &str| json!({ "id": id, "name": "Filmes" });
        grant(json!({ "token": "a", "films": films("F") }));
        assert!(!library(&home), "it was not asked for");
        grant(json!({ "token": "a", "films": films("F"), "new": true }));
        assert!(d.ready(Side::Films) && !d.ready(Side::Series) && d.view()["films"]["name"] == "Filmes");
        std::fs::write(home.join("f"), "um").unwrap();
        let tell = |_, _| Ok(());
        d.send("Filmes/Um.mkv", &home.join("f"), None, tell).await.unwrap();
        assert!(asked.try_recv().is_err(), "the first one is still good");
        assert!(!std::fs::read_to_string(home.join("drive.json")).unwrap().contains("\"a\""));

        // it has run out: the screen is asked, and may know of another folder by now
        there.lock().unwrap().good = "b".into();
        let sent = tokio::spawn({
            let (d, f) = (d.clone(), home.join("f"));
            async move { d.send("Filmes/Dois.mkv", &f, None, |_, _| Ok(())).await }
        });
        assert_eq!(asked.recv().await.unwrap(), json!({ "grant": true }));
        grant(json!({ "token": "b", "films": films("F") }));
        sent.await.unwrap().unwrap();
        assert_eq!(there.lock().unwrap().files.len(), 2);

        // there is none just now, then nobody answers, and at last the user has to sign in again
        for (say, why) in [
            (Some(json!({ "error": "sem internet" })), "sem internet"),
            (None, "sem internet"),
            (Some(json!({ "lost": true })), "venceu"),
        ] {
            d.live.lock().unwrap().access.clear();
            let sent = tokio::spawn({
                let (d, f) = (d.clone(), home.join("f"));
                async move { d.send("Filmes/Tres.mkv", &f, None, |_, _| Ok(())).await }
            });
            asked.recv().await.unwrap();
            if let Some(v) = say {
                grant(v);
            }
            assert!(sent.await.unwrap().unwrap_err().to_string().contains(why));
        }
        assert!(!d.ready(Side::Films) && d.view()["films"]["lost"] == true);
        d.leave().unwrap();
        grant(json!({ "token": "b", "films": films("F") }));
        assert!(!library(&home), "it was taken away");
        std::fs::remove_dir_all(home).unwrap();
    }
}
