use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{List, ListItem, ListState, Paragraph, Wrap};
use zeroize::Zeroizing;

use super::setup::{self, SetupOutcome, SetupState, StoredCredentials};
use super::widgets::{self, mask};
use crate::config::ConnectMode;
use crate::i18n::{Lang, Strings};
use crate::tui::chrome;
use crate::tui::theme::{self, THEMES, Theme};
use crate::totp::AuthMode;

const LANGS: [Lang; 4] = [Lang::En, Lang::Tr, Lang::Es, Lang::Ru];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Language,
    Theme,
    Password,
    Security,
    AutoLock,
    Connect,
}

const TABS: [Tab; 6] = [Tab::Language, Tab::Theme, Tab::Password, Tab::Security, Tab::AutoLock, Tab::Connect];

/// The narrowest the tab list is allowed to be, whatever the longest
/// translated name measures. Below this the sidebar reads as a sliver rather
/// than a column, and the selection marker starts crowding the first letter.
const MIN_SIDEBAR_WIDTH: u16 = 18;

/// One place a tab is named, because two things read it: the sidebar draws it
/// and `render` measures the sidebar from it.
fn tab_title(tab: Tab, strings: &Strings) -> &'static str {
    match tab {
        Tab::Language => strings.settings_tab_language,
        Tab::Theme => strings.settings_tab_theme,
        Tab::Password => strings.settings_tab_password,
        Tab::Security => strings.settings_tab_security,
        Tab::AutoLock => strings.settings_tab_auto_lock,
        Tab::Connect => strings.settings_tab_connect,
    }
}

/// The two connect modes, in the order the tab lists them. The default is
/// first, so an installation that never chose reads its own behaviour off the
/// top of the list.
const CONNECT_MODES: [ConnectMode; 2] = [ConnectMode::FullScreen, ConnectMode::Pane];

/// Idle auto-lock choices, in minutes. `0` is "off"; anything else is a
/// timeout. Presets rather than a free-text field so the value can never be
/// something like `0.5` or a typo'd `1000`.
const AUTO_LOCK_CHOICES: [u32; 6] = [0, 1, 5, 15, 30, 60];

#[derive(Clone, Copy, PartialEq, Eq)]
enum PwField {
    Current,
    New,
    Confirm,
}

const PW_FIELDS: [PwField; 3] = [PwField::Current, PwField::New, PwField::Confirm];


/// What the Security tab can do. Which of them are offered depends on what the
/// vault holds — see `SettingsState::security_actions`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SecurityAction {
    ChangeMode,
    ChangeAuthenticator,
    EraseAuthenticator,
}

/// Where the Security tab is once an action has been picked.
enum SecurityFlow {
    /// The mode-change wizard. It is the same flow as first-run setup — there
    /// is no second implementation of "choose a mode and collect what it
    /// needs".
    Mode(SetupState),
    /// Waiting for the master password, which both authenticator actions are
    /// gated on.
    Password { action: SecurityAction, password: Zeroizing<String> },
    /// The password was right; the wizard's enrolment step, on its own.
    Enrol(SetupState),
}

/// F1 settings screen: a right-hand sidebar lists tabs (Language, Master
/// Password, Two-Factor); the main area to its left shows the selected tab's
/// content.
pub struct SettingsState {
    tab: Tab,
    lang_list_state: ListState,
    lang_selected: usize,
    theme_list_state: ListState,
    theme_selected: usize,
    pw_focus: PwField,
    current_password: Zeroizing<String>,
    new_password: Zeroizing<String>,
    confirm_password: Zeroizing<String>,
    pub error: Option<String>,
    pub info: Option<String>,

    // Auto-lock tab
    auto_lock_list_state: ListState,
    auto_lock_selected: usize,

    // Connect tab
    connect_list_state: ListState,
    connect_selected: usize,

    // Two-Factor tab
    auth_mode: AuthMode,
    /// What the vault holds, which can be more than `auth_mode` asks for.
    stored: StoredCredentials,
    /// Whether this machine can back the modes that need an OS credential
    /// store. Captured when the screen opens rather than probed per keystroke.
    credential_store: bool,
    security_selected: usize,
    security_flow: Option<SecurityFlow>,
}

