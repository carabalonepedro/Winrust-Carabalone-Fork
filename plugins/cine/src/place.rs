//! Where the films and the downloads lie: with the rest, or in a folder the user has chosen, on any disk. What is there
//! moves along: first all of it stands at the new place, then that place counts, and only then the old one is emptied.
use crate::keep::{self, within};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    time::Duration,
};

/// Holds the folder that was chosen; not there, it is `home`.
const CHOSEN: &str = "pasta.txt";
/// As long as something lies at two places: from where it goes, and to where.
const MOVING: &str = "mudanca.json";
/// Ours within the one that was chosen: nothing of the user's lies among it.
const OURS: &str = "WinRust Cine";
/// At the end of the name of a copy that is not whole yet.
const HALF: &str = ".mudando";
const PARTS: [&str; 3] = ["filmes/t", "filmes/s", "enviar"];

pub fn place(home: &Path) -> PathBuf {
    let file = home.join(CHOSEN);
    for _ in 0..10 {
        match std::fs::read_to_string(&file) {
            Ok(s) => return Some(PathBuf::from(s.trim())).filter(|p| p.is_absolute()).unwrap_or_else(|| home.into()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return home.into(),
            // somebody looks at it right now
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
    // not known: a place where nothing can be put, rather than the wrong one
    file
}

/// The disk is not plugged in, say.
pub fn lost(home: &Path) -> bool {
    std::fs::create_dir_all(place(home)).is_err()
}

/// Why the films are not ours to change.
pub fn theirs(home: &Path) -> anyhow::Error {
    if lost(home) {
        return anyhow::anyhow!("a pasta do cache não está acessível: {}", place(home).display());
    }
    anyhow::anyhow!("outra janela do Cine cuida dos downloads")
}

/// What is told of it to the screen.
pub fn view(home: &Path) -> Value {
    let (at, pins) = (place(home), crate::queue::pins(home).unwrap_or_default());
    let all = keep::sizes(&at.join("filmes"));
    let sum = |pinned: bool| all.iter().filter(|x| pins.contains(&x.0) == pinned).map(|x| x.1).sum::<u64>();
    let ready: u64 = within(&at.join("enviar")).iter().map(|f| keep::size(f)).sum();
    json!({ "path": at, "chosen": at != home, "lost": lost(home), "films": sum(false),
        "n": all.iter().filter(|x| x.1 > 0 && !pins.contains(&x.0)).count(), "downloads": sum(true) + ready,
        "free": keep::space(&at).map(|s| s.0), "days": keep::DAYS, "most": keep::MOST })
}

/// The same for two names of one file.
#[cfg(windows)]
pub(crate) fn identity(f: &Path) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};
    let f = File::open(f).ok()?;
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut i) } != 0;
    let n = (i.nFileIndexHigh as u64) << 32 | i.nFileIndexLow as u64;
    (ok && i.nNumberOfLinks > 1).then_some((i.dwVolumeSerialNumber as u64, n))
}
#[cfg(unix)]
pub(crate) fn identity(f: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    f.metadata().ok().filter(|m| m.nlink() > 1).map(|m| (m.dev(), m.ino()))
}

/// From now on what is skipped in it takes no room, where the disk can do that.
#[cfg(windows)]
fn sparse(f: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let (none, mut n) = (std::ptr::null_mut(), 0);
    let r = unsafe { DeviceIoControl(f.as_raw_handle(), FSCTL_SET_SPARSE, none, 0, none, 0, &mut n, none.cast()) };
    r != 0
}
#[cfg(unix)]
fn sparse(_: &File) -> bool {
    true
}

