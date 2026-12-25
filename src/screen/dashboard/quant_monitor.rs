//! The sidebar panel of the Hawk Quant paper monitor (see [`data::quant_monitor`]): it runs
//! `hawk-quant` off the UI thread, shows its reports and opens a coin's chart on a click. The
//! button is there only when the monitor is configured.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use data::quant_monitor::{
    Basket, Config, Events, Metrics, PaperReport, RecorderReport, Track, TrackError, Week,
    parse_report,
};
use iced::widget::{button, column, container, row, scrollable, space, text};
use iced::{Alignment, Element, Length, Size, Subscription, Task, Theme};

use crate::style::{self, Icon, icon_text};

pub const PANEL_WIDTH: f32 = 330.0;
/// How often the open panel asks again: weeks are booked weekly, the recorder flushes every
/// 5 to 15 minutes.
const REFRESH: Duration = Duration::from_secs(300);
/// Reading the journals takes milliseconds.
const PAPER_TIMEOUT: Duration = Duration::from_secs(20);
/// The recorder's report goes over ssh, which itself waits 10 s for a connection.
const RECORDER_TIMEOUT: Duration = Duration::from_secs(60);
/// Troubled streams listed by name; the rest are counted.
const MAX_TROUBLED: usize = 5;

#[derive(Debug, Clone)]
pub enum Message {
    Toggle,
    Refresh,
    PaperLoaded(Result<PaperReport, String>),
    RecorderLoaded(Result<RecorderReport, String>),
    CoinSelected(String),
}

pub enum Action {
    /// Open the chart of this Binance perpetual.
    CoinSelected(String),
}

/// The last report that could be read, kept on screen when a later one cannot be.
#[derive(Debug)]
struct Source<T> {
    report: Option<(T, chrono::DateTime<chrono::Utc>)>,
    error: Option<String>,
    loading: bool,
}

impl<T> Default for Source<T> {
    fn default() -> Self {
        Self {
            report: None,
            error: None,
            loading: false,
        }
    }
}

