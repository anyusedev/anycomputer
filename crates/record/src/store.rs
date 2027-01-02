//! Writing a record.
//!
//! Nothing here may leave a record that looks tampered with after a crash or a
//! power cut. So the `key` file, which is replaced in one step, always comes
//! first and holds a copy of the entry that is about to go into the log.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::entry::{self, Checkpoint, Entry, Event, Hash, Picture, Why};
use crate::picture::ViewingPublicKey;

const LOG: &str = "log";
const KEY: &str = "key";
const PICTURES: &str = "pictures";
const CLEAN_EVERY: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("there is a record here already")]
    Exists,
    #[error("another program is using this record")]
    InUse,
    /// Someone changed it. Going on would hide that, so keep it for checking
    /// and start a new one.
    #[error("the record was changed from outside: {0}")]
    Changed(&'static str),
}

/// A record that this process adds to.
pub struct Record {
    dir: PathBuf,
    id: Hash,
    viewing_key: ViewingPublicKey,
    /// How long pictures are kept. `None` means until someone deletes them.
    keep_for: Option<Duration>,
    state: Mutex<State>,
}

struct State {
    /// Also keeps other programs from using the record.
    log: File,
    /// How much of the log is surely whole.
    log_len: u64,
    /// The last line. If `unwritten`, it isn't in the log yet.
    last: String,
    unwritten: bool,
    n: u64,
    next: SigningKey,
    /// The pictures that are still there, and when they were last used.
    pictures: HashMap<String, u64>,
    /// The last picture as it was before encryption, so as not to keep the same
    /// one twice.
    latest: Option<(Hash, Picture)>,
    /// When old pictures were last looked for.
    cleaned: Option<Instant>,
}

/// What is in the `key` file.
#[derive(Serialize, Deserialize)]
struct Saved {
    next: String,
    last: String,
}

