//! The unlock rule of macOS (the right `system.login.screensaver`), and our
//! entry in it.
//!
//! Only our own entry is ever added or removed. Another app, such as Codex, may
//! have changed the rule before or after us, so putting back a saved copy could
//! undo its change, or bring back an entry whose plug-in is gone.

use anycomputer_away_plugin::{BUNDLE, MECHANISM, RIGHT};
use anyhow::{Context, Result, bail, ensure};
use plist::{Dictionary, Value};

/// The normal lock screen, with the password and Touch ID.
const LOGIN_WINDOW: &str = "use-login-window-ui";

/// The rule with our entry. Refuses a rule where adding it would do anything
/// but give one more way to unlock.
pub fn add(rule: &Value) -> Result<Value> {
    let mut rule = rule.clone();
    let (dict, entries) = parts(&mut rule)?;
    ensure!(entries.last().is_some_and(|entry| entry == LOGIN_WINDOW), "the normal lock screen isn't the last entry");
    ensure!(!entries.iter().any(|entry| entry == RIGHT), "it has our entry already");
    match dict.get("k-of-n").map(|n| n.as_signed_integer()) {
        Some(Some(1)) => {}
        None if entries.len() == 1 => {}
        _ => bail!("it asks for more than one of its entries"),
    }
    // First, as the normal lock screen waits for the person.
    write(dict, std::iter::once(RIGHT.to_owned()).chain(entries));
    Ok(rule)
}

/// The rule without our entry, or as it is if it has none. Refuses if that
/// would leave no normal way to unlock.
pub fn remove(rule: &Value) -> Result<Value> {
    let mut rule = rule.clone();
    let Ok((dict, mut entries)) = parts(&mut rule) else { return Ok(rule) };
    if !entries.iter().any(|entry| entry == RIGHT) {
        return Ok(rule);
    }
    entries.retain(|entry| entry != RIGHT);
    ensure!(entries.iter().any(|entry| entry == LOGIN_WINDOW), "the normal lock screen would be missing");
    write(dict, entries);
    Ok(rule)
}

pub fn has_ours(rule: &Value) -> bool {
    let mut rule = rule.clone();
    parts(&mut rule).is_ok_and(|(_, entries)| entries.iter().any(|entry| entry == RIGHT))
}

/// Whether two rules do the same. macOS changes the other keys itself.
pub fn same(a: &Value, b: &Value) -> bool {
    let clean = |rule: &Value| {
        let mut dict = rule.as_dictionary().cloned()?;
        for key in ["created", "modified", "version"] {
            dict.remove(key);
        }
        Some(dict)
    };
    clean(a).is_some_and(|a| Some(a) == clean(b))
}

/// What our entry means: run the mechanism, as root, and try just once.
pub fn our_right() -> Value {
    let mut dict = Dictionary::new();
    dict.insert("class".into(), "evaluate-mechanisms".into());
    dict.insert("comment".into(), "anycomputer: asks whether an allowed job may unlock this Mac.".into());
    dict.insert("mechanisms".into(), Value::Array(vec![format!("{BUNDLE}:{MECHANISM},privileged").into()]));
    dict.insert("shared".into(), false.into());
    dict.insert("tries".into(), 1.into());
    dict.into()
}

fn parts(rule: &mut Value) -> Result<(&mut Dictionary, Vec<String>)> {
    let dict = rule.as_dictionary_mut().context("the rule isn't a dictionary")?;
    ensure!(dict.get("class").and_then(Value::as_string) == Some("rule"), "it isn't a list of entries");
    let entries = dict.get("rule").and_then(Value::as_array).context("it has no entries")?;
    let entries = entries.iter().map(|entry| entry.as_string().map(Into::into)).collect::<Option<_>>();
    let entries = entries.context("an entry isn't a name")?;
    Ok((dict, entries))
}

/// Any one of several entries is enough. With a single one, macOS's own rule
/// doesn't say so.
fn write(dict: &mut Dictionary, entries: impl IntoIterator<Item = String>) {
    let entries: Vec<Value> = entries.into_iter().map(Into::into).collect();
    if entries.len() == 1 {
        dict.remove("k-of-n");
    } else {
        dict.insert("k-of-n".into(), 1.into());
    }
    dict.insert("rule".into(), Value::Array(entries));
}

#[cfg(test)]
mod tests {
    use super::*;

    const CODEX: &str = "com.openai.sky.CUAService.AuthorizationPlugin.remote";

    fn rule(entries: &[&str], any: Option<i64>) -> Value {
        let any = any.map(|n| format!("<key>k-of-n</key><integer>{n}</integer>")).unwrap_or_default();
        let entries: String = entries.iter().map(|entry| format!("<string>{entry}</string>")).collect();
        let text = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>class</key><string>rule</string>\
             <key>comment</key><string>The owner can unlock.</string>{any}<key>modified</key><real>1</real>\
             <key>rule</key><array>{entries}</array></dict></plist>"
        );
        Value::from_reader_xml(text.as_bytes()).unwrap()
    }

    #[test]
    fn removing_gives_back_what_was_there() {
        for before in [rule(&[LOGIN_WINDOW], None), rule(&[CODEX, LOGIN_WINDOW], Some(1))] {
            let with = add(&before).unwrap();
            assert!(has_ours(&with) && !has_ours(&before));
            assert_eq!(remove(&with).unwrap(), before);
            assert_eq!(remove(&before).unwrap(), before);
            assert!(add(&with).is_err());
        }
        assert_eq!(add(&rule(&[LOGIN_WINDOW], None)).unwrap(), rule(&[RIGHT, LOGIN_WINDOW], Some(1)));
    }

    /// Codex was installed, or removed, after us.
    #[test]
    fn leaves_later_changes_of_others() {
        let both = rule(&[CODEX, RIGHT, LOGIN_WINDOW], Some(1));
        assert_eq!(remove(&both).unwrap(), rule(&[CODEX, LOGIN_WINDOW], Some(1)));
        let changed = rule(&[RIGHT, "authenticate-session-owner-or-admin", LOGIN_WINDOW], Some(1));
        assert!(!has_ours(&remove(&changed).unwrap()));
    }

    #[test]
    fn refuses_rules_that_it_does_not_know() {
        for other in [
            rule(&["authenticate-session-owner-or-admin"], None),
            rule(&[LOGIN_WINDOW, CODEX], Some(1)),
            rule(&[CODEX, LOGIN_WINDOW], None),
            rule(&[CODEX, LOGIN_WINDOW], Some(2)),
            rule(&[], None),
            our_right(),
            "text".into(),
        ] {
            assert!(add(&other).is_err(), "{other:?}");
        }
        assert!(remove(&rule(&[RIGHT], None)).is_err(), "nobody could unlock the Mac");
    }

    #[test]
    fn ignores_what_macos_changes_itself() {
        let a = rule(&[LOGIN_WINDOW], None);
        let mut b = a.clone();
        b.as_dictionary_mut().unwrap().insert("modified".into(), 2.0.into());
        assert!(same(&a, &b));
        assert!(!same(&a, &add(&a).unwrap()));
    }
}
