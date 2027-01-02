use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use crate::*;

/// A folder that is removed afterwards.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("anycomputer-record-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Self(dir)
    }

    fn lines(&self) -> Vec<String> {
        fs::read_to_string(self.0.join("log")).unwrap().lines().map(String::from).collect()
    }

    fn write(&self, lines: &[String]) {
        fs::write(self.0.join("log"), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    }

    fn problems(&self, checkpoints: &[Checkpoint]) -> Vec<Problem> {
        verify(&self.0, checkpoints).unwrap().problems
    }

    fn pictures(&self) -> Vec<PathBuf> {
        fs::read_dir(self.0.join("pictures")).unwrap().map(|f| f.unwrap().path()).collect()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn click(before: Option<Picture>) -> Event {
    Event::Asked { action: "left_click".into(), detail: "(1, 2)".into(), at: Some([1, 2]), before, no_picture: None }
}

/// Entry 0 creates it, and 1 to 5 are clicks with a picture each.
fn sample(name: &str) -> (Dir, Record, ViewingKey) {
    let dir = Dir::new(name);
    let key = ViewingKey::generate();
    let record = Record::create(&dir.0, &key.public()).unwrap();
    for n in 1..=5 {
        let picture = record.keep_picture(format!("picture {n}").as_bytes(), "image/png", 4, 3).unwrap();
        assert_eq!(record.add(&click(Some(picture))).unwrap(), n);
    }
    (dir, record, key)
}

#[test]
fn an_untouched_record_is_fine() {
    let (dir, record, _) = sample("fine");
    let early = record.checkpoint();
    record.add(&Event::Stopped).unwrap();
    let report = verify(&dir.0, &[early]).unwrap();
    assert_eq!(report.problems, []);
    assert_eq!((report.entries.len(), report.confirmed, report.pictures_kept), (7, Some(5), 5));
    assert_eq!(report.checkpoint, Some(record.checkpoint()));
    let text = early.to_string();
    assert_eq!(text.parse(), Ok(early));
}

#[test]
fn shows_changes_without_a_checkpoint() {
    let (dir, _record, _) = sample("changes");
    let lines = dir.lines();
    let check = |change: &dyn Fn(&mut Vec<String>), n| {
        let mut changed = lines.clone();
        change(&mut changed);
        dir.write(&changed);
        assert_eq!(dir.problems(&[]), [Problem::Broken { n }]);
    };
    check(&|l| l[3] = l[3].replace("(1, 2)", "(1, 3)"), 3);
    check(&|l| drop(l.remove(3)), 3);
    check(&|l| l.swap(2, 3), 2);
    check(&|l| l.insert(3, l[2].clone()), 3);
    check(&|l| drop(l.remove(0)), 0);
    check(&|l| l.clear(), 0);
    // A line that is cut off.
    fs::write(dir.0.join("log"), lines.join("\n")).unwrap();
    assert_eq!(dir.problems(&[]), [Problem::Broken { n: 5 }]);
}

/// The one change that no signature can show: systemd's journal has the same
/// gap (CVE-2023-31438).
#[test]
fn a_missing_end_needs_a_checkpoint() {
    let (dir, record, _) = sample("end");
    let seen = record.checkpoint();
    drop(record);
    dir.write(&dir.lines()[..4]);
    assert_eq!(dir.problems(&[]), []);
    assert_eq!(dir.problems(&[seen]), [Problem::EndMissing { last: 3, seen: 5 }]);
    // But the program that wrote it notices, and doesn't go on.
    assert!(matches!(Record::open(&dir.0), Err(Error::Changed(_))));
}

/// An intruder makes up a whole new record.
#[test]
fn a_made_up_record_needs_a_checkpoint() {
    let (dir, record, _) = sample("made-up");
    let seen = record.checkpoint();
    let (made_up, _record, _) = sample("made-up-2");
    assert_eq!(made_up.problems(&[]), []);
    assert_eq!(made_up.problems(&[seen]), [Problem::OtherRecord]);
    assert_eq!(dir.problems(&[seen]), []);
}

/// An intruder copies the key file, and uses it later. Only entries from that
/// moment on can be replaced, and only those after the last checkpoint without
/// anyone noticing.
#[test]
fn a_stolen_key_opens_nothing_older() {
    let (dir, record, _) = sample("stolen");
    let stolen = fs::read(dir.0.join("key")).unwrap();
    let stolen_lines = dir.lines();
    record.add(&Event::Paused { reason: "user".into() }).unwrap();
    record.add(&Event::Resumed).unwrap();
    let after = record.checkpoint();
    drop(record);

    // With entries before the theft left out, the key doesn't fit.
    let thief = Dir::new("thief");
    let _ = fs::create_dir_all(thief.0.join("pictures"));
    fs::write(thief.0.join("key"), &stolen).unwrap();
    thief.write(&stolen_lines[..5]);
    let record = Record::open(&thief.0).unwrap();
    assert_eq!(thief.lines(), stolen_lines, "it only put back what was missing");
    drop(record);
    thief.write(&stolen_lines[..4]);
    assert!(Record::open(&thief.0).is_err());

    // What came after the theft can be replaced: no more "paused".
    thief.write(&stolen_lines);
    let forged = Record::open(&thief.0).unwrap();
    forged.add(&Event::Stopped).unwrap();
    dir.write(&thief.lines());
    assert_eq!(dir.problems(&[]), []);
    forged.add(&Event::Stopped).unwrap();
    dir.write(&thief.lines());
    assert_eq!(dir.problems(&[after]), [Problem::Rewritten { n: 7 }]);
}

#[test]
fn only_the_viewing_key_opens_pictures() {
    let (dir, record, key) = sample("pictures");
    let id = record.checkpoint().record;
    let sealed: Vec<_> = dir.pictures().iter().map(|p| fs::read(p).unwrap()).collect();
    let mut seen: Vec<_> = sealed.iter().map(|s| String::from_utf8(key.open(&id, s).unwrap()).unwrap()).collect();
    seen.sort();
    assert_eq!(seen, ["picture 1", "picture 2", "picture 3", "picture 4", "picture 5"]);
    assert!(ViewingKey::generate().open(&id, &sealed[0]).is_none());
    assert!(key.open(&[0; 32], &sealed[0]).is_none(), "a picture of another record");
    let same_key: ViewingKey = key.to_text().parse().unwrap();
    assert!(same_key.open(&id, &sealed[0]).is_some());
}

#[test]
fn the_same_picture_is_kept_once() {
    let (dir, record, _) = sample("same");
    let keep = |data: &[u8]| record.keep_picture(data, "image/png", 4, 3).unwrap();
    assert_eq!(keep(b"again"), keep(b"again"));
    assert_eq!(dir.pictures().len(), 6);
}

#[test]
fn deleting_pictures_differs_from_losing_them() {
    let (dir, record, _) = sample("deleting");
    let seen = record.checkpoint();
    assert_eq!(record.delete_pictures(Duration::from_secs(60), Why::TooOld).unwrap(), 0);
    assert_eq!(record.delete_pictures(Duration::ZERO, Why::AskedByPerson).unwrap(), 5);
    assert_eq!(dir.pictures().len(), 0);
    let report = verify(&dir.0, &[seen]).unwrap();
    assert_eq!((report.problems, report.pictures_deleted), (vec![], 5));
    // The same picture can come again.
    let again = record.keep_picture(b"picture 5", "image/png", 4, 3).unwrap();
    record.add(&click(Some(again.clone()))).unwrap();
    assert_eq!(dir.problems(&[]), []);

    let file = dir.0.join("pictures").join(again.id);
    fs::write(&file, "another picture").unwrap();
    assert_eq!(dir.problems(&[]), [Problem::PictureChanged { n: 7 }]);
    fs::remove_file(&file).unwrap();
    assert_eq!(dir.problems(&[]), [Problem::PictureMissing { n: 7 }]);
}

#[test]
fn old_pictures_go_by_themselves() {
    let (dir, record, _) = sample("old");
    let record = record.keep_pictures_for(Duration::ZERO);
    let picture = record.keep_picture(b"new", "image/png", 4, 3).unwrap();
    record.add(&click(Some(picture))).unwrap();
    let report = verify(&dir.0, &[]).unwrap();
    assert_eq!((report.problems, report.pictures_kept, report.pictures_deleted), (vec![], 1, 5));
}

/// Stop at every point where a crash can, and go on.
#[test]
fn goes_on_after_a_crash() {
    let (dir, record, _) = sample("crash");
    drop(record);
    let whole = fs::read(dir.0.join("log")).unwrap();
    let last = whole.len() - dir.lines()[5].len() - 1;
    for cut in [last, last + 1, last + 50, whole.len() - 1, whole.len()] {
        fs::write(dir.0.join("log"), &whole[..cut]).unwrap();
        // A picture whose entry was never written.
        fs::write(dir.0.join("pictures").join("A".repeat(43)), "").unwrap();
        drop(Record::open(&dir.0).unwrap());
        assert_eq!(fs::read(dir.0.join("log")).unwrap(), whole, "cut at {cut}");
        assert_eq!(dir.problems(&[]), []);
        assert_eq!(dir.pictures().len(), 5);
    }
    let record = Record::open(&dir.0).unwrap();
    assert_eq!(record.add(&Event::Stopped).unwrap(), 6);
    assert_eq!(dir.problems(&[]), []);
}

#[test]
fn only_one_program_writes() {
    let (dir, record, key) = sample("one");
    assert!(matches!(Record::open(&dir.0), Err(Error::InUse)));
    assert!(matches!(Record::create(&dir.0, &key.public()), Err(Error::Exists)));
    drop(record);
    Record::open(&dir.0).unwrap();
}

/// Entries that another version writes, such as an approval from a phone.
#[test]
fn checks_kinds_it_does_not_know() {
    let (dir, record, _) = sample("unknown");
    drop(record);
    // What a newer version would do, with the key that is there.
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(dir.0.join("key")).unwrap()).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&entry::decode(saved["next"].as_str().unwrap()).unwrap());
    let body = serde_json::json!({
        "n": 6, "at_ms": 0, "prev": entry::encode(&entry::hash(saved["last"].as_str().unwrap())),
        "next_key": entry::encode(&[7; 32]), "kind": "approved", "by": "phone",
    });
    let signature = ed25519_dalek::Signer::sign(&key, format!("anycomputer record v1\n{body}").as_bytes());
    let mut lines = dir.lines();
    lines.push(format!("{} {body}", entry::encode(&signature.to_bytes())));
    dir.write(&lines);
    let report = verify(&dir.0, &[]).unwrap();
    assert_eq!(report.problems, []);
    assert_eq!(report.entries[6]["by"], "phone");
    assert_eq!(report.clock_set_back, [6]);
}
