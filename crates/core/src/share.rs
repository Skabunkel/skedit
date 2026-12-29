//! Languages people share: fetching and updating them, finding them on GitHub,
//! and profiles, which are repositories that name everything one person uses.
//!
//! Nothing here logs in anywhere or sends anything but a search.

use crate::export::hash;
use crate::json::Json;
use crate::template::{MANIFEST, Origin, Res, Template, Templates, copy_dir, read_calls};
use crate::{builtin, dirs};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use std::{fs, io};

pub const PROFILE: &str = "profile.star";
/// The topic a repository has when it wants to be found.
pub const TOPIC: &str = "skedit-language";
/// Where a template came from, if that was a folder in a repository.
pub const SOURCE: &str = ".source";

/// Text from strangers, without what could draw over the rest of the terminal or
/// show it in another order.
pub fn clean(text: &str) -> String {
    let bad = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    text.chars().map(|c| if bad(c) { ' ' } else { c }).collect()
}

/// A folder that is gone when nobody needs it any more.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = dirs::config().join(format!(".adding-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A repository, a folder in it, and a branch or tag.
#[derive(Debug, PartialEq)]
struct Place {
    url: String,
    dir: String,
    at: Option<String>,
}

fn is_name(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(['.', '-'])
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Whether a path stays in the folder it starts from.
fn is_inside(path: &str) -> bool {
    Path::new(path).components().all(|c| matches!(c, Component::Normal(_)))
}

impl Place {
    /// `github:user/repo/folder@ref`, or any git URL with or without `@ref`.
    fn parse(source: &str) -> Res<Place> {
        if let Some(rest) = source.strip_prefix("github:") {
            let (path, at) = rest.split_once('@').map_or((rest, None), |(p, r)| (p, Some(r)));
            let mut parts = path.trim_matches('/').splitn(3, '/');
            let (user, repo) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let dir = parts.next().unwrap_or("");
            if !is_name(user) || !is_name(repo) || !is_inside(dir) {
                return Err(format!("{source} should look like github:someone/something"));
            }
            return Ok(Place {
                url: format!("https://github.com/{user}/{repo}"),
                dir: dir.into(),
                at: at.map(Into::into),
            });
        }
        // Only an `@` after the last `/` is a ref. `git@host:...` has one too.
        let (url, at) = match source.rsplit_once('@') {
            Some((url, r)) if url.contains('/') && !r.contains(['/', ':']) => (url, Some(r)),
            _ => (source, None),
        };
        if !url.contains(':') {
            return Err(format!("{source} is neither a folder nor a git URL"));
        }
        Ok(Place { url: url.into(), dir: String::new(), at: at.map(Into::into) })
    }

    fn clone(&self, to: &Path) -> Res<()> {
        // A link could lead out of the template, to files that are none of its
        // business. Without support for them they are small text files.
        let mut cmd = Command::new("git");
        cmd.args(["clone", "--quiet", "--depth", "1", "-c", "core.symlinks=false"]);
        if let Some(r) = &self.at {
            cmd.args(["--branch", r]);
        }
        cmd.arg("--").arg(&self.url).arg(to);
        run(cmd).map(|_| ())
    }
}

/// Runs git without letting it ask for passwords. Returns what it printed.
fn run(mut cmd: Command) -> Res<String> {
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    let out = cmd.output().map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => "this needs git, which is not installed".to_string(),
        _ => format!("could not run git: {e}"),
    })?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string());
    }
    Err(format!("git failed: {}", String::from_utf8_lossy(&out.stderr).trim()))
}

fn git(dir: &Path, args: &[&str]) -> Res<String> {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir).args(args);
    run(cmd)
}

/// A template that is here to be looked at, and not in use yet.
pub struct Fetched {
    pub template: Template,
    pub source: String,
    /// Whether it is someone else's, and not a folder of this computer.
    pub is_remote: bool,
    /// The commit, when it is one folder of a repository.
    version: Option<String>,
    _tmp: Temp,
}