/// A film that is not all there has holes, and keeps them: else it would be as large as the whole one.
fn copy(from: &Path, to: &Path, stop: &AtomicBool, mut more: impl FnMut(u64)) -> Result<()> {
    let holes = keep::size(from) < from.metadata()?.len();
    let (mut from, mut to) = (File::open(from)?, File::create(to)?);
    let holes = holes && sparse(&to);
    let (mut some, mut len) = (vec![0; 4 << 20], 0);
    loop {
        ensure!(!stop.load(Relaxed), "interrompido");
        let n = from.read(&mut some)?;
        if n == 0 {
            to.set_len(len)?;
            // the old one goes after this
            return Ok(to.sync_all()?);
        }
        for piece in some[..n].chunks(1 << 16) {
            if holes && piece.iter().fold(0, |all, b| all | b) == 0 {
                to.seek_relative(piece.len() as i64)?;
            } else {
                to.write_all(piece)?;
            }
        }
        len += n as u64;
        more(n as u64);
    }
}

/// Every file in it. One that cannot be looked into is an error: what is not seen would be left behind.
fn list(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut all = vec![];
    let inside = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(all),
        r => r?,
    };
    for f in inside {
        let f = f?;
        let t = f.file_type()?;
        if t.is_dir() {
            all.extend(list(&f.path())?);
        } else if t.is_file() {
            all.push(f.path());
        }
    }
    Ok(all)
}

type LinkBy<'a> = &'a dyn Fn(&Path, &Path) -> std::io::Result<()>;

/// What these need on another disk. `holes`: it can leave out what is not there.
fn needs(files: &[(PathBuf, PathBuf)], holes: bool) -> u64 {
    let mut seen = std::collections::HashSet::new();
    let once = files.iter().filter(|f| identity(&f.0).is_none_or(|i| seen.insert(i)));
    once.map(|f| if holes { keep::size(&f.0) } else { f.0.metadata().map_or(0, |m| m.len()) }).sum()
}

/// All of it stands at the other place as well.
fn carry(
    files: &[(PathBuf, PathBuf)],
    holes: bool,
    link: LinkBy,
    stop: &AtomicBool,
    tell: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let len = |f: &Path| f.metadata().map_or(0, |m| m.len());
    let total: u64 = files.iter().map(|f| len(&f.0)).sum();
    let (mut done, mut fits, mut names) = (0, false, HashMap::new());
    for (i, (from, to)) in files.iter().enumerate() {
        ensure!(!stop.load(Relaxed), "interrompido");
        std::fs::create_dir_all(to.parent().context("sem pasta")?)?;
        if to.exists() {
            std::fs::remove_file(to)?;
        }
        let size = len(from);
        // on the same disk it is only another name
        if link(from, to).is_err() {
            let id = identity(from);
            let other: Option<&PathBuf> = id.and_then(|i| names.get(&i));
            if !other.is_some_and(|o| link(o, to).is_ok()) {
                if !fits {
                    let rest = needs(&files[i..], holes);
                    let room = keep::space(to.parent().unwrap_or(to));
                    ensure!(
                        // with less left, the films would have to go again at once
                        room.is_none_or(|(free, all)| free > rest.saturating_add(keep::left(all))),
                        "não há espaço nessa pasta: são {} GB para mudar, e o disco precisa ficar com alguma folga",
                        (rest >> 30) + 1
                    );
                    fits = true;
                }
                // cut off, it is not taken for the whole one
                let mut half = to.clone().into_os_string();
                half.push(HALF);
                copy(from, Path::new(&half), stop, |n| {
                    done += n;
                    tell(done, total);
                })?;
                std::fs::rename(half, to)?;
                id.map(|i| names.insert(i, to.clone()));
                continue;
            }
        }
        done += size;
        tell(done, total);
    }
    Ok(())
}

/// Put at its place whole or not at all.
fn put(file: &Path, what: &[u8]) -> Result<()> {
    let new = file.with_extension("new");
    let mut f = File::create(&new)?;
    f.write_all(what)?;
    f.sync_all()?;
    drop(f);
    Ok(std::fs::rename(new, file)?)
}

fn is_half(f: &Path) -> bool {
    f.to_string_lossy().ends_with(HALF)
}

