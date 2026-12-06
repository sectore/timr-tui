use crate::{
    args::Args,
    common::{AppEditMode, AppTime, AppTimeFormat, ClockName, ClockTypeId, Content, Style, Toggle},
    constants::{TABATA_MAX_ROUNDS, TABATA_PAUSE, TABATA_WORK, TICK_VALUE_MS},
    event::Event,
    events::{self, TuiEventHandler},
    storage::AppStorage,
    terminal::Terminal,
    widgets::{
        clock::{self, ClockDisplay, ClockState, ClockStateArgs},
        countdown::{Countdown, CountdownState, CountdownStateArgs},
        event::{EventState, EventStateArgs, EventWidget},
        footer::{Footer, FooterState},
        header::Header,
        local_time::{LocalTimeState, LocalTimeStateArgs, LocalTimeWidget},
        pomodoro::{
            Mode as PomodoroMode, PauseDuration, PomodoroState, PomodoroStateArgs, PomodoroWidget,
        },
        progressbar::Progressbar,
        timer::{Timer, TimerState},
    },
};

use crossterm::event::Event as CrosstermEvent;
use time::OffsetDateTime;

#[cfg(feature = "sound")]
use crate::{args::SoundArg, sound::Sound};
#[cfg(feature = "sound")]
use std::path::PathBuf;

use color_eyre::Result;
use ratatui::{
    buffer::Buffer,
    crossterm::event::{KeyCode, KeyEvent},
    layout::{Constraint, Layout, Position, Rect},
    widgets::{StatefulWidget, Widget},
};

use std::time::Duration;
use tracing::{debug, error};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Running,
    Quit,
}

#[derive(PartialEq, Eq)]
enum TimedContent {
    Countdown(ClockDisplay, String, Option<String>),
    Timer(ClockDisplay),
    Pomodoro(ClockDisplay, PomodoroMode, u64),
    Event(ClockDisplay),
    LocalTime(String, time::Date),
}

#[derive(PartialEq, Eq)]
struct TimedDisplay {
    content: TimedContent,
    progress_width: Option<u16>,
    footer_time: Option<String>,
    local_time_available: bool,
}

pub struct App {
    content: Content,
    mode: Mode,
    notification: Toggle,
    blink: Toggle,
    sound_toggle: Toggle,
    #[cfg(feature = "sound")]
    sound: Option<Sound>,
    app_time: AppTime,
    app_time_format: AppTimeFormat,
    countdown: CountdownState,
    timer: TimerState,
    pomodoro: PomodoroState,
    event: EventState,
    local_time: LocalTimeState,
    style: Style,
    with_decis: bool,
    vim_motions: bool,
    footer: FooterState,
    cursor_position: Option<Position>,
}

pub struct AppArgs {
    pub style: Style,
    pub with_decis: bool,
    pub notification: Toggle,
    pub blink: Toggle,
    pub sound_toggle: Toggle,
    pub show_menu: bool,
    pub vim_motions: bool,
    pub app_time_format: AppTimeFormat,
    pub content: Content,
    pub pomodoro_mode: PomodoroMode,
    pub pomodoro_round: u64,
    pub pomodoro_auto_switch: bool,
    pub pomodoro_max_rounds: Option<u64>,
    pub initial_value_work: Duration,
    pub current_value_work: Duration,
    pub pause_duration: PauseDuration,
    pub current_value_pause: Duration,
    pub initial_value_countdown: Duration,
    pub current_value_countdown: Duration,
    pub target_time_countdown: Option<OffsetDateTime>,
    pub current_value_timer: Duration,
    pub event: Event,
    pub app_tx: events::AppEventTx,
    #[cfg(feature = "sound")]
    pub sound_path: Option<PathBuf>,
    pub footer_toggle_app_time: Toggle,
}

pub struct FromAppArgs {
    pub args: Args,
    pub stg: AppStorage,
    pub app_tx: events::AppEventTx,
}

