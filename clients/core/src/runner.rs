//! The command line both client binaries share.
//!
//! ```text
//! freefall-windows --fake [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
//!                  [--mode dry-run|background|drive] [--private NAME] [--seconds N]
//! ```
//!
//! Dry-run is the default. `--fake` uses the fake backends (fixture frame,
//! scripted accessibility tree, input recorder): nothing on this machine is
//! captured or touched. Without `--fake` the OS backends are used once they
//! exist. A headless client denies every confirmation.

use std::time::{Duration, Instant};

use crate::backend::Backends;
use crate::consent;
use crate::disclosure;
use crate::fakes;
use crate::owner;
use crate::privacy::{CaptureScope, TargetBinding, private_display};
use crate::protocol::{BrainEvent, DEFAULT_BRAIN_URL, Mode};
use crate::session::{ANOTHER_FREEFALL, Client, ClientConfig, ConfirmHook, Launcher, UserMonitor};
use crate::transport::{Transport, WsTransport};

#[derive(Debug, Clone, PartialEq)]
pub struct Args {
    pub brain: String,
    pub text: Option<String>,
    pub mode: Mode,
    pub private: Option<String>,
    pub fake: bool,
    pub seconds: u64,
    /// Accept the recipients the run names without being asked (real runs
    /// ask in the terminal before the first frame).
    pub yes: bool,
}

pub fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: false,
        seconds: 30,
        yes: false,
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{flag} needs a value"));
        match flag.as_str() {
            "--brain" => a.brain = value()?,
            "--text" => a.text = Some(value()?),
            "--mode" => a.mode = Mode::parse(&value()?).ok_or("mode is dry-run, background, guide or drive")?,
            "--private" => a.private = Some(value()?),
            "--seconds" => a.seconds = value()?.parse().map_err(|_| "seconds must be a number")?,
            "--fake" => a.fake = true,
            "--yes" => a.yes = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    // Drive needs the user's recorded consent, which only the app's live
    // session has (run_session with drive_consent, after its consent screen,
    // against the brain it started with an owner token). This headless
    // client has no consent screen, so it keeps refusing Drive. The Drive
    // path (typing, confirmations, takeover, Esc twice) runs on a Windows
    // runner's desktop in the windows-gui workflow.
    if a.mode == Mode::Drive {
        return Err("drive mode needs the app's consent flow, which this headless client does not have".into());
    }
    // Background acts only on a bound app, and only --private binds one: a full
    // screen session would answer every acting line with no_target_app (#1155).
    if a.mode == Mode::Background && a.private.is_none() {
        return Err("background mode acts on one app: add --private APP, for example --private notepad".into());
    }
    if a.text.as_ref().is_some_and(|text| text.trim().is_empty()) {
        return Err("--text needs a non-empty request".into());
    }
    Ok(a)
}

pub const USAGE: &str = "usage: --fake [--brain URL] [--text TEXT] [--mode dry-run|background|guide] [--private NAME] [--seconds N] [--yes]";

/// The fake app instance `--private` binds to in fake runs.
pub const FAKE_TARGET: TargetBinding = TargetBinding {
    pid: 4242,
    start_time: 1,
};
const TASK_TIMEOUT: &str = "timed out before the task ended";
/// Brain errors that refuse the request itself: the model has no key, or a
/// scripted demo model was asked to act outside dry-run.
const REFUSED_REQUEST: [&str; 2] = ["missing_key", "dry_run_only"];
/// What a run without `--text` prints: it captured nothing.
pub const NO_SCREEN_SENT: &str = "connected, no screen sent (no --text: connection check only)";
/// Printed for a brain this launch did not start: it holds no token we
/// gave it, so it cannot prove what it is.
pub const NOT_VERIFIED: &str = "brain not verified: this launch did not start the brain";

/// The binaries' exit code for a run: 0 when the task finished (or there was
/// no task, only a connection check), 3 when another Freefall's brain refused
/// the run, 1 with the reason on stderr otherwise.
/// Lines already went to stdout, so a failed task still shows its results.
pub fn exit_code(result: Result<(), String>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("error: {e}");
            if e.starts_with(ANOTHER_FREEFALL) {
                ANOTHER_FREEFALL_EXIT
            } else {
                1
            }
        }
    }
}

/// The exit code when another Freefall's brain refused this run: the Start
/// menu entry tells the user to close that Freefall instead of starting a
/// second brain that cannot get the port.
pub const ANOTHER_FREEFALL_EXIT: i32 = 3;

pub fn main(client_name: &str, real: fn() -> Result<Backends, String>) -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse_args(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let backends = if a.fake {
        fakes::backends(a.private.as_ref().map(|_| FAKE_TARGET)).0
    } else {
        match real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("{e}");
                return 2;
            }
        }
    };
    let mut hooks = RunHooks::fake();
    if !a.fake {
        hooks.consent = Some(consent::Gate::terminal(a.yes));
    }
    exit_code(run_with_output(client_name, &a, backends, hooks, |line| {
        println!("{line}")
    }))
}

/// What an OS binary adds to [`run`]: the real Private-mode target and the
/// user-input monitor (low-level hooks on Windows).
pub struct RunHooks {
    /// The app instance `--private NAME` binds to.
    pub target: TargetBinding,
    /// User input from the OS monitor. The session owns it and polls it
    /// between brain messages and before every command (Esc twice stops
    /// everything, other input takes over).
    pub user_events: UserMonitor,
    /// The consent step before the first frame. None only for `--fake`
    /// runs, which send the fixture frame, never this computer's screen.
    pub consent: Option<consent::Gate>,
    /// The owner token of the brain this run started itself (Windows starts
    /// the bundled brain). None: the token a launcher put in the environment
    /// for this brain URL, if any (`owner::from_env`).
    pub owner_token: Option<String>,
}