/// After a move, also one that was cut off by force: what lies twice goes from where it does not count. What cannot go
/// now goes the next time. Only for the one who has the lock.
pub fn finish(home: &Path) {
    let note = home.join(MOVING);
    let Some((from, to)) =
        std::fs::read(&note).ok().and_then(|b| serde_json::from_slice::<(PathBuf, PathBuf)>(&b).ok())
    else {
        return;
    };
    let now = place(home);
    if now == home.join(CHOSEN) {
        return; // not known right now
    }
    let old = if now == to {
        &from
    } else if now == from {
        &to
    } else {
        let _ = std::fs::remove_file(note);
        return;
    };
    // the disk may be away
    if !old.is_dir() || !now.is_dir() {
        return;
    }
    let mut all_gone = true;
    for part in PARTS {
        let Ok(files) = list(&old.join(part)) else {
            all_gone = false;
            continue;
        };
        for f in files {
            // at the new place, broken off, something else of ours may have been before
            let twice = f.strip_prefix(old).is_ok_and(|f| now.join(f).exists());
            if *old == to && !twice && !is_half(&f) {
                continue;
            }
            all_gone &= std::fs::remove_file(&f).is_ok();
            for d in f.ancestors().skip(1).take_while(|d| *d != old.as_path()) {
                if std::fs::remove_dir(d).is_err() {
                    break;
                }
            }
        }
    }
    if *old != home {
        // only when nothing else is in it
        for d in PARTS.map(|p| old.join(p)).into_iter().chain([old.join("filmes"), old.clone()]) {
            let _ = std::fs::remove_dir(d);
        }
    }
    if all_gone {
        let _ = std::fs::remove_file(note);
    }
}

/// The films and the downloads lie in `to` from now on; None: with the rest. Nobody may have them open meanwhile.
/// `lose`: when the old place cannot be reached, they stay behind.
pub fn shift(
    home: &Path,
    to: Option<&Path>,
    lose: bool,
    stop: &AtomicBool,
    tell: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    shift_by(home, to, lose, &|a, b| std::fs::hard_link(a, b), stop, tell)
}