/// Creates an `App` by merging `Args` and `AppStorage` (`Args` wins)
/// and adding `AppEventTx`
impl From<FromAppArgs> for App {
    fn from(args: FromAppArgs) -> Self {
        let FromAppArgs { args, stg, app_tx } = args;

        let work_from_args = args.tabata.then_some(TABATA_WORK).or(args.work);
        let pause_from_args = args
            .tabata
            .then_some(PauseDuration::Fixed(TABATA_PAUSE))
            .or(args.pause);
        let max_rounds_from_args = args.tabata.then_some(TABATA_MAX_ROUNDS).or(args.max_rounds);

        let is_pause_from_args = pause_from_args.is_some();
        let pause_duration = pause_from_args.unwrap_or(stg.pause_duration);
        let current_value_pause = if is_pause_from_args {
            pause_duration.for_round(stg.pomodoro_count)
        } else {
            stg.current_value_pause
        };

        App::new(AppArgs {
            with_decis: args.decis || stg.with_decis,
            show_menu: args.menu || stg.show_menu,
            vim_motions: args.vim.unwrap_or(stg.vim).into(),
            notification: args.notification.unwrap_or(stg.notification),
            blink: args.blink.unwrap_or(stg.blink),
            app_time_format: stg.app_time_format,
            // Check args to set a possible mode to start with.
            content: match args.mode {
                Some(mode) => mode,
                // check other args (especially durations)
                None => {
                    if work_from_args.is_some() || is_pause_from_args {
                        Content::Pomodoro
                    } else if args.countdown.is_some() {
                        Content::Countdown
                    } else if args.event.is_some() {
                        Content::Event
                    }
                    // in other case just use latest stored state
                    else {
                        stg.content
                    }
                }
            },
            style: args.style.unwrap_or(stg.style),
            pomodoro_mode: stg.pomodoro_mode,
            pomodoro_round: stg.pomodoro_count,
            pomodoro_auto_switch: args.auto_switch || args.tabata || stg.pomodoro_auto_switch,
            pomodoro_max_rounds: max_rounds_from_args
                // 0 -> resets `max_rounds`
                .and_then(|n| (n > 0).then_some(n))
                .or(stg.pomodoro_max_rounds),
            initial_value_work: work_from_args.unwrap_or(stg.inital_value_work),
            // invalidate `current_value_work` if an initial value is set via args
            current_value_work: work_from_args.unwrap_or(stg.current_value_work),
            pause_duration,
            current_value_pause,
            initial_value_countdown: args.countdown.unwrap_or(stg.inital_value_countdown),
            // invalidate `current_value_countdown` if an initial value is set via args
            current_value_countdown: args.countdown.unwrap_or(stg.current_value_countdown),
            target_time_countdown: match args.countdown {
                // reset value if countdown is set by arguments
                Some(_) => None,
                None => stg.target_time_countdown,
            },
            current_value_timer: stg.current_value_timer,
            event: args.event.unwrap_or(stg.event),
            app_tx,
            #[cfg(feature = "sound")]
            sound_toggle: args.sound.as_ref().map_or(stg.sound, SoundArg::toggle),
            // without sound: keep the stored value for builds with sound
            #[cfg(not(feature = "sound"))]
            sound_toggle: stg.sound,
            #[cfg(feature = "sound")]
            sound_path: match args.sound {
                Some(SoundArg::File(path)) => Some(path),
                _ => None,
            },
            footer_toggle_app_time: stg.footer_app_time,
        })
    }
}