/// Gets a template from a folder, a git URL or `github:user/repo`, which can go on
/// with a folder in it. `@ref` picks a branch or tag.
pub fn fetch(source: &str) -> Res<Fetched> {
    let source = source.trim();
    let local = dirs::expand(source);
    let is_remote = !local.is_dir();
    let tmp = Temp::new();
    let mut dir = tmp.0.clone();
    let mut version = None;
    if is_remote {
        let place = Place::parse(source)?;
        place.clone(&tmp.0)?;
        if !place.dir.is_empty() {
            dir = dir.join(&place.dir);
            version = Some(git(&tmp.0, &["rev-parse", "HEAD"])?);
        }
    } else if local.join(MANIFEST).is_file() {
        copy_dir(&local, &tmp.0).map_err(|e| e.to_string())?;
    }
    if !dir.join(MANIFEST).is_file() {
        let more = match dir.join(PROFILE).is_file() {
            true => format!(". It is a profile, for: ske profile use {source}"),
            false => String::new(),
        };
        return Err(format!("{source} has no {MANIFEST} at its top level{more}"));
    }
    let template = Template::load(&dir)?;
    check_name(&template.name)?;
    Ok(Fetched { template, source: source.into(), is_remote, version, _tmp: tmp })
}

/// A template's name becomes a folder name, so it had better be one.
fn check_name(name: &str) -> Res<()> {
    let ok = !name.is_empty()
        && !name.starts_with('.')
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'));
    if ok { Ok(()) } else { Err(format!("\"{}\" is not usable as a template name", clean(name))) }
}

impl Fetched {
    fn place(&self) -> PathBuf {
        let t = &self.template;
        let only_language = t.projects.is_empty() && t.rules.is_empty();
        let base =
            if only_language { dirs::language_templates() } else { dirs::project_templates() };
        base.join(&t.name)
    }

    /// Puts it where templates live. From now on it is used.
    pub fn install(self) -> Res<Template> {
        let to = self.place();
        let name = &self.template.name;
        if to.exists() {
            return Err(format!(
                "a template named \"{name}\" is already installed. Remove it first: ske template rm {name}"
            ));
        }
        put(&self.template.dir, &to)?;
        if self.is_remote {
            remember(&to, &self.source, self.version.as_deref()).map_err(|e| e.to_string())?;
        }
        Template::load(&to)
    }
}

fn put(from: &Path, to: &Path) -> Res<()> {
    let up = to.parent().unwrap_or(to);
    let done = fs::create_dir_all(up).and_then(|()| fs::rename(from, to));
    done.map_err(|e| format!("{}: {e}", to.display()))
}

/// Writes down where a template came from. A repository has room for that where it
/// does not show up as a change.
fn remember(dir: &Path, source: &str, version: Option<&str>) -> io::Result<()> {
    match version {
        Some(v) => {
            let print = builtin::print_of(dir);
            fs::write(dir.join(SOURCE), format!("{source}\n{v}\n{print:016x}\n"))
        }
        None => fs::write(dir.join(".git/skedit"), format!("{source}\n")),
    }
}

/// What to type to get this template again.
pub fn source_of(dir: &Path) -> Option<String> {
    let noted = fs::read_to_string(dir.join(SOURCE))
        .or_else(|_| fs::read_to_string(dir.join(".git/skedit")));
    if let Some(l) = noted.ok().and_then(|t| Some(t.lines().next()?.to_string())) {
        return Some(l);
    }
    if !dir.join(".git").exists() {
        return None;
    }
    let url = git(dir, &["config", "--get", "remote.origin.url"]).ok()?;
    let short = url.strip_prefix("https://github.com/").map(|r| r.trim_end_matches(".git"));
    Some(short.map_or(url.clone(), |r| format!("github:{r}")))
}

/// Whether there can be a newer version of it somewhere.
pub fn can_update(dir: &Path) -> bool {
    dir.join(".git").exists() || dir.join(SOURCE).is_file()
}

/// How getting the latest version of a template went.
#[derive(Clone, Debug, PartialEq)]
pub enum Updated {
    Done(String),
    /// The new version runs these programs, and the one that is here does not.
    /// Nothing has changed yet. `update` it with this version to go on.
    Asks {
        commands: Vec<String>,
        version: String,
    },
}

fn went(name: &str, before: &str, after: &str) -> String {
    let short = |v: &str| v.get(..7).unwrap_or(v).to_string();
    format!("{name}: {} -> {}", short(before), short(after))
}