impl<T> Source<T> {
    fn take(&mut self, result: Result<T, String>) {
        self.loading = false;
        match result {
            Ok(report) => {
                self.report = Some((report, chrono::Utc::now()));
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
}

pub struct QuantMonitor {
    pub is_shown: bool,
    config: Option<Result<Config, String>>,
    paper: Source<PaperReport>,
    recorder: Source<RecorderReport>,
}

impl QuantMonitor {
    pub fn new(config: Option<Result<Config, String>>) -> Self {
        Self {
            is_shown: false,
            config,
            paper: Source::default(),
            recorder: Source::default(),
        }
    }

    pub fn is_configured(&self) -> bool {
        self.config.is_some()
    }

    pub fn update(&mut self, message: Message) -> (Task<Message>, Option<Action>) {
        match message {
            Message::Toggle => {
                self.is_shown = !self.is_shown;
                if self.is_shown {
                    return (self.refresh(), None);
                }
            }
            Message::Refresh => return (self.refresh(), None),
            Message::PaperLoaded(result) => self.paper.take(result),
            Message::RecorderLoaded(result) => self.recorder.take(result),
            Message::CoinSelected(symbol) => {
                return (Task::none(), Some(Action::CoinSelected(symbol)));
            }
        }
        (Task::none(), None)
    }

    /// Asks for both reports, each on its own, so a recorder box that does not answer never
    /// holds up the paper tests. A report still on its way is not asked for twice.
    fn refresh(&mut self) -> Task<Message> {
        let Some(Ok(config)) = &self.config else {
            return Task::none();
        };
        let mut tasks = Vec::new();
        if !self.paper.loading {
            self.paper.loading = true;
            let (program, args) = (config.program.clone(), config.paper_args());
            tasks.push(Task::perform(
                ask(program, args, PAPER_TIMEOUT),
                Message::PaperLoaded,
            ));
        }
        if let Some(args) = config.recorder_args()
            && !self.recorder.loading
        {
            self.recorder.loading = true;
            tasks.push(Task::perform(
                ask(config.program.clone(), args, RECORDER_TIMEOUT),
                Message::RecorderLoaded,
            ));
        }
        Task::batch(tasks)
    }

    pub fn subscription(&self) -> Subscription<Message> {
        if self.is_shown {
            iced::time::every(REFRESH).map(|_| Message::Refresh)
        } else {
            Subscription::none()
        }
    }

    pub fn view(&self, _size: Size) -> Element<'_, Message> {
        let loading = self.paper.loading || self.recorder.loading;
        let title_bar = row![
            bold("HAWK QUANT: PAPER", 13.0),
            space::horizontal(),
            button(text(if loading { "Loading" } else { "Refresh" }).size(11))
                .padding([3.0, 5.0])
                .on_press_maybe((!loading).then_some(Message::Refresh))
                .style(|theme, status| style::button::bordered_toggle(theme, status, false)),
            button(icon_text(Icon::Close, 12).align_x(Alignment::Center))
                .padding([3.0, 6.0])
                .on_press(Message::Toggle)
                .style(|theme, status| style::button::transparent(theme, status, false)),
        ]
        .spacing(4)
        .align_y(Alignment::Center);

        let mut content = column![].spacing(8);
        if let Some(Err(e)) = &self.config {
            content = content.push(error_card(e.clone()));
        }
        if let Some(e) = &self.paper.error {
            content = content.push(error_card(format!("Paper tests: {e}")));
        }
        if let Some((report, read_at)) = &self.paper.report {
            for track in &report.tracks {
                content = content.push(match track {
                    Track::Basket(b) => basket_card(b),
                    Track::Events(e) => events_card(e),
                });
            }
            for TrackError { id, error } in &report.errors {
                content = content.push(error_card(format!("{id}: {error}")));
            }
            content = content.push(muted(format!(
                "Read {} UTC. On paper only: no orders are sent. A few weeks prove nothing.",
                read_at.format("%Y-%m-%d %H:%M")
            )));
        }
        if let Some(Ok(Config {
            recorder: Some(_), ..
        })) = &self.config
        {
            content = content.push(self.recorder_card());
        }

        // the bar beside the cards, not over their right edge
        let list = scrollable(content)
            .direction(scrollable::Direction::Vertical(
                scrollable::Scrollbar::new()
                    .width(4)
                    .scroller_width(4)
                    .spacing(4),
            ))
            .height(Length::Fill);

        container(column![title_bar, list].spacing(8))
            .width(PANEL_WIDTH)
            .padding(8)
            .style(style::journal_panel)
            .into()
    }

    fn recorder_card(&self) -> Element<'_, Message> {
        let mut body = column![bold("Recorder", 12.0)].spacing(4);
        if let Some(e) = &self.recorder.error {
            body = body.push(danger(e.clone()));
        }
        match &self.recorder.report {
            Some((report, read_at)) => {
                let c = &report.counts;
                body = body.push(
                    text(format!(
                        "{}: {} of {} streams writing",
                        report.host,
                        c.live + c.quiet,
                        c.streams
                    ))
                    .size(11),
                );
                let troubled = report.troubled();
                for s in troubled.iter().take(MAX_TROUBLED) {
                    body = body.push(danger(format!(
                        "{} {} {}: silent for {}",
                        s.kind,
                        s.venue,
                        s.symbol,
                        age(s.age_ms)
                    )));
                }
                if troubled.len() > MAX_TROUBLED {
                    body = body.push(danger(format!(
                        "and {} more",
                        troubled.len() - MAX_TROUBLED
                    )));
                }
                body = body.push(muted(format!("Read {} UTC", read_at.format("%H:%M"))));
            }
            None if self.recorder.loading => body = body.push(muted("Asking the recorder".into())),
            None => {}
        }
        card(body)
    }
}

fn basket_card(b: &Basket) -> Element<'_, Message> {
    let mut body = column![].spacing(4);
    match &b.metrics {
        Some(m) => {
            body = body
                .push(heading(&b.id, Some(m.ret)))
                .push(muted(format!(
                    "{}; {} since {}",
                    b.rule,
                    weeks(m.weeks),
                    b.counts_from
                )))
                .push(metrics_lines(m));
        }
        None => {
            body = body.push(heading(&b.id, None)).push(muted(format!(
                "{}; no week that counts booked since {}",
                b.rule, b.counts_from
            )));
        }
    }
    // the coins this week began with; without them, those of the last week that ended
    if let Some(w) = &b.running {
        body = body
            .push(text(format!("This week, taken on {}", w.week)).size(11))
            .push(coins("Long", &w.long))
            .push(coins("Short", &w.short));
    }
    if let Some(w) = &b.last {
        body = body.push(last_week_line(w));
        if b.running.is_none() {
            body = body
                .push(coins("Long", &w.long))
                .push(coins("Short", &w.short));
        }
        if !w.stopped.is_empty() {
            body = body.push(coins("Stopped", &w.stopped));
        }
    }
    card(body.push(booking_line(&b.next_booking, b.due)))
}