impl App {
    pub fn new(args: AppArgs) -> Self {
        let AppArgs {
            style,
            show_menu,
            vim_motions,
            app_time_format,
            initial_value_work,
            pause_duration,
            initial_value_countdown,
            current_value_work,
            current_value_pause,
            current_value_countdown,
            target_time_countdown,
            current_value_timer,
            content,
            with_decis,
            pomodoro_mode,
            pomodoro_round,
            pomodoro_auto_switch,
            pomodoro_max_rounds,
            event,
            notification,
            blink,
            sound_toggle,
            app_tx,
            footer_toggle_app_time,
            #[cfg(feature = "sound")]
            sound_path,
        } = args;
        let app_time = AppTime::new();

        #[cfg(feature = "sound")]
        let sound = Sound::new(sound_path).ok();

        Self {
            mode: Mode::Running,
            notification,
            blink,
            sound_toggle,
            #[cfg(feature = "sound")]
            sound,
            content,
            app_time,
            app_time_format,
            style,
            with_decis,
            vim_motions,
            countdown: CountdownState::new(CountdownStateArgs {
                initial_value: initial_value_countdown,
                current_value: current_value_countdown,
                target_time: target_time_countdown,
                app_time,
                // target time format is in sync how footer shows its local time
                target_time_format: if footer_toggle_app_time == Toggle::On {
                    Some(app_time_format)
                } else {
                    None
                },
                with_decis,
                app_tx: app_tx.clone(),
                vim_motions,
            }),
            timer: TimerState::new(
                ClockState::<clock::Timer>::new(ClockStateArgs {
                    initial_value: Duration::ZERO,
                    current_value: current_value_timer,
                    tick_value: Duration::from_millis(TICK_VALUE_MS),
                    with_decis,
                    app_tx: Some(app_tx.clone()),
                })
                .with_name(ClockName::from("Timer")),
                vim_motions,
            ),
            pomodoro: PomodoroState::new(PomodoroStateArgs {
                mode: pomodoro_mode,
                initial_value_work,
                current_value_work,
                pause_duration,
                current_value_pause,
                with_decis,
                round: pomodoro_round,
                app_tx: app_tx.clone(),
                vim_motions,
                auto_switch: pomodoro_auto_switch,
                max_rounds: pomodoro_max_rounds,
            }),
            local_time: LocalTimeState::new(LocalTimeStateArgs {
                app_time,
                app_time_format,
            }),
            event: EventState::new(EventStateArgs {
                app_time,
                event,
                with_decis,
                app_tx: app_tx.clone(),
                event_time_format: if footer_toggle_app_time == Toggle::On {
                    Some(app_time_format)
                } else {
                    None
                },
            }),
            footer: FooterState::new(
                show_menu,
                if footer_toggle_app_time == Toggle::On {
                    Some(app_time_format)
                } else {
                    None
                },
                vim_motions,
            ),
            cursor_position: None,
        }
    }

