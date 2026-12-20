pub mod clean;

use std::{
    collections::{HashMap, HashSet},
    env, fs,
    io::Write,
    path::{Path, PathBuf},
};
use winrust_common::{mft::*, t, tf};

/// Bytes under `p`, not following symlinks/junctions.
fn dir_size(p: &Path) -> u64 {
    let Ok(rd) = fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_symlink() => 0,
            _ => e.metadata().map_or(0, |m| m.len()),
        })
        .sum()
}

fn wipe(p: &Path) {
    if let Ok(rd) = fs::read_dir(p) {
        for e in rd.flatten() {
            let q = e.path();
            let _ = if e.file_type().is_ok_and(|t| t.is_dir()) { fs::remove_dir_all(&q) } else { fs::remove_file(&q) }; // locked/in-use: skipped
        }
    }
}

type Entries = Vec<(String, u64)>;

pub fn largest_entries(
    recs: &HashMap<u32, Rec>,
    tot: &HashMap<u32, u64>,
    drive: char,
    top: usize,
    depth: usize,
) -> (Entries, Entries) {
    let mut dirs: Vec<(u32, u64)> = vec![];
    let mut files: Vec<(u32, u64)> = vec![];
    for (&id, &s) in tot {
        match recs.get(&id) {
            Some(r) if r.dir && id != ROOT => dirs.push((id, s)),
            Some(_) if id != ROOT => files.push((id, s)),
            _ => {}
        }
    }
    dirs.retain(|&(id, _)| path_of(recs, id, drive).1 <= depth);
    dirs.sort_by_key(|&(_, s)| std::cmp::Reverse(s));
    files.sort_by_key(|&(_, s)| std::cmp::Reverse(s));
    let rows = |v: &[(u32, u64)]| -> Vec<(String, u64)> {
        v.iter().take(top).map(|&(id, s)| (path_of(recs, id, drive).0, s)).collect()
    };
    (rows(&dirs), rows(&files))
}

pub fn print_entries(d: &[(String, u64)], f: &[(String, u64)], depth: usize) {
    println!(
        "{}",
        tf!("
Папки (глубина <= {depth}):", "
Folders (depth <= {depth}):", ja: "
フォルダー (深さ <= {depth}):", pt: "
Pastas (profundidade <= {depth}):", zh: "
文件夹（深度 <= {depth}）：", es: "
Carpetas (profundidad <= {depth}):", de: "
Ordner (Tiefe <= {depth}):", fr: "
Dossiers (profondeur <= {depth}) :", tr: "
Klasörler (derinlik <= {depth}):", tw: "
資料夾（深度 <= {depth}）：")
    );
    for (p, s) in d {
        println!("{:>10}  {p}", human(*s));
    }
    println!(
        "{}",
        t!("
Файлы:", "
Files:", ja: "
ファイル:", pt: "
Arquivos:", zh: "
文件：", es: "
Archivos:", de: "
Dateien:", fr: "
Fichiers :", tr: "
Dosyalar:", tw: "
檔案：")
    );
    for (p, s) in f {
        println!("{:>10}  {p}", human(*s));
    }
}
