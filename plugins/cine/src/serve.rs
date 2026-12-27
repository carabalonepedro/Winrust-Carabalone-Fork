//! The film at an address of this computer only, so that any player can read it and jump about in it.
use crate::{
    drive::{Drive, Side},
    torrent::Film,
};
use anyhow::{Result, ensure};
use std::{io::SeekFrom, ops::Range, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
};

/// Not to be guessed by another program or a page in the browser.
pub fn token() -> String {
    use std::hash::{BuildHasher, Hasher, RandomState};
    (0..2).map(|_| format!("{:016x}", RandomState::new().build_hasher().finish())).collect()
}

/// Where the film comes from.
pub enum From {
    Film(Arc<Film>),
    File(PathBuf),
    Drive(Arc<Drive>, Side, String),
}

pub struct Server {
    pub address: String,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Server {
    pub async fn new(film: Arc<Film>) -> Result<Self> {
        let (name, len) = (film.name.clone(), film.len);
        Self::of(From::Film(film), name, len).await
    }

    pub async fn of(from: From, name: String, len: u64) -> Result<Self> {
        let film = Arc::new((from, name, len));
        let l = TcpListener::bind(("127.0.0.1", 0)).await?;
        let path = format!("/{}/", token());
        let name: String = url::form_urlencoded::byte_serialize(film.1.as_bytes()).collect();
        let address = format!("http://{}{path}{}", l.local_addr()?, name.replace('+', "%20"));
        let task = tokio::spawn(async move {
            let mut open = tokio::task::JoinSet::new(); // ends with the server
            loop {
                tokio::select! {
                    Ok((s, _)) = l.accept() => {
                        let (film, path) = (film.clone(), path.clone());
                        open.spawn(async move { let _ = talk(s, &film, &path).await; });
                    }
                    Some(_) = open.join_next() => {}
                    else => tokio::time::sleep(Duration::from_millis(100)).await,
                }
            }
        });
        Ok(Self { address, task })
    }
}

/// The part asked for; Err when there is no such part.
fn range(head: &str, len: u64) -> Result<Option<Range<u64>>> {
    let line = head.lines().filter_map(|l| l.split_once(':')).find(|l| l.0.eq_ignore_ascii_case("range"));
    let Some((a, b)) = line.and_then(|l| l.1.trim().strip_prefix("bytes=")?.split_once('-')) else { return Ok(None) };
    let r = match (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
        (Ok(a), Ok(b)) => a..b.saturating_add(1).min(len),
        (Ok(a), Err(_)) if b.trim().is_empty() => a..len,
        (Err(_), Ok(n)) if a.trim().is_empty() => len.saturating_sub(n)..len,
        _ => return Ok(None), // several parts, or nonsense: the whole
    };
    ensure!(r.start < r.end, "no such part");
    Ok(Some(r))
}

fn kind(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "ts" => "video/mp2t",
        _ => "application/octet-stream",
    }
}

async fn talk(mut s: TcpStream, (from, name, len): &(From, String, u64), path: &str) -> Result<()> {
    loop {
        let Some(head) = head(&mut s).await? else { return Ok(()) };
        let mut first = head.split_whitespace();
        let (how, what) = (first.next().unwrap_or_default(), first.next().unwrap_or_default());
        if !matches!(how, "GET" | "HEAD") || !what.starts_with(path) {
            s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await?;
            return Ok(());
        }
        let (body, kind) = (how == "GET", kind(name));
        match from {
            From::Film(f) => {
                let from = f.torrent.clone().stream(f.file).await?;
                answer(&mut s, from, *len, &head, body, kind).await?;
            }
            From::File(f) => answer(&mut s, tokio::fs::File::open(f).await?, *len, &head, body, kind).await?,
            From::Drive(d, side, id) => {
                let Some(r) = begin(&mut s, *len, &head, kind).await?.filter(|_| body) else { continue };
                let (mut heard, mut said) = s.split();
                let mut one = [0];
                tokio::select! {
                    r = d.pour(*side, id, r, &mut said) => r?,
                    _ = heard.peek(&mut one) => anyhow::bail!("gone"),
                }
            }
        }
    }
}