    pub async fn run(
        mut self,
        terminal: &mut Terminal,
        mut events: events::Events,
    ) -> Result<Self> {
        // Closure to handle `KeyEvent`'s
        let handle_key_event = |app: &mut Self, key: KeyEvent| {
            debug!("Received key {:?}", key.code);
            match key.code {
                KeyCode::Char('q') => app.mode = Mode::Quit,
                KeyCode::Char('1') => app.content = Content::Countdown,
                KeyCode::Char('2') => app.content = Content::Timer,
                KeyCode::Char('3') => app.content = Content::Pomodoro,
                KeyCode::Char('4') => app.content = Content::Event,
                KeyCode::Char('5') => app.content = Content::LocalTime,
                // switch `screens`
                KeyCode::Right if !app.vim_motions => {
                    app.content = app.content.next();
                }
                KeyCode::Char('l') if app.vim_motions => {
                    app.content = app.content.next();
                }
                KeyCode::Left if !app.vim_motions => {
                    app.content = app.content.prev();
                }
                KeyCode::Char('h') if app.vim_motions => {
                    app.content = app.content.prev();
                }
                // toogle app time format
                KeyCode::Char(':') => {
                    if app.content == Content::LocalTime {
                        // For LocalTime content: just cycle through formats
                        app.app_time_format = app.app_time_format.next();
                        app.local_time.set_app_time_format(app.app_time_format);
                        // Only update footer if it's currently showing time
                        if app.footer.app_time_format().is_some() {
                            app.footer.set_app_time_format(Some(app.app_time_format));
                        }
                    } else {
                        // For other content: allow footer to toggle between formats and None
                        let new_format = match app.footer.app_time_format() {
                            // footer is hidden -> show first format
                            None => Some(AppTimeFormat::first()),
                            Some(v) => {
                                if v != &AppTimeFormat::last() {
                                    Some(v.next())
                                } else {
                                    // reached last format -> hide footer time
                                    None
                                }
                            }
                        };

                        if let Some(format) = new_format {
                            app.app_time_format = format;
                            app.local_time.set_app_time_format(format);
                        }
                        app.footer.set_app_time_format(new_format);
                        app.countdown.set_app_time_format(new_format);
                        app.event.set_app_time_format(new_format);
                    }
                }
                KeyCode::Char(',') => {
                    app.style = app.style.next();
                }
                KeyCode::Char('.') => {
                    app.with_decis.toggle();
                    // update clocks
                    app.timer.set_with_decis(app.with_decis);
                    app.countdown.set_with_decis(app.with_decis);
                    app.pomodoro.set_with_decis(app.with_decis);
                    app.event.set_with_decis(app.with_decis);
                }
                // toogle menu
                KeyCode::Char('m') => app.footer.set_show_menu(!app.footer.get_show_menu()),
                KeyCode::Char('d') => app.notification = !app.notification,
                #[cfg(feature = "sound")]
                KeyCode::Char('s') => app.sound_toggle = !app.sound_toggle,
                _ => {}
            };
        };
        // Closure to handle `TuiEvent`'s
        // It returns a flag (bool) whether the app needs to be re-drawn or not
        let handle_tui_events = |app: &mut Self, event: events::TuiEvent, width: u16| {
            let previous =
                matches!(event, events::TuiEvent::Tick).then(|| app.timed_display(width));
            if previous.is_some() {
                app.app_time = AppTime::new();
                app.countdown.set_app_time(app.app_time);
                app.local_time.set_app_time(app.app_time);
                app.event.set_app_time(app.app_time);
            }

            // Pipe events into subviews and handle only 'unhandled' events afterwards
            let unhandled = match app.content {
                Content::Countdown => app.countdown.update(event.clone()),
                Content::Timer => app.timer.update(event.clone()),
                Content::Pomodoro => app.pomodoro.update(event.clone()),
                Content::Event => app.event.update(event.clone()),
                Content::LocalTime => app.local_time.update(event.clone()),
            };
            // from all 'unhandled' events we are interested in `CrosstermEvent::Key` only
            if let Some(events::TuiEvent::Crossterm(CrosstermEvent::Key(key))) = unhandled {
                handle_key_event(app, key);
            }

            match event {
                events::TuiEvent::Tick => {
                    previous.is_some_and(|view| view != app.timed_display(width))
                }
                events::TuiEvent::Crossterm(
                    CrosstermEvent::Key(_) | CrosstermEvent::Resize(_, _),
                ) => true,
                _ => false,
            }
        };

        // Closure to handle `AppEvent`'s
        // It returns a flag (bool) whether the app needs to be re-drawn or not
        let handle_app_events = |app: &mut Self, event: events::AppEvent| -> Result<bool> {
            let mut trigger_redraw = false;
            match event {
                events::AppEvent::ClockDone(type_id, name, description) => {
                    debug!("AppEvent::ClockDone");

                    if app.notification == Toggle::On {
                        let msg = match type_id {
                            ClockTypeId::Timer => {
                                format!("{name} stopped by reaching its maximum value.")
                            }
                            _ => match description {
                                Some(desc) => format!("{name} {desc} done!"),
                                None => format!("{name} done!"),
                            },
                        };
                        // notification
                        let result = notify_rust::Notification::new()
                            .summary(&msg.to_uppercase())
                            .show();
                        if let Err(err) = result {
                            error!("on_done {name} error: {err}");
                        }
                    };

                    #[cfg(feature = "sound")]
                    if app.sound_toggle == Toggle::On
                        && let Some(sound) = &app.sound
                    {
                        sound.play();
                    }
                }
                events::AppEvent::SetCursor(position) => {
                    let position = position
                        .filter(|_| app.content == Content::Event && app.event.is_edit_mode());
                    trigger_redraw = app.cursor_position != position;
                    app.cursor_position = position;
                }
            }
            Ok(trigger_redraw)
        };

        self.draw(terminal)?;
        while self.is_running() {
            if let Some(event) = events.next().await {
                match event {
                    events::Event::Terminal(e) => {
                        let tick = matches!(e, events::TuiEvent::Tick);
                        let area = terminal.get_frame().area();
                        // Some terminals resize without delivering an input event.
                        if handle_tui_events(&mut self, e, area.width)
                            || (tick
                                && terminal.size().is_ok_and(|size| {
                                    size.width != area.width || size.height != area.height
                                }))
                        {
                            self.draw(terminal)?;
                        }
                    }
                    events::Event::App(e) => {
                        if let Ok(true) = handle_app_events(&mut self, e) {
                            self.draw(terminal)?;
                        }
                    }
                };
            }
        }
        Ok(self)
    }

