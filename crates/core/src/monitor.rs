//! How busy a program is, and how much memory it has. Includes programs that it
//! started itself.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Seconds since the start.
    pub at: f32,
    /// 1.0 is one core, all of the time.
    pub cpu: f32,
    pub bytes: u64,
    pub threads: u32,
    pub processes: u32,
}

/// One process, as the system tells it.
#[derive(Clone, Copy, Debug)]
struct Process {
    id: u32,
    parent: u32,
    /// Time spent running, on all cores.
    cpu: Duration,
    bytes: u64,
    threads: u32,
}

#[derive(Default)]
pub struct Watched {
    pub samples: Vec<Sample>,
    pub over: bool,
}

pub struct Monitor {
    pub pid: u32,
    pub watched: Arc<Mutex<Watched>>,
    stop: Arc<AtomicBool>,
}

/// More than this and half are dropped, evenly.
const MOST: usize = 4000;

impl Monitor {
    /// Looks every now and then, until the program is gone. `less` tells how much of
    /// the memory is not the program's own doing.
    pub fn start(
        pid: u32,
        every: Duration,
        less: impl Fn() -> u64 + Send + 'static,
        wake: impl Fn() + Send + 'static,
    ) -> Monitor {
        let watched = Arc::new(Mutex::new(Watched::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let (theirs, stopped) = (watched.clone(), stop.clone());
        thread::spawn(move || {
            let begin = Instant::now();
            let mut last: Option<(Instant, HashMap<u32, Duration>)> = None;
            while !stopped.load(Ordering::Relaxed) {
                let now = Instant::now();
                let family = family(pid, &processes(pid));
                // Not for long: a program can also start itself once more.
                if begin.elapsed() < Duration::from_secs(1) && family.first().is_some_and(is_copy) {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                let over = family.is_empty();
                let mut sample = Sample { at: begin.elapsed().as_secs_f32(), ..Sample::default() };
                for p in &family {
                    sample.bytes += p.bytes;
                    sample.threads += p.threads;
                    sample.processes += 1;
                }
                sample.bytes = sample.bytes.saturating_sub(less());
                // Who was not there before started from nothing.
                let spent = |old: &HashMap<u32, Duration>| -> Duration {
                    let new = |p: &Process| {
                        p.cpu.saturating_sub(old.get(&p.id).copied().unwrap_or_default())
                    };
                    family.iter().map(new).sum()
                };
                if let Some((then, old)) = &last {
                    let wall = (now - *then).as_secs_f32().max(0.001);
                    sample.cpu = spent(old).as_secs_f32() / wall;
                }
                let first = last.is_none();
                last = Some((now, family.iter().map(|p| (p.id, p.cpu)).collect()));
                if let Ok(mut w) = theirs.lock() {
                    w.over = over;
                    if !over && !first {
                        w.samples.push(sample);
                    }
                    if w.samples.len() > MOST {
                        let mut odd = false;
                        w.samples.retain(|_| {
                            odd = !odd;
                            odd
                        });
                    }
                }
                wake();
                if over {
                    return;
                }
                // The first difference can come sooner.
                thread::sleep(if first { every / 5 } else { every });
            }
        });
        Monitor { pid, watched, stop }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Programs start out as a copy of the one that starts them, memory and all.
/// A debugger can say that it started one when it is only that far.
fn is_copy(p: &Process) -> bool {
    let program = |id: u32| std::fs::read_link(format!("/proc/{id}/exe")).ok();
    program(p.id).is_some_and(|a| Some(a) == program(p.parent))
}

/// A process and all that came from it.
fn family(pid: u32, all: &[Process]) -> Vec<Process> {
    let mut out: Vec<Process> = all.iter().filter(|p| p.id == pid).copied().collect();
    let mut i = 0;
    while i < out.len() {
        let id = out[i].id;
        let new: Vec<Process> = all
            .iter()
            .filter(|p| p.parent == id && !out.iter().any(|o| o.id == p.id))
            .copied()
            .collect();
        out.extend(new);
        i += 1;
    }
    out
}

#[cfg(target_os = "linux")]
fn processes(_: u32) -> Vec<Process> {
    let dirs = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    dirs.filter_map(|d| {
        let id = d.file_name().to_str()?.parse().ok()?;
        let stat = std::fs::read_to_string(d.path().join("stat")).ok()?;
        // The name comes second, in parentheses, and can have anything in it.
        let rest: Vec<&str> = stat[stat.rfind(')')? + 2..].split(' ').collect();
        if rest[0] == "Z" {
            return None;
        }
        let n = |i: usize| rest.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        let mut p = Process {
            id,
            parent: n(1) as u32,
            // In hundredths, whatever the kernel itself counts in.
            cpu: Duration::from_millis((n(11) + n(12)) * 10),
            bytes: 0,
            threads: n(17) as u32,
        };
        let status = std::fs::read_to_string(d.path().join("status")).unwrap_or_default();
        let rss = status.lines().find_map(|l| l.strip_prefix("VmRSS:"));
        let kb = rss.and_then(|l| l.trim().trim_end_matches(" kB").parse::<u64>().ok());
        p.bytes = kb.unwrap_or(0) * 1024;
        Some(p)
    })
    .collect()
}

#[cfg(all(unix, not(target_os = "linux")))]
fn processes(_: u32) -> Vec<Process> {
    let args = ["-axo", "pid=,ppid=,rss=,time="];
    let out = std::process::Command::new("ps").args(args).output();
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    text.lines().filter_map(ps_line).collect()
}

/// `  501   1  10240   1:02.50`
#[cfg(unix)]
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn ps_line(l: &str) -> Option<Process> {
    let mut f = l.split_ascii_whitespace();
    let mut n = || f.next()?.parse::<u64>().ok();
    let (id, parent, kb) = (n()? as u32, n()? as u32, n()?);
    let cpu = f
        .next()?
        .split([':', '-'])
        .try_fold(0.0, |sum, part| part.parse::<f64>().ok().map(|p| sum * 60.0 + p))?;
    Some(Process { id, parent, cpu: Duration::from_secs_f64(cpu), bytes: kb * 1024, threads: 1 })
}

#[cfg(windows)]
fn processes(root: u32) -> Vec<Process> {
    windows::processes(root)
}

#[cfg(windows)]
mod windows {
    use super::Process;
    use std::ffi::c_void;
    use std::time::Duration;

    type Handle = *mut c_void;

    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        id: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        name: [u16; 260],
    }

    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        size: u32,
        faults: u32,
        peak_working_set: usize,
        working_set: usize,
        rest: [usize; 6],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> Handle;
        fn Process32FirstW(snapshot: Handle, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: Handle, entry: *mut Entry) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
        fn CloseHandle(h: Handle) -> i32;
        fn GetProcessTimes(
            h: Handle,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn K32GetProcessMemoryInfo(h: Handle, m: *mut Memory, size: u32) -> i32;
    }

    pub fn processes(root: u32) -> Vec<Process> {
        let mut all = Vec::new();
        // SAFETY: plain calls, with structs laid out and sized as documented.
        unsafe {
            let list = CreateToolhelp32Snapshot(2, 0);
            if list as isize == -1 {
                return all;
            }
            let mut e: Entry = std::mem::zeroed();
            e.size = size_of::<Entry>() as u32;
            let mut more = Process32FirstW(list, &mut e);
            while more != 0 {
                let (id, parent, threads) = (e.id, e.parent, e.threads);
                all.push(Process { id, parent, cpu: Duration::ZERO, bytes: 0, threads });
                more = Process32NextW(list, &mut e);
            }
            CloseHandle(list);
        }
        let mut family = super::family(root, &all);
        for p in &mut family {
            // SAFETY: as above, and the handle is closed right after.
            unsafe {
                let h = OpenProcess(0x1000, 0, p.id);
                if h.is_null() {
                    continue;
                }
                let (mut a, mut b, mut kernel, mut user) = (0u64, 0u64, 0u64, 0u64);
                if GetProcessTimes(h, &mut a, &mut b, &mut kernel, &mut user) != 0 {
                    p.cpu = Duration::from_nanos((kernel + user) * 100);
                }
                let mut m = Memory { size: size_of::<Memory>() as u32, ..Memory::default() };
                if K32GetProcessMemoryInfo(h, &mut m, m.size) != 0 {
                    p.bytes = m.working_set as u64;
                }
                CloseHandle(h);
            }
        }
        family
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families() {
        let p = |id, parent| Process { id, parent, cpu: Duration::ZERO, bytes: 1, threads: 1 };
        // Windows reuses numbers, so there can be loops.
        let all = [p(1, 9), p(2, 1), p(3, 2), p(4, 7), p(9, 3)];
        let ids: Vec<u32> = family(1, &all).iter().map(|p| p.id).collect();
        assert_eq!(ids, [1, 2, 3, 9]);
        assert!(family(5, &all).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn ps() {
        let p = ps_line("  501     1  10240   1:02.50").unwrap();
        assert_eq!((p.id, p.parent, p.bytes), (501, 1, 10240 * 1024));
        assert_eq!(p.cpu, Duration::from_millis(62_500));
    }

    #[test]
    fn sees_a_busy_program() {
        let me = std::process::id();
        let m = Monitor::start(me, Duration::from_millis(200), || 0, || {});
        let start = Instant::now();
        let mut x = 0u64;
        while start.elapsed() < Duration::from_millis(1500) {
            x = std::hint::black_box(x.wrapping_mul(31) + 1);
        }
        let w = m.watched.lock().unwrap();
        assert!(!w.over && w.samples.len() >= 4, "{:?}", w.samples);
        let most = w.samples.iter().map(|s| s.cpu).fold(0.0, f32::max);
        assert!(most > 0.6, "{:?}", w.samples);
        assert!(w.samples.iter().all(|s| s.bytes > 100_000));
    }
}
