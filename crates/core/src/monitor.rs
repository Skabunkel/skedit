//! How busy a program is, and how much memory it has. Includes programs that it
//! started itself.

use std::collections::HashMap;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// Seconds since the start, without those it was held by a debugger.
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
    /// Whether the program stands still, and since when. Gone means we can stop.
    tell: Sender<(bool, Instant)>,
}

/// More than this and half are dropped, evenly.
const MOST: usize = 4000;

/// The system counts processor time in steps of 10 ms. Over less time than this
/// it says nothing.
const LEAST: Duration = Duration::from_millis(100);

/// Goes on only while the program does.
struct Clock {
    before: Duration,
    since: Option<Instant>,
    /// What it said last.
    said: Duration,
}

impl Clock {
    fn now(&mut self) -> Duration {
        self.said = self.before + self.since.map_or(Duration::ZERO, |s| s.elapsed());
        self.said
    }

    fn hold(&mut self, still: bool, at: Instant) {
        if let Some(s) = self.since.take() {
            self.before += at.saturating_duration_since(s);
            // Word of it can come late, when we have looked since. Never go back.
            self.before = self.before.max(self.said);
        }
        self.since = (!still).then_some(at);
    }
}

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
        let (tell, told) = channel();
        let theirs = watched.clone();
        thread::spawn(move || {
            let begin = Instant::now();
            let mut clock =
                Clock { before: Duration::ZERO, since: Some(begin), said: Duration::ZERO };
            // Processor time of each process when we last looked.
            let mut old: Option<HashMap<u32, Duration>> = None;
            // What was used since `from`, and the share that was the last time.
            let (mut used, mut from, mut cpu) = (Duration::ZERO, Duration::ZERO, 0.0);
            let mut wait = Duration::ZERO;
            loop {
                let still = clock.since.is_none();
                let word = match still {
                    true => told.recv().map_err(|_| RecvTimeoutError::Disconnected),
                    false => told.recv_timeout(wait),
                };
                let goes_on = match word {
                    Ok((s, _)) if s == still => continue,
                    Ok((s, at)) => {
                        clock.hold(s, at);
                        !s
                    }
                    Err(RecvTimeoutError::Timeout) => false,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let family = family(pid, &processes(pid));
                let still = clock.since.is_none();
                // Not for long: a program can also start itself once more.
                if !still
                    && begin.elapsed() < Duration::from_secs(1)
                    && family.first().is_some_and(is_copy)
                {
                    wait = Duration::from_millis(5);
                    continue;
                }
                let over = family.is_empty();
                let now = clock.now();
                // Who was not there before started from nothing.
                let new = |p: &Process| {
                    let before = old.as_ref().and_then(|o| o.get(&p.id).copied());
                    p.cpu.saturating_sub(before.unwrap_or_default())
                };
                // The first time there is nothing to compare with. And what others
                // did while the program stood still does not count.
                let first = old.is_none();
                if first {
                    from = now;
                } else if !goes_on {
                    used += family.iter().map(new).sum::<Duration>();
                }
                old = Some(family.iter().map(|p| (p.id, p.cpu)).collect());
                if goes_on && !over {
                    wait = every;
                    continue;
                }
                if now - from >= LEAST {
                    cpu = used.as_secs_f32() / (now - from).as_secs_f32();
                    (used, from) = (Duration::ZERO, now);
                }
                let mut sample = Sample { at: now.as_secs_f32(), cpu, ..Sample::default() };
                for p in &family {
                    sample.bytes += p.bytes;
                    sample.threads += p.threads;
                    sample.processes += 1;
                }
                sample.bytes = sample.bytes.saturating_sub(less());
                if let Ok(mut w) = theirs.lock() {
                    w.over = over;
                    // When it stands still there is no better one to come.
                    if !over && (!first || still) {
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
                wait = if first { every / 5 } else { every };
            }
        });
        Monitor { pid, watched, tell }
    }

    /// Says that the program stands still, or goes on. It is looked at once more when
    /// it stops, and then its time stands still too.
    pub fn hold(&self, still: bool) {
        // Nobody listens once the program is gone.
        let _ = self.tell.send((still, Instant::now()));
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

    #[test]
    fn the_clock_never_goes_back() {
        let begin = Instant::now() - Duration::from_secs(10);
        let mut c = Clock { before: Duration::ZERO, since: Some(begin), said: Duration::ZERO };
        let now = c.now();
        // It stopped before we looked, and we hear of it after.
        c.hold(true, begin + Duration::from_secs(9));
        assert_eq!((c.now(), c.now()), (now, now));
        let on = begin + Duration::from_secs(9);
        c.hold(false, on);
        c.hold(true, on + Duration::from_secs(2));
        assert_eq!(c.now(), now + Duration::from_secs(2));
    }

    fn samples(m: &Monitor) -> Vec<Sample> {
        m.watched.lock().unwrap().samples.clone()
    }

    fn at_least(m: &Monitor, n: usize) -> Vec<Sample> {
        let start = Instant::now();
        while samples(m).len() < n {
            assert!(start.elapsed() < Duration::from_secs(20), "{:?}", samples(m));
            thread::sleep(Duration::from_millis(5));
        }
        samples(m)
    }

    /// Waits until nothing new came in for a while.
    fn settled(m: &Monitor) -> Vec<Sample> {
        let start = Instant::now();
        loop {
            let before = samples(m);
            thread::sleep(Duration::from_millis(500));
            if samples(m) == before {
                return before;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "it goes on and on");
        }
    }

    #[test]
    fn time_stands_still_with_the_program() {
        let m = Monitor::start(std::process::id(), Duration::from_millis(50), || 0, || {});
        let before = at_least(&m, 3).len();
        m.hold(true);
        let held = settled(&m);
        assert!(held.len() > before, "nothing of the moment it stopped");
        // Gone and stopped again: a step in a debugger.
        m.hold(false);
        m.hold(true);
        let step = settled(&m);
        assert_eq!(step.len(), held.len() + 1);

        let on = Instant::now();
        m.hold(false);
        let after = at_least(&m, step.len() + 2);
        let went = after.last().unwrap().at - held.last().unwrap().at;
        // Without the second or more that it stood still.
        assert!(went > 0.0 && went <= on.elapsed().as_secs_f32() + 0.1, "{went} {after:?}");
        assert!(after.is_sorted_by_key(|s| s.at), "{after:?}");
    }

    #[test]
    fn held_before_the_first_look() {
        let m = Monitor::start(std::process::id(), Duration::from_secs(9), || 0, || {});
        m.hold(true);
        at_least(&m, 1);
        let all = settled(&m);
        assert!(all.len() == 1 && all[0].bytes > 100_000, "{all:?}");
    }
}