fn events_card(e: &Events) -> Element<'_, Message> {
    let mut body = column![heading(&e.id, e.metrics.map(|m| m.ret))].spacing(4);
    let what = e.strategy.as_deref().unwrap_or("rule");
    body = body.push(muted(format!("{what}; since {}", e.start)));
    let mut standing = format!(
        "{} seen, {} open, {} finished",
        e.seen,
        e.open.len(),
        e.finished
    );
    if let Some(n) = e.next_look {
        standing.push_str(&format!("; judged at {n}"));
    }
    body = body.push(text(standing).size(11));
    if let (Some(mean), Some(worst)) = (e.mean_gain, e.worst_gain) {
        body = body.push(
            text(format!(
                "Mean {} a trade after costs, worst {}",
                signed(mean),
                signed(worst)
            ))
            .size(11),
        );
    }
    if let Some(m) = &e.metrics {
        body = body.push(metrics_lines(m));
    }
    for o in &e.open {
        let since = o
            .since
            .as_ref()
            .map(|d| format!("since {d}"))
            .unwrap_or_default();
        let name = o.name.clone().unwrap_or_else(|| "?".into());
        let label: Element<'_, Message> = match &o.perp {
            Some(perp) => coin(perp),
            None => text(name).size(11).into(),
        };
        body = body.push(
            row![label, muted(since)]
                .spacing(6)
                .align_y(Alignment::Center),
        );
    }
    if let Some(next) = &e.next_booking {
        body = body.push(booking_line(next, e.due));
    }
    card(body)
}

fn heading<'a>(id: &'a str, ret: Option<f64>) -> Element<'a, Message> {
    let mut line = row![bold(id, 13.0), space::horizontal()].align_y(Alignment::Center);
    if let Some(ret) = ret {
        line = line
            .push(bold(signed(ret), 13.0).style(move |theme: &Theme| style::pnl_text(theme, ret)));
    }
    line.into()
}

fn metrics_lines<'a>(m: &Metrics) -> Element<'a, Message> {
    column![
        text(format!(
            "t {}   Sharpe {}   Sortino {}   Calmar {}",
            ratio(m.t),
            ratio(m.sharpe),
            ratio(m.sortino),
            ratio(m.calmar)
        ))
        .size(11),
        text(format!(
            "Drawdown {:.2}% over {}   CVaR {}",
            m.max_drawdown * 100.0,
            weeks(m.max_drawdown_weeks),
            m.cvar95_week
                .map_or_else(|| "-".into(), |c| format!("{:.2}%", c * 100.0))
        ))
        .size(11),
    ]
    .spacing(2)
    .into()
}