impl Record {
    /// Start a new record in `dir`, which must not have one yet.
    pub fn create(dir: &Path, viewing_key: &ViewingPublicKey) -> Result<Self, Error> {
        fs::create_dir_all(dir.join(PICTURES))?;
        private(dir, 0o700)?;
        if dir.join(KEY).exists() {
            return Err(Error::Exists);
        }
        let log = match OpenOptions::new().append(true).create_new(true).open(dir.join(LOG)) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(Error::Exists),
            log => log?,
        };
        lock(&log)?;
        let (first, next) = (new_key()?, new_key()?);
        let event =
            Event::Created { key: entry::encode(first.verifying_key().as_bytes()), viewing_key: viewing_key.to_text() };
        let last = line(0, String::new(), &event, &first, &next);
        let id = entry::hash(&last);
        let mut state = State {
            log,
            log_len: 0,
            last,
            unwritten: true,
            n: 0,
            next,
            pictures: HashMap::new(),
            latest: None,
            cleaned: None,
        };
        save(dir, &state.last, &state.next)?;
        state.finish()?;
        Ok(Self { dir: dir.into(), id, viewing_key: viewing_key.clone(), keep_for: None, state: Mutex::new(state) })
    }

    /// Go on with the record in `dir`. This looks only at its end: use
    /// [`verify`](crate::verify) to check all of it.
    pub fn open(dir: &Path) -> Result<Self, Error> {
        let saved: Saved = serde_json::from_slice(&fs::read(dir.join(KEY))?)
            .map_err(|_| Error::Changed("its key file can't be read"))?;
        let next = entry::decode(&saved.next).map(|k| SigningKey::from_bytes(&k));
        let next = next.ok_or(Error::Changed("its key file can't be read"))?;

        let log = OpenOptions::new().append(true).open(dir.join(LOG))?;
        lock(&log)?;
        let text = fs::read(dir.join(LOG))?;
        // The last line may be cut off, or not there yet.
        let whole = text.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let (whole, cut_off) = text.split_at(whole);
        let whole = str::from_utf8(whole).map_err(|_| Error::Changed("it isn't text"))?;
        if !saved.last.as_bytes().starts_with(cut_off) {
            return Err(Error::Changed("something was added to it"));
        }
        let parse = |line: &str| -> Result<Entry<Value>, Error> {
            entry::body(line)
                .and_then(|body| serde_json::from_str(body).ok())
                .ok_or(Error::Changed("an entry can't be read"))
        };
        let last = parse(&saved.last)?;
        let before = whole.lines().next_back();
        let unwritten = before != Some(&saved.last);
        if unwritten && before.map_or(String::new(), |line| entry::encode(&entry::hash(line))) != last.prev {
            return Err(Error::Changed("its end isn't what this program wrote"));
        }
        if last.next_key != entry::encode(next.verifying_key().as_bytes()) {
            return Err(Error::Changed("its key doesn't fit"));
        }

        let first = parse(whole.lines().next().unwrap_or(&saved.last))?;
        let viewing_key = first.event["viewing_key"].as_str().and_then(ViewingPublicKey::from_text);
        let viewing_key = viewing_key.ok_or(Error::Changed("its first entry is wrong"))?;
        let id = entry::hash(whole.lines().next().unwrap_or(&saved.last));
        let mut pictures = HashMap::new();
        for line in whole.lines().chain(unwritten.then_some(saved.last.as_str())) {
            let entry = parse(line)?;
            for picture in pictures_in(&entry.event) {
                pictures.insert(picture, entry.at_ms);
            }
            for deleted in deleted_by(&entry.event) {
                pictures.remove(&deleted);
            }
        }
        let mut state = State {
            log,
            log_len: whole.len() as u64,
            last: saved.last,
            unwritten,
            n: last.n,
            next,
            pictures,
            latest: None,
            cleaned: None,
        };
        state.finish()?;
        let record = Self { dir: dir.into(), id, viewing_key, keep_for: None, state: Mutex::new(state) };
        record.finish_deleting()?;
        Ok(record)
    }

    /// Delete pictures by itself once they are this old, from the next one on.
    pub fn keep_pictures_for(mut self, age: Duration) -> Self {
        self.keep_for = Some(age);
        self
    }

    /// Add an entry, and return its number. When this returns, it is on the disk.
    pub fn add(&self, event: &Event) -> Result<u64, Error> {
        self.add_to(&mut self.state.lock().unwrap(), event)
    }

    fn add_to(&self, state: &mut State, event: &Event) -> Result<u64, Error> {
        state.finish()?;
        let next = new_key()?;
        let n = state.n + 1;
        let last = line(n, entry::encode(&entry::hash(&state.last)), event, &state.next, &next);
        // From here on the old key is gone.
        save(&self.dir, &last, &next)?;
        (state.n, state.last, state.next, state.unwritten) = (n, last, next, true);
        state.finish()?;
        Ok(n)
    }

    /// Encrypt a picture and keep it. It counts once an entry names it.
    pub fn keep_picture(&self, data: &[u8], mime: &str, width: u32, height: u32) -> Result<Picture, Error> {
        self.delete_old_pictures()?;
        let mut state = self.state.lock().unwrap();
        let plain = entry::hash(data);
        if let Some((_, picture)) = state.latest.as_ref().filter(|(hash, _)| *hash == plain) {
            let picture = picture.clone();
            state.pictures.insert(picture.id.clone(), now_ms());
            return Ok(picture);
        }
        let sealed = self.viewing_key.seal(&self.id, data).ok_or(io::Error::other("can't encrypt a picture"))?;
        let id = entry::encode(&entry::hash(&sealed));
        let mut file = File::create(self.picture_path(&id))?;
        file.write_all(&sealed)?;
        file.sync_data()?;
        sync_dir(&self.dir.join(PICTURES))?;
        let picture = Picture { id, mime: mime.into(), width, height };
        state.pictures.insert(picture.id.clone(), now_ms());
        state.latest = Some((plain, picture.clone()));
        Ok(picture)
    }

    fn delete_old_pictures(&self) -> Result<(), Error> {
        let Some(age) = self.keep_for else { return Ok(()) };
        {
            let mut state = self.state.lock().unwrap();
            if state.cleaned.is_some_and(|at| at.elapsed() < CLEAN_EVERY) {
                return Ok(());
            }
            state.cleaned = Some(Instant::now());
        }
        self.delete_pictures(age, Why::TooOld)?;
        Ok(())
    }

    /// Delete the pictures that are older than `age`. What happened stays in
    /// the log, and so does that they were deleted. Returns how many there were.
    pub fn delete_pictures(&self, age: Duration, why: Why) -> Result<usize, Error> {
        let mut state = self.state.lock().unwrap();
        let limit = now_ms().saturating_sub(age.as_millis() as u64);
        let mut old: Vec<_> = state.pictures.iter().filter(|(_, at)| **at <= limit).map(|(id, _)| id.clone()).collect();
        if old.is_empty() {
            return Ok(0);
        }
        old.sort();
        // First say so. If we are interrupted, `open` deletes the rest.
        self.add_to(&mut state, &Event::PicturesDeleted { why, pictures: old.clone() })?;
        for id in &old {
            state.pictures.remove(id);
        }
        state.latest = None;
        drop(state);
        self.finish_deleting()?;
        Ok(old.len())
    }

    /// Delete the files that no entry needs.
    fn finish_deleting(&self) -> Result<(), Error> {
        let state = self.state.lock().unwrap();
        for file in fs::read_dir(self.dir.join(PICTURES))? {
            let file = file?;
            let is_ours = file.file_name().to_str().is_some_and(|id| entry::decode::<32>(id).is_some());
            if is_ours && !file.file_name().to_str().is_some_and(|id| state.pictures.contains_key(id)) {
                fs::remove_file(file.path())?;
            }
        }
        Ok(())
    }

    /// What to send to another device.
    pub fn checkpoint(&self) -> Checkpoint {
        let state = self.state.lock().unwrap();
        Checkpoint { record: self.id, n: state.n, hash: entry::hash(&state.last) }
    }

    fn picture_path(&self, id: &str) -> PathBuf {
        picture_path(&self.dir, id)
    }
}

