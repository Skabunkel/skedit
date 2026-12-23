//! What holds a program's memory, while it runs.
//!
//! The program is started with a small library of ours loaded into it, which
//! stands in for `malloc` and friends (`heap/heap.c`). It writes to a file that we
//! read. That works on Linux with glibc, whatever the language.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

const LIBRARY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/heap.so"));

// The layout from heap.c.
const MAGIC: u64 = 0x3170_6165_6864_6b73;
const SITES: usize = 16384;
const FRAMES: usize = 28;
const HEAD: usize = 64;
const SITE: usize = 8 * (7 + FRAMES);
const POINTERS: usize = 65536 * 16;
const SIZE: usize = HEAD + SITES * SITE + POINTERS * (8 + 16);

/// Whether this works here at all.
pub fn available() -> bool {
    !LIBRARY.is_empty()
}

/// A place in the source.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Spot {
    pub function: String,
    pub path: Option<PathBuf>,
    /// From zero.
    pub line: u32,
}

/// One place where memory is asked for. All numbers are estimates once the program
/// has made more than some ten thousands of allocations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Site {
    pub live_bytes: u64,
    pub live_count: u64,
    pub all_bytes: u64,
    pub all_count: u64,
    /// Innermost first.
    pub calls: Vec<Spot>,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// These three are exact.
    pub live: u64,
    pub allocated: u64,
    pub count: u64,
    /// The largest first.
    pub sites: Vec<Site>,
}

struct Map {
    start: u64,
    end: u64,
    /// What to take off an address to get to the one in the file.
    base: u64,
    path: PathBuf,
}

pub struct Heap {
    path: PathBuf,
    file: File,
    root: PathBuf,
    maps: Vec<Map>,
    names: HashMap<u64, Vec<Spot>>,
}

fn u(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes)
}

impl Heap {
    /// Gets things ready for one run. `root` is where relative paths in debug info
    /// start from.
    pub fn prepare(root: &Path) -> Result<Heap, String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        if !available() {
            return Err("Looking at memory works on Linux with glibc only".into());
        }
        // In memory if possible: it changes all the time.
        let shm = Path::new("/dev/shm");
        let dir = if shm.is_dir() { shm.to_path_buf() } else { std::env::temp_dir() };
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("skedit-heap-{}-{n}", std::process::id()));
        let make = || -> std::io::Result<File> {
            let _ = fs::remove_file(&path);
            let mut open = OpenOptions::new();
            open.read(true).write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
            let mut f = open.open(&path)?;
            f.set_len(SIZE as u64)?;
            f.write_all(&MAGIC.to_le_bytes())?;
            f.write_all(&0u64.to_le_bytes())?;
            f.write_all(&1u64.to_le_bytes())?;
            fs::write(library(&path), LIBRARY)?;
            Ok(f)
        };
        let file = make().map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Heap { path, file, root: root.into(), maps: vec![], names: HashMap::new() })
    }

    /// Tells how much memory writing it all down takes. That is in the program, but
    /// not of it.
    pub fn size(&self) -> impl Fn() -> u64 + Send + 'static {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let path = self.path.clone();
        #[cfg(unix)]
        // Only what was written to takes room.
        let size = move || std::fs::metadata(&path).map_or(0, |m| m.blocks() * 512);
        #[cfg(not(unix))]
        let size = move || std::fs::metadata(&path).map_or(0, |m| m.len());
        size
    }

    /// What the program has to be started with.
    pub fn env(&self) -> Vec<(String, String)> {
        let ours = library(&self.path).display().to_string();
        let preload = match std::env::var("LD_PRELOAD") {
            Ok(p) if !p.is_empty() => format!("{ours}:{p}"),
            _ => ours,
        };
        let path = self.path.display().to_string();
        vec![("LD_PRELOAD".into(), preload), ("SKEDIT_HEAP".into(), path)]
    }

    /// Reads what there is by now. Takes a while when there are new names to look
    /// up, so do it on a thread of its own.
    pub fn read(&mut self) -> Result<Report, String> {
        let mut b = vec![0; HEAD + SITES * SITE];
        self.file
            .seek(SeekFrom::Start(0))
            .and_then(|_| self.file.read_exact(&mut b))
            .map_err(|e| e.to_string())?;
        let pid = u(&b, 8);
        if pid == 0 {
            return Err("The program has not started yet, or does not use glibc".into());
        }
        let mut raw = Vec::new();
        for s in b[HEAD..].as_chunks::<SITE>().0.iter().filter(|s| u(*s, 8) == 1) {
            let depth = (u(s, 48) as usize).min(FRAMES);
            let frames: Vec<u64> = (0..depth).map(|i| u(s, 56 + i * 8)).collect();
            // Two threads can be half way through.
            let n = |at| (u(s, at) as i64).max(0) as u64;
            let site = Site {
                live_bytes: n(16),
                live_count: n(24),
                all_bytes: n(32),
                all_count: n(40),
                calls: vec![],
            };
            raw.push((site, frames));
        }
        self.look_up(pid, raw.iter().flat_map(|(_, f)| f));
        let mut sites: Vec<Site> = raw
            .into_iter()
            .map(|(mut s, f)| {
                s.calls = f.iter().filter_map(|a| self.names.get(a)).flatten().cloned().collect();
                s
            })
            .collect();
        sites.sort_by(|a, b| b.live_bytes.cmp(&a.live_bytes).then(b.all_bytes.cmp(&a.all_bytes)));
        Ok(Report {
            live: u(&b, 40).saturating_sub(u(&b, 48)),
            allocated: u(&b, 40),
            count: u(&b, 56),
            sites,
        })
    }

    fn look_up<'a>(&mut self, pid: u64, all: impl Iterator<Item = &'a u64>) {
        let new: HashSet<u64> = all.filter(|a| !self.names.contains_key(a)).copied().collect();
        if new.is_empty() {
            return;
        }
        let known = |maps: &[Map], a: u64| maps.iter().any(|m| (m.start..m.end).contains(&a));
        if !new.iter().all(|a| known(&self.maps, *a)) {
            // Once the program is gone, there is what it left us.
            let live = fs::read_to_string(format!("/proc/{pid}/maps")).ok();
            let text = live.filter(|t| !t.is_empty());
            let text = text.or_else(|| fs::read_to_string(maps(&self.path)).ok());
            if let Some(m) = text.map(|t| read_maps(&t)).filter(|m| !m.is_empty()) {
                self.maps = m;
            }
        }
        let mut per: HashMap<usize, Vec<u64>> = HashMap::new();
        for a in new {
            match self.maps.iter().position(|m| (m.start..m.end).contains(&a)) {
                Some(i) => {
                    // All parts of one file go together.
                    let path = &self.maps[i].path;
                    let i = self.maps.iter().position(|m| m.path == *path).unwrap_or(i);
                    per.entry(i).or_default().push(a);
                }
                None => drop(self.names.insert(a, vec![])),
            }
        }
        for (i, addresses) in per {
            let m = &self.maps[i];
            // Return addresses are just after the call.
            let inside: Vec<u64> = addresses.iter().map(|a| (a - m.base) - 1).collect();
            let found = symbols(&m.path, &inside, &self.root);
            for (i, a) in addresses.iter().enumerate() {
                let spots = found.get(i).cloned().unwrap_or_default();
                self.names.insert(*a, spots);
            }
        }
    }
}