/// Gets the latest version of a template that came from git. If that can run more
/// than before, it stays as it is until someone agreed to that very version.
pub fn update(t: &Template, agreed: Option<&str>) -> Res<Updated> {
    if t.dir.join(SOURCE).is_file() {
        return renew(t, agreed);
    }
    if !t.dir.join(".git").exists() {
        return Err(format!("\"{}\" did not come from git, nothing to update", t.name));
    }
    pull(&t.dir, &t.name, agreed, &|read| {
        let newer = Template::parse(&read(MANIFEST)?);
        Ok(t.gains(&newer.map_err(|e| format!("the new {}: {e}", t.name))?))
    })
}

type Read<'a> = &'a dyn Fn(&str) -> Res<String>;

/// Moves a repository on to its latest version. `gains` reads files of that version
/// and says what it could run that this one cannot.
fn pull(
    dir: &Path,
    name: &str,
    agreed: Option<&str>,
    gains: &dyn Fn(Read) -> Res<Vec<String>>,
) -> Res<Updated> {
    if git(dir, &["symbolic-ref", "--quiet", "HEAD"]).is_err() {
        return Ok(Updated::Done(format!("{name}: stays at the version you chose")));
    }
    let before = git(dir, &["rev-parse", "HEAD"])?;
    let version = match agreed {
        Some(v) => v.to_string(),
        None => {
            git(dir, &["fetch", "--quiet"])?;
            git(dir, &["rev-parse", "@{upstream}"])?
        }
    };
    if before == version {
        return Ok(Updated::Done(format!("{name}: already up to date")));
    }
    let commands = gains(&|path| git(dir, &["show", &format!("{version}:{path}")]))?;
    if !commands.is_empty() && agreed.is_none() {
        return Ok(Updated::Asks { commands, version });
    }
    git(dir, &["merge", "--quiet", "--ff-only", &version])?;
    let mut said = went(name, &before, &version);
    let range = format!("{before}..{version}");
    if let Ok(log) = git(dir, &["log", "--format=%s", "--max-count=5", &range]) {
        log.lines().for_each(|l| said += &format!("\n  {}", clean(l)));
    }
    Ok(Updated::Done(said))
}

/// `update` for one folder of a repository. There is no history to go by.
fn renew(t: &Template, agreed: Option<&str>) -> Res<Updated> {
    let noted = fs::read_to_string(t.dir.join(SOURCE)).map_err(|e| e.to_string())?;
    let mut lines = noted.lines();
    let mut next = || lines.next().unwrap_or_default();
    let (source, before, print) = (next(), next(), next());
    let new = fetch(source)?;
    let version = new.version.clone().unwrap_or_default();
    if version == before {
        return Ok(Updated::Done(format!("{}: already up to date", t.name)));
    }
    if format!("{:016x}", builtin::print_of(&t.dir)) != print {
        return Err(format!("\"{}\" was changed here, so it stays as it is", t.name));
    }
    let commands = t.gains(&new.template);
    if !commands.is_empty() && agreed != Some(&version) {
        return Ok(Updated::Asks { commands, version });
    }
    let old = Temp::new();
    put(&t.dir, &old.0)?;
    if let Err(e) = put(&new.template.dir, &t.dir) {
        put(&old.0, &t.dir)?;
        return Err(e);
    }
    remember(&t.dir, source, Some(&version)).map_err(|e| e.to_string())?;
    Ok(Updated::Done(went(&t.name, before, &version)))
}

/// Everything one person uses, by name.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub dir: PathBuf,
    /// `./folder` for what is in the profile, and sources of templates elsewhere.
    pub languages: Vec<String>,
}

impl Profile {
    pub fn parse(text: &str) -> Res<Profile> {
        let mut p = Profile::default();
        for mut a in read_calls(text)? {
            if a.call != "profile" {
                return Err(format!("line {}: expected profile(...)", a.line));
            }
            p.languages = a.strs("languages")?;
            if let Some((k, _)) = a.values.first() {
                return Err(format!("line {}: a profile has no `{k}`", a.line));
            }
        }
        for l in &p.languages {
            match l.strip_prefix("./") {
                Some(dir) if !dir.is_empty() && is_inside(dir) => {}
                Some(_) => return Err(format!("`{l}` is not in the profile's folder")),
                None => drop(Place::parse(l)?),
            }
        }
        Ok(p)
    }

