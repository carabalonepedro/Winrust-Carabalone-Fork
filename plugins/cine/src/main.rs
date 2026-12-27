//! The core from a command line, until it has its window.
use anyhow::{Context, Result, bail};
use cine::{
    addon::Play,
    desk::{self, player},
    keep::Keep,
    serve::Server,
    shelf::Shelf,
    torrent::{Engine, Who, Wish},
};
use std::{path::PathBuf, sync::Arc, time::Duration};

const HELP: &str = "cine buscar <nome>
cine episodios <id da série>
cine onde <movie|series> <id>
cine tocar <movie|series> <id> <número da lista de \"onde\">
cine tocar <magnet>
cine complementos [mais <endereço> | menos <número>]";

fn home() -> Result<PathBuf> {
    let d = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("HOME")).context("sem pasta do usuário")?;
    Ok(PathBuf::from(d).join("WinRust").join("cine"))
}

/// The player must not hold the line to the screen open when we are gone.
fn keep_to_ourselves() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::{
            Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation},
            System::Console::{GetStdHandle, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE},
        };
        for h in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE] {
            unsafe { SetHandleInformation(GetStdHandle(h), HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

/// Opened by a double click: the window is another program, which lies next to this one once installed.
fn window() -> bool {
    let Ok(exe) = std::env::current_exe().map(|e| e.with_file_name("winrust-cine.exe")) else { return false };
    exe.is_file() && std::process::Command::new(exe).spawn().is_ok()
}

#[tokio::main]
async fn main() {
    if let Err(e) = run().await {
        eprintln!("{e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args.is_empty() && window() {
        return Ok(());
    }
    if let ["tocar", magnet] = args[..] {
        return torrent(&Wish::magnet(magnet)?).await;
    }
    if let ["conversar"] | ["conversar", "tv"] = args[..] {
        keep_to_ourselves();
        let (out, input) = (tokio::io::stdout(), tokio::io::BufReader::new(tokio::io::stdin()));
        return desk::run(home()?, args.len() > 1, input, out).await;
    }
    if !matches!(args.first(), Some(&("buscar" | "episodios" | "onde" | "tocar" | "complementos"))) {
        bail!(HELP);
    }
    let mut shelf = Shelf::open(home()?.join("complementos.txt"), true).await?;
    for (_, why) in &shelf.silent {
        eprintln!("um complemento não respondeu: {why}");
    }
    let quiet = |bad: Vec<String>| bad.iter().for_each(|b| eprintln!("{b}"));
    match args[..] {
        ["buscar", ref words @ ..] if !words.is_empty() => {
            let (all, bad) = shelf.search(&words.join(" "), |_| ()).await;
            quiet(bad);
            for m in all.into_iter().map(|h| h.meta) {
                println!("{:7} {:12} {} ({})", m.kind, m.id, m.name, m.year);
            }
        }
        ["episodios", id] => {
            for v in shelf.meta("series", id).await?.videos {
                println!("{:16} {}x{:02} {}", v.id, v.season.unwrap_or(0), v.episode.unwrap_or(0), v.name);
            }
        }
        ["onde", kind, id] => {
            let (all, bad) = shelf.streams(kind, id, |_| ()).await;
            quiet(bad);
            if all.is_empty() {
                println!("Nenhum complemento seu tem este título.");
            }
            for (i, (addon, s)) in all.iter().enumerate() {
                println!("{:3} [{addon}] {} {}", i + 1, s.name.replace('\n', " "), s.about().replace('\n', " "));
            }
        }
        ["tocar", kind, id, n] => {
            let (all, _) = shelf.streams(kind, id, |_| ()).await;
            let n = n.parse::<usize>()?.checked_sub(1);
            match n.and_then(|n| all.get(n)).and_then(|s| s.1.play()).context("não há esse número na lista")? {
                Play::Torrent(w) => torrent(&w).await?,
                Play::Address(a) => player(&a, None).await?,
                Play::Own(_) => {}
                Play::Outside(a) => println!("Este abre no site do serviço: {a}"),
            }
        }
        ["complementos"] => {
            for (i, a) in shelf.addons.iter().enumerate() {
                println!("{:3} {}: {}", i + 1, a.manifest.name, a.manifest.description);
            }
        }
        ["complementos", "mais", address] => println!("Entrou: {}", shelf.add(address).await?.manifest.name),
        ["complementos", "menos", n] => {
            let n = n.parse::<usize>()?.checked_sub(1);
            let base = n.and_then(|n| shelf.addons.get(n)).context("não há esse número na lista")?.base.clone();
            shelf.remove(&base)?;
        }
        _ => bail!(HELP),
    }
    Ok(())
}

async fn torrent(w: &Wish) -> Result<()> {
    let home = home()?;
    let e = Engine::new(&home, Keep::open(&home)).await?;
    let r = tokio::select! {
        r = show(&e, w) => r,
        _ = tokio::signal::ctrl_c() => Ok(()),
    };
    e.stop().await;
    r
}

async fn show(e: &Engine, w: &Wish) -> Result<()> {
    println!("Procurando quem compartilha…");
    let film = Arc::new(e.open(w, Who::Watch).await?);
    println!("{} ({} MB)", film.name, film.len >> 20);
    let server = Server::new(film.clone()).await?;
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let s = film.stats();
            let speed = s.live.map(|l| l.download_speed.to_string()).unwrap_or_default();
            println!("{} de {} MB, {speed}", s.progress_bytes >> 20, s.total_bytes >> 20);
        }
    };
    tokio::select! {
        r = player(&server.address, None) => r,
        _ = watch => Ok(()),
    }
}