impl Drop for Heap {
    fn drop(&mut self) {
        for p in [self.path.clone(), library(&self.path), maps(&self.path)] {
            let _ = fs::remove_file(p);
        }
    }
}

fn library(path: &Path) -> PathBuf {
    path.with_extension("so")
}

fn maps(path: &Path) -> PathBuf {
    path.with_extension("maps")
}

fn read_maps(text: &str) -> Vec<Map> {
    let mut out: Vec<Map> = Vec::new();
    let mut fixed: HashMap<PathBuf, bool> = HashMap::new();
    for line in text.lines() {
        // 7f12-7f13 r-xp 00001000 08:01 123    /usr/lib/libc.so.6
        let mut f = line.split_ascii_whitespace();
        let (Some(range), Some(_), Some(offset)) = (f.next(), f.next(), f.next()) else { continue };
        let Some(at) = line.find('/') else { continue };
        let path = PathBuf::from(line[at..].trim_end_matches(" (deleted)"));
        let hex = |s: &str| u64::from_str_radix(s, 16).ok();
        let Some((start, end)) = range.split_once('-') else { continue };
        let (Some(start), Some(end), Some(offset)) = (hex(start), hex(end), hex(offset)) else {
            continue;
        };
        let fixed = *fixed.entry(path.clone()).or_insert_with(|| is_fixed(&path));
        let first = out.iter().find(|m| m.path == path).map(|m| m.base);
        let base = if fixed { 0 } else { first.unwrap_or(start.saturating_sub(offset)) };
        out.push(Map { start, end, base, path });
    }
    out
}

/// Whether a program is always loaded at the address it was linked for.
fn is_fixed(path: &Path) -> bool {
    let mut head = [0; 18];
    let read = File::open(path).and_then(|mut f| f.read_exact(&mut head));
    read.is_ok() && head.starts_with(b"\x7fELF") && u16::from_le_bytes([head[16], head[17]]) == 2
}

