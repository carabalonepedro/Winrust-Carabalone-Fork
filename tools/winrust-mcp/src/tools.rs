//! The tools. All of them only read, and every path goes through the policy.
use crate::{
    os,
    policy::{Policy, secret_component},
};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap},
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

const MAX_FILE: u64 = 16 << 20; // larger files are refused
const MAX_TEXT: usize = 200_000; // characters in one answer
const MAX_ITEMS: usize = 500;
const MAX_GREP_FILE: u64 = 2 << 20;
const MAX_TIME: Duration = Duration::from_secs(10);

pub fn list() -> Value {
    let tool = |name: &str, what: &str, props: Value, req: &[&str]| {
        json!({
            "name": name, "description": what,
            "inputSchema": {"type": "object", "properties": props, "required": req, "additionalProperties": false},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false}
        })
    };
    let path = json!({"type": "string", "description": "Absolute path inside an allowed folder"});
    json!([
        tool(
            "roots",
            "The folders this server may read, the limits and the active protections. Call it first.",
            json!({}),
            &[]
        ),
        tool(
            "list_dir",
            "Files and folders directly inside a folder, with sizes. Protected entries are only counted. `cloud_only`: the file is in OneDrive and not on this computer, so it cannot be read here.",
            json!({"path": path}),
            &["path"]
        ),
        tool(
            "read_file",
            "Lines of a UTF-8 or UTF-16 text file. `next` in the answer is the offset of the following part, null at the end.",
            json!({"path": path, "offset": {"type": "integer", "minimum": 1, "description": "First line, from 1"}, "limit": {"type": "integer", "minimum": 1, "maximum": 5000}}),
            &["path"]
        ),
        tool(
            "find_files",
            "Files and folders whose name contains every word of `name`, at any depth. `truncated` means there may be more.",
            json!({"name": {"type": "string"}, "path": path}),
            &["name"]
        ),
        tool(
            "search_text",
            "Lines containing a plain text (not a pattern, letter case ignored) in the text files below a folder. Like find_files, it skips node_modules, target, venv and __pycache__ unless `path` is inside one.",
            json!({"text": {"type": "string"}, "path": path, "extension": {"type": "string", "description": "Only files with this extension, e.g. rs"}}),
            &["text"]
        ),
        tool(
            "request_access",
            "Asks the user, in a window on their screen, to let this server read one more folder until the session ends. Use it only when the task needs that folder, name the narrowest one, and accept a no. Returns at once: go on with other work while the question is open. Protected and system folders are refused.",
            json!({"path": {"type": "string", "description": "Absolute path of the folder"}, "reason": {"type": "string", "description": "Why it is needed, one short sentence in the user's language"}}),
            &["path", "reason"]
        ),
        tool(
            "disk_usage",
            "The biggest files below a folder and the total size of each of its direct subfolders.",
            json!({"path": path}),
            &["path"]
        ),
    ])
}

/// None: no such tool. Err: the message the assistant gets.
pub fn call(p: &Policy, state: &str, name: &str, a: &Value) -> Option<Result<Value, String>> {
    Some(match name {
        "roots" => Ok(json!({
            "roots": p.roots(), "system": std::env::consts::OS, "protection": state,
            "never_shown": "names starting with a dot, AppData and system folders, keys, certificates, password stores, names with credential/secret/password/senha, links leaving the root",
            "limits": {"file_bytes": MAX_FILE, "items": MAX_ITEMS, "seconds": MAX_TIME.as_secs()}
        })),
        "list_dir" => list_dir(p, a),
        "read_file" => read_file(p, a),
        "find_files" => find_files(p, a),
        "search_text" => search_text(p, a),
        "disk_usage" => disk_usage(p, a),
        _ => return None,
    })
}

fn text<'a>(a: &'a Value, k: &str) -> Result<&'a str, String> {
    a[k].as_str()
        .filter(|s| !s.trim().is_empty() && s.len() < 4096)
        .ok_or_else(|| format!("`{k}` is missing, empty or too long"))
}

