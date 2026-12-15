//! One client session: which folders are open, and asking the user for one more.
//! The question is a window of Windows, outside the AI client: the assistant can cause it but cannot answer it. It never holds up
//! the session: the answer is picked up with a later message. A yes lasts until the session ends and is stored nowhere;
//! protected folders are refused without asking.
use crate::policy::Policy;
use serde_json::Value;
use std::path::{Path, PathBuf};

const MAX_QUESTIONS: u32 = 5; // a session must not become a stream of windows

/// Shows the question. Both calls return at once.
pub trait Ask {
    fn ask(&mut self, folder: &Path, reason: &str);
    /// The answer, once there is one. Anything but an explicit yes is a no.
    fn answer(&mut self) -> Option<bool>;
}

/// Text for the window: no control or direction-changing characters, which could make it show something else than it says.
pub fn clean(s: &str, max: usize) -> String {
    s.chars().map(|c| if hidden(c) { ' ' } else { c }).take(max).collect()
}

fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}')
}

pub struct Session {
    policy: Policy,
    asker: Option<Box<dyn Ask>>, // None: no way to ask here
    pending: Option<PathBuf>,
    denied: Vec<PathBuf>,
    asked: u32,
}

/// What became of a request for a folder.
#[derive(Debug, PartialEq)]
pub enum Access {
    /// The window is on the screen.
    Asked,
    Already,
    No(&'static str),
}

impl Session {
    pub fn new(policy: Policy, asker: Option<Box<dyn Ask>>) -> Session {
        Session { policy, asker, pending: None, denied: vec![], asked: 0 }
    }

    /// Takes in the user's answer, if it has come. True: a folder was added.
    pub fn poll(&mut self) -> bool {
        let Some(yes) = self.pending.as_ref().and(self.asker.as_mut()).and_then(|a| a.answer()) else { return false };
        let folder = self.pending.take().unwrap();
        if yes {
            self.policy.add(folder)
        } else {
            self.denied.push(folder)
        }
        yes
    }

    #[cfg(any(windows, test))]
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// Lets go of the approver: for the confined worker, which has no business with it.
    #[cfg(target_os = "linux")]
    pub fn take_policy(&mut self) -> Policy {
        self.asker = None;
        std::mem::take(&mut self.policy)
    }

    pub fn request(&mut self, args: &Value) -> Access {
        let (Some(path), Some(reason)) =
            (args["path"].as_str(), args["reason"].as_str().filter(|r| !r.trim().is_empty()))
        else {
            return Access::No("`path` and `reason` are needed");
        };
        if path.chars().any(hidden) {
            return Access::No("refused: hidden characters in the path");
        }
        if self.policy.resolve(path).is_ok_and(|p| p.is_dir()) {
            return Access::Already;
        }
        let Ok(folder) = Policy::check_root(path) else {
            return Access::No(
                "refused without asking: not a folder, protected, a system folder, or too wide (a drive, a whole user folder)",
            );
        };
        if self.denied.contains(&folder) {
            return Access::No("the user already said no to this folder: do not ask again, go on without it");
        }
        let Some(asker) = &mut self.asker else {
            return Access::No(
                "this server has no way to ask: the user can add the folder with --root in its configuration",
            );
        };
        if let Some(p) = &self.pending {
            return if *p == folder {
                Access::Asked
            } else {
                Access::No("another question is still on the user's screen: go on with other work and try later")
            };
        }
        if self.asked >= MAX_QUESTIONS {
            return Access::No("too many requests in this session");
        }
        self.asked += 1;
        asker.ask(&folder, &clean(reason, 300));
        self.pending = Some(folder);
        Access::Asked
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Gives these answers, one per poll.
    struct Fake(Vec<Option<bool>>);
    impl Ask for Fake {
        fn ask(&mut self, _: &Path, _: &str) {}
        fn answer(&mut self) -> Option<bool> {
            self.0.remove(0)
        }
    }
    fn session(answers: &[Option<bool>]) -> Session {
        Session::new(Policy::empty(), Some(Box::new(Fake(answers.to_vec()))))
    }
    fn home() -> String {
        std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap()
    }
    /// A folder that may be a root: the checkout may lie under AppData, so a new one beside the user's other folders.
    struct Dir(PathBuf);
    impl Dir {
        fn new(n: &str) -> Dir {
            let d = PathBuf::from(home()).join(format!("winrust-mcp-{n}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn ask(&self, s: &mut Session) -> Access {
            s.request(&json!({"path": self.0, "reason": "test"}))
        }
        fn open(&self, s: &Session) -> bool {
            s.policy().resolve(&self.0.to_string_lossy()).is_ok()
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn yes_opens_only_that_folder() {
        let (a, b) = (Dir::new("yes"), Dir::new("other"));
        let mut s = session(&[None, Some(true)]);
        assert_eq!(a.ask(&mut s), Access::Asked);
        assert!(!s.poll() && !a.open(&s), "nothing opens before the answer");
        assert_eq!(a.ask(&mut s), Access::Asked); // same question, no second window
        assert!(matches!(b.ask(&mut s), Access::No(_)), "one window at a time");
        assert!(s.poll() && a.open(&s) && !b.open(&s));
        assert_eq!((a.ask(&mut s), s.asked), (Access::Already, 1));
        assert!(!s.poll());
    }

    #[test]
    fn no_is_final() {
        let a = Dir::new("no");
        let mut s = session(&[Some(false)]);
        assert_eq!(a.ask(&mut s), Access::Asked);
        assert!(!s.poll() && !a.open(&s));
        assert!(matches!(a.ask(&mut s), Access::No(_)) && s.asked == 1);
        assert!(matches!(a.ask(&mut Session::new(Policy::empty(), None)), Access::No(_)));
    }

    #[test]
    fn protected_folders_are_never_asked_about() {
        let home = home();
        let bad = if cfg!(windows) {
            [r"C:\", r"C:\Windows", r"C:\ProgramData", r"\\localhost\c$"]
        } else {
            ["/", "/etc", "/mnt/c", "/proc"]
        };
        for p in bad.iter().copied().chain([home.as_str(), "C:\\a\u{202E}b"]) {
            let mut s = session(&[]);
            assert!(matches!(s.request(&json!({"path": p, "reason": "x"})), Access::No(_)), "{p}");
            assert_eq!(s.asked, 0, "{p}");
        }
    }
}
