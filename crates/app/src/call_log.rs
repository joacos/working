//! The calls made from the app and the ones the user saved to call again, kept in `calls.json` in
//! `gchat_core::config_dir` on this machine alone, and held as a GPUI global like `Settings`.

use gchat_core::{CalendarEvent, Micros};
use gpui_kit::{App, BorrowAppContext as _, Global};
use serde::{Deserialize, Serialize};

use crate::calendar_layout::now_micros;
use crate::meet_logic::meeting_link;

/// The most calls the history keeps: the oldest go first.
const KEPT: usize = 200;
/// What tells the Open Meet in Working extension to leave a link in the browser: without it, a meeting the app
/// sends to the browser would come straight back.
const STAY: &str = "#working";

/// A call that was made.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Entry {
  pub url: String,
  /// The title of the calendar event the meeting is of; empty when none was at hand.
  pub title: String,
  /// Who else was in the call.
  pub people: Vec<String>,
  pub start: Micros,
  /// When the call was left: `None` while it goes on, and for one the browser took.
  pub end: Option<Micros>,
}

/// A meeting kept to call again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
  pub url: String,
  pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CallLog {
  /// Newest first.
  pub recent: Vec<Entry>,
  /// In the order they were saved.
  pub saved: Vec<Saved>,
}

impl Global for CallLog {}

/// One form for every way to write a meeting's link, so the same meeting is told as such.
fn plain(url: &str) -> String {
  meeting_link(url).unwrap_or_else(|| url.to_string())
}

/// The end of the link's path: the meeting's code.
fn code(url: &str) -> &str {
  url.rsplit('/').next().unwrap_or(url)
}

/// The title of the event among `events` whose meeting is at `url`.
pub fn title_of<'a>(events: impl IntoIterator<Item = &'a CalendarEvent>, url: &str) -> String {
  let url = plain(url);
  events
    .into_iter()
    .find(|event| event.meet_url.as_deref().is_some_and(|link| plain(link) == url))
    .map_or_else(String::new, |event| event.title.clone())
}

/// `25 min`, `1 h 5 min`, or `Under a minute`.
pub fn length_text(start: Micros, end: Micros) -> String {
  let minutes = end.saturating_sub(start) / 60_000_000;
  match (minutes / 60, minutes % 60) {
    (..=0, ..=0) => "Under a minute".into(),
    (..=0, minutes) => format!("{minutes} min"),
    (hours, 0) => format!("{hours} h"),
    (hours, minutes) => format!("{hours} h {minutes} min"),
  }
}

impl CallLog {
  fn add(&mut self, url: &str, title: String, start: Micros) {
    self.recent.insert(
      0,
      Entry {
        url: plain(url),
        title,
        start,
        ..Entry::default()
      },
    );
    self.recent.truncate(KEPT);
  }

  fn finish(&mut self, start: Micros, people: Vec<String>, end: Micros) {
    if let Some(entry) = self.recent.iter_mut().find(|entry| entry.start == start) {
      entry.people = people;
      entry.end = Some(end);
    }
  }

  pub fn is_saved(&self, url: &str) -> bool {
    let url = plain(url);
    self.saved.iter().any(|saved| saved.url == url)
  }

  /// Saves the meeting at `url` under `name`, or its code when that is empty; one already saved is taken out.
  pub fn toggle_saved(&mut self, url: &str, name: &str) {
    let url = plain(url);
    if self.is_saved(&url) {
      self.saved.retain(|saved| saved.url != url);
      return;
    }
    let name = match name.trim() {
      "" => code(&url),
      name => name,
    };
    let name = name.to_string();
    self.saved.push(Saved { url, name });
  }

  /// Names a saved meeting; a blank name leaves the one it has.
  pub fn rename(&mut self, url: &str, name: &str) {
    let name = name.trim();
    if let Some(saved) = self.saved.iter_mut().find(|saved| saved.url == url)
      && !name.is_empty()
    {
      saved.name = name.to_string();
    }
  }

  /// What a call's row is called: the name it was saved under, its event's title, who was in it, or its code.
  pub fn name_of(&self, entry: &Entry) -> String {
    if let Some(saved) = self.saved.iter().find(|saved| saved.url == entry.url) {
      saved.name.clone()
    } else if !entry.title.is_empty() {
      entry.title.clone()
    } else if !entry.people.is_empty() {
      entry.people.join(", ")
    } else {
      code(&entry.url).to_string()
    }
  }

  fn path() -> std::path::PathBuf {
    gchat_core::config_dir().join("calls.json")
  }

