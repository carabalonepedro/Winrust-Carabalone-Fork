//! Memory and processor time of every process from one system call. Unlike asking each process, it also answers for the
//! protected ones: WSL's `vmmemWSL` can hold gigabytes and reads as nothing otherwise.

pub struct Usage {
    pub pid: u32,
    pub parent: u32, // who started it; that number may belong to another process by now
    pub exe: String,
    pub mem: u64,  // its own memory (private working set), bytes
    pub time: u64, // processor time so far, 100 ns
    pub born: u64, // creation time (FILETIME): with the pid, one process and no other
}

/// Windows itself rather than a program: the kernel and what it keeps.
pub fn is_kernel(exe: &str) -> bool {
    matches!(exe.to_lowercase().as_str(), "system" | "registry" | "secure system" | "")
}

/// Every process with its own memory and processor time, in one call.
pub fn processes() -> Vec<Usage> {
    let mut buf: Vec<u64> = vec![0; 64 * 1024];
    let mut ok = false;
    for _ in 0..4 {
        let mut need = 0u32;
        // 5: SystemProcessInformation
        let st = unsafe {
            crate::mem::NtQuerySystemInformation(5, buf.as_mut_ptr().cast(), (buf.len() * 8) as u32, &mut need)
        };
        ok = st == 0;
        if st != 0xC000_0004u32 as i32 {
            break;
        } // anything but "the buffer is too small"
        buf = vec![0; need as usize / 8 + 16 * 1024];
    }
    if !ok {
        return Vec::new();
    }
    let base = buf.as_ptr().cast::<u8>();
    let (mut at, mut out) = (0usize, Vec::with_capacity(400));
    unsafe {
        loop {
            let p = base.add(at);
            let long = |o: usize| p.add(o).cast::<u64>().read_unaligned();
            let len = p.add(56).cast::<u16>().read_unaligned() as usize / 2;
            let name = long(64) as *const u16;
            let exe = if name.is_null() {
                String::new()
            } else {
                String::from_utf16_lossy(std::slice::from_raw_parts(name, len))
            };
            out.push(Usage {
                pid: long(80) as u32,
                parent: long(88) as u32,
                exe,
                mem: long(8),
                time: long(40) + long(48),
                born: long(32),
            });
            let next = p.cast::<u32>().read_unaligned() as usize;
            if next == 0 || at + next + 256 > buf.len() * 8 {
                break;
            }
            at += next;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_this_process_and_its_memory() {
        let all = super::processes();
        let me = all.iter().find(|p| p.pid == std::process::id()).expect("this process is listed");
        assert!(me.mem > 100_000 && me.mem < 1 << 34, "{}", me.mem);
        assert!(all.iter().any(|p| super::is_kernel(&p.exe)));
        let parent = all.iter().find(|p| p.pid == me.parent).expect("cargo, which runs this test");
        assert!(parent.born > 0 && parent.born <= me.born);
    }
}