/// The folder asked for, or every root when the argument is missing.
fn folders(p: &Policy, a: &Value) -> Result<Vec<PathBuf>, String> {
    if a["path"].is_null() {
        return Ok(p.roots().to_vec());
    }
    let d = p.resolve(text(a, "path")?)?;
    if d.is_dir() { Ok(vec![d]) } else { Err("not a folder".into()) }
}

fn list_dir(p: &Policy, a: &Value) -> Result<Value, String> {
    text(a, "path")?;
    let dir = folders(p, a)?.remove(0);
    let (mut items, mut hidden) = (vec![], 0);
    for e in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        match e.metadata() {
            Ok(m) if !secret_component(&name) && !os::is_link(&m) => {
                items.push((!m.is_dir(), name, m.len(), os::cloud_only(&m)))
            }
            _ => hidden += 1,
        }
    }
    items.sort();
    let truncated = items.len() > MAX_ITEMS;
    items.truncate(MAX_ITEMS);
    let items: Vec<Value> = items
        .into_iter()
        .map(|(file, n, len, cloud)| {
            if cloud {
                json!({"file": n, "bytes": len, "cloud_only": true})
            } else if file {
                json!({"file": n, "bytes": len})
            } else {
                json!({"folder": n})
            }
        })
        .collect();
    Ok(json!({"path": dir, "items": items, "hidden": hidden, "truncated": truncated}))
}

/// Text of a file, None for a binary one.
fn decode(b: &[u8]) -> Option<String> {
    let wide = |f: fn([u8; 2]) -> u16| {
        String::from_utf16(&b[2..].as_chunks::<2>().0.iter().map(|c| f([c[0], c[1]])).collect::<Vec<_>>()).ok()
    };
    match b {
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ if b.contains(&0) => None,
        _ => Some(String::from_utf8_lossy(b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b)).into_owned()),
    }
}

/// The content, read from the checked handle; the limit also holds for a file that grows meanwhile.
fn content(f: fs::File, max: u64) -> Result<String, String> {
    let mut b = vec![];
    f.take(max + 1).read_to_end(&mut b).map_err(|e| e.to_string())?;
    if b.len() as u64 > max {
        return Err(format!("the file is larger than {max} bytes"));
    }
    decode(&b).ok_or_else(|| "a binary file".into())
}

/// Lines from `first` (1-based): the text and how many lines it holds. Always makes progress: one giant line comes cut.
fn part(s: &str, first: usize, limit: usize) -> (String, usize) {
    let (mut out, mut chars, mut n) = (String::new(), 0, 0);
    for l in s.lines().skip(first - 1).take(limit) {
        chars += l.chars().count() + 1;
        if chars > MAX_TEXT {
            if n == 0 {
                out.extend(l.chars().take(MAX_TEXT));
                out.push_str("... (line cut)");
                n = 1;
            }
            break;
        }
        out.push_str(l);
        out.push('\n');
        n += 1;
    }
    (out, n)
}

fn read_file(p: &Policy, a: &Value) -> Result<Value, String> {
    let s = content(p.open(text(a, "path")?)?.0, MAX_FILE)?;
    let total = s.lines().count();
    let first = a["offset"].as_u64().unwrap_or(1).clamp(1, total as u64 + 1) as usize;
    let (out, n) = part(&s, first, a["limit"].as_u64().unwrap_or(2000).clamp(1, 5000) as usize);
    let next = first + n;
    Ok(json!({"text": out, "first_line": first, "total_lines": total, "next": (next <= total).then_some(next)}))
}

/// Folders full of downloaded or built files: not searched unless the search starts inside one.
fn generated(name: &str) -> bool {
    ["node_modules", "target", "__pycache__", "venv"].contains(&name)
}