fn shift_by(
    home: &Path,
    to: Option<&Path>,
    lose: bool,
    link: LinkBy,
    stop: &AtomicBool,
    tell: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    // of an earlier one, before its note is written over
    finish(home);
    let from = place(home);
    let to = match to {
        None => home.to_path_buf(),
        Some(p) if p.file_name().is_some_and(|n| n == OURS) => p.into(),
        Some(p) => p.join(OURS),
    };
    if to == from {
        return Ok(());
    }
    let name = to.to_str().filter(|n| to.is_absolute() && n.trim() == *n && !n.contains(['\r', '\n']));
    let name = name.context("esta pasta não pode ser usada")?;
    let away = lost(home);
    ensure!(!away || lose, "a pasta do cache não está acessível: {}", from.display());
    let within_old = PARTS.iter().any(|p| to.starts_with(from.join(p)));
    ensure!(!within_old, "escolha uma pasta fora do cache atual");
    let fresh = !to.exists();
    let probe = format!("teste-{}.tmp", crate::serve::token());
    let try_it = || {
        std::fs::create_dir_all(&to)?;
        let t = to.join(&probe);
        let mut f = File::create(&t)?;
        f.write_all(b"x")?;
        let holes = sparse(&f);
        drop(f);
        // one folder may have several names: a drive of the network, a junction
        let mut known = vec![from.clone()];
        known.extend(PARTS.map(|p| from.join(p)));
        let same = !away && known.iter().any(|d| d.join(&probe).exists());
        std::fs::remove_file(t)?;
        std::io::Result::Ok((holes, same))
    };
    let (holes, same) = try_it().context("o Windows não deixou gravar nessa pasta")?;
    ensure!(!same, "o cache já está nesta pasta");
    let chosen = home.join(CHOSEN);
    let count = || if to == home { Ok(std::fs::remove_file(&chosen)?) } else { put(&chosen, name.as_bytes()) };
    if away {
        // one that was cut off when the disk went is not done by this: what lies there may be the only whole one
        let note = home.join(MOVING);
        if note.exists() {
            std::fs::remove_file(note)?;
        }
        let halves = PARTS.iter().filter_map(|p| list(&to.join(p)).ok()).flatten().filter(|f| is_half(f));
        halves.for_each(|f| _ = std::fs::remove_file(f));
        return count();
    }
    let moved = (|| {
        let mut files = vec![];
        for part in PARTS {
            for f in list(&from.join(part)).context("uma pasta do cache não pôde ser lida")? {
                let new = to.join(f.strip_prefix(&from)?);
                files.push((f, new));
            }
        }
        put(&home.join(MOVING), &serde_json::to_vec(&(&from, &to))?)?;
        carry(&files, holes, link, stop, tell)?;
        count()
    })();
    // somebody may still be about to close a file
    for _ in 0..10 {
        finish(home);
        if !home.join(MOVING).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if moved.is_err() && fresh {
        let _ = std::fs::remove_dir(&to);
    }
    moved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_of_it_moves_or_nothing() {
        let dir = std::env::temp_dir().join(format!("cine-place-{}", crate::serve::token()));
        let (home, other, hash) = (dir.join("casa"), dir.join("outro"), "a".repeat(40));
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("meu.txt"), "meu").unwrap();
        let film = format!("filmes/t/{hash}/x/um.mkv");
        for (f, len) in [(film.as_str(), 9 << 20), (&format!("filmes/s/{hash}.json"), 10)] {
            std::fs::create_dir_all(home.join(f).parent().unwrap()).unwrap();
            std::fs::write(home.join(f), vec![7; len]).unwrap();
        }
        let ready = "enviar/Filmes/Um.mkv";
        std::fs::create_dir_all(home.join("enviar/Filmes")).unwrap();
        std::fs::hard_link(home.join(&film), home.join(ready)).unwrap();
        std::fs::write(home.join("fila.json"), "[]").unwrap();
        let never = AtomicBool::new(false);
        let v = view(&home);
        // it is there as a download, and so takes nothing of the room of the films
        assert_eq!((v["chosen"].as_bool(), v["n"].as_u64(), v["films"].as_u64()), (Some(false), Some(0), Some(0)));
        assert!(v["downloads"].as_u64().unwrap() >= 9 << 20);

        // as between two disks: the names within one can be linked, those of both cannot
        let apart = |a: &Path, b: &Path| {
            if a.starts_with(&home) == b.starts_with(&home) {
                std::fs::hard_link(a, b)
            } else {
                Err(std::io::ErrorKind::CrossesDevices.into())
            }
        };
        // broken off in the middle
        let stop = AtomicBool::new(false);
        let r = shift_by(&home, Some(&other), false, &apart, &stop, &mut |_, _| stop.store(true, Relaxed));
        assert!(r.is_err() && place(&home) == home && home.join(&film).exists() && home.join(ready).exists());
        assert_eq!(std::fs::read_dir(&other).unwrap().count(), 1, "nothing of it is left");

        let mut last = (0, 0);
        shift_by(&home, Some(&other), false, &apart, &never, &mut |a, b| last = (a, b)).unwrap();
        let at = other.join(OURS);
        assert!(last.0 == last.1 && last.1 > 18 << 20, "{last:?}");
        assert_eq!(place(&home), at);
        assert!(std::fs::read(at.join(&film)).unwrap() == vec![7; 9 << 20]);
        assert_eq!(identity(&at.join(&film)), identity(&at.join(ready)), "still one file with two names");
        assert!(identity(&at.join(ready)).is_some());
        assert!(!home.join("filmes/t").exists() && !home.join("enviar").exists() && home.join("fila.json").exists());
        assert!(shift(&home, Some(&at.join("filmes/t")), false, &never, &mut |_, _| ()).is_err());

        // cut off by force in the middle of the way back: what is there twice goes, what counts stays
        put(&home.join(MOVING), &serde_json::to_vec(&(&at, &home)).unwrap()).unwrap();
        std::fs::create_dir_all(home.join(&film).parent().unwrap()).unwrap();
        std::fs::write(home.join(&film), "half").unwrap();
        finish(&home);
        assert!(!home.join("filmes/t").exists() && at.join(&film).exists() && !home.join(MOVING).exists());
        // and just after it: the old one goes
        put(&home.join(MOVING), &serde_json::to_vec(&(&home, &at)).unwrap()).unwrap();
        std::fs::create_dir_all(home.join("enviar")).unwrap();
        std::fs::write(home.join("enviar/velho.mkv"), "x").unwrap();
        finish(&home);
        assert!(!home.join("enviar").exists() && at.join(ready).exists());

        // and back, over the links
        shift(&home, None, false, &never, &mut |_, _| ()).unwrap();
        assert!(place(&home) == home && home.join(&film).exists() && home.join(ready).exists());
        assert!(!at.exists() && other.join("meu.txt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The disk was taken away: nothing changes by itself, and on demand it goes on without what lay there.
    #[test]
    fn a_disk_that_is_away_is_not_taken_for_an_empty_one() {
        let dir = std::env::temp_dir().join(format!("cine-place-{}", crate::serve::token()));
        let (home, never) = (dir.join("casa"), AtomicBool::new(false));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(dir.join("arquivo"), "").unwrap();
        let away = dir.join("arquivo").join(OURS); // no folder can be there
        std::fs::write(home.join(CHOSEN), away.to_str().unwrap()).unwrap();
        assert!(view(&home)["lost"].as_bool().unwrap());
        assert!(shift(&home, None, false, &never, &mut |_, _| ()).is_err() && place(&home) == away);
        shift(&home, None, true, &never, &mut |_, _| ()).unwrap();
        assert_eq!(place(&home), home);

        // it went in the middle of the way back
        std::fs::write(home.join(CHOSEN), away.to_str().unwrap()).unwrap();
        put(&home.join(MOVING), &serde_json::to_vec(&(&away, &home)).unwrap()).unwrap();
        std::fs::create_dir_all(home.join("enviar")).unwrap();
        std::fs::write(home.join("enviar/Um.mkv.mudando"), "ha").unwrap();
        shift(&home, None, true, &never, &mut |_, _| ()).unwrap();
        assert!(place(&home) == home && within(&home.join("enviar")).is_empty());
        // and is there again
        std::fs::remove_file(dir.join("arquivo")).unwrap();
        std::fs::create_dir_all(away.join("enviar")).unwrap();
        std::fs::write(away.join("enviar/Um.mkv"), "whole").unwrap();
        finish(&home);
        assert!(away.join("enviar/Um.mkv").exists(), "the only whole one");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn the_same_folder_by_another_name_is_refused() {
        let dir = std::env::temp_dir().join(format!("cine-place-{}", crate::serve::token()));
        let (home, real, other) = (dir.join("casa"), dir.join("real"), dir.join("outro nome"));
        let (film, never) = (format!("filmes/t/{}/um.mkv", "a".repeat(40)), AtomicBool::new(false));
        std::fs::create_dir_all(home.join(&film).parent().unwrap()).unwrap();
        std::fs::write(home.join(&film), "um").unwrap();
        std::fs::create_dir_all(&real).unwrap();
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).args([&other, &real]).output();
        assert!(made.unwrap().status.success());
        shift(&home, Some(&real), false, &never, &mut |_, _| ()).unwrap();
        assert!(shift(&home, Some(&other), false, &never, &mut |_, _| ()).is_err());
        assert!(place(&home) == real.join(OURS) && real.join(OURS).join(&film).exists());
        std::fs::remove_dir(&other).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_keeps_the_holes() {
        let dir = std::env::temp_dir().join(format!("cine-place-{}", crate::serve::token()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        let mut f = File::create(&a).unwrap();
        let holes = sparse(&f);
        f.set_len(64 << 20).unwrap();
        f.seek_relative(32 << 20).unwrap();
        f.write_all(&[7; 1 << 20]).unwrap();
        drop(f);
        copy(&a, &b, &AtomicBool::new(false), |_| ()).unwrap();
        assert!(std::fs::read(&a).unwrap() == std::fs::read(&b).unwrap());
        assert!(!holes || keep::size(&b) < 8 << 20, "{}", keep::size(&b));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