    pub fn load(dir: &Path) -> Res<Profile> {
        let path = dir.join(PROFILE);
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let p = Profile::parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Profile { dir: dir.into(), ..p })
    }

    /// The one in use on this computer.
    pub fn mine() -> Option<Res<Profile>> {
        let dir = dirs::profile();
        dir.join(PROFILE).is_file().then(|| Profile::load(&dir))
    }

    /// The folders of templates that are in the profile.
    pub fn own(&self) -> impl Iterator<Item = PathBuf> {
        self.languages.iter().filter_map(|l| Some(self.dir.join(l.strip_prefix("./")?)))
    }

    pub fn others(&self) -> impl Iterator<Item = &String> {
        self.languages.iter().filter(|l| !l.starts_with("./"))
    }

    /// What the profile names and this computer does not have.
    pub fn missing(&self, have: &Templates) -> Vec<String> {
        let have: Vec<String> = have.all.iter().filter_map(|t| source_of(&t.dir)).collect();
        self.others().filter(|l| !have.contains(l)).cloned().collect()
    }

    /// What would be lost with the folder.
    pub fn only_here(&self) -> Option<&'static str> {
        if !self.dir.join(".git").exists() {
            return Some("It is not in a repository, so this is the only copy.");
        }
        if git(&self.dir, &["status", "--porcelain"]).is_ok_and(|s| !s.is_empty()) {
            return Some("It has changes that were not committed.");
        }
        let ahead = git(&self.dir, &["log", "--format=%h", "@{upstream}..HEAD"]);
        (!ahead.is_ok_and(|s| s.is_empty())).then_some("It has commits that were not pushed.")
    }

    /// Gets the latest version of the profile itself.
    pub fn update(&self, agreed: Option<&str>) -> Res<Updated> {
        if !self.dir.join(".git").exists() {
            return Err("your profile did not come from git, nothing to update".into());
        }
        pull(&self.dir, "profile", agreed, &|read| {
            let new = Profile::parse(&read(PROFILE)?)?;
            let mut all = Vec::new();
            for l in new.languages.iter().filter_map(|l| l.strip_prefix("./")) {
                let newer = Template::parse(&read(&format!("{l}/{MANIFEST}"))?)?;
                let old = Template::load(&self.dir.join(l)).unwrap_or_default();
                all.extend(old.gains(&newer));
            }
            Ok(all)
        })
    }
}

/// A profile that is here to be looked at, with all it needs.
pub struct Plan {
    pub source: String,
    pub own: Vec<Template>,
    pub others: Vec<Fetched>,
    /// What could not be had. The rest works without it.
    pub trouble: Vec<String>,
    tmp: Temp,
}

/// Gets someone's profile. `github:name` is short for `github:name/skedit`.
pub fn fetch_profile(source: &str) -> Res<Plan> {
    if dirs::profile().exists() {
        return Err("you have a profile already. To take another one: ske profile rm".into());
    }
    let source = match source.trim().strip_prefix("github:") {
        Some(name) if is_name(name) => format!("github:{name}/skedit"),
        _ => source.trim().to_string(),
    };
    let place = Place::parse(&source)?;
    if !place.dir.is_empty() {
        return Err("a profile is a repository of its own".into());
    }
    let tmp = Temp::new();
    place.clone(&tmp.0)?;
    if !tmp.0.join(PROFILE).is_file() {
        return Err(format!("{source} has no {PROFILE}"));
    }
    let profile = Profile::load(&tmp.0)?;
    let (mut own, mut others, mut trouble) = (vec![], vec![], vec![]);
    for dir in profile.own() {
        match Template::load(&dir) {
            Ok(t) => own.push(t),
            Err(e) => trouble.push(e),
        }
    }
    for l in profile.others() {
        match fetch(l) {
            Ok(f) => others.push(f),
            Err(e) => trouble.push(e),
        }
    }
    Ok(Plan { source, own, others, trouble, tmp })
}

impl Plan {
    pub fn templates(&self) -> impl Iterator<Item = &Template> {
        self.own.iter().chain(self.others.iter().map(|f| &f.template))
    }

    /// Puts all of it in place. Returns what was not needed or did not work.
    pub fn install(self) -> Res<Vec<String>> {
        let dir = dirs::profile();
        if dir.exists() {
            return Err("you have a profile already".into());
        }
        put(&self.tmp.0, &dir)?;
        remember(&dir, &self.source, None).map_err(|e| e.to_string())?;
        let mut said = self.trouble.clone();
        for f in self.others {
            let name = f.template.name.clone();
            if f.place().exists() {
                said.push(format!("{name} was here already and stays as it is"));
            } else if let Err(e) = f.install() {
                said.push(e);
            }
        }
        Ok(said)
    }
}