/// Every visible entry below `dir`: never through a link, into a protected folder or onto another mounted drive. `f` returns false
/// to stop. Returns whether everything was visited.
fn walk(dir: &Path, skip: fn(&str) -> bool, f: &mut dyn FnMut(&Path, &str, &fs::Metadata) -> bool) -> bool {
    let (t, mut todo) = (Instant::now(), vec![dir.to_path_buf()]);
    while let Some(d) = todo.pop() {
        if !os::same_volume(&d, dir) {
            continue;
        }
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if t.elapsed() > MAX_TIME {
                return false;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(m) = e.metadata() else { continue };
            if secret_component(&name) || os::is_link(&m) {
                continue;
            }
            if !f(&e.path(), &name, &m) {
                return false;
            }
            if m.is_dir() && !os::cloud_only(&m) && !skip(&name) {
                todo.push(e.path());
            }
        }
    }
    true
}

/// May a path from the index be shown? The same rules as for a walk of `dir`.
fn indexed(p: &Policy, dir: &Path, f: &Path) -> bool {
    let Ok(below) = f.strip_prefix(dir) else { return false };
    let parents = below.parent().into_iter().flat_map(Path::components);
    !below.as_os_str().is_empty()
        && !parents.into_iter().any(|c| generated(&c.as_os_str().to_string_lossy()))
        && f.to_str().is_some_and(|f| p.resolve(f).is_ok())
}

fn find_files(p: &Policy, a: &Value) -> Result<Value, String> {
    let words: Vec<String> = text(a, "name")?.split_whitespace().map(str::to_lowercase).collect();
    let (mut hits, mut all) = (vec![], true);
    for d in folders(p, a)? {
        if let Some(v) = os::index(&d, &words.join(" ")) {
            hits.extend(v.into_iter().filter(|f| indexed(p, &d, f)));
            continue;
        }
        all &= walk(&d, generated, &mut |path, name, _| {
            let n = name.to_lowercase();
            if words.iter().all(|w| n.contains(w)) {
                hits.push(path.to_path_buf());
            }
            hits.len() < MAX_ITEMS
        });
    }
    Ok(json!({"paths": hits, "truncated": !all}))
}

fn search_text(p: &Policy, a: &Value) -> Result<Value, String> {
    let want = text(a, "text")?.to_lowercase();
    let ext = a["extension"].as_str().map(|e| e.trim_start_matches('.').to_lowercase());
    let (mut files, mut all, mut skipped) = (vec![], true, 0);
    for d in folders(p, a)? {
        all &= walk(&d, generated, &mut |path, _, m| {
            if m.is_file()
                && ext
                    .as_ref()
                    .is_none_or(|e| path.extension().is_some_and(|x| x.to_string_lossy().to_lowercase() == *e))
            {
                if m.len() <= MAX_GREP_FILE && !os::cloud_only(m) {
                    files.push(path.to_path_buf())
                } else {
                    skipped += 1
                }
            }
            true
        });
    }
    let (next, full, skipped, hits, t) =
        (AtomicUsize::new(0), AtomicBool::new(!all), AtomicUsize::new(skipped), Mutex::new(vec![]), Instant::now());
    std::thread::scope(|s| {
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()).min(8) {
            s.spawn(|| {
                while let Some(path) = files.get(next.fetch_add(1, Relaxed)) {
                    if t.elapsed() > MAX_TIME {
                        full.store(true, Relaxed);
                        break;
                    }
                    let found = p.open_resolved(path).and_then(|(f, _)| content(f, MAX_GREP_FILE));
                    let Ok(text) = found else {
                        skipped.fetch_add(1, Relaxed);
                        continue;
                    };
                    let lines: Vec<_> = text
                        .lines()
                        .enumerate()
                        .filter(|(_, l)| l.to_lowercase().contains(&want))
                        .take(MAX_ITEMS)
                        .map(|(i, l)| (path, i + 1, l.trim().chars().take(300).collect::<String>()))
                        .collect();
                    let mut h = hits.lock().unwrap();
                    h.extend(lines);
                    if h.len() >= MAX_ITEMS {
                        full.store(true, Relaxed);
                        next.store(files.len(), Relaxed); // everybody stops
                    }
                }
            });
        }
    });
    let mut hits = hits.into_inner().unwrap();
    hits.sort();
    hits.truncate(MAX_ITEMS);
    let hits: Vec<Value> = hits.into_iter().map(|(p, n, l)| json!({"path": p, "line": n, "text": l})).collect();
    Ok(
        json!({"matches": hits, "truncated": full.load(Relaxed), "skipped_binary_large_or_denied": skipped.load(Relaxed)}),
    )
}