  pub fn load() -> Self {
    let path = Self::path();
    let Ok(text) = std::fs::read_to_string(&path) else {
      return Self::default();
    };
    serde_json::from_str(&text).unwrap_or_else(|error| {
      // Put aside rather than written over: it holds the meetings the user saved.
      tracing::warn!("could not read the call history: {error}");
      let _ = std::fs::rename(&path, path.with_extension("json.bad"));
      Self::default()
    })
  }

  /// Changes the log and writes it, through a temporary file renamed over it.
  // ponytail: written on the UI thread, a few times a call and at most KEPT short rows. Move it off as
  // `Settings::save` does if the log grows.
  pub fn update(cx: &mut App, change: impl FnOnce(&mut Self)) {
    let text = cx.update_global::<Self, _>(|log, _| {
      change(log);
      serde_json::to_vec_pretty(log)
    });
    let path = Self::path();
    let partial = path.with_extension("json.tmp");
    let written = text
      .map_err(std::io::Error::from)
      .and_then(|text| gchat_core::write_private(&partial, &text))
      .and_then(|()| std::fs::rename(&partial, &path));
    if let Err(error) = written {
      tracing::warn!("could not save the call history: {error}");
    }
  }
}

/// A call was joined: it goes on the history. The answer names it to [`left`].
#[cfg(target_os = "macos")]
pub fn joined(url: &str, title: String, cx: &mut App) -> Micros {
  let start = now_micros();
  CallLog::update(cx, |log| log.add(url, title, start));
  start
}

/// The call that [`joined`] at `start` was left, after `people` were in it.
#[cfg(target_os = "macos")]
pub fn left(start: Micros, people: Vec<String>, cx: &mut App) {
  CallLog::update(cx, |log| log.finish(start, people, now_micros()));
}

/// Opens a meeting in the default browser, to stay there, and puts it on the history.
pub fn open_in_browser(url: &str, cx: &mut App) {
  CallLog::update(cx, |log| log.add(url, String::new(), now_micros()));
  move_to_browser(url, cx);
}

/// Opens a meeting that is already on the history in the default browser, to stay there.
pub fn move_to_browser(url: &str, cx: &App) {
  let url = url.split('#').next().unwrap_or(url);
  cx.open_url(&format!("{url}{STAY}"));
}

#[cfg(test)]
mod tests {
  use super::*;

  const URL: &str = "https://meet.google.com/abc-defg-hij";
  const MINUTE: Micros = 60_000_000;

  #[test]
  fn the_history_is_newest_first_and_bounded() {
    let mut log = CallLog::default();
    for start in 0..=KEPT {
      log.add(URL, String::new(), Micros::try_from(start).unwrap());
    }
    assert_eq!(log.recent.len(), KEPT);
    assert_eq!(log.recent.first().unwrap().start, Micros::try_from(KEPT).unwrap());
    assert_eq!(log.recent.last().unwrap().start, 1);
  }

  #[test]
  fn a_call_left_keeps_who_was_in_it() {
    let mut log = CallLog::default();
    log.add(URL, String::new(), 1);
    log.add(URL, String::new(), 2);
    log.finish(1, vec!["Jordan Park".into()], 9);
    assert_eq!(log.recent[0].end, None);
    assert_eq!(log.recent[1].end, Some(9));
    assert_eq!(log.name_of(&log.recent[1]), "Jordan Park");
    assert_eq!(log.name_of(&log.recent[0]), "abc-defg-hij");
  }

  #[test]
  fn a_meeting_is_saved_once_however_its_link_is_written() {
    let mut log = CallLog::default();
    log.toggle_saved("https://meet.google.com/abc-defg-hij?authuser=1", " ");
    assert!(log.is_saved(URL));
    assert_eq!(log.saved[0].name, "abc-defg-hij");
    log.rename(URL, "Daily");
    log.rename(URL, "  ");
    log.add(URL, "Standup".into(), 1);
    assert_eq!(log.name_of(&log.recent[0]), "Daily");
    log.toggle_saved(URL, "");
    assert_eq!(log.saved, []);
    assert_eq!(log.name_of(&log.recent[0]), "Standup");
  }

  #[test]
  fn a_length_reads_in_hours_and_minutes() {
    assert_eq!(length_text(0, MINUTE - 1), "Under a minute");
    assert_eq!(length_text(0, 25 * MINUTE), "25 min");
    assert_eq!(length_text(0, 60 * MINUTE), "1 h");
    assert_eq!(length_text(0, 65 * MINUTE), "1 h 5 min");
  }
}