impl RunHooks {
    /// The hooks of a `--fake` run: the fake target, no user input, no
    /// consent step.
    pub fn fake() -> Self {
        RunHooks {
            target: FAKE_TARGET,
            user_events: Box::new(Vec::new),
            consent: None,
            owner_token: None,
        }
    }
}

/// Connect, send one request, answer the brain until the task ends or time is up.
/// A timeout or a task the brain stopped is an error; its lines are dropped
/// (the binaries use [`run_with_output`], which prints them first).
pub fn run(client_name: &str, a: &Args, backends: Backends) -> Result<Vec<String>, String> {
    run_with(client_name, a, backends, RunHooks::fake())
}

/// [`run`] with a real target and a user-input monitor.
pub fn run_with(client_name: &str, a: &Args, backends: Backends, hooks: RunHooks) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    run_with_output(client_name, a, backends, hooks, |line| lines.push(line))?;
    Ok(lines)
}

/// What happens during a run, as it happens, for a client with a window (the
/// Windows app): the same run as [`run_with_output`], whose text lines stay as
/// they are.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    /// Connected: the session id, the brain and the planner it uses.
    Session {
        session: String,
        brain: String,
        provider: Option<String>,
    },
    /// The task was sent to the brain.
    Submitted,
    /// The brain's status line ("Thinking", "Paused", ...).
    Label(String),
    /// Commands the brain sent, in order: (cmd_id, line).
    Commands(Vec<(String, String)>),
    /// A command finished (run, refused, or dropped by a stop).
    Result {
        cmd_id: String,
        ok: bool,
        error: Option<String>,
    },
    /// What Freefall says to the user.
    Say(String),
    /// The brain's task: its state ("active", "done", "stopped") and title.
    Task { state: String, title: String },
    /// An error the brain reported.
    BrainError { code: String, message: String },
    /// Esc twice (or the app's Stop, which is the same): everything stopped.
    Stopped,
    /// The user moved the mouse or typed while the agent worked: the task
    /// stopped and the user has control (a live session goes on).
    TakenOver,
}

impl RunEvent {
    /// The run events a brain event makes (none for most).
    pub fn from_brain(event: &BrainEvent) -> Option<RunEvent> {
        Some(match event {
            BrainEvent::Label(l) => RunEvent::Label(l.label.clone()),
            BrainEvent::Commands(c) => {
                RunEvent::Commands(c.cmds.iter().map(|c| (c.cmd_id.clone(), c.line.clone())).collect())
            }
            BrainEvent::Say(s) => RunEvent::Say(s.text.clone()),
            BrainEvent::TaskUpdated(t) => RunEvent::Task {
                state: t.state.clone(),
                title: t.title.clone(),
            },
            BrainEvent::Error(e) => RunEvent::BrainError {
                code: e.code.clone(),
                message: e.message.clone(),
            },
            _ => return None,
        })
    }
}

/// [`run_with`] that hands each line to `output` as it comes, so command
/// results and replies stay visible even when the task fails.
pub fn run_with_output(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    output: impl FnMut(String),
) -> Result<(), String> {
    run_with_events(client_name, a, backends, hooks, output, |_| {})
}

/// [`run_with_output`] that also reports each [`RunEvent`] as it happens.
pub fn run_with_events(
    client_name: &str,
    a: &Args,
    backends: Backends,
    hooks: RunHooks,
    output: impl FnMut(String),
    events: impl FnMut(RunEvent),
) -> Result<(), String> {
    run_events(client_name, a, backends, hooks, output, events)
}