pub enum SettingsOutcome {
    None,
    Close,
    LanguageSelected(Lang),
    ThemeSelected(Theme),
    /// Idle auto-lock timeout in minutes; `0` disables it.
    AutoLockSelected(u32),
    /// Which mode `Enter` connects in on the server list.
    ConnectModeSelected(ConnectMode),
    ChangePassword { current: Zeroizing<String>, new: Zeroizing<String> },
    /// Rebuild the vault's key slots for a different security mode. One
    /// outcome covers every transition — the old per-transition variants were
    /// four ways of saying the same thing.
    ChangeSecurityMode { mode: AuthMode, password: Option<Zeroizing<String>>, totp_secret: Option<Zeroizing<String>> },
    /// The master password for an authenticator action. Only the app can check
    /// it; a right one for `ChangeAuthenticator` comes back as
    /// `SettingsState::begin_authenticator_enrolment`.
    AuthenticatorPassword { action: SecurityAction, password: Zeroizing<String> },
    /// A new secret whose first code has been proved. Reachable only past the
    /// password check above.
    ReplaceAuthenticator(Zeroizing<String>),
}

impl SettingsState {
    /// Called by the app after a successful mode transition (enable/disable
    /// 2FA, switch to/from TOTP-only) so the Overview sub-view immediately
    /// reflects the new mode without requiring the user to close and reopen
    /// Settings.
    pub fn set_auth_mode(&mut self, auth_mode: AuthMode, stored: StoredCredentials) {
        self.auth_mode = auth_mode;
        self.stored = stored;
        self.security_flow = None;
        // The list of actions just changed under the selection.
        self.security_selected = 0;
    }

    /// The password was right: on to the new secret.
    pub fn begin_authenticator_enrolment(&mut self) {
        self.security_flow = Some(SecurityFlow::Enrol(SetupState::enrol_authenticator(self.auth_mode)));
    }

    fn authenticator_in_use(&self) -> bool {
        matches!(self.auth_mode, AuthMode::PasswordTotp | AuthMode::TotpDaily)
    }

    /// Erasing is offered only while the mode does not use the authenticator.
    /// Doing it in modes 3 and 4 would be a mode change in disguise.
    fn security_actions(&self) -> Vec<SecurityAction> {
        let mut actions = vec![SecurityAction::ChangeMode];
        if self.stored.authenticator {
            actions.push(SecurityAction::ChangeAuthenticator);
            if !self.authenticator_in_use() {
                actions.push(SecurityAction::EraseAuthenticator);
            }
        }
        actions
    }

    pub fn new(
        current_lang: Lang,
        current_theme: Theme,
        auth_mode: AuthMode,
        stored: StoredCredentials,
        credential_store: bool,
        auto_lock_minutes: u32,
        connect_mode: ConnectMode,
    ) -> Self {
        let lang_selected = LANGS.iter().position(|l| *l == current_lang).unwrap_or(0);
        let mut lang_list_state = ListState::default();
        lang_list_state.select(Some(lang_selected));

        let theme_selected = THEMES.iter().position(|t| *t == current_theme).unwrap_or(0);
        let mut theme_list_state = ListState::default();
        theme_list_state.select(Some(theme_selected));

        // A stored value outside the preset list (hand-edited, or a preset we
        // dropped later) falls back to the first entry rather than showing no
        // selection at all.
        let auto_lock_selected = AUTO_LOCK_CHOICES.iter().position(|m| *m == auto_lock_minutes).unwrap_or(0);
        let mut auto_lock_list_state = ListState::default();
        auto_lock_list_state.select(Some(auto_lock_selected));

        let connect_selected = CONNECT_MODES.iter().position(|m| *m == connect_mode).unwrap_or(0);
        let mut connect_list_state = ListState::default();
        connect_list_state.select(Some(connect_selected));

        Self {
            tab: Tab::Language,
            lang_list_state,
            lang_selected,
            theme_list_state,
            theme_selected,
            pw_focus: PwField::Current,
            current_password: Zeroizing::new(String::new()),
            new_password: Zeroizing::new(String::new()),
            confirm_password: Zeroizing::new(String::new()),
            error: None,
            info: None,

            auto_lock_list_state,
            auto_lock_selected,

            connect_list_state,
            connect_selected,

            auth_mode,
            stored,
            credential_store,
            security_selected: 0,
            security_flow: None,
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent, strings: &Strings) -> SettingsOutcome {
        match key.code {
            KeyCode::Esc if self.tab == Tab::Security && self.security_flow.is_some() => {
                self.security_flow = None;
                self.error = None;
                self.info = None;
                return SettingsOutcome::None;
            }
            KeyCode::Esc => return SettingsOutcome::Close,
            KeyCode::Left | KeyCode::Right
                if !(self.tab == Tab::Security && self.security_flow.is_some()) =>
            {
                self.tab = match self.tab {
                    Tab::Language => Tab::Theme,
                    Tab::Theme => Tab::Password,
                    Tab::Password => Tab::Security,
                    Tab::Security => Tab::AutoLock,
                    Tab::AutoLock => Tab::Connect,
                    Tab::Connect => Tab::Language,
                };
                self.error = None;
                self.info = None;
                return SettingsOutcome::None;
            }
            _ => {}
        }

        match self.tab {
            Tab::Language => self.handle_language_key(key),
            Tab::Theme => self.handle_theme_key(key),
            Tab::Password => self.handle_password_key(key, strings),
            Tab::Security => self.handle_security_key(key, strings),
            Tab::AutoLock => self.handle_auto_lock_key(key),
            Tab::Connect => self.handle_connect_key(key),
        }
    }

    fn handle_language_key(&mut self, key: KeyEvent) -> SettingsOutcome {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.lang_selected > 0 {
                    self.lang_selected -= 1;
                    self.lang_list_state.select(Some(self.lang_selected));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.lang_selected + 1 < LANGS.len() {
                    self.lang_selected += 1;
                    self.lang_list_state.select(Some(self.lang_selected));
                }
            }
            KeyCode::Enter => return SettingsOutcome::LanguageSelected(LANGS[self.lang_selected]),
            _ => {}
        }
        SettingsOutcome::None
    }