/// Names for addresses in a file, with calls that were inlined.
fn symbols(file: &Path, addresses: &[u64], root: &Path) -> Vec<Vec<Spot>> {
    let list: String = addresses.iter().map(|a| format!("{a:#x}\n")).collect();
    for tool in ["llvm-addr2line", "addr2line"] {
        let child = Command::new(tool)
            .args(["-a", "-f", "-i", "-C", "-e"])
            .arg(file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let Ok(mut child) = child else { continue };
        let Some(mut stdin) = child.stdin.take() else { continue };
        let list = list.clone();
        // On the side, or it would stop reading when nobody reads what it writes.
        let writer = std::thread::spawn(move || stdin.write_all(list.as_bytes()));
        let out = child.wait_with_output();
        let _ = writer.join();
        if let Ok(o) = out.as_ref()
            && o.status.success()
        {
            return read_symbols(&String::from_utf8_lossy(&o.stdout), root);
        }
    }
    vec![]
}

fn read_symbols(text: &str, root: &Path) -> Vec<Vec<Spot>> {
    let mut out: Vec<Vec<Spot>> = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        if l.starts_with("0x") {
            out.push(vec![]);
            continue;
        }
        let Some(at) = lines.next() else { break };
        let at = at.split(" (").next().unwrap_or(at);
        let (path, line) = at.rsplit_once(':').unwrap_or((at, "0"));
        let path = path.strip_prefix("./").unwrap_or(path);
        let line = line.parse::<u32>().unwrap_or(0);
        let known = !path.starts_with('?') && line > 0;
        if let Some(last) = out.last_mut().filter(|_| known || !l.starts_with('?')) {
            last.push(Spot {
                function: l.to_string(),
                path: known.then(|| root.join(path)),
                line: line.saturating_sub(1),
            });
        }
    }
    out
}

/// Adds sites up by the innermost call that is `ours`: that is the line someone
/// can do something about. The rest goes by what it was called from first.
pub fn by_line(sites: &[Site], ours: impl Fn(&Path) -> bool) -> Vec<Site> {
    let mut sums: Vec<Site> = Vec::new();
    let mut index: HashMap<Option<Spot>, usize> = HashMap::new();
    for s in sites {
        let mine = s.calls.iter().position(|c| c.path.as_deref().is_some_and(&ours));
        let calls = match mine {
            Some(i) => &s.calls[i..],
            None => {
                // `malloc` and its wrappers all look the same.
                let plumbing = |c: &Spot| {
                    let f = c.function.as_str();
                    ["alloc::", "<alloc::", "__rust", "__rdl", "operator new", "std::allocator"]
                        .iter()
                        .any(|p| f.starts_with(p))
                };
                let i = s.calls.iter().position(|c| !plumbing(c)).unwrap_or(0);
                s.calls.get(i..).unwrap_or_default()
            }
        };
        let i = *index.entry(calls.first().cloned()).or_insert_with(|| {
            sums.push(Site { calls: calls.to_vec(), ..Site::default() });
            sums.len() - 1
        });
        let sum = &mut sums[i];
        sum.live_bytes += s.live_bytes;
        sum.live_count += s.live_count;
        sum.all_bytes += s.all_bytes;
        sum.all_count += s.all_count;
    }
    sums.sort_by(|a, b| b.live_bytes.cmp(&a.live_bytes).then(b.all_bytes.cmp(&a.all_bytes)));
    sums
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_and_symbols() {
        let m = read_maps(
            "7f00a000-7f00b000 r--p 00000000 08:01 12  /no/such/lib a.so\n\
             7f00b000-7f00d000 r-xp 00001000 08:01 12  /no/such/lib a.so (deleted)\n\
             7ffd0000-7ffe0000 rw-p 00000000 00:00 0  [stack]\n",
        );
        assert_eq!(m.len(), 2);
        assert_eq!((m[1].base, m[1].path.to_str()), (0x7f00a000, Some("/no/such/lib a.so")));

        let s = read_symbols(
            "0x1149\ninner\n./src/a.c:4\nmain\n/abs/b.c:12 (discriminator 3)\n0x1\n??\n??:0\n\
             0x2\nputs\n??:?\n",
            Path::new("/ws"),
        );
        let spot = |f: &str, p: Option<&str>, line| Spot {
            function: f.into(),
            path: p.map(PathBuf::from),
            line,
        };
        assert_eq!(
            s[0],
            [spot("inner", Some("/ws/src/a.c"), 3), spot("main", Some("/abs/b.c"), 11)]
        );
        assert_eq!((s[1].len(), &s[2][..]), (0, &[spot("puts", None, 0)][..]));

        let site =
            |calls: &[Spot], n| Site { live_bytes: n, calls: calls.to_vec(), ..Site::default() };
        let (lib, ours) = (spot("lib", Some("/lib/x.c"), 1), spot("f", Some("/ws/a.c"), 2));
        let all = [
            site(&[lib.clone(), ours.clone()], 5),
            site(std::slice::from_ref(&ours), 2),
            site(&[lib], 6),
        ];
        let sums = by_line(&all, |p| p.starts_with("/ws"));
        assert_eq!((sums[0].live_bytes, &sums[0].calls[0]), (7, &ours));
        assert_eq!(sums.len(), 2);
    }
}