    fn is_running(&self) -> bool {
        self.mode != Mode::Quit
    }

    fn get_edit_mode(&self) -> AppEditMode {
        match self.content {
            Content::Countdown => {
                if self.countdown.is_clock_edit_mode() {
                    AppEditMode::Clock
                } else if self.countdown.is_time_edit_mode() {
                    AppEditMode::Time
                } else {
                    AppEditMode::None
                }
            }

            Content::Timer => {
                if self.timer.get_clock().is_edit_mode() {
                    AppEditMode::Clock
                } else {
                    AppEditMode::None
                }
            }
            Content::Pomodoro => {
                if self.pomodoro.get_clock().is_edit_mode() {
                    AppEditMode::Clock
                } else {
                    AppEditMode::None
                }
            }
            Content::Event => {
                if self.event.is_edit_mode() {
                    AppEditMode::Event
                } else {
                    AppEditMode::None
                }
            }
            Content::LocalTime => AppEditMode::None,
        }
    }

    fn clock_is_running(&self) -> bool {
        match self.content {
            Content::Countdown => self.countdown.is_running(),
            Content::Timer => self.timer.get_clock().is_running(),
            Content::Pomodoro => self.pomodoro.get_clock().is_running(),
            // Event clock runs forever
            Content::Event => true,
            // `LocalTime` does not use a `Clock`
            Content::LocalTime => false,
        }
    }

    fn get_percentage_done(&self) -> Option<u16> {
        match self.content {
            Content::Countdown => Some(self.countdown.get_clock().get_percentage_done()),
            Content::Timer => None,
            Content::Pomodoro => Some(self.pomodoro.get_clock().get_percentage_done()),
            Content::Event => Some(self.event.get_percentage_done()),
            Content::LocalTime => None,
        }
    }

    fn timed_display(&self, width: u16) -> TimedDisplay {
        let blink = self.blink == Toggle::On;
        let content = match self.content {
            Content::Countdown => TimedContent::Countdown(
                self.countdown.get_clock().display(blink),
                self.countdown.label(),
                self.countdown.finish_time_label(),
            ),
            Content::Timer => TimedContent::Timer(self.timer.get_clock().display(blink)),
            Content::Pomodoro => TimedContent::Pomodoro(
                self.pomodoro.get_clock().display(blink),
                self.pomodoro.get_mode().clone(),
                self.pomodoro.get_round(),
            ),
            Content::Event => TimedContent::Event(self.event.display(blink)),
            Content::LocalTime => TimedContent::LocalTime(
                self.app_time.format(&self.app_time_format),
                OffsetDateTime::from(self.app_time).date(),
            ),
        };
        let progress_width = self.get_percentage_done().map(|percentage| {
            Progressbar::new(percentage).areas(Rect::new(0, 0, width, 1))[0].width
        });
        let footer_time = self
            .footer
            .app_time_format()
            .filter(|_| self.content != Content::LocalTime)
            .map(|format| self.app_time.format(&format));
        TimedDisplay {
            content,
            progress_width,
            footer_time,
            local_time_available: self.footer.get_show_menu()
                && matches!(self.app_time, AppTime::Local(_)),
        }
    }