    fn handle_theme_key(&mut self, key: KeyEvent) -> SettingsOutcome {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.theme_selected > 0 {
                    self.theme_selected -= 1;
                    self.theme_list_state.select(Some(self.theme_selected));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.theme_selected + 1 < THEMES.len() {
                    self.theme_selected += 1;
                    self.theme_list_state.select(Some(self.theme_selected));
                }
            }
            KeyCode::Enter => return SettingsOutcome::ThemeSelected(THEMES[self.theme_selected]),
            _ => {}
        }
        SettingsOutcome::None
    }

    fn handle_auto_lock_key(&mut self, key: KeyEvent) -> SettingsOutcome {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.auto_lock_selected > 0 {
                    self.auto_lock_selected -= 1;
                    self.auto_lock_list_state.select(Some(self.auto_lock_selected));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.auto_lock_selected + 1 < AUTO_LOCK_CHOICES.len() {
                    self.auto_lock_selected += 1;
                    self.auto_lock_list_state.select(Some(self.auto_lock_selected));
                }
            }
            KeyCode::Enter => return SettingsOutcome::AutoLockSelected(AUTO_LOCK_CHOICES[self.auto_lock_selected]),
            _ => {}
        }
        SettingsOutcome::None
    }

    fn handle_connect_key(&mut self, key: KeyEvent) -> SettingsOutcome {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                if self.connect_selected > 0 {
                    self.connect_selected -= 1;
                    self.connect_list_state.select(Some(self.connect_selected));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.connect_selected + 1 < CONNECT_MODES.len() {
                    self.connect_selected += 1;
                    self.connect_list_state.select(Some(self.connect_selected));
                }
            }
            KeyCode::Enter => return SettingsOutcome::ConnectModeSelected(CONNECT_MODES[self.connect_selected]),
            _ => {}
        }
        SettingsOutcome::None
    }

    fn handle_password_key(&mut self, key: KeyEvent, strings: &Strings) -> SettingsOutcome {
        self.error = None;
        self.info = None;
        match key.code {
            KeyCode::Tab => self.move_pw_focus(1),
            KeyCode::BackTab => self.move_pw_focus(-1),
            KeyCode::Backspace => {
                self.active_pw_buffer_mut().pop();
            }
            // The binding that always arrives. Without the keyboard
            // enhancement flags a terminal sends `Ctrl+Enter` as a plain `CR`
            // (#38), indistinguishable from `Enter`, so the arm below it can
            // never match and the one binding the hint advertised for saving
            // did nothing. It sits above the `Char` arm deliberately: with
            // `CONTROL` held this is a command, not a letter to type.
            KeyCode::Char('s' | 'S') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return self.submit_password(strings);
            }
            KeyCode::Char(c) => {
                self.active_pw_buffer_mut().push(c);
            }
            KeyCode::Enter if key.modifiers.contains(KeyModifiers::CONTROL) => {
                return self.submit_password(strings);
            }
            KeyCode::Enter => {
                if self.pw_focus == PwField::Confirm {
                    return self.submit_password(strings);
                }
                self.move_pw_focus(1);
            }
            _ => {}
        }
        SettingsOutcome::None
    }

    fn move_pw_focus(&mut self, delta: i32) {
        let idx = PW_FIELDS.iter().position(|f| *f == self.pw_focus).unwrap_or(0);
        let len = PW_FIELDS.len() as i32;
        let next = (idx as i32 + delta).rem_euclid(len) as usize;
        self.pw_focus = PW_FIELDS[next];
    }

    fn active_pw_buffer_mut(&mut self) -> &mut Zeroizing<String> {
        match self.pw_focus {
            PwField::Current => &mut self.current_password,
            PwField::New => &mut self.new_password,
            PwField::Confirm => &mut self.confirm_password,
        }
    }

    fn submit_password(&mut self, strings: &Strings) -> SettingsOutcome {
        if self.new_password.len() < 8 {
            self.error = Some(strings.err_password_too_short.to_string());
            return SettingsOutcome::None;
        }
        if *self.new_password != *self.confirm_password {
            self.error = Some(strings.err_passwords_dont_match.to_string());
            self.confirm_password.clear();
            return SettingsOutcome::None;
        }

        let current = std::mem::replace(&mut self.current_password, Zeroizing::new(String::new()));
        let new = std::mem::replace(&mut self.new_password, Zeroizing::new(String::new()));
        self.confirm_password.clear();
        SettingsOutcome::ChangePassword { current, new }
    }


    /// The Security tab is a summary and a short list of actions, each of which
    /// takes the tab over until it is done. `Esc` inside one never gets here:
    /// `handle_key` backs out of the flow first.
    fn handle_security_key(&mut self, key: KeyEvent, strings: &Strings) -> SettingsOutcome {
        match &mut self.security_flow {
            Some(SecurityFlow::Mode(setup)) => match setup.handle_key(key, strings) {
                SetupOutcome::Create { mode, password, totp_secret } => {
                    self.security_flow = None;
                    SettingsOutcome::ChangeSecurityMode { mode, password, totp_secret }
                }
                SetupOutcome::None | SetupOutcome::Quit => SettingsOutcome::None,
            },
            Some(SecurityFlow::Enrol(setup)) => match setup.handle_key(key, strings) {
                SetupOutcome::Create { totp_secret: Some(secret), .. } => {
                    self.security_flow = None;
                    SettingsOutcome::ReplaceAuthenticator(secret)
                }
                _ => SettingsOutcome::None,
            },
            Some(SecurityFlow::Password { action, password }) => {
                self.error = None;
                match key.code {
                    // The flow stays where it is: a wrong password is retyped
                    // here, under the error the app sets.
                    KeyCode::Enter => SettingsOutcome::AuthenticatorPassword {
                        action: *action,
                        password: std::mem::replace(password, Zeroizing::new(String::new())),
                    },
                    KeyCode::Backspace => {
                        password.pop();
                        SettingsOutcome::None
                    }
                    KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                        password.push(c);
                        SettingsOutcome::None
                    }
                    _ => SettingsOutcome::None,
                }
            }
            None => self.handle_security_overview_key(key),
        }
    }

    fn handle_security_overview_key(&mut self, key: KeyEvent) -> SettingsOutcome {
        let actions = self.security_actions();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.security_selected = self.security_selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.security_selected = (self.security_selected + 1).min(actions.len() - 1),
            KeyCode::Enter => {
                self.error = None;
                self.info = None;
                self.security_flow = Some(match actions[self.security_selected] {
                    SecurityAction::ChangeMode => {
                        SecurityFlow::Mode(SetupState::new(self.credential_store).embedded(self.stored))
                    }
                    action => SecurityFlow::Password { action, password: Zeroizing::new(String::new()) },
                });
            }
            _ => {}
        }
        SettingsOutcome::None
    }

    pub fn render(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        let body = chrome::render(frame, area, strings.settings_title, Vec::new(), strings);

        // Measured rather than fixed at 24: a translated tab name is a
        // different length in every language, and the old constant either
        // clipped one or left a column of empty border beside it.
        //
        // It is floored but deliberately *not* grown with the frame. The
        // detail pane on the server list has content that wraps — an address,
        // a tag list, a CPU model — and columns are what it was short of. Six
        // tab names have nothing to do with extra width, and every column this
        // takes is one the content pane loses, which is the pane the mode
        // chooser now fills.
        let measured = TABS.iter().map(|t| tab_title(*t, strings).chars().count()).max().unwrap_or(0) as u16 + 6;
        let sidebar = measured.max(MIN_SIDEBAR_WIDTH).min(body.width / 3);
        let chunks = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(0), Constraint::Length(sidebar)])
            .split(body);

        self.render_content(frame, chunks[0], strings);
        self.render_sidebar(frame, chunks[1], strings);
    }

    fn render_sidebar(&self, frame: &mut Frame, area: Rect, strings: &Strings) {
        let items: Vec<ListItem> = TABS
            .iter()
            .map(|t| {
                let style = if *t == self.tab { theme::selection() } else { Style::default() };
                ListItem::new(tab_title(*t, strings)).style(style)
            })
            .collect();

        let list = List::new(items).block(widgets::panel(strings.settings_title));
        frame.render_widget(list, area);
    }

    fn render_content(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        match self.tab {
            Tab::Language => self.render_language_tab(frame, area, strings),
            Tab::Theme => self.render_theme_tab(frame, area, strings),
            Tab::Password => self.render_password_tab(frame, area, strings),
            Tab::Security => self.render_security_tab(frame, area, strings),
            Tab::AutoLock => self.render_auto_lock_tab(frame, area, strings),
            Tab::Connect => self.render_connect_tab(frame, area, strings),
        }
    }

    fn render_auto_lock_tab(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        let items: Vec<ListItem> = AUTO_LOCK_CHOICES
            .iter()
            .map(|m| {
                let label = if *m == 0 {
                    strings.auto_lock_off.to_string()
                } else {
                    format!("{m}{}", strings.auto_lock_minutes_suffix)
                };
                ListItem::new(label)
            })
            .collect();
        let footer = if let Some(err) = &self.error {
            Span::styled(err.clone(), Style::default().fg(theme::error()))
        } else if let Some(info) = &self.info {
            Span::styled(info.clone(), Style::default().fg(theme::success()))
        } else {
            Span::styled(strings.settings_auto_lock_hint, Style::default().fg(theme::hint()))
        };
        widgets::render_list(frame, area, strings.settings_tab_auto_lock, items, &mut self.auto_lock_list_state, None, Some(Line::from(footer)), true);
    }

    fn render_connect_tab(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        // Wrapped by hand: a `ListItem` truncates at the border, and these are
        // sentences rather than labels — the mode descriptions lost their last
        // words to the right edge until the mode chooser did the same.
        let width = widgets::panel("").inner(area).width;
        let items: Vec<ListItem> = CONNECT_MODES
            .iter()
            .map(|m| {
                let text = match m {
                    ConnectMode::FullScreen => strings.connect_mode_full_screen,
                    ConnectMode::Pane => strings.connect_mode_pane,
                };
                ListItem::new(widgets::wrap_text(text, width).into_iter().map(Line::from).collect::<Vec<_>>())
            })
            .collect();
        let footer = if let Some(err) = &self.error {
            Span::styled(err.clone(), Style::default().fg(theme::error()))
        } else if let Some(info) = &self.info {
            Span::styled(info.clone(), Style::default().fg(theme::success()))
        } else {
            // The same keys as every other list on this screen, so the same
            // string — the help overlay stays one row per binding.
            Span::styled(strings.settings_lang_hint, Style::default().fg(theme::hint()))
        };
        widgets::render_list(frame, area, strings.settings_tab_connect, items, &mut self.connect_list_state, None, Some(Line::from(footer)), true);
    }

    fn render_theme_tab(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        let items: Vec<ListItem> = THEMES
            .iter()
            .map(|t| {
                ListItem::new(match t {
                    Theme::Auto => strings.theme_auto,
                    Theme::Dark => strings.theme_dark,
                    Theme::Light => strings.theme_light,
                })
            })
            .collect();
        // Picking a preset under `NO_COLOR` still stores it and still applies
        // the next time the variable is unset — but nothing changes on screen
        // right now, and a setting that silently does nothing needs saying.
        let footer = if theme::no_color() {
            Span::styled(strings.theme_no_color_note, Style::default().fg(theme::warning()))
        } else {
            // The same keys as the language list, so the same string — and the
            // help overlay stays one row per binding rather than two identical ones.
            Span::styled(strings.settings_lang_hint, Style::default().fg(theme::hint()))
        };
        widgets::render_list(frame, area, strings.settings_tab_theme, items, &mut self.theme_list_state, None, Some(Line::from(footer)), true);
    }

    fn render_language_tab(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        let items: Vec<ListItem> = LANGS
            .iter()
            .map(|l| ListItem::new(format!("{} ({})", native_name(*l), l.code())))
            .collect();
        let footer = Line::from(Span::styled(strings.settings_lang_hint, Style::default().fg(theme::hint())));
        widgets::render_list(frame, area, strings.settings_tab_language, items, &mut self.lang_list_state, None, Some(footer), true);
    }

    fn render_password_tab(&self, frame: &mut Frame, area: Rect, strings: &Strings) {
        let field_line = |label: &str, value: String, field: PwField, this: &Self| {
            let cursor = if this.pw_focus == field { "_" } else { "" };
            let style = if this.pw_focus == field {
                Style::default().fg(theme::accent())
            } else {
                Style::default()
            };
            Line::from(vec![
                Span::styled(format!("{label}: "), style),
                Span::raw(format!("{value}{cursor}")),
            ])
        };

        let mut lines = vec![
            field_line(strings.settings_current_password, mask(&self.current_password), PwField::Current, self),
            field_line(strings.settings_new_password, mask(&self.new_password), PwField::New, self),
            field_line(
                strings.settings_confirm_password,
                mask(&self.confirm_password),
                PwField::Confirm,
                self,
            ),
            Line::from(""),
        ];

        if let Some(err) = &self.error {
            lines.push(Line::from(Span::styled(err.clone(), Style::default().fg(theme::error()))));
        } else if let Some(info) = &self.info {
            lines.push(Line::from(Span::styled(info.clone(), Style::default().fg(theme::success()))));
        } else {
            lines.push(Line::from(Span::styled(
                strings.settings_password_hint,
                Style::default().fg(theme::hint()),
            )));
        }

        let block = widgets::panel(strings.settings_tab_password);
        frame.render_widget(Paragraph::new(lines).block(block), area);
    }

    fn render_security_password(&self, frame: &mut Frame, area: Rect, action: SecurityAction, password: &str, strings: &Strings) {
        let mut lines = Vec::new();
        if action == SecurityAction::EraseAuthenticator {
            lines.push(Line::from(Span::styled(strings.settings_erase_authenticator_note, Style::default().fg(theme::warning()))));
            lines.push(Line::from(""));
        }
        lines.push(Line::from(format!("{}: {}_", strings.settings_current_password, mask(password))));
        let focus_row = lines.len() - 1;
        lines.push(Line::from(""));
        lines.push(Line::from(match &self.error {
            Some(err) => Span::styled(err.clone(), Style::default().fg(theme::error())),
            None => Span::styled(strings.tf_verify_hint, Style::default().fg(theme::hint())),
        }));
        widgets::render_pane(frame, area, security_action_title(action, strings), lines, focus_row, strings.terminal_too_small);
    }

    fn render_security_tab(&mut self, frame: &mut Frame, area: Rect, strings: &Strings) {
        match &self.security_flow {
            Some(SecurityFlow::Mode(setup) | SecurityFlow::Enrol(setup)) => return setup.render(frame, area, strings),
            Some(SecurityFlow::Password { action, password }) => {
                return self.render_security_password(frame, area, *action, password, strings);
            }
            None => {}
        }

        let mut lines = vec![
            Line::from(format!("{}: {}", strings.settings_security_current, setup::mode_title(self.auth_mode, strings))),
            Line::from(Span::styled(setup::mode_description(self.auth_mode, strings), Style::default().fg(theme::hint()))),
            Line::from(""),
        ];

        // A mode that stops using a credential keeps it, so "off" must not
        // read as "gone": a stored password still opens the vault.
        let unused_password = self.stored.password && self.auth_mode == AuthMode::None;
        let unused_authenticator = self.stored.authenticator && !self.authenticator_in_use();
        for (unused, name) in [
            (unused_password, strings.settings_tab_password),
            (unused_authenticator, strings.setup_authenticator_step),
        ] {
            if unused {
                lines.push(Line::from(format!("{name}: {}", strings.settings_security_stored_unused)));
            }
        }
        if unused_password || unused_authenticator {
            lines.push(Line::from(""));
        }

        for (i, action) in self.security_actions().into_iter().enumerate() {
            let style = if i == self.security_selected { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default() };
            lines.push(Line::from(Span::styled(security_action_title(action, strings), style)));
        }

        // A change that had nothing to ask is over in one keystroke; without
        // this neither its success nor its failure showed anywhere.
        lines.push(Line::from(""));
        lines.push(Line::from(if let Some(err) = &self.error {
            Span::styled(err.clone(), Style::default().fg(theme::error()))
        } else if let Some(info) = &self.info {
            Span::styled(info.clone(), Style::default().fg(theme::success()))
        } else {
            Span::styled(strings.settings_lang_hint, Style::default().fg(theme::hint()))
        }));

        let block = widgets::panel(strings.settings_tab_security);
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }).block(block), area);
    }
}

