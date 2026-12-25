//! The Hawk Quant paper monitor: which program to ask, and what it answers.
//!
//! Hawk Quant (`hawk-quant`) is a separate program, and the terminal does not depend on it: the
//! monitor exists only when `quant-monitor.json` is in the data folder, and everything it shows
//! comes from the reports of `hawk-quant paper-status` and `hawk-quant recorder-status`
//! (`--format json`). The terminal reads no research file itself and works nothing out again,
//! so it cannot show a number the command line would not give. It sends no orders and the file
//! holds no secret (an ssh key stays with ssh).
//!
//! ```json
//! {
//!   "program": "C:/hawk-quant/target/release/hawk-quant.exe",
//!   "paper_dir": "C:/hawk-quant/research/paper",
//!   "recorder": { "ssh": "box", "remote_bin": "/opt/hawk-quant", "data_dir": "/data" }
//! }
//! ```
//!
//! `recorder` may be left out, and its `ssh` too: then `data_dir` is a folder of this machine.

use std::path::PathBuf;

use serde::Deserialize;

pub const CONFIG_PATH: &str = "quant-monitor.json";
/// The report version this terminal reads; another one is refused, not guessed at.
const SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Config {
    pub program: PathBuf,
    pub paper_dir: String,
    #[serde(default)]
    pub recorder: Option<Recorder>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Recorder {
    #[serde(default)]
    pub ssh: Option<String>,
    #[serde(default)]
    pub remote_bin: Option<String>,
    pub data_dir: String,
}

impl Config {
    /// `None` when there is no file, which is how the monitor is switched off. A file that
    /// cannot be used is an error to show, never a monitor silently missing.
    pub fn load() -> Option<Result<Self, String>> {
        let path = crate::data_path(Some(CONFIG_PATH));
        match std::fs::read_to_string(&path) {
            Ok(text) => Some(Self::parse(&text).map_err(|e| format!("{CONFIG_PATH}: {e}"))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => Some(Err(format!("{CONFIG_PATH}: {e}"))),
        }
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        // editors on Windows may put a byte order mark first
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())
    }

    pub fn paper_args(&self) -> Vec<String> {
        ["paper-status", &self.paper_dir, "--format", "json"]
            .map(str::to_string)
            .to_vec()
    }

    /// `None` when no recorder is configured.
    pub fn recorder_args(&self) -> Option<Vec<String>> {
        let r = self.recorder.as_ref()?;
        let mut args = ["recorder-status", &r.data_dir, "--format", "json"]
            .map(str::to_string)
            .to_vec();
        for (flag, value) in [("--ssh", &r.ssh), ("--remote-bin", &r.remote_bin)] {
            if let Some(value) = value {
                args.extend([flag.to_string(), value.clone()]);
            }
        }
        Some(args)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PaperReport {
    pub tracks: Vec<Track>,
    /// Journals that could not be read; they are shown as such, not left out.
    #[serde(default)]
    pub errors: Vec<TrackError>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct TrackError {
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Track {
    /// A basket of coins booked week by week.
    Basket(Basket),
    /// A test of single trades, each booked when it happens.
    Events(Events),
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Basket {
    pub id: String,
    pub rule: String,
    /// The first week that counts; the metrics leave earlier ones out.
    pub counts_from: String,
    pub start: String,
    pub metrics: Option<Metrics>,
    pub last: Option<Week>,
    pub running: Option<Week>,
    pub next_booking: String,
    pub due: bool,
}

/// Over the weeks that count. A metric the weeks are too few for is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Metrics {
    pub weeks: usize,
    #[serde(rename = "return")]
    pub ret: f64,
    pub t: Option<f64>,
    pub sharpe: Option<f64>,
    pub sortino: Option<f64>,
    pub calmar: Option<f64>,
    pub max_drawdown: f64,
    pub max_drawdown_weeks: usize,
    pub cvar95_week: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Week {
    pub week: String,
    /// `None` for the week still running.
    #[serde(rename = "return", default)]
    pub ret: Option<f64>,
    pub long: Vec<String>,
    pub short: Vec<String>,
    #[serde(default)]
    pub stopped: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Events {
    pub id: String,
    pub strategy: Option<String>,
    pub start: String,
    pub seen: usize,
    pub open: Vec<Open>,
    pub finished: usize,
    pub mean_gain: Option<f64>,
    pub worst_gain: Option<f64>,
    /// The number of finished trades at which the test is judged next.
    pub next_look: Option<usize>,
    pub metrics: Option<Metrics>,
    pub next_booking: Option<String>,
    pub due: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Open {
    pub name: Option<String>,
    /// The Binance perpetual the trade is made on, when there is one.
    pub perp: Option<String>,
    pub since: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct RecorderReport {
    pub host: String,
    pub now_ms: i64,
    pub counts: Counts,
    pub streams: Vec<Stream>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Counts {
    pub streams: usize,
    pub live: usize,
    pub late: usize,
    pub stalled: usize,
    pub quiet: usize,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Stream {
    pub kind: String,
    pub venue: String,
    pub symbol: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub age_ms: i64,
}

impl RecorderReport {
    /// The streams that stopped or are late, the longest silent first.
    pub fn troubled(&self) -> Vec<&Stream> {
        let mut out: Vec<&Stream> = self
            .streams
            .iter()
            .filter(|s| !matches!(s.state.as_str(), "live" | "quiet"))
            .collect();
        out.sort_by_key(|s| std::cmp::Reverse(s.age_ms));
        out
    }
}

/// A report of `hawk-quant --format json`, after checking its version.
pub fn parse_report<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    #[derive(Deserialize)]
    struct Version {
        schema: u32,
    }
    let unreadable = |e: serde_json::Error| format!("hawk-quant's answer cannot be read: {e}");
    let Version { schema } = serde_json::from_str(text).map_err(unreadable)?;
    if schema != SCHEMA {
        return Err(format!(
            "hawk-quant answers in version {schema}, this terminal reads version {SCHEMA}"
        ));
    }
    serde_json::from_str(text).map_err(unreadable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_configuration_gives_the_commands_to_run() {
        let c = Config::parse(
            "\u{feff}{\"program\": \"hq\", \"paper_dir\": \"a b/paper\", \"recorder\": \
             {\"ssh\": \"box\", \"remote_bin\": \"/opt/hq\", \"data_dir\": \"/data\"}}",
        )
        .unwrap();
        assert_eq!(
            c.paper_args(),
            ["paper-status", "a b/paper", "--format", "json"]
        );
        assert_eq!(
            c.recorder_args().unwrap().join(" "),
            "recorder-status /data --format json --ssh box --remote-bin /opt/hq"
        );

        let local = Config::parse(
            r#"{"program": "hq", "paper_dir": "p", "recorder": {"data_dir": "D:/live"}}"#,
        )
        .unwrap();
        assert_eq!(
            local.recorder_args().unwrap(),
            ["recorder-status", "D:/live", "--format", "json"]
        );
        let paper_only = Config::parse(r#"{"program": "hq", "paper_dir": "p"}"#).unwrap();
        assert_eq!(paper_only.recorder_args(), None);
        assert!(Config::parse(r#"{"program": "hq"}"#).is_err());
    }

    /// Lines of a real `paper-status` answer (2026-12-25), one test of each kind.
    const PAPER: &str = r#"{"schema":1,"as_of_ms":1798210044493,"errors":[{"id":"GP-1","error":"line 2 is damaged"}],"tracks":[
        {"id":"H-7","kind":"basket","strategy":"cross-carry","rule":"TOP25, lookback 72, n 5","start":"2026-11-02","counts_from":"2026-11-02","weeks_booked":7,"initial":100000.0,"equity":100420.1,
         "metrics":{"weeks":7,"return":0.0042,"t":0.31,"sharpe":0.85,"sortino":1.66,"calmar":null,"max_drawdown":0.0093,"max_drawdown_weeks":5,"cvar95_week":0.0044},
         "last":{"week":"2026-12-14","ended":"2026-12-21","return":-0.0036,"long":["ADAUSDT"],"short":["SOLUSDT"],"stopped":[]},
         "running":{"week":"2026-12-21","long":["DOTUSDT"],"short":["XRPUSDT"]},
         "weeks":[],"next_booking":"2026-12-29","due":false},
        {"id":"F-13","kind":"events","strategy":"korean-debut-short","start":"2026-12-23","seen":1,"open":[{"name":"AAA","perp":"AAAUSDT","since":"2026-12-29","key":"upbit AAA"}],
         "finished":0,"mean_gain":null,"worst_gain":null,"next_look":70,"equity":null,"metrics":null,"next_booking":null,"due":false}]}"#;

    #[test]
    fn a_paper_report_is_read_with_its_errors() {
        let r: PaperReport = parse_report(PAPER).unwrap();
        assert_eq!(r.errors[0].id, "GP-1");
        let Track::Basket(h7) = &r.tracks[0] else {
            panic!("H-7 is a basket");
        };
        assert_eq!(h7.metrics.unwrap().weeks, 7);
        assert_eq!(h7.metrics.unwrap().calmar, None);
        assert_eq!(h7.last.as_ref().unwrap().ret, Some(-0.0036));
        assert_eq!(h7.running.as_ref().unwrap().ret, None);
        let Track::Events(f13) = &r.tracks[1] else {
            panic!("F-13 books events");
        };
        assert_eq!(f13.open[0].perp.as_deref(), Some("AAAUSDT"));
        assert_eq!(f13.next_look, Some(70));
    }

    #[test]
    fn another_version_or_no_json_is_an_error() {
        let newer = PAPER.replacen("\"schema\":1", "\"schema\":2", 1);
        let e = parse_report::<PaperReport>(&newer).unwrap_err();
        assert!(e.contains("version 2"), "{e}");
        assert!(parse_report::<PaperReport>("error: no such folder").is_err());
        assert!(parse_report::<PaperReport>("").is_err());
    }

    #[test]
    fn troubled_streams_are_the_late_and_the_stopped_longest_first() {
        let r: RecorderReport = parse_report(
            r#"{"schema":1,"host":"box","now_ms":5,"counts":{"streams":4,"live":1,"late":1,"stalled":1,"quiet":1},"streams":[
            {"kind":"books","venue":"v","symbol":"A","state":"live","age_ms":1},
            {"kind":"books","venue":"v","symbol":"B","state":"late","age_ms":2},
            {"kind":"trades","venue":"v","symbol":"C","state":"stalled","age_ms":9},
            {"kind":"liquidations","venue":"v","symbol":"*","state":"quiet","age_ms":50}]}"#,
        )
        .unwrap();
        let names: Vec<&str> = r.troubled().iter().map(|s| s.symbol.as_str()).collect();
        assert_eq!(names, ["C", "B"]);
    }
}