fn run_events(
    client_name: &str,
    a: &Args,
    backends: Backends,
    mut hooks: RunHooks,
    mut output: impl FnMut(String),
    mut events: impl FnMut(RunEvent),
) -> Result<(), String> {
    // Don't submit a task the client would abandon at once.
    if a.text.is_some() && a.seconds == 0 {
        return Err(TASK_TIMEOUT.into());
    }
    let mut cfg = ClientConfig::new(client_name);
    // A brain this launch started proves its token before anything is sent
    // (Session::start fails otherwise); any other brain is named unverified.
    cfg.owner_token = hooks.owner_token.clone().or_else(|| owner::from_env(&a.brain));
    let verified = cfg.owner_token.is_some();
    cfg.mode = a.mode;
    if let Some(name) = &a.private {
        // Select once. Capture still checks the bound instance on every frame.
        let display = if cfg.platform.as_deref() == Some("windows") {
            match backends.capture.displays().as_slice() {
                [] => return Err("no display".into()),
                [only] => only.id,
                displays => private_display(hooks.target, displays, &backends.capture.windows())
                    .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
            }
        } else {
            1
        };
        cfg.scope = CaptureScope::Private {
            display,
            binding: hooks.target,
            name: name.clone(),
        };
    }
    let t = WsTransport::connect(&a.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    let created = c.start(Duration::from_secs(5))?;
    output(format!("session {} with {}", created.session, created.brain));
    events(RunEvent::Session {
        session: created.session.clone(),
        brain: created.brain.clone(),
        provider: created.provider.clone(),
    });
    if verified {
        output("brain verified: it is the brain this launch started".into());
    } else {
        output(format!("{NOT_VERIFIED} at {}", a.brain));
    }
    output(disclosure::line(&created, &disclosure::env_base_url));
    // No request, no frame: a bare launch (the Linux menu entry, the Windows
    // Start menu check) only checks the connection and sends no frame. The
    // binaries give such a run the fake backends, so no screen backend (on
    // Wayland, the screen-share dialog) is even opened.
    let Some(text) = &a.text else {
        output(NO_SCREEN_SENT.into());
        return Ok(());
    };
    // Real runs: the user accepts the recipients before the first frame.
    if let Some(gate) = &mut hooks.consent {
        // A brain on another machine receives the screen itself.
        let mut recipients = disclosure::recipients(&created, &disclosure::env_base_url);
        recipients.extend(disclosure::brain_recipient(&a.brain));
        gate.check(&recipients, &mut output)?;
    }
    let sent = c.capture_once()?;
    for line in log_lines("capture", c.log.drain(..)) {
        output(line);
    }
    if !sent {
        // A refused first capture (Private-mode plan or guard) used to leave
        // no trace: the run exited 0 with nothing on screen (#793).
        output("first capture sent no frame".into());
    }
    c.send_text(text)?;
    events(RunEvent::Submitted);
    let start = Instant::now();
    let outcome = wait_for_task(&mut c, Duration::from_secs(a.seconds), || start.elapsed(), &mut events);
    // Exit: let go of anything the agent still holds (the Drop does it too,
    // for error paths; this one reports what was released).
    let released = c.release_input();
    for r in &c.results {
        output(format!(
            "{} ok={} {}",
            r.cmd_id,
            r.ok,
            r.error.as_deref().unwrap_or_default()
        ));
    }
    for s in &c.said {
        output(format!("say: {s}"));
    }
    if c.stopped() {
        output("stopped: Esc pressed twice".into());
    }
    if !released.is_empty() {
        output(format!("released: {}", released.join(", ")));
    }
    // Windows Background input refusals, one hint per command (public #900).
    for hint in c.refusal_hints() {
        output(hint);
    }
    // The rest of the session log: capture refusals, brain errors,
    // confirmations and release failures (public #907, #806).
    for line in log_lines("log", c.log.drain(..)) {
        output(line);
    }
    outcome
}

/// What the app sends into a live session.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionInput {
    /// A request, typed or transcribed: a new task, a follow-up, or a
    /// redirect of the running one (the brain stops it and starts this).
    Text(String),
    /// Part of a spoken request (PCM16 24 kHz mono), sent as it is heard.
    Audio(Vec<i16>),
    /// The spoken request ended: the brain transcribes it and takes it like
    /// a typed one (a stop word stops the task).
    AudioEnd,
    /// Stop the running task; the session stays open.
    StopTask,
    /// End the session.
    End,
}

/// A live session's settings (the Windows app).
pub struct SessionOptions {
    pub brain: String,
    pub mode: Mode,
    /// The user's recorded consent to Drive.
    pub drive_consent: bool,
    /// The owner token of the brain the app started: `Client::start` proves
    /// it holds the token and requires the brain's own proof, so a program
    /// that only holds the port gets no session and no frame.
    pub owner_token: Option<String>,
}

/// The app's side of a live session.
pub struct SessionHooks {
    pub user_events: UserMonitor,
    /// The next input from the app, if any (never blocks).
    pub inbox: Box<dyn FnMut() -> Option<SessionInput>>,
    pub confirm: ConfirmHook,
    pub launcher: Launcher,
}

/// A live session: connect once, then take requests until the app ends it or
/// the user presses Esc twice. Frames are captured only while a task runs.
pub fn run_session(
    client_name: &str,
    o: SessionOptions,
    backends: Backends,
    hooks: SessionHooks,
    mut events: impl FnMut(RunEvent),
) -> Result<(), String> {
    let mut cfg = ClientConfig::new(client_name);
    cfg.mode = o.mode;
    cfg.drive_consent = o.drive_consent;
    cfg.confirmations = true;
    cfg.owner_token = o.owner_token;
    let t = WsTransport::connect(&o.brain, Duration::from_secs(5))?;
    let mut c = Client::new(cfg, t, backends);
    c.set_user_monitor(hooks.user_events);
    c.set_confirm_hook(hooks.confirm);
    c.set_launcher(hooks.launcher);
    let created = c.start(Duration::from_secs(5))?;
    events(RunEvent::Session {
        session: created.session.clone(),
        brain: created.brain.clone(),
        provider: created.provider.clone(),
    });
    let outcome = session_loop(&mut c, hooks.inbox, &mut events);
    c.release_input();
    outcome
}

/// The body of [`run_session`], over any transport.
fn session_loop<T: Transport>(
    c: &mut Client<T>,
    mut inbox: Box<dyn FnMut() -> Option<SessionInput>>,
    events: &mut dyn FnMut(RunEvent),
) -> Result<(), String> {
    let mut reported = c.results.len();
    let mut active = false;
    // The agent acted for this request: from then on, until the task ends,
    // the user's input takes over (not while the user is still letting go
    // of the mouse after sending the request).
    let mut acted = false;
    let mut last_frame = Instant::now();
    loop {
        c.set_task_active(active && acted);
        c.poll_user()?;
        // A takeover seen here, or before a command of the last batch: the
        // brain stops the task on the nack; the session stays open.
        if c.take_taken_over() {
            active = false;
            events(RunEvent::TakenOver);
        }
        if c.stopped() {
            events(RunEvent::Stopped); // Esc twice ends the session
            return Ok(());
        }
        while let Some(input) = inbox() {
            match input {
                SessionInput::Text(text) => {
                    // The screen as it is now, then the request.
                    c.capture_once()?;
                    last_frame = Instant::now();
                    c.send_text(&text)?;
                    events(RunEvent::Submitted);
                    active = true;
                    acted = false;
                }
                SessionInput::Audio(pcm) => c.send_audio(&pcm)?,
                SessionInput::AudioEnd => {
                    c.capture_once()?;
                    last_frame = Instant::now();
                    c.audio_end()?;
                    events(RunEvent::Submitted);
                    active = true;
                    acted = false;
                }
                SessionInput::StopTask => c.stop_task()?,
                SessionInput::End => return Ok(()),
            }
        }
        let pumped = c.pump(Duration::from_millis(50));
        if let Ok(Some(e)) = &pumped
            && let Some(run_event) = RunEvent::from_brain(e)
        {
            events(run_event);
        }
        acted |= c.results.len() > reported;
        for r in &c.results[reported..] {
            events(RunEvent::Result {
                cmd_id: r.cmd_id.clone(),
                ok: r.ok,
                error: r.error.clone(),
            });
        }
        reported = c.results.len();
        if let Some(BrainEvent::TaskUpdated(t)) = pumped?
            && matches!(t.state.as_str(), "done" | "stopped" | "failed")
        {
            active = false;
        }
        if active && last_frame.elapsed() >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = Instant::now();
        }
    }
}