fn last_week_line<'a>(w: &Week) -> Element<'a, Message> {
    let ret = w.ret.unwrap_or(0.0);
    row![
        text(format!("Last booked week, {}", w.week)).size(11),
        space::horizontal(),
        text(signed(ret))
            .size(11)
            .style(move |theme: &Theme| style::pnl_text(theme, ret)),
    ]
    .into()
}

fn booking_line<'a>(next: &str, due: bool) -> Element<'a, Message> {
    if due {
        danger(format!(
            "A week has ended since: run update_h7.sh (due from {next})"
        ))
    } else {
        muted(format!("Next week is booked from {next}")).into()
    }
}

/// The coins of one side, each opening its chart.
fn coins<'a>(side: &'a str, symbols: &'a [String]) -> Element<'a, Message> {
    let list = row(symbols.iter().map(|s| coin(s))).spacing(4).wrap();
    row![muted(side.to_string()).width(44), list]
        .spacing(4)
        .align_y(Alignment::Center)
        .into()
}

fn coin(symbol: &str) -> Element<'_, Message> {
    button(text(symbol.strip_suffix("USDT").unwrap_or(symbol)).size(11))
        .padding([1.0, 5.0])
        .on_press(Message::CoinSelected(symbol.to_string()))
        .style(|theme, status| style::button::modifier(theme, status, true))
        .into()
}

fn card<'a>(body: iced::widget::Column<'a, Message>) -> Element<'a, Message> {
    container(body)
        .width(Length::Fill)
        .padding(8)
        .style(|theme: &Theme| style::journal_card(theme, None))
        .into()
}

fn error_card<'a>(message: String) -> Element<'a, Message> {
    container(danger(message))
        .width(Length::Fill)
        .padding(8)
        .style(|theme: &Theme| style::journal_card(theme, Some(false)))
        .into()
}

fn bold<'a>(value: impl text::IntoFragment<'a>, size: f32) -> iced::widget::Text<'a> {
    text(value).size(size).font(iced::Font {
        weight: iced::font::Weight::Bold,
        ..Default::default()
    })
}

fn muted<'a>(value: String) -> iced::widget::Text<'a> {
    text(value).size(11).style(|theme: &Theme| text::Style {
        color: Some(
            theme
                .extended_palette()
                .background
                .base
                .text
                .scale_alpha(0.6),
        ),
    })
}

fn danger<'a>(value: String) -> Element<'a, Message> {
    text(value)
        .size(11)
        .style(|theme: &Theme| text::Style {
            color: Some(theme.extended_palette().danger.base.color),
        })
        .into()
}

fn signed(share: f64) -> String {
    format!("{:+.2}%", share * 100.0)
}

fn ratio(v: Option<f64>) -> String {
    v.map_or_else(|| "-".into(), |v| format!("{v:+.2}"))
}

fn weeks(n: usize) -> String {
    format!("{n} week{}", if n == 1 { "" } else { "s" })
}

fn age(ms: i64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        ..60 => format!("{minutes} min"),
        60..2880 => format!("{} h", minutes / 60),
        _ => format!("{} days", minutes / 1440),
    }
}

/// One report of `hawk-quant`, off the UI thread.
async fn ask<T: serde::de::DeserializeOwned + Send + 'static>(
    program: std::path::PathBuf,
    args: Vec<String>,
    timeout: Duration,
) -> Result<T, String> {
    tokio::task::spawn_blocking(move || parse_report(&run(&program, &args, timeout)?))
        .await
        .map_err(|e| format!("the request failed: {e}"))?
}