impl State {
    /// Put the last line into the log, if it isn't there yet.
    fn finish(&mut self) -> io::Result<()> {
        if self.unwritten {
            // Drop what an earlier attempt left.
            self.log.set_len(self.log_len)?;
            let line = format!("{}\n", self.last);
            self.log.write_all(line.as_bytes())?;
            self.log.sync_data()?;
            self.log_len += line.len() as u64;
            self.unwritten = false;
        }
        Ok(())
    }
}

pub(crate) fn log_path(dir: &Path) -> PathBuf {
    dir.join(LOG)
}

pub(crate) fn picture_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(PICTURES).join(id)
}

/// The ids of the pictures that an entry names, whatever its kind.
pub(crate) fn pictures_in(event: &Value) -> Vec<String> {
    let fields = event.as_object().into_iter().flat_map(|event| event.values());
    fields.filter_map(|v| serde_json::from_value::<Picture>(v.clone()).ok()).map(|p| p.id).collect()
}

pub(crate) fn deleted_by(event: &Value) -> Vec<String> {
    match serde_json::from_value(event.clone()) {
        Ok(Event::PicturesDeleted { pictures, .. }) => pictures,
        _ => vec![],
    }
}

fn line(n: u64, prev: String, event: &Event, key: &SigningKey, next: &SigningKey) -> String {
    let next_key = entry::encode(next.verifying_key().as_bytes());
    entry::sign(&Entry { n, at_ms: now_ms(), prev, next_key, event }, key)
}

/// Replace the key file in one step.
fn save(dir: &Path, last: &str, next: &SigningKey) -> io::Result<()> {
    let saved = Saved { next: entry::encode(next.as_bytes()), last: last.into() };
    let new = dir.join("key.new");
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&new)?;
    file.write_all(&serde_json::to_vec(&saved)?)?;
    file.sync_data()?;
    fs::rename(new, dir.join(KEY))?;
    sync_dir(dir)
}

/// Make sure that new names in `dir` survive a power cut. Otherwise the log
/// could be newer than the key file, or name a picture that isn't there.
fn sync_dir(_dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(_dir)?.sync_data()?;
    Ok(())
}

fn new_key() -> io::Result<SigningKey> {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(|e| io::Error::other(e.to_string()))?;
    Ok(SigningKey::from_bytes(&secret))
}

fn lock(log: &File) -> Result<(), Error> {
    log.try_lock().map_err(|e| match e {
        fs::TryLockError::WouldBlock => Error::InUse,
        fs::TryLockError::Error(e) => Error::Io(e),
    })
}

/// On Windows the folder is in the user's profile, which others can't read.
fn private(_path: &Path, _mode: u32) -> io::Result<()> {
    #[cfg(unix)]
    fs::set_permissions(_path, std::os::unix::fs::PermissionsExt::from_mode(_mode))?;
    Ok(())
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}
