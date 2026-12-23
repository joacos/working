//! The History tab of the Meet view: the meetings saved to call again, over the calls made (`call_log.rs`).

use gpui_kit::component::input::Input;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::call_log::{CallLog, Entry, Saved, length_text};
use crate::conv_list::hint;
use crate::meet::MeetView;
use crate::theme::{ACCENT, FIELD, FONT_LG, FONT_SM, FONT_TITLE, MUTED, RADIUS_LG, ROW_HOVER, TEXT, Tone, rgb};
use crate::ui::{Icon, icon, plain_button};
use crate::{emoji_font, util};

/// Widest the lists get.
const CONTENT_WIDTH: f32 = 720.0;

/// A small round button at the end of a row, which a press on does not join the row's meeting.
fn row_button(id: impl Into<ElementId>, glyph: Icon, tone: Tone) -> Stateful<Div> {
  div()
    .id(id)
    .size(px(30.))
    .flex()
    .flex_shrink_0()
    .items_center()
    .justify_center()
    .rounded_full()
    .cursor_pointer()
    .hover(|style| style.bg(rgb(FIELD)))
    .child(icon(glyph, 16., tone))
}

/// The star that saves the meeting at `url` under `name`, or takes it out of the saved ones.
pub fn star(id: impl Into<ElementId>, url: &str, name: &str, cx: &App) -> Stateful<Div> {
  let saved = cx.global::<CallLog>().is_saved(url);
  let (url, name) = (url.to_string(), name.to_string());
  row_button(id, Icon::Star, if saved { ACCENT } else { MUTED })
    .tooltip(hint(if saved {
      "Remove from saved"
    } else {
      "Save this meeting"
    }))
    .on_click(move |_, _, cx| {
      cx.stop_propagation();
      CallLog::update(cx, |log| log.toggle_saved(&url, &name));
    })
}

fn heading(text: &'static str) -> Div {
  h_flex()
    .h(px(36.))
    .px_3()
    .flex_shrink_0()
    .items_center()
    .justify_between()
    .text_size(FONT_SM)
    .font_weight(FontWeight::MEDIUM)
    .text_color(rgb(MUTED))
    .child(text)
}

/// A row that joins the meeting at `url`: a name over a line about it.
fn row(id: impl Into<ElementId>, url: &str, name: String, about: String) -> Stateful<Div> {
  let url = url.to_string();
  h_flex()
    .id(id)
    .w_full()
    .flex_shrink_0()
    .min_h(px(56.))
    .px_3()
    .py_2()
    .gap_2()
    .items_center()
    .rounded(RADIUS_LG)
    .cursor_pointer()
    .hover(|style| style.bg(rgb(ROW_HOVER)))
    .tooltip(hint("Join the meeting"))
    .on_click(move |_, _, cx| crate::call::open(&url, cx))
    .child(
      v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
          div()
            .truncate()
            .text_size(FONT_LG)
            .text_color(rgb(TEXT))
            .child(emoji_font::text(name)),
        )
        .child(div().truncate().text_size(FONT_SM).text_color(rgb(MUTED)).child(about)),
    )
}

impl MeetView {
  pub(crate) fn history_body(&self, cx: &Context<Self>) -> Div {
    let log = cx.global::<CallLog>();
    if log.saved.is_empty() && log.recent.is_empty() {
      return v_flex()
        .size_full()
        .gap_2()
        .items_center()
        .justify_center()
        .child(div().text_size(FONT_TITLE).text_color(rgb(TEXT)).child("No calls yet"))
        .child(
          div()
            .text_size(FONT_LG)
            .text_color(rgb(MUTED))
            .child("The calls you join show here. Star one to keep it at the top."),
        );
    }
    let list = v_flex()
      .id("meet-history")
      .size_full()
      .max_w(px(CONTENT_WIDTH))
      .px_4()
      .py_3()
      .overflow_y_scroll()
      .when(!log.saved.is_empty(), |list| {
        list
          .child(heading("Saved"))
          .children(log.saved.iter().enumerate().map(|(ix, saved)| self.saved_row(ix, saved, cx)))
      })
      .when(!log.recent.is_empty(), |list| {
        list
          .child(
            heading("Recent").child(
              plain_button("history-clear", "Clear history")
                .on_click(cx.listener(|_, _, window, cx| Self::clear_history(window, cx))),
            ),
          )
          .children(
            log
              .recent
              .iter()
              .enumerate()
              .map(|(ix, entry)| Self::recent_row(ix, entry, log.name_of(entry), cx)),
          )
      });
    div().size_full().flex().justify_center().child(list)
  }