/// Makes a profile out of what is here: templates made on this computer move into
/// it, and the ones from elsewhere are named. Returns what is in it.
pub fn new_profile(have: &Templates) -> Res<Profile> {
    let dir = dirs::profile();
    if dir.exists() {
        return Err(format!("there is one already, in {}", dirs::shorten(&dir)));
    }
    let mut languages = Vec::new();
    let mut moves = Vec::new();
    for t in &have.all {
        match t.origin {
            Origin::Own => {
                check_name(&t.name)?;
                languages.push(format!("./languages/{}", t.name));
                moves.push((&t.dir, dir.join("languages").join(&t.name)));
            }
            Origin::Shared => languages.extend(source_of(&t.dir)),
            Origin::Bundled => {}
        }
    }
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let lines: String = languages.iter().map(|l| format!("        \"{l}\",\n")).collect();
    let text = format!(
        "# Everything I use in skedit. Someone else gets it with\n\
         #     ske profile use github:<me>\n\
         profile(\n    languages = [\n{lines}    ],\n)\n"
    );
    fs::write(dir.join(PROFILE), text).map_err(|e| e.to_string())?;
    for (from, to) in moves {
        put(from, &to)?;
        // Now it is not one of ours that was changed, but its own thing.
        let _ = fs::remove_file(to.join(builtin::MARK));
    }
    Profile::load(&dir)
}

/// How to put a new profile on GitHub. That is for people to do, not for us.
pub fn how_to_publish(dir: &Path) -> String {
    format!(
        "cd \"{}\"\n\
         git init -b main\n\
         git add -A\n\
         git commit -m \"My skedit profile\"\n\
         git remote add origin https://github.com/YOUR-NAME/skedit.git\n\
         git push -u origin main\n",
        dir.display()
    )
}

/// Something a search came up with.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub source: String,
    pub about: String,
    pub stars: u64,
    pub link: String,
}

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// Looks on GitHub for languages by any word, or with `@name` for all that one
/// person shares. Answers are remembered for a day.
pub fn find(text: &str) -> Res<Vec<Hit>> {
    let text = text.trim();
    let Some(user) = text.strip_prefix('@') else { return search(text, "") };
    if !is_name(user) {
        return Err(format!("\"{user}\" is not a name on GitHub"));
    }
    let url = format!("https://raw.githubusercontent.com/{user}/skedit/HEAD/{PROFILE}");
    let mut hits = match web(&url)? {
        (200, text) => in_profile(user, &Profile::parse(&text)?),
        _ => vec![],
    };
    for h in search("", user)? {
        if !hits.iter().any(|x| x.source == h.source) {
            hits.push(h);
        }
    }
    Ok(hits)
}

fn in_profile(user: &str, p: &Profile) -> Vec<Hit> {
    let hit = |l: &String| {
        let source = match l.strip_prefix("./") {
            Some(dir) => format!("github:{user}/skedit/{dir}"),
            None => l.clone(),
        };
        let page = source.strip_prefix("github:").map(|s| s.split('@').next().unwrap_or(s));
        let repo = page.map(|p| p.splitn(3, '/').take(2).collect::<Vec<_>>().join("/"));
        let link = repo.map_or(String::new(), |r| format!("https://github.com/{r}"));
        Hit { source, about: format!("in the profile of {user}"), stars: 0, link }
    };
    p.languages.iter().map(hit).collect()
}

fn search(words: &str, user: &str) -> Res<Vec<Hit>> {
    let mut q = format!("topic:{TOPIC}");
    // Words are only words. `user:` and the like would be asking for more.
    for w in words.split(|c: char| c.is_whitespace() || c == ':').filter(|w| !w.is_empty()) {
        q += &format!(" {}", w.trim_start_matches('.'));
    }
    if !user.is_empty() {
        q += &format!(" user:{user}");
    }
    let q = escape(&q);
    let url = format!("https://api.github.com/search/repositories?per_page=50&q={q}");
    match web(&url)? {
        (200, text) => read_hits(&text),
        (403 | 429, _) => Err("GitHub allows 10 searches a minute. Try again in a moment".into()),
        // The way it says that there is no such user.
        (422, _) => Ok(vec![]),
        (code, _) => Err(format!("GitHub said {code}")),
    }
}

