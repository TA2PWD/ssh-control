//! The help: a short manual, one page per feature area, over whatever screen
//! it was opened from.
//!
//! **No page names a key in its own words.** The Keys page is split out of the
//! hint the screen shows along its bottom edge, so a binding cannot be listed
//! in one place and missing from the other. The rest is prose about how the
//! app works, and says what a thing does rather than what to press.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::widgets::{self, centered_rect};
use crate::i18n::Strings;
use crate::tui::theme;

/// Which screen's keys the overlay is showing. Deliberately coarser than
/// `Screen`: the two confirm screens and the two forms answer the same
/// question, and a topic per screen would only be more to keep in step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HelpTopic {
    ServerList,
    ServerForm,
    Confirm,
    Settings,
    TotpPrompt,
    ScriptList,
    ScriptTargets,
    ScriptForm,
    SshImport,
    Forwards,
    ForwardForm,
    ScriptRun,
    FileBrowser,
}

impl HelpTopic {
    /// The hint strings this screen already shows along its bottom edge.
    ///
    /// Reusing them rather than writing the overlay's own copy is the whole
    /// point: a keybinding can never be listed here and missing from the hint,
    /// or the other way round, because there is only one text. The overlay's
    /// job is that the hint is *readable* — it is one line, truncated on narrow
    /// terminals, and on the list screens a status message takes its place.
    fn hints(self, strings: &'static Strings) -> Vec<&'static str> {
        match self {
            HelpTopic::ServerList => vec![strings.main_menu_hint, strings.main_menu_filter_hint],
            HelpTopic::ServerForm => vec![strings.form_hint],
            HelpTopic::Confirm => vec![strings.confirm_hint],
            HelpTopic::Settings => {
                vec![strings.settings_lang_hint, strings.settings_password_hint, strings.settings_auto_lock_hint]
            }
            HelpTopic::TotpPrompt => vec![strings.totp_prompt_hint],
            HelpTopic::ScriptList => vec![strings.scripts_list_hint],
            HelpTopic::ScriptTargets => vec![strings.script_targets_hint],
            HelpTopic::SshImport => vec![strings.ssh_import_hint],
            HelpTopic::Forwards => vec![strings.forwards_hint],
            HelpTopic::ForwardForm => vec![strings.forward_form_hint],
            HelpTopic::ScriptForm => vec![strings.steps_list_hint, strings.step_edit_hint],
            HelpTopic::ScriptRun => vec![strings.script_run_hint_done],
            HelpTopic::FileBrowser => vec![strings.file_browser_hint],
        }
    }

    /// The page to open on. The server list is where the app starts, so it
    /// gets the page that explains the app.
    fn page(self) -> HelpPage {
        match self {
            HelpTopic::ServerList => HelpPage::General,
            HelpTopic::ServerForm | HelpTopic::SshImport | HelpTopic::Forwards | HelpTopic::ForwardForm => HelpPage::Servers,
            HelpTopic::FileBrowser => HelpPage::Files,
            HelpTopic::ScriptList | HelpTopic::ScriptTargets | HelpTopic::ScriptForm | HelpTopic::ScriptRun => HelpPage::Scripts,
            HelpTopic::Settings | HelpTopic::TotpPrompt => HelpPage::Security,
            // A yes or no question has nothing to explain but its keys.
            HelpTopic::Confirm => HelpPage::Keys,
        }
    }
}

/// One binding per row, split back out of the hint line.
///
/// The hints join their bindings with two spaces (and sometimes a bullet), so
/// that is what splits them apart again. A hint that has never been split this
/// way still yields one row — worse formatting than a real list, never a
/// missing key.
fn bindings(hint: &str) -> Vec<String> {
    hint.split("  ")
        .map(|part| part.trim().trim_start_matches('•').trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HelpPage {
    General,
    Servers,
    Files,
    Scripts,
    Security,
    Keys,
}

const PAGES: [HelpPage; 6] =
    [HelpPage::General, HelpPage::Servers, HelpPage::Files, HelpPage::Scripts, HelpPage::Security, HelpPage::Keys];

impl HelpPage {
    /// The name in the sidebar. Four of the six are the names the screens
    /// themselves go by.
    fn name(self, strings: &'static Strings) -> &'static str {
        match self {
            HelpPage::General => strings.help_page_general,
            HelpPage::Servers => strings.main_menu_title,
            HelpPage::Files => strings.file_browser_title,
            HelpPage::Scripts => strings.scripts_list_title,
            HelpPage::Security => strings.settings_tab_security,
            HelpPage::Keys => strings.help_page_keys,
        }
        .trim()
    }

    /// The page as paragraphs, each with the style it is drawn in. An empty
    /// one is a blank row.
    fn paragraphs(self, topic: HelpTopic, strings: &'static Strings) -> Vec<(String, Style)> {
        let plain = Style::default();
        let prose = |texts: &[&str]| -> Vec<(String, Style)> {
            texts.iter().flat_map(|text| [(text.to_string(), plain), (String::new(), plain)]).collect()
        };
        match self {
            HelpPage::General => prose(&strings.help_general),
            HelpPage::Servers => prose(&strings.help_servers),
            HelpPage::Files => prose(&strings.help_files),
            HelpPage::Scripts => prose(&strings.help_scripts),
            HelpPage::Security => {
                let [intro, rest @ ..] = &strings.help_security;
                let mut out = prose(&[intro]);
                // The words the chooser itself uses, so the two cannot come
                // to describe a mode differently.
                for (title, description) in [
                    (strings.mode_none_title, strings.mode_none_description),
                    (strings.mode_password_title, strings.mode_password_description),
                    (strings.mode_password_totp_title, strings.mode_password_totp_description),
                    (strings.mode_totp_daily_title, strings.mode_totp_daily_description),
                ] {
                    out.push((title.to_string(), theme::selection()));
                    out.extend(prose(&[description]));
                }
                out.extend(prose(rest));
                out
            }
            HelpPage::Keys => topic
                .hints(strings)
                .into_iter()
                .flat_map(|hint| bindings(hint).into_iter().chain([String::new()]))
                .map(|row| (row, plain))
                .collect(),
        }
    }

    /// The page in rows no wider than `width`. Wrapped here rather than by the
    /// paragraph, so that the scroll counts exactly the rows that are drawn.
    fn rows(self, topic: HelpTopic, width: u16, strings: &'static Strings) -> Vec<Line<'static>> {
        let mut rows: Vec<Line> = self
            .paragraphs(topic, strings)
            .into_iter()
            .flat_map(|(text, style)| widgets::wrap_text(&text, width).into_iter().map(move |row| Line::styled(row, style)))
            .collect();
        // The blank after the last paragraph separates it from nothing.
        rows.pop();
        rows
    }
}

/// The widest the help gets. Longer lines of prose are hard to follow.
const MAX_WIDTH: u16 = 100;
const MAX_HEIGHT: u16 = 30;
/// With fewer columns than this inside the border, the page needs all of them
/// and the title names it instead of the sidebar.
const MIN_WIDTH_FOR_SIDEBAR: u16 = 60;

pub struct HelpState {
    topic: HelpTopic,
    page: HelpPage,
    /// Rows scrolled off the top. Clamped when drawn, which is where the size
    /// of the page is known.
    scroll: usize,
    /// How many rows of the page the last frame had room for.
    visible: usize,
}

impl HelpState {
    /// Opens on the page about the screen it was asked for from.
    pub fn new(topic: HelpTopic) -> Self {
        Self { topic, page: topic.page(), scroll: 0, visible: 1 }
    }

    /// Returns whether the help stays open. Every key is taken either way: the
    /// screen behind must not act on one meant for the help.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            // The keys that open it close it too.
            KeyCode::Esc | KeyCode::Char('q' | '?') | KeyCode::F(2) => return false,
            KeyCode::Right => self.turn(1),
            KeyCode::Left => self.turn(PAGES.len() - 1),
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down => self.scroll = self.scroll.saturating_add(1),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(self.visible),
            KeyCode::PageDown => self.scroll = self.scroll.saturating_add(self.visible),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = usize::MAX,
            _ => {}
        }
        true
    }

    fn turn(&mut self, by: usize) {
        let at = PAGES.iter().position(|p| *p == self.page).unwrap_or(0);
        self.page = PAGES[(at + by) % PAGES.len()];
        self.scroll = 0;
    }

    /// Draws the help over whatever is already on screen.
    ///
    /// The same size on every page, so that turning one does not move the
    /// sidebar. A terminal too small for a page scrolls it.
    pub fn render(&mut self, frame: &mut Frame, area: Rect, strings: &'static Strings) {
        let width = if area.width < MIN_WIDTH_FOR_SIDEBAR { area.width } else { (area.width - 4).min(MAX_WIDTH) };
        let popup = centered_rect(width, MAX_HEIGHT, area);
        let inner = widgets::modal("").inner(popup);

        let names = PAGES.map(|page| page.name(strings));
        // Two columns for the marker, and three between the page and the list.
        let names_width = names.iter().map(|name| name.chars().count()).max().unwrap_or(0) as u16 + 2;
        let sidebar = inner.width >= MIN_WIDTH_FOR_SIDEBAR;
        let page_width = if sidebar { inner.width.saturating_sub(names_width + 3) } else { inner.width };
        // The hint, and a blank row above it where there is one to spare.
        let below = if inner.height >= 6 { 2 } else { 1 };
        let body = Rect { width: page_width, height: inner.height.saturating_sub(below), ..inner };

        let rows = self.page.rows(self.topic, body.width, strings);
        self.visible = usize::from(body.height).max(1);
        let last = rows.len().saturating_sub(self.visible);
        self.scroll = self.scroll.min(last);

        let mut title = strings.help_title.trim().to_string();
        if !sidebar {
            title = format!("{title} · {}", self.page.name(strings));
        }
        let title = widgets::scroll_marks(&title, self.scroll > 0, self.scroll < last);

        widgets::clear_surface(frame, popup);
        frame.render_widget(widgets::modal(&title), popup);
        let shown: Vec<Line> = rows.into_iter().skip(self.scroll).take(self.visible).collect();
        frame.render_widget(Paragraph::new(shown), body);
        if sidebar {
            let list: Vec<Line> = PAGES
                .iter()
                .zip(names)
                .map(|(page, name)| {
                    // The marker is what shows the choice under `NO_COLOR`.
                    let (marker, style) = if *page == self.page { ("\u{258c} ", theme::selection()) } else { ("  ", Style::default()) };
                    Line::styled(format!("{marker}{name}"), style)
                })
                .collect();
            frame.render_widget(Paragraph::new(list), Rect { x: inner.right() - names_width, width: names_width, ..body });
        }
        let hint = Rect { y: inner.bottom().saturating_sub(1), height: inner.height.min(1), ..inner };
        frame.render_widget(Paragraph::new(widgets::hint_line(strings.help_hint)), hint);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ES, RU, TR};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    const LANGUAGES: [&Strings; 4] = [&EN, &TR, &ES, &RU];

    fn draw(help: &mut HelpState, width: u16, height: u16, strings: &'static Strings) -> Vec<String> {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test backend");
        terminal.draw(|frame| help.render(frame, frame.area(), strings)).expect("render");
        let buffer = terminal.backend().buffer();
        (0..height).map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect()).collect()
    }

    fn press(help: &mut HelpState, code: KeyCode) -> bool {
        help.handle_key(KeyEvent::from(code))
    }

    fn open_at(page: HelpPage) -> HelpState {
        HelpState { page, ..HelpState::new(HelpTopic::ServerList) }
    }

    #[test]
    fn a_hint_becomes_one_row_per_binding() {
        assert_eq!(bindings("Enter: run  a: add  Esc: back"), vec!["Enter: run", "a: add", "Esc: back"]);
    }

    /// Some hints separate with a bullet; the overlay lists keys, not bullets.
    #[test]
    fn bullets_are_stripped_from_the_separator() {
        assert_eq!(bindings("Enter: confirm  •  Esc: quit"), vec!["Enter: confirm", "Esc: quit"]);
    }

    /// The overlay is built from the hints, so it must not be able to end up
    /// empty for a screen — that would be a screen documenting nothing.
    #[test]
    fn every_topic_lists_at_least_one_binding_in_every_language() {
        let topics = [
            HelpTopic::ServerList,
            HelpTopic::ServerForm,
            HelpTopic::Confirm,
            HelpTopic::Settings,
            HelpTopic::TotpPrompt,
            HelpTopic::ScriptList,
            HelpTopic::ScriptForm,
            HelpTopic::ScriptRun,
            HelpTopic::FileBrowser,
        ];
        for strings in [&EN, &TR, &ES, &RU] {
            for topic in topics {
                let count: usize = topic.hints(strings).iter().map(|h| bindings(h).len()).sum();
                assert!(count > 0, "{topic:?} lists nothing");
            }
        }
    }

    /// Nothing on a page may be out of reach: every row it has is on screen at
    /// some point on the way down, in every language, however little room there
    /// is and whether or not the sidebar takes some of it.
    #[test]
    fn every_page_can_be_read_to_its_end() {
        for strings in LANGUAGES {
            for page in PAGES {
                for (width, height) in [(30, 6), (44, 9), (80, 24), (200, 60)] {
                    let mut help = open_at(page);
                    let mut seen = draw(&mut help, width, height, strings).join("\n");
                    loop {
                        let before = help.scroll;
                        press(&mut help, KeyCode::Down);
                        let frame = draw(&mut help, width, height, strings);
                        if help.scroll == before {
                            break;
                        }
                        seen.push_str(&frame.join("\n"));
                    }
                    // Word by word: the rows depend on the width, which is the
                    // thing under test.
                    let inner = widgets::modal("").inner(Rect::new(0, 0, width, height)).width;
                    for (text, _) in page.paragraphs(help.topic, strings) {
                        for word in text.split_whitespace().filter(|word| word.chars().count() < usize::from(inner)) {
                            assert!(seen.contains(word), "{page:?} at {width}x{height} never shows {word:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn the_arrows_turn_the_pages_and_go_round() {
        let mut help = HelpState::new(HelpTopic::ServerList);
        for page in PAGES.iter().cycle().take(PAGES.len() + 1) {
            assert_eq!(help.page, *page);
            assert!(press(&mut help, KeyCode::Right));
        }
        press(&mut help, KeyCode::Left);
        press(&mut help, KeyCode::Left);
        assert_eq!(help.page, HelpPage::Keys);
    }

    #[test]
    fn a_turned_page_starts_at_its_top() {
        let mut help = open_at(HelpPage::Security);
        draw(&mut help, 80, 12, &EN);
        press(&mut help, KeyCode::End);
        draw(&mut help, 80, 12, &EN);
        assert!(help.scroll > 0);
        press(&mut help, KeyCode::Left);
        assert_eq!(help.scroll, 0);
    }

    #[test]
    fn only_the_closing_keys_close_it() {
        for code in [KeyCode::Esc, KeyCode::Char('q'), KeyCode::Char('?'), KeyCode::F(2)] {
            assert!(!press(&mut HelpState::new(HelpTopic::Settings), code), "{code:?}");
        }
        for code in [KeyCode::Enter, KeyCode::Char('d'), KeyCode::Down, KeyCode::Tab] {
            assert!(press(&mut HelpState::new(HelpTopic::Settings), code), "{code:?}");
        }
    }

    #[test]
    fn it_opens_on_the_page_about_the_screen() {
        for (topic, page) in [
            (HelpTopic::ServerList, HelpPage::General),
            (HelpTopic::FileBrowser, HelpPage::Files),
            (HelpTopic::ScriptForm, HelpPage::Scripts),
            (HelpTopic::Settings, HelpPage::Security),
        ] {
            assert_eq!(HelpState::new(topic).page, page, "{topic:?}");
        }
    }

    #[test]
    fn the_sidebar_names_every_page_where_there_is_room() {
        for strings in LANGUAGES {
            let screen = draw(&mut open_at(HelpPage::Files), 80, 24, strings).join("\n");
            for page in PAGES {
                assert!(screen.contains(page.name(strings)), "{page:?}");
            }
            assert!(screen.contains(&format!("\u{258c} {}", HelpPage::Files.name(strings))));
        }
        let narrow = draw(&mut open_at(HelpPage::Files), 50, 24, &EN);
        assert!(narrow[0].contains("Help · Files"), "{:?}", narrow[0]);
    }

    #[test]
    fn the_keys_page_lists_the_keys_of_the_screen_behind() {
        let mut help = HelpState { page: HelpPage::Keys, ..HelpState::new(HelpTopic::ScriptList) };
        let screen = draw(&mut help, 80, 24, &EN).join("\n");
        assert!(screen.contains("Enter: run"));
        assert!(screen.contains("d: delete"));
    }

    /// A key named in prose is a second copy of a binding, and the one nobody
    /// remembers to change.
    #[test]
    fn the_prose_names_no_key() {
        for strings in LANGUAGES {
            for page in PAGES.into_iter().filter(|page| *page != HelpPage::Keys) {
                for (text, _) in page.paragraphs(HelpTopic::ServerList, strings) {
                    for key in ["Ctrl", "Enter", "Esc", "Tab", "PgUp", "F1", "F2"] {
                        assert!(!text.split(|c: char| !c.is_alphanumeric()).any(|word| word == key), "{page:?} names {key}: {text}");
                    }
                }
            }
        }
    }

    /// The page gives the default in seconds.
    #[test]
    fn the_scripts_page_states_the_timeout_that_applies() {
        let seconds = crate::ssh::script_runner::STEP_TIMEOUT.as_secs().to_string();
        for strings in LANGUAGES {
            assert!(strings.help_scripts.iter().any(|text| text.contains(&seconds)));
        }
    }
}