/// What `program` printed, or why it gave nothing: it is missing, it failed (its own words), or
/// it did not finish in time and was stopped.
fn run(program: &Path, args: &[String], timeout: Duration) -> Result<String, String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", program.display()))?;

    // both pipes are read while it runs: a full one would stop it
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("no answer in {} s", timeout.as_secs()));
            }
            Err(e) => return Err(format!("hawk-quant was lost: {e}")),
        }
    };
    let text_of = |reader: std::thread::JoinHandle<Vec<u8>>| {
        String::from_utf8_lossy(&reader.join().unwrap_or_default()).into_owned()
    };
    if status.success() {
        return Ok(text_of(out));
    }
    // the first line says what went wrong; a usage error prints every option after it
    let words = text_of(err);
    let first = words.lines().find(|l| !l.trim().is_empty());
    Err(first.map_or_else(|| format!("hawk-quant: {status}"), str::to_string))
}

fn drain(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(program: &str, recorder: bool) -> Config {
        let recorder = if recorder {
            r#", "recorder": {"data_dir": "d"}"#
        } else {
            ""
        };
        Config::parse(&format!(
            r#"{{"program": "{program}", "paper_dir": "p"{recorder}}}"#
        ))
        .unwrap()
    }

    fn empty() -> PaperReport {
        PaperReport {
            tracks: Vec::new(),
            errors: Vec::new(),
        }
    }

    #[test]
    fn without_a_configuration_there_is_no_monitor_and_a_bad_one_is_shown() {
        assert!(!QuantMonitor::new(None).is_configured());
        let mut broken = QuantMonitor::new(Some(Err("bad file".into())));
        assert!(broken.is_configured());
        let _ = broken.update(Message::Toggle);
        assert!(broken.is_shown);
        assert!(!broken.paper.loading, "nothing can be asked for");
    }

    #[test]
    fn opening_asks_once_and_a_failure_keeps_the_last_report() {
        let mut m = QuantMonitor::new(Some(Ok(config("hq", true))));
        let _ = m.update(Message::Toggle);
        assert!(m.paper.loading && m.recorder.loading);
        let _ = m.update(Message::PaperLoaded(Ok(empty())));
        assert!(!m.paper.loading && m.recorder.loading);

        let _ = m.update(Message::Refresh);
        let _ = m.update(Message::PaperLoaded(Err("no answer".into())));
        assert_eq!(m.paper.error.as_deref(), Some("no answer"));
        assert!(m.paper.report.is_some(), "the last report stays");
        let _ = m.update(Message::PaperLoaded(Ok(empty())));
        assert_eq!(m.paper.error, None);

        let mut paper_only = QuantMonitor::new(Some(Ok(config("hq", false))));
        let _ = paper_only.update(Message::Toggle);
        assert!(!paper_only.recorder.loading);
    }

    #[test]
    fn a_program_that_is_missing_fails_or_hangs_is_an_error() {
        let secs = Duration::from_secs;
        let e = run(Path::new("no-such-hawk-quant"), &[], secs(5)).unwrap_err();
        assert!(e.contains("cannot run no-such-hawk-quant"), "{e}");

        let (shell, flag) = if cfg!(windows) {
            ("cmd", "/C")
        } else {
            ("sh", "-c")
        };
        let sh = |line: &str, timeout| run(Path::new(shell), &[flag.into(), line.into()], timeout);
        assert_eq!(sh("echo {}", secs(10)).unwrap().trim(), "{}");
        let e = sh("echo error: no folder 1>&2 && exit 1", secs(10)).unwrap_err();
        assert_eq!(e.trim(), "error: no folder");

        let endless = if cfg!(windows) {
            "ping -n 30 127.0.0.1"
        } else {
            "exec sleep 30"
        };
        let started = Instant::now();
        let e = sh(endless, Duration::from_millis(300)).unwrap_err();
        assert!(e.contains("no answer"), "{e}");
        assert!(started.elapsed() < secs(10));
    }

    #[test]
    fn ages_read_in_the_unit_that_fits() {
        assert_eq!(age(59 * 60_000), "59 min");
        assert_eq!(age(5 * 3_600_000), "5 h");
        assert_eq!(age(3 * 86_400_000), "3 days");
        assert_eq!((weeks(1), weeks(7)), ("1 week".into(), "7 weeks".into()));
    }
}