async fn head(s: &mut TcpStream) -> Result<Option<String>> {
    let mut all = Vec::new();
    while !all.ends_with(b"\r\n\r\n") {
        ensure!(all.len() < 16 << 10, "too long");
        match tokio::time::timeout(Duration::from_secs(120), s.read_u8()).await {
            Ok(Ok(b)) => all.push(b),
            _ => return Ok(None),
        }
    }
    Ok(Some(String::from_utf8_lossy(&all).into()))
}

/// Says what comes now: this part of the film. None: there is no such part, and that was said.
async fn begin(s: &mut TcpStream, len: u64, head: &str, kind: &str) -> Result<Option<Range<u64>>> {
    let Ok(part) = range(head, len) else {
        let no =
            format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\n\r\n");
        s.write_all(no.as_bytes()).await?;
        return Ok(None);
    };
    let r = part.clone().unwrap_or(0..len);
    let status = match part {
        Some(_) => format!("206 Partial Content\r\nContent-Range: bytes {}-{}/{len}", r.start, r.end - 1),
        None => "200 OK".into(),
    };
    let n = r.end - r.start;
    let out =
        format!("HTTP/1.1 {status}\r\nAccept-Ranges: bytes\r\nContent-Type: {kind}\r\nContent-Length: {n}\r\n\r\n");
    s.write_all(out.as_bytes()).await?;
    Ok(Some(r))
}

async fn answer(
    s: &mut TcpStream,
    mut from: impl AsyncRead + AsyncSeek + Unpin,
    len: u64,
    head: &str,
    body: bool,
    kind: &str,
) -> Result<()> {
    if let Some(r) = begin(s, len, head, kind).await?.filter(|_| body) {
        let n = r.end - r.start;
        from.seek(SeekFrom::Start(r.start)).await?;
        let mut from = from.take(n);
        let (mut heard, mut said) = s.split();
        // a player that jumps hangs up: then the old place must not be waited for any longer
        let mut one = [0];
        tokio::select! {
            r = tokio::io::copy(&mut from, &mut said) => ensure!(r? == n, "cut short"),
            _ = heard.peek(&mut one) => anyhow::bail!("gone"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        let r = |s: &str| range(&format!("GET / HTTP/1.1\r\nrange: {s}\r\n"), 100).ok();
        assert_eq!(range("GET / HTTP/1.1\r\n", 100).unwrap(), None);
        assert_eq!(r("bytes=0-"), Some(Some(0..100)));
        assert_eq!(r("bytes=10-19"), Some(Some(10..20)));
        assert_eq!(r("bytes=90-999"), Some(Some(90..100)));
        assert_eq!(r("bytes=-5"), Some(Some(95..100)));
        assert_eq!(r("bytes=-500"), Some(Some(0..100)));
        assert_eq!(r("bytes=0-1,5-6"), Some(None));
        for none in ["bytes=100-", "bytes=9-5", "bytes=-0", "bytes=0-18446744073709551615x"] {
            assert!(r(none).is_none_or(|x| x.is_none()), "{none}");
        }
        assert_ne!(token(), token());
        assert_eq!(token().len(), 32);
    }

    #[tokio::test]
    async fn a_part_is_sent_and_the_line_kept() {
        let l = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let mut c = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
        let (mut s, _) = l.accept().await.unwrap();
        for (ask, want) in [("bytes=2-4", "cde"), ("bytes=9-", "")] {
            let h = format!("GET /x HTTP/1.1\r\nRange: {ask}\r\n\r\n");
            c.write_all(h.as_bytes()).await.unwrap();
            let got = head(&mut s).await.unwrap().unwrap();
            answer(&mut s, std::io::Cursor::new(b"abcdefg"), 7, &got, true, "x").await.unwrap();
            let back = head(&mut c).await.unwrap().unwrap();
            assert_eq!(back.contains("206"), !want.is_empty(), "{back}");
            let mut b = vec![0; want.len()];
            c.read_exact(&mut b).await.unwrap();
            assert_eq!(b, want.as_bytes());
        }
    }
}