fn escape(text: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
    let one = |b: u8| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") };
    text.bytes().map(one).collect()
}

fn read_hits(text: &str) -> Res<Vec<Hit>> {
    let j = Json::parse(text).map_err(|e| format!("GitHub said something odd: {e}"))?;
    let hit = |i: &Json| {
        let name = i.get("full_name").str()?;
        let (user, repo) = name.split_once('/')?;
        (is_name(user) && is_name(repo)).then(|| Hit {
            source: format!("github:{name}"),
            about: clean(i.get("description").str().unwrap_or_default()),
            stars: i.get("stargazers_count").num().unwrap_or(0.0) as u64,
            link: format!("https://github.com/{name}"),
        })
    };
    Ok(j.get("items").arr().iter().filter_map(hit).collect())
}

/// Gets a page with `curl`, which every system has these days. That saves us from
/// carrying our own copy of all the cryptography it takes.
fn web(url: &str) -> Res<(u16, String)> {
    let kept = dirs::generated().join("web").join(format!("{:016x}", hash(url.bytes())));
    let age = fs::metadata(&kept).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
    if age.is_some_and(|a| a < DAY)
        && let Ok(text) = fs::read_to_string(&kept)
    {
        return Ok((200, text));
    }
    let out = Command::new("curl")
        .args(["--silent", "--show-error", "--location", "--proto", "=https"])
        .args(["--max-time", "15", "--max-filesize", "5000000", "--user-agent", "skedit"])
        .args(["--write-out", "\n%{http_code}", "--url", url])
        .output();
    let out = out.map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => {
            "searching needs curl, which is not installed. Adding by address works without it"
                .to_string()
        }
        _ => format!("could not run curl: {e}"),
    })?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", &text));
    let code = code.trim().parse().unwrap_or(0);
    if code == 200 {
        // Only to be faster next time.
        let _ = kept.parent().map(fs::create_dir_all);
        let _ = fs::write(&kept, body);
    }
    Ok((code, body.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sources() {
        let place = |s: &str| Place::parse(s).map(|p| (p.url, p.dir, p.at.unwrap_or_default()));
        let ok = |a: &str, b: &str, c: &str| Ok((a.into(), b.into(), c.into()));
        assert_eq!(place("github:a/b"), ok("https://github.com/a/b", "", ""));
        assert_eq!(place("github:a/b/c/d@v2"), ok("https://github.com/a/b", "c/d", "v2"));
        assert_eq!(place("git@host:a/b.git"), ok("git@host:a/b.git", "", ""));
        assert_eq!(place("https://x.org/b@v1"), ok("https://x.org/b", "", "v1"));
        for bad in ["github:a", "github:a/b/../..", "github:-a/b", "github:a/b c", "some/folder"] {
            assert!(place(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn profiles() {
        let p = "profile(languages = [\"./languages/x\", \"github:a/b@v1\"])";
        let p = Profile::parse(p).unwrap();
        let hits = in_profile("me", &p);
        assert_eq!(hits[0].source, "github:me/skedit/languages/x");
        assert_eq!(
            (hits[1].source.as_str(), hits[1].link.as_str()),
            ("github:a/b@v1", "https://github.com/a/b")
        );
        for bad in ["./../x", "./", "/etc", "~/x"] {
            assert!(Profile::parse(&format!("profile(languages = [\"{bad}\"])")).is_err(), "{bad}");
        }
        assert!(Profile::parse("profile(run = \"x\")").unwrap_err().contains("no `run`"));
        assert!(Profile::parse("template(name = \"x\")").is_err());
    }

    #[test]
    fn answers_from_github() {
        let text = r#"{"items": [
            {"full_name": "a/zig", "description": "Zig \u001b[2J for\u202e skedit", "stargazers_count": 7},
            {"full_name": "a/b;rm", "description": null},
            {"full_name": "c/d", "description": null}]}"#;
        let hits = read_hits(text).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!((hits[0].source.as_str(), hits[0].stars), ("github:a/zig", 7));
        assert_eq!(hits[0].about, "Zig  [2J for  skedit");
        assert_eq!(escape("topic:x C++ é"), "topic%3Ax%20C%2B%2B%20%C3%A9");
        assert!(read_hits("<html>").is_err());
    }
}