  fn saved_row(&self, ix: usize, saved: &Saved, cx: &Context<Self>) -> AnyElement {
    if self.renaming.as_ref() == Some(&saved.url) {
      return h_flex()
        .w_full()
        .h(px(56.))
        .flex_shrink_0()
        .px_3()
        .items_center()
        .rounded(RADIUS_LG)
        .bg(rgb(FIELD))
        .child(Input::new(&self.name).appearance(false).bordered(false))
        .into_any_element();
    }
    let url = saved.url.clone();
    row(
      ("saved-call", ix),
      &saved.url,
      saved.name.clone(),
      saved.url.trim_start_matches("https://").to_string(),
    )
    .child(
      row_button(("saved-rename", ix), Icon::Pencil, MUTED)
        .tooltip(hint("Rename"))
        .on_click(cx.listener(move |this, _, window, cx| {
          cx.stop_propagation();
          this.start_renaming(&url, window, cx);
        })),
    )
    .child(star(("saved-star", ix), &saved.url, &saved.name, cx))
    .into_any_element()
  }

  fn recent_row(ix: usize, entry: &Entry, name: String, cx: &Context<Self>) -> Stateful<Div> {
    let at = util::clock_text(&util::local(entry.start), crate::clock::is_24_hour());
    let mut about = format!("{}, {at}", util::date_label(entry.start));
    if let Some(end) = entry.end {
      about = format!("{about} · {}", length_text(entry.start, end));
    }
    // Under a title, who was there; without one they are the name already.
    let people = entry.people.join(", ");
    if !people.is_empty() && people != name {
      about = format!("{about} · {people}");
    }
    let start = entry.start;
    row(("recent-call", ix), &entry.url, name.clone(), about)
      .child(star(("recent-star", ix), &entry.url, &name, cx))
      .child(
        row_button(("recent-remove", ix), Icon::X, MUTED)
          .tooltip(hint("Remove from history"))
          .on_click(move |_, _, cx| {
            cx.stop_propagation();
            CallLog::update(cx, |log| log.recent.retain(|entry| entry.start != start));
          }),
      )
  }

  fn clear_history(window: &mut Window, cx: &mut Context<Self>) {
    let answer = window.prompt(
      PromptLevel::Warning,
      "Clear the call history?",
      Some("Saved meetings stay."),
      &["Clear", "Cancel"],
      cx,
    );
    cx.spawn(async move |_, cx| {
      if answer.await == Ok(0) {
        cx.update(|cx| CallLog::update(cx, |log| log.recent.clear()));
      }
    })
    .detach();
  }

  fn start_renaming(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
    let log = cx.global::<CallLog>();
    let Some(name) = log.saved.iter().find(|saved| saved.url == url).map(|saved| saved.name.clone()) else {
      return;
    };
    self.renaming = Some(url.to_string());
    self.name.update(cx, |state, cx| {
      state.set_value(name, window, cx);
      state.focus(window, cx);
    });
    cx.notify();
  }

  /// Enter in the name field of a saved meeting.
  pub(crate) fn finish_renaming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
    if let Some(url) = self.renaming.take() {
      let name = self.name.read(cx).value();
      CallLog::update(cx, |log| log.rename(&url, &name));
      window.focus(&self.focus_handle(cx), cx);
      cx.notify();
    }
  }
}