/// Session log lines for the terminal, each with `prefix`. A run whose
/// target stays hidden logs the same refusal on every capture, so repeats
/// in a row print once with a count.
pub fn log_lines(prefix: &str, log: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut runs: Vec<(String, usize)> = Vec::new();
    for line in log {
        match runs.last_mut() {
            Some((last, n)) if *last == line => *n += 1,
            _ => runs.push((line, 1)),
        }
    }
    runs.into_iter()
        .map(|(line, n)| match n {
            1 => format!("{prefix}: {line}"),
            n => format!("{prefix}: {line} (x{n})"),
        })
        .collect()
}

/// Answer the brain until the task ends. `Ok` when it is done or the user
/// pressed Esc twice (their own stop, reported as a line); an error when the
/// brain stopped it or `budget` ran out. Polls take the remaining budget, so a
/// huge `--seconds` never overflows an `Instant`.
fn wait_for_task<T: Transport>(
    c: &mut Client<T>,
    budget: Duration,
    mut elapsed: impl FnMut() -> Duration,
    events: &mut dyn FnMut(RunEvent),
) -> Result<(), String> {
    let mut last_frame = Duration::ZERO;
    let mut reported = c.results.len();
    // Results since the last call, in order; then Stopped once the session is.
    let mut report = |c: &Client<T>, events: &mut dyn FnMut(RunEvent)| {
        for r in &c.results[reported..] {
            events(RunEvent::Result {
                cmd_id: r.cmd_id.clone(),
                ok: r.ok,
                error: r.error.clone(),
            });
        }
        reported = c.results.len();
        if c.stopped() {
            events(RunEvent::Stopped);
        }
    };
    loop {
        let remaining = budget.saturating_sub(elapsed());
        if remaining.is_zero() {
            break;
        }
        c.poll_user()?;
        if c.stopped() {
            report(c, events);
            return Ok(());
        }
        let pumped = c.pump(remaining.min(Duration::from_millis(100)));
        // A batch runs inside pump: say what came before what it did.
        if let Ok(Some(e)) = &pumped
            && let Some(run_event) = RunEvent::from_brain(e)
        {
            events(run_event);
        }
        report(c, events);
        let event = pumped?;
        if c.stopped() {
            return Ok(()); // Esc twice while a batch ran
        }
        match event {
            Some(BrainEvent::TaskUpdated(t)) => match t.state.as_str() {
                "done" => return Ok(()),
                "stopped" => return Err("task stopped".into()),
                _ => {}
            },
            // The brain refused the request before any task existed: no task
            // will ever end, so stop now with its words instead of waiting
            // out --seconds and saying "timed out".
            Some(BrainEvent::Error(e)) if REFUSED_REQUEST.contains(&e.code.as_str()) => return Err(e.message),
            _ => {}
        }
        // A read can cross both the refresh interval and the task timeout.
        let now = elapsed();
        if now >= budget {
            break;
        }
        if now.saturating_sub(last_frame) >= Duration::from_secs(1) {
            c.capture_once()?;
            last_frame = elapsed();
        }
    }
    Err(TASK_TIMEOUT.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_lines_prefix_each_line_and_count_repeats() {
        // public #907: a hidden Private-mode target logs one refusal per
        // capture; the exit print says it once with a count.
        let log = [
            "no frame: NoTargetWindow",
            "no frame: NoTargetWindow",
            "brain error x: y",
            "no frame: NoTargetWindow",
        ];
        assert_eq!(
            log_lines("log", log.map(String::from)),
            [
                "log: no frame: NoTargetWindow (x2)",
                "log: brain error x: y",
                "log: no frame: NoTargetWindow",
            ]
        );
        assert!(log_lines("capture", Vec::new()).is_empty());
    }

    #[test]
    fn a_session_with_an_owner_token_needs_the_brains_matching_proof() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        // `answer`: what the brain puts in owner_proof for the nonce it got.
        let start = |answer: fn(&str, &str) -> Option<String>| {
            let (transport, mut brain) = mem_pair();
            let brain_token = token.clone();
            let brain_side = std::thread::spawn(move || {
                let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                    panic!("no session.create");
                };
                let create: Value = serde_json::from_str(&create).unwrap();
                let data = &create["data"];
                let nonce = data["owner_nonce"].as_str().unwrap().to_string();
                assert_eq!(nonce.len(), 64);
                assert_eq!(
                    data["owner_proof"].as_str().unwrap(),
                    owner::proof(&brain_token, owner::Role::App, &nonce),
                    "the client proves the token, never sends it"
                );
                assert!(!create.to_string().contains(&brain_token));
                let mut created = json!({"session": "s_1", "brain": "test"});
                if let Some(p) = answer(&brain_token, &nonce) {
                    created["owner_proof"] = p.into();
                }
                brain
                    .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                    .unwrap();
            });
            let mut cfg = ClientConfig::new("test");
            cfg.owner_token = Some(token.clone());
            let mut c = Client::new(cfg, transport, fakes::backends(None).0);
            let result = c.start(Duration::from_secs(5)).map(|_| ());
            brain_side.join().unwrap();
            result
        };
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::Brain, n))), Ok(()));
        let not_ours = Err(crate::session::NOT_OURS.to_string());
        assert_eq!(start(|_, _| None), not_ours, "a brain without the token");
        // The app's proof sent back (a replay) is not the brain's.
        assert_eq!(start(|t, n| Some(owner::proof(t, owner::Role::App, n))), not_ours);
    }

    #[test]
    fn nothing_the_brain_sends_before_its_proof_is_acted_on() {
        use crate::protocol::{encode, ev};
        use crate::transport::{Incoming, mem_pair};
        use serde_json::{Value, json};

        let token = "k".repeat(64);
        let (transport, mut brain) = mem_pair();
        let brain_token = token.clone();
        let brain_side = std::thread::spawn(move || {
            let Ok(Some(Incoming::Text(create))) = brain.recv(Duration::from_secs(5)) else {
                panic!("no session.create");
            };
            let create: Value = serde_json::from_str(&create).unwrap();
            let nonce = create["data"]["owner_nonce"].as_str().unwrap().to_string();
            // Before session.created: a click, an element query and a
            // confirmation. A brain that is not ours must not get any of them run.
            let click = json!({"cmds": [{"cmd_id": "c_1", "line": "click 10 10", "mode": "background"}]});
            brain
                .send_text(encode(ev::COMMANDS, Some("s_1"), 0.0, 1, &click))
                .unwrap();
            let query = json!({"query_id": "q_1"});
            brain
                .send_text(encode(ev::AX_QUERY, Some("s_1"), 0.0, 2, &query))
                .unwrap();
            let confirm = json!({"confirm_id": "k_1", "summary": "send it", "countdown_s": 5.0});
            brain
                .send_text(encode(ev::CONFIRM_REQUEST, Some("s_1"), 0.0, 3, &confirm))
                .unwrap();
            let proof = owner::proof(&brain_token, owner::Role::Brain, &nonce);
            let created = json!({"session": "s_1", "brain": "test", "owner_proof": proof});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 4, &created))
                .unwrap();
            // Everything the client sent after its session.create.
            let mut sent = Vec::new();
            while let Ok(Some(Incoming::Text(t))) = brain.recv(Duration::from_millis(300)) {
                sent.push(t);
            }
            sent
        });
        let (backends, h) = fakes::backends(Some(FAKE_TARGET));
        let mut cfg = ClientConfig::new("test");
        cfg.owner_token = Some(token);
        cfg.mode = Mode::Background;
        cfg.confirm = crate::safety::ConfirmPolicy::Approve;
        let mut c = Client::new(cfg, transport, backends);
        let created = c.start(Duration::from_secs(5)).unwrap();
        assert_eq!(created.session, "s_1");
        drop(c);
        let sent = brain_side.join().unwrap();
        assert!(sent.is_empty(), "nothing went back to the brain: {sent:?}");
        assert!(h.posted.borrow().is_empty(), "no input was posted");
        assert!(h.ax_reads.borrow().is_empty(), "no element table was read");
    }

    #[test]
    fn a_brain_that_serves_another_freefall_is_named_plainly() {
        use crate::session::ANOTHER_FREEFALL;
        assert_eq!(exit_code(Err(ANOTHER_FREEFALL.into())), ANOTHER_FREEFALL_EXIT);
        assert_eq!(exit_code(Err("cannot reach the brain: refused".into())), 1);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    /// What a stub brain received: frames, and the kinds of text messages.
    struct Received {
        frames: usize,
        kinds: Vec<String>,
    }

    /// A WebSocket brain on a free loopback port that answers
    /// `session.created` with `created` and ends any task at once.
    fn stub_brain(created: serde_json::Value) -> (String, std::thread::JoinHandle<Received>) {
        use crate::protocol::{encode, ev};
        use tungstenite::Message;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("ws://{}/v1/session", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            let mut got = Received {
                frames: 0,
                kinds: Vec::new(),
            };
            while let Ok(msg) = ws.read() {
                match msg {
                    Message::Binary(_) => got.frames += 1,
                    Message::Text(text) => {
                        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
                        let kind = v["type"].as_str().unwrap_or_default().to_string();
                        let reply = match kind.as_str() {
                            ev::SESSION_CREATE => Some(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created)),
                            ev::INPUT_TEXT_APPEND => {
                                let task = serde_json::json!({"task_id": 1, "state": "done", "title": "t"});
                                Some(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, 2, &task))
                            }
                            _ => None,
                        };
                        got.kinds.push(kind);
                        if let Some(reply) = reply {
                            ws.send(Message::text(reply)).unwrap();
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            got
        });
        (url, handle)
    }

    fn anthropic_brain() -> serde_json::Value {
        serde_json::json!({
            "session": "s_1", "brain": "freefall/0.2",
            "provider": "anthropic:claude-sonnet-5", "decider": "local", "stt": "off", "voice_local": false
        })
    }

    /// The hooks of a real run, with a consent gate that answers `answers`
    /// in order and records each question.
    fn real_hooks(
        path: &std::path::Path,
        answers: &[Option<&str>],
    ) -> (RunHooks, std::rc::Rc<std::cell::RefCell<Vec<String>>>) {
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        let mut answers: Vec<Option<String>> = answers.iter().rev().map(|a| a.map(String::from)).collect();
        let gate = consent::Gate::new(
            Some(path.to_path_buf()),
            false,
            Box::new(move |q: &str| {
                log.borrow_mut().push(q.to_string());
                answers.pop().flatten()
            }),
        );
        let hooks = RunHooks {
            consent: Some(gate),
            ..RunHooks::fake()
        };
        (hooks, asked)
    }

    fn consent_file(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-runner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join(consent::FILE)
    }

    #[test]
    fn a_bare_launch_connects_and_sends_no_frame() {
        // The Linux menu entry runs `freefall` with no arguments: it used to
        // send one full-screen frame before looking at --text.
        let (url, brain) = stub_brain(anthropic_brain());
        let a = parse_args(&s(&["--brain", &url])).unwrap();
        let path = consent_file("bare");
        let (hooks, asked) = real_hooks(&path, &[]);
        let mut out = Vec::new();
        run_with_output("test", &a, fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert_eq!(got.frames, 0, "{out:?}");
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(
            out.iter().any(|l| l.starts_with("connected, no screen sent")),
            "{out:?}"
        );
        assert!(asked.borrow().is_empty(), "nothing to consent to");
    }

    #[test]
    fn a_real_run_names_the_recipients_and_waits_for_a_yes_before_the_first_frame() {
        let path = consent_file("ask");
        let args = |url: &str| parse_args(&s(&["--brain", url, "--text", "hi", "--seconds", "5"])).unwrap();

        // No one answers (no terminal): no frame, no request.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[None]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        let got = brain.join().unwrap();
        assert!(err.starts_with("no screen sent"), "{err}");
        assert_eq!(got.frames, 0);
        assert_eq!(got.kinds, [crate::protocol::ev::SESSION_CREATE]);
        assert!(asked.borrow()[0].contains("to Anthropic"), "{:?}", asked.borrow());
        assert!(!path.exists());

        // Enter: the frame and the request go out, and the yes is kept.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, _) = real_hooks(&path, &[Some("\n")]);
        let mut out = Vec::new();
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |l| out.push(l)).unwrap();
        let got = brain.join().unwrap();
        assert!(got.frames >= 1, "{out:?}");
        assert!(out.contains(&"consent: accepted for Anthropic".to_string()), "{out:?}");

        // The same recipients on the next run: no question.
        let (url, brain) = stub_brain(anthropic_brain());
        let (hooks, asked) = real_hooks(&path, &[]);
        run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap();
        assert!(brain.join().unwrap().frames >= 1);
        assert!(asked.borrow().is_empty());

        // A hosted safety check adds OpenAI: ask again before any frame.
        let mut more = anthropic_brain();
        more["decider"] = "openai:gpt-6-luna".into();
        let (url, brain) = stub_brain(more);
        let (hooks, asked) = real_hooks(&path, &[Some("n\n")]);
        let err = run_with_output("test", &args(&url), fakes::backends(None).0, hooks, |_| {}).unwrap_err();
        assert_eq!(err, "no screen sent: you did not accept");
        assert_eq!(brain.join().unwrap().frames, 0);
        assert!(asked.borrow()[0].contains("OpenAI is new"), "{:?}", asked.borrow());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn yes_is_a_flag() {
        assert!(parse_args(&s(&["--yes"])).unwrap().yes);
        assert!(!parse_args(&s(&[])).unwrap().yes);
    }

    #[test]
    fn a_refused_request_ends_at_once_with_the_brains_words() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let cases = [
            (
                "freefall-windows/0.2",
                "missing_key",
                "No key for OpenRouter. Run setx OPENROUTER_API_KEY <your key> in a terminal, then start Freefall again.",
            ),
            (
                "freefall-linux/0.2",
                "missing_key",
                "No key for OpenRouter. Run export OPENROUTER_API_KEY=<your key>, then start Freefall from that terminal.",
            ),
            (
                "freefall-linux/0.2",
                "dry_run_only",
                "The demo model only runs in dry run.",
            ),
        ];
        for (client, code, message) in cases {
            let (transport, mut brain) = mem_pair();
            let mut c = Client::new(ClientConfig::new(client), transport, fakes::backends(None).0);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            let error = json!({"code": code, "message": message});
            brain.send_text(encode(ev::ERROR, Some("s_1"), 1.0, 2, &error)).unwrap();
            // The clock stands still for a few reads: without the fix the
            // loop waits out the whole budget and says "timed out".
            let budget = Duration::from_secs(30);
            let mut clock = [0, 0, 0, 0].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut |_| {});
            assert_eq!(outcome, Err(message.to_string()), "{client} {code}");
        }
    }

    #[test]
    fn refresh_only_while_the_task_is_pending() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let check = |states: &[&str], seconds, expected, frames| {
            let (transport, mut brain) = mem_pair();
            let (backends, h) = fakes::backends(Some(FAKE_TARGET));
            let mut cfg = ClientConfig::new("test");
            cfg.scope = CaptureScope::Private {
                display: 1,
                binding: FAKE_TARGET,
                name: "Fixture".into(),
            };
            let mut c = Client::new(cfg, transport, backends);
            let created = json!({"session": "s_1", "brain": "test"});
            brain
                .send_text(encode(ev::SESSION_CREATED, Some("s_1"), 0.0, 1, &created))
                .unwrap();
            c.start(Duration::from_secs(1)).unwrap();
            c.capture_once().unwrap();
            for (i, state) in states.iter().enumerate() {
                let task = json!({"task_id": 1, "state": state, "title": "test"});
                brain
                    .send_text(encode(ev::TASK_UPDATED, Some("s_1"), 1.0, i as u64 + 2, &task))
                    .unwrap();
            }
            // The first read reaches the one-second refresh boundary.
            let budget = Duration::from_secs(seconds);
            let mut clock = [0, 1, 1, 1].into_iter().map(Duration::from_secs);
            let outcome = wait_for_task(&mut c, budget, || clock.next().unwrap_or(budget), &mut |_| {});
            assert_eq!(outcome, expected);
            assert_eq!(*h.grabs.borrow(), frames);
            assert_eq!(h.ax_reads.borrow().len(), frames as usize);
        };
        check(&["done"], u64::MAX, Ok(()), 1);
        check(&["stopped"], 2, Err("task stopped".into()), 1);
        check(&["active"], 1, Err(TASK_TIMEOUT.into()), 1);
        check(&["active", "done"], 2, Ok(()), 2);
    }

    #[test]
    fn a_run_reports_what_happens_in_order() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::json;

        let (transport, mut brain) = mem_pair();
        let (backends, _h) = fakes::backends(None);
        let mut c = Client::new(ClientConfig::new("test"), transport, backends);
        let mut n = 0;
        let mut send = |kind: &str, data: serde_json::Value| {
            n += 1;
            brain.send_text(encode(kind, Some("s_1"), 0.0, n, &data)).unwrap();
        };
        send(ev::SESSION_CREATED, json!({"session": "s_1", "brain": "test"}));
        c.start(Duration::from_secs(1)).unwrap();
        send(ev::LABEL_UPDATED, json!({"label": "Thinking"}));
        send(
            ev::COMMANDS,
            json!({"cmds": [{"cmd_id": "c1", "line": "wait 0"}, {"cmd_id": "c2", "line": "bogus line"}]}),
        );
        send(ev::SAY, json!({"text": "Done."}));
        send(ev::ERROR, json!({"code": "x", "message": "y"}));
        send(
            ev::TASK_UPDATED,
            json!({"task_id": 1, "state": "done", "title": "Test"}),
        );
        let mut got = Vec::new();
        let outcome = wait_for_task(&mut c, Duration::from_secs(5), Instant::now().elapsed_fn(), &mut |e| {
            got.push(e)
        });
        assert_eq!(outcome, Ok(()));
        let commands = got.iter().position(|e| matches!(e, RunEvent::Commands(_))).unwrap();
        assert_eq!(got[0], RunEvent::Label("Thinking".into()));
        assert_eq!(
            got[commands],
            RunEvent::Commands(vec![("c1".into(), "wait 0".into()), ("c2".into(), "bogus line".into())])
        );
        let results: Vec<_> = got
            .iter()
            .filter_map(|e| match e {
                RunEvent::Result { cmd_id, ok, .. } => Some((cmd_id.as_str(), *ok)),
                _ => None,
            })
            .collect();
        assert_eq!(results, [("c1", true), ("c2", false)]);
        assert!(got.contains(&RunEvent::Say("Done.".into())));
        assert!(got.contains(&RunEvent::BrainError {
            code: "x".into(),
            message: "y".into()
        }));
        assert_eq!(
            got.last(),
            Some(&RunEvent::Task {
                state: "done".into(),
                title: "Test".into()
            })
        );
        assert!(!got.contains(&RunEvent::Stopped));
    }

    #[test]
    fn a_live_session_takes_requests_asks_and_opens() {
        use crate::protocol::{encode, ev};
        use crate::transport::mem_pair;
        use serde_json::{Value, json};
        use std::cell::RefCell;
        use std::rc::Rc;

        let (transport, mut brain) = mem_pair();
        let (backends, _h) = fakes::backends(None);
        let mut cfg = ClientConfig::new("test");
        cfg.mode = Mode::Drive;
        cfg.drive_consent = true;
        cfg.confirmations = true;
        let mut c = Client::new(cfg, transport, backends);
        let asked = Rc::new(RefCell::new(Vec::new()));
        let opened = Rc::new(RefCell::new(Vec::new()));
        let (a, o) = (asked.clone(), opened.clone());
        let closed = Rc::new(RefCell::new(Vec::new()));
        let shut = closed.clone();
        let polls = Rc::new(RefCell::new(0));
        let p = polls.clone();
        c.set_confirm_hook(ConfirmHook {
            ask: Box::new(move |id, summary| a.borrow_mut().push(format!("{id}: {summary}"))),
            // The user thinks for a few polls (the connection is still read),
            // then says no.
            answer: Box::new(move |_| {
                *p.borrow_mut() += 1;
                (*p.borrow() >= 3).then_some(false)
            }),
            closed: Box::new(move |id| shut.borrow_mut().push(id.to_string())),
        });
        c.set_launcher(Box::new(move |name| {
            o.borrow_mut().push(name.to_string());
            Ok("test-launcher".into())
        }));
        let mut n = 0;
        let mut send = |kind: &str, data: Value| {
            n += 1;
            brain.send_text(encode(kind, Some("s_1"), 0.0, n, &data)).unwrap();
        };
        send(
            ev::SESSION_CREATED,
            json!({"session": "s_1", "brain": "test", "owner_proof": "b"}),
        );
        let created = c.start(Duration::from_secs(1)).unwrap();
        assert_eq!(created.owner_proof.as_deref(), Some("b"));
        send(
            ev::CONFIRM_REQUEST,
            json!({"confirm_id": "k1", "summary": "Send the mail", "countdown_s": 10.0}),
        );
        send(
            ev::COMMANDS,
            json!({"cmds": [{"cmd_id": "c1", "line": "open \"Notepad\""}]}),
        );
        send(
            ev::TASK_UPDATED,
            json!({"task_id": 1, "state": "done", "title": "Open Notepad"}),
        );
        let mut inputs = vec![
            SessionInput::End,
            SessionInput::StopTask,
            SessionInput::AudioEnd,
            SessionInput::Audio(vec![1, -2, 3]),
            SessionInput::Text("open notepad".into()),
        ];
        let mut got = Vec::new();
        let mut calls = 0;
        let inbox: Box<dyn FnMut() -> Option<SessionInput>> = Box::new(move || {
            calls += 1;
            // One input per loop turn, after the brain's messages had time.
            if calls % 4 == 0 { inputs.pop() } else { None }
        });
        assert_eq!(session_loop(&mut c, inbox, &mut |e| got.push(e)), Ok(()));
        assert_eq!(*asked.borrow(), ["k1: Send the mail"]);
        assert_eq!(*closed.borrow(), ["k1"]);
        assert!(*polls.borrow() >= 3);
        assert_eq!(*opened.borrow(), ["Notepad"]);
        assert!(got.contains(&RunEvent::Submitted));
        assert!(got.contains(&RunEvent::Result {
            cmd_id: "c1".into(),
            ok: true,
            error: None
        }));
        // Everything the client sent: messages, and the audio among the frames.
        let mut sent: Vec<Value> = Vec::new();
        let mut audio = Vec::new();
        while let Ok(Some(m)) = brain.recv(Duration::from_millis(10)) {
            match m {
                crate::transport::Incoming::Text(t) => sent.push(serde_json::from_str(&t).unwrap()),
                crate::transport::Incoming::Binary(b) => {
                    let (kind, _, seq, payload) = crate::media::decode(&b).unwrap();
                    if kind == crate::media::MediaKind::AudioIn {
                        audio.push((seq, payload.to_vec()));
                    }
                }
                crate::transport::Incoming::Closed => break,
            }
        }
        assert_eq!(
            audio,
            [(1, vec![1, 0, 0xfe, 0xff, 3, 0])],
            "PCM16 little endian, its own sequence"
        );
        let kinds: Vec<&str> = sent.iter().filter_map(|m| m["type"].as_str()).collect();
        let create = &sent[0]["data"];
        assert_eq!(create["confirmations"], json!(true));
        assert!(create["owner_nonce"].is_null(), "no owner token: no nonce is sent");
        assert!(create["owner_proof"].is_null());
        let reply = sent.iter().find(|m| m["type"] == ev::CONFIRM_REPLY).unwrap();
        assert_eq!(reply["data"]["approved"], json!(false));
        assert!(kinds.contains(&ev::INPUT_TEXT_APPEND));
        assert!(kinds.contains(&ev::INPUT_NACK), "StopTask tells the brain: {kinds:?}");
        assert!(
            kinds.contains(&ev::INPUT_AUDIO_END),
            "the spoken request ends: {kinds:?}"
        );
        assert_eq!(
            got.iter().filter(|e| **e == RunEvent::Submitted).count(),
            2,
            "typed and spoken"
        );
    }

    #[test]
    fn esc_twice_reports_stopped_once() {
        use crate::protocol::{encode, ev};
        use crate::safety::{UserEvent, UserEventKind};
        use crate::transport::mem_pair;
        use serde_json::json;

        let (transport, mut brain) = mem_pair();
        let (backends, _h) = fakes::backends(None);
        let mut c = Client::new(ClientConfig::new("test"), transport, backends);
        brain
            .send_text(encode(
                ev::SESSION_CREATED,
                Some("s_1"),
                0.0,
                1,
                &json!({"session": "s_1", "brain": "t"}),
            ))
            .unwrap();
        c.start(Duration::from_secs(1)).unwrap();
        let esc = |t| UserEvent {
            kind: UserEventKind::KeyDown { escape: true },
            tag: 0,
            t,
        };
        let mut pending = vec![esc(1.0), esc(1.1)];
        c.set_user_monitor(Box::new(move || std::mem::take(&mut pending)));
        let mut got = Vec::new();
        let outcome = wait_for_task(&mut c, Duration::from_secs(5), Instant::now().elapsed_fn(), &mut |e| {
            got.push(e)
        });
        assert_eq!(outcome, Ok(()));
        assert_eq!(got, [RunEvent::Stopped]);
    }

    trait ElapsedFn {
        fn elapsed_fn(self) -> impl FnMut() -> Duration;
    }

    impl ElapsedFn for Instant {
        fn elapsed_fn(self) -> impl FnMut() -> Duration {
            move || self.elapsed()
        }
    }

    #[test]
    fn dry_run_is_the_default_and_drive_is_refused() {
        let a = parse_args(&s(&["--fake", "--text", "hi"])).unwrap();
        assert_eq!(
            (a.mode, a.fake, a.brain.as_str()),
            (Mode::DryRun, true, DEFAULT_BRAIN_URL)
        );
        assert!(parse_args(&s(&["--text", "  "])).is_err());
        assert!(parse_args(&s(&["--mode", "drive"])).is_err());
        assert!(
            parse_args(&s(&["--mode", "background"]))
                .unwrap_err()
                .contains("--private"),
            "full screen binds no app, so background could never act"
        );
        for mode in ["dry-run", "guide"] {
            assert!(parse_args(&s(&["--mode", mode])).is_ok(), "{mode} needs no --private");
        }
        assert!(parse_args(&s(&["--mode"])).is_err());
        assert!(parse_args(&s(&["--bogus"])).is_err());
        assert_eq!(
            parse_args(&s(&["--mode", "background", "--private", "FixtureApp"]))
                .unwrap()
                .private
                .as_deref(),
            Some("FixtureApp")
        );
    }
}