    fn draw(&mut self, terminal: &mut Terminal) -> Result<()> {
        terminal.draw(|frame| {
            frame.render_stateful_widget(AppWidget, frame.area(), self);

            // Set cursor position if requested
            if self.content == Content::Event
                && self.event.is_edit_mode()
                && let Some(position) = self.cursor_position
            {
                frame.set_cursor_position(position);
            }
        })?;
        Ok(())
    }

    pub fn to_storage(&self) -> AppStorage {
        AppStorage {
            content: self.content,
            show_menu: self.footer.get_show_menu(),
            vim: self.vim_motions.into(),
            notification: self.notification,
            blink: self.blink,
            sound: self.sound_toggle,
            app_time_format: self.app_time_format,
            style: self.style,
            with_decis: self.with_decis,
            pomodoro_mode: self.pomodoro.get_mode().clone(),
            pomodoro_count: self.pomodoro.get_round(),
            pomodoro_auto_switch: self.pomodoro.get_auto_switch(),
            pomodoro_max_rounds: self.pomodoro.get_max_rounds(),
            inital_value_work: Duration::from(*self.pomodoro.get_clock_work().get_initial_value()),
            current_value_work: Duration::from(*self.pomodoro.get_clock_work().get_current_value()),
            pause_duration: self.pomodoro.get_pause_duration().clone(),
            current_value_pause: Duration::from(
                *self.pomodoro.get_clock_pause().get_current_value(),
            ),
            inital_value_countdown: Duration::from(*self.countdown.get_clock().get_initial_value()),
            current_value_countdown: Duration::from(
                *self.countdown.get_clock().get_current_value(),
            ),
            target_time_countdown: self.countdown.get_target_time(),
            current_value_timer: Duration::from(*self.timer.get_clock().get_current_value()),
            event: self.event.get_event(),
            footer_app_time: self.footer.app_time_format().is_some().into(),
        }
    }
}

struct AppWidget;

impl AppWidget {
    fn render_content(&self, area: Rect, buf: &mut Buffer, state: &mut App) {
        match state.content {
            Content::Timer => {
                Timer {
                    style: state.style,
                    blink: state.blink == Toggle::On,
                }
                .render(area, buf, &mut state.timer);
            }
            Content::Countdown => Countdown {
                style: state.style,
                blink: state.blink == Toggle::On,
            }
            .render(area, buf, &mut state.countdown),
            Content::Pomodoro => PomodoroWidget {
                style: state.style,
                blink: state.blink == Toggle::On,
            }
            .render(area, buf, &mut state.pomodoro),
            Content::Event => EventWidget {
                style: state.style,
                blink: state.blink == Toggle::On,
            }
            .render(area, buf, &mut state.event),
            Content::LocalTime => {
                LocalTimeWidget { style: state.style }.render(area, buf, &mut state.local_time);
            }
        };
    }
}

impl StatefulWidget for AppWidget {
    type State = App;
    fn render(self, area: Rect, buf: &mut Buffer, state: &mut Self::State) {
        let [v0, v1, v2] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Percentage(100),
            Constraint::Length(if state.footer.get_show_menu() { 6 } else { 1 }),
        ])
        .areas(area);

        // header
        Header {
            percentage: state.get_percentage_done(),
        }
        .render(v0, buf);
        // content
        self.render_content(v1, buf, state);
        // footer
        Footer {
            running_clock: state.clock_is_running(),
            selected_content: state.content,
            app_edit_mode: state.get_edit_mode(),
            app_time: state.app_time,
            pomodoro_auto_switch: state.pomodoro.get_auto_switch(),
            is_tabata: state.pomodoro.is_tabata(),
            notification: state.notification,
            #[cfg(feature = "sound")]
            sound: Some(state.sound_toggle),
            #[cfg(not(feature = "sound"))]
            sound: None,
        }
        .render(v2, buf, &mut state.footer);
    }
}