fn disk_usage(p: &Policy, a: &Value) -> Result<Value, String> {
    text(a, "path")?;
    let dir = folders(p, a)?.remove(0);
    let mut big: BinaryHeap<Reverse<(u64, PathBuf)>> = BinaryHeap::new();
    let mut sub: HashMap<String, u64> = HashMap::new();
    let mut total = 0;
    let all = walk(&dir, |_| false, &mut |path, _, m| {
        if m.is_file() {
            total += m.len();
            big.push(Reverse((m.len(), path.to_path_buf())));
            if big.len() > 20 {
                big.pop();
            }
            let mut c = path.strip_prefix(&dir).unwrap_or(path).components();
            if let (Some(top), Some(_)) = (c.next(), c.next()) {
                *sub.entry(top.as_os_str().to_string_lossy().into_owned()).or_default() += m.len();
            }
        }
        true
    });
    let mut sub: Vec<_> = sub.into_iter().collect();
    sub.sort_by_key(|x| Reverse(x.1));
    sub.truncate(50);
    Ok(json!({
        "path": dir, "visible_bytes": total, "truncated": !all,
        "folders": sub.into_iter().map(|(n, b)| json!({"folder": n, "bytes": b})).collect::<Vec<_>>(),
        "biggest_files": big.into_sorted_vec().into_iter().map(|Reverse((b, f))| json!({"path": f, "bytes": b})).collect::<Vec<_>>()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_binary() {
        assert_eq!(decode(b"\xEF\xBB\xBFab").unwrap(), "ab");
        assert_eq!(decode(&[0xFF, 0xFE, b'a', 0, 0xE7, 0]).unwrap(), "aç");
        assert!(decode(b"MZ\0\0").is_none());
    }

    #[cfg(windows)]
    #[test]
    fn index_results_follow_the_same_rules() {
        let d = std::path::PathBuf::from(std::env::var("USERPROFILE").unwrap())
            .join(format!("winrust-mcp-index-{}", std::process::id()));
        for s in ["src", ".ssh", "target"] {
            fs::create_dir_all(d.join(s)).unwrap();
            fs::write(d.join(s).join("a.txt"), "x").unwrap();
        }
        let p = Policy::new(&[d.to_string_lossy().into_owned()]).unwrap();
        let ok = |f: &str| indexed(&p, &d, &d.join(f));
        let r = [
            ok(r"src\a.txt"),
            ok("src"),
            ok(r".ssh\a.txt"),
            ok(r"target\a.txt"),
            ok("missing"),
            indexed(&p, &d, Path::new(r"C:\Windows\win.ini")),
        ];
        let _ = fs::remove_dir_all(&d);
        assert_eq!(r, [true, true, false, false, false, false]);
    }

    #[test]
    fn parts_cover_the_file() {
        assert_eq!(part("a\nb\nc", 1, 2), ("a\nb\n".into(), 2));
        assert_eq!(part("a\nb\nc", 3, 2), ("c\n".into(), 1));
        assert_eq!(part("a", 2, 2), (String::new(), 0));
        assert_eq!(part(&"x".repeat(MAX_TEXT + 5), 1, 1).1, 1);
    }

    #[test]
    fn walk_skips_protected_folders() {
        let d = std::env::temp_dir().join(format!("winrust-mcp-walk-{}", std::process::id()));
        for s in ["src", ".ssh", "AppData", "target"] {
            fs::create_dir_all(d.join(s)).unwrap();
            fs::write(d.join(s).join("a.txt"), "x").unwrap();
        }
        let mut seen = vec![];
        assert!(walk(&d, generated, &mut |_, n, _| {
            seen.push(n.to_string());
            true
        }));
        let _ = fs::remove_dir_all(&d);
        seen.sort();
        assert_eq!(seen, ["a.txt", "src", "target"]); // named, not entered
    }
}