fn security_action_title(action: SecurityAction, strings: &Strings) -> &'static str {
    match action {
        SecurityAction::ChangeMode => strings.settings_action_change_mode,
        SecurityAction::ChangeAuthenticator => strings.settings_action_change_authenticator,
        SecurityAction::EraseAuthenticator => strings.settings_action_erase_authenticator,
    }
}

fn native_name(lang: Lang) -> &'static str {
    match lang {
        Lang::En => "English",
        Lang::Tr => "Türkçe",
        Lang::Es => "Español",
        Lang::Ru => "Русский",
    }
}

#[cfg(test)]
impl SettingsState {
    /// The secret on the enrolment screen, for `app::tests` to prove.
    pub(crate) fn enrolling_secret(&self) -> Option<&str> {
        match &self.security_flow {
            Some(SecurityFlow::Enrol(setup)) => Some(setup.pending_secret()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::EN;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn state() -> SettingsState {
        SettingsState::new(Lang::En, Theme::Dark, AuthMode::Password, StoredCredentials { password: true, authenticator: false }, false, 15, ConnectMode::FullScreen)
    }

    fn press(state: &mut SettingsState, code: KeyCode) -> SettingsOutcome {
        state.handle_key(KeyEvent::from(code), &EN)
    }

    fn render(state: &mut SettingsState) -> String {
        let mut terminal = Terminal::new(TestBackend::new(80, 20)).expect("test backend");
        terminal.draw(|frame| state.render(frame, frame.area(), &EN)).expect("render");
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    /// The theme sits next to the language, which is where the issue asks for
    /// it and where a reader looking for "display settings" will go.
    #[test]
    fn the_theme_tab_is_the_one_after_language() {
        let mut s = state();
        press(&mut s, KeyCode::Right);
        let screen = render(&mut s);
        assert!(screen.contains("Auto"));
        assert!(screen.contains("Dark"));
        assert!(screen.contains("Light"));
    }

    #[test]
    fn enter_picks_the_highlighted_preset() {
        let mut s = state();
        press(&mut s, KeyCode::Right);
        press(&mut s, KeyCode::Down);
        let SettingsOutcome::ThemeSelected(theme) = press(&mut s, KeyCode::Enter) else {
            panic!("Enter should select a theme");
        };
        assert_eq!(theme, Theme::Light);
    }

    /// `1` is one of the choices, so a suffix with a plural in it is wrong on
    /// the first row — `1 minutes`.
    #[test]
    fn the_one_minute_auto_lock_is_not_plural() {
        let mut s = state();
        for _ in 0..TABS.iter().position(|t| *t == Tab::AutoLock).expect("an auto-lock tab") {
            press(&mut s, KeyCode::Right);
        }
        let screen = render(&mut s);
        assert!(screen.contains("1 min"), "the one-minute choice is listed");
        assert!(!screen.contains("1 minutes"));
        assert!(!crate::i18n::ES.auto_lock_minutes_suffix.contains("minutos"), "1 minutos");
    }

    /// A translated tab list is a different length in every language, and the
    /// sidebar is measured from it — so the floor has to hold for all four,
    /// and the third-of-the-frame cap has to stop it eating the content pane
    /// on a narrow terminal.
    #[test]
    fn the_sidebar_has_a_floor_and_never_takes_a_third_of_the_frame() {
        for strings in [&EN, &crate::i18n::TR, &crate::i18n::ES, &crate::i18n::RU] {
            let measured = TABS.iter().map(|t| tab_title(*t, strings).chars().count()).max().unwrap_or(0) as u16 + 6;
            for width in [60u16, 80, 120, 200] {
                let sidebar = measured.max(MIN_SIDEBAR_WIDTH).min(width / 3);
                assert!(sidebar <= width / 3, "{width}: the sidebar is taking the content pane's columns");
                if width / 3 >= MIN_SIDEBAR_WIDTH {
                    assert!(sidebar >= MIN_SIDEBAR_WIDTH, "{width}: below the floor");
                }
            }
        }
    }

    /// The chooser replaces the tab's content and leaves the sidebar beside
    /// it, rather than floating over the app as a dialog. It used to centre
    /// itself at a fixed 76 columns inside a pane already narrower than that.
    #[test]
    fn the_mode_chooser_becomes_the_security_tab_with_the_sidebar_still_beside_it() {
        let width = 100u16;
        let mut s = state();
        while s.tab != Tab::Security {
            press(&mut s, KeyCode::Right);
        }
        press(&mut s, KeyCode::Enter);
        assert!(matches!(s.security_flow, Some(SecurityFlow::Mode(_))), "Enter opens the chooser");

        let mut terminal = Terminal::new(TestBackend::new(width, 30)).expect("test backend");
        terminal.draw(|frame| s.render(frame, frame.area(), &EN)).expect("render");
        let cells: Vec<String> = terminal.backend().buffer().content().iter().map(|c| c.symbol().to_string()).collect();
        let rows: Vec<String> = cells.chunks(width as usize).map(|row| row.concat()).collect();

        let screen = rows.concat();
        assert!(screen.contains(EN.settings_tab_language), "the sidebar is still there");
        assert!(screen.contains(setup::mode_title(AuthMode::Password, &EN)), "and the chooser is the pane");

        // The chooser's own border reaches the right edge of the frame: it is
        // filling the content rect rather than floating inside it.
        let border = rows.iter().find(|r| r.trim_end().ends_with('\u{256e}')).expect("a top border");
        assert!(border.ends_with('\u{256e}'), "{border:?}");
    }

    /// Erasing is how a kept authenticator really goes (#47). In modes 3 and 4
    /// it is in use, and erasing it there would be a mode change in disguise.
    #[test]
    fn the_authenticator_actions_follow_what_the_vault_holds() {
        use SecurityAction::*;
        let actions = |mode, authenticator| {
            let mut s = state();
            s.set_auth_mode(mode, StoredCredentials { password: true, authenticator });
            s.security_actions()
        };
        assert_eq!(actions(AuthMode::Password, false), [ChangeMode], "nothing to change or erase");
        assert_eq!(actions(AuthMode::None, true), [ChangeMode, ChangeAuthenticator, EraseAuthenticator]);
        assert_eq!(actions(AuthMode::Password, true), [ChangeMode, ChangeAuthenticator, EraseAuthenticator]);
        assert_eq!(actions(AuthMode::PasswordTotp, true), [ChangeMode, ChangeAuthenticator]);
        assert_eq!(actions(AuthMode::TotpDaily, true), [ChangeMode, ChangeAuthenticator]);
    }

    /// Switching a factor off keeps it (#46), and the tab has to say so: "off"
    /// alone would read as "gone" while the password still opens the vault.
    #[test]
    fn a_stored_credential_the_mode_does_not_use_is_shown() {
        let security = |mode, password, authenticator| {
            let mut s = state();
            s.set_auth_mode(mode, StoredCredentials { password, authenticator });
            while s.tab != Tab::Security {
                press(&mut s, KeyCode::Right);
            }
            render(&mut s).matches(EN.settings_security_stored_unused).count()
        };
        assert_eq!(security(AuthMode::None, true, true), 2);
        assert_eq!(security(AuthMode::Password, true, true), 1, "the password is in use there");
        assert_eq!(security(AuthMode::PasswordTotp, true, true), 0);
        assert_eq!(security(AuthMode::TotpDaily, true, true), 0);
        assert_eq!(security(AuthMode::None, false, false), 0);
    }

    /// Every tab has to stay reachable by walking right — a new one inserted
    /// mid-cycle is exactly how that breaks.
    #[test]
    fn the_tab_cycle_returns_to_where_it_started() {
        let mut s = state();
        for _ in 0..TABS.len() {
            press(&mut s, KeyCode::Right);
        }
        assert!(render(&mut s).contains("English"), "back on the language tab");
    }

    /// The preference is the screen's only job here — the two flows are
    /// `app.rs`'s. `Enter` on the second entry has to name the pane, and it
    /// has to be reachable by walking the cycle rather than only by index.
    #[test]
    fn the_connect_tab_offers_both_modes() {
        let mut s = state();
        for _ in 0..TABS.len() - 1 {
            press(&mut s, KeyCode::Right);
        }
        let screen = render(&mut s);
        assert!(screen.contains("Full screen"), "got {screen}");
        assert!(screen.contains("pane"));

        press(&mut s, KeyCode::Down);
        let SettingsOutcome::ConnectModeSelected(mode) = press(&mut s, KeyCode::Enter) else {
            panic!("Enter should select a connect mode");
        };
        assert_eq!(mode, ConnectMode::Pane);
    }

    /// The list opens on what is stored, not on the first entry — otherwise
    /// the tab would report the wrong mode to anyone who had changed it.
    #[test]
    fn the_connect_tab_opens_on_the_stored_mode() {
        let mut s = SettingsState::new(Lang::En, Theme::Dark, AuthMode::Password, StoredCredentials::default(), false, 15, ConnectMode::Pane);
        for _ in 0..TABS.len() - 1 {
            press(&mut s, KeyCode::Right);
        }
        let SettingsOutcome::ConnectModeSelected(mode) = press(&mut s, KeyCode::Enter) else {
            panic!("Enter should select a connect mode");
        };
        assert_eq!(mode, ConnectMode::Pane);
    }
}
