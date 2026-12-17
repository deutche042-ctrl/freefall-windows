//! The app's controller, on the UI thread: it owns the page's [`State`],
//! answers the page's messages and starts the work that takes time on worker
//! threads (the brain, keys, updates, tasks). Workers send [`Event`]s back and
//! wake the UI thread with a window message; nothing here blocks the window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use freefall_client_core::fakes;
use freefall_client_core::protocol::{DEFAULT_BRAIN_URL, Mode};
use freefall_client_core::runner::{
    self, Args, FAKE_TARGET, RunEvent, RunHooks, SessionHooks, SessionInput, SessionOptions,
};
use freefall_client_core::session::ConfirmHook;

use crate::app::brain::{self, KeyInfo, PythonSource, SpeechLine, SpeechStatus, UpdateCheck};
use crate::app::bridge::{self, HostMsg, State, UiMsg, Update};
use crate::app::settings::Settings;
use crate::app::steps::Steps;
use crate::gui::owner::{self, Owner};
use crate::gui::proc;
use crate::gui::voice::Voice;

/// Confirmations shown to the user, by id, with their answer once given. The
/// session polls it (the connection keeps being read meanwhile); no answer
/// by the brain's countdown (60 s), or the session ending, is a no.
type Confirms = Arc<Mutex<HashMap<String, Option<bool>>>>;

/// What a worker reports to the UI thread.
pub enum Event {
    /// The brain's state; `generation` drops reports from a brain since replaced.
    Brain {
        generation: u64,
        brain: &'static str,
        detail: String,
        provider: Option<String>,
    },
    Keys(Option<KeyInfo>),
    /// A key action finished: restart the brain when it changed something.
    KeyDone {
        result: Result<(), String>,
        done: &'static str,
    },
    Update(Option<UpdateCheck>),
    /// The update installer runs: the app must close now.
    UpdateApplying,
    UpdateFailed(String),
    /// Messages for the page from a task.
    Task(Vec<HostMsg>),
    TaskDone(u64),
    /// Messages for the floating drop from the live session.
    Session(Vec<HostMsg>),
    /// The brain asks before a risky action.
    Confirm {
        id: String,
        summary: String,
    },
    ConfirmClosed(String),
    /// From a request to the agent's first action, in milliseconds;
    /// `spoken`: the request was an utterance (the time counts from the end
    /// of the voice detector's wait for quiet).
    Latency {
        ms: u64,
        spoken: bool,
    },
    /// The session is connected: the microphone may open.
    SessionReady(u64),
    /// The voice detector found someone speaking.
    Hearing,
    /// The microphone level for the drop's meter, 0..1.
    Level(f64),
    /// What `speech-model status` said.
    Speech(SpeechStatus),
    /// A line of the speech model's download; `None` when it ended with
    /// neither "ready" nor an error of its own.
    SpeechInstall(Option<SpeechLine>),
    /// The live session could not start or broke off.
    SessionFailed(String),
    SessionEnded(u64),
}

/// How a worker reaches the UI thread: the channel, then a window message.
#[derive(Clone)]
pub struct Wake {
    pub tx: Sender<Event>,
    pub post: Arc<dyn Fn() + Send + Sync>,
}

impl Wake {
    pub fn send(&self, e: Event) {
        if self.tx.send(e).is_ok() {
            (self.post)();
        }
    }
}

/// What the controller asks of the window (done by the caller, with no
/// borrow of the controller held).
pub enum Action {
    Post(String),
    /// To the floating drop's page.
    PostOverlay(String),
    OverlayShow,
    OverlayHide,
    Show {
        focus: Option<Option<String>>,
    },
    Hide,
    OpenLog(PathBuf),
    Quit,
}

struct Task {
    id: u64,
    stop: Arc<AtomicBool>,
}

struct Live {
    id: u64,
    inbox: Sender<SessionInput>,
    /// With the speech model: the microphone and the voice detector.
    voice: Option<Voice>,
}

/// The app that was in front before Freefall: Background mode works in it.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Its program, e.g. "notepad" (what `find_target` looks for).
    pub exe: String,
    /// What the page shows, e.g. "Notepad (Untitled - Notepad)".
    pub shown: String,
}

pub struct Host {
    pub state: State,
    settings: Settings,
    settings_path: PathBuf,
    py: PythonSource,
    log_path: PathBuf,
    wake: Wake,
    brain: Arc<Mutex<Option<proc::Brain>>>,
    generation: u64,
    /// We started the brain (else one was already running: not ours to stop).
    ours: bool,
    keys: Option<KeyInfo>,
    task: Option<Task>,
    next_task: u64,
    target: Option<Target>,
    out: Vec<Action>,
    quitting: bool,
    /// The owner token of the brain we started (None for a reused brain).
    owner: Option<Arc<Owner>>,
    /// The token of the brain being started, until it answers.
    starting_owner: Option<Arc<Owner>>,
    live: Option<Live>,
    next_live: u64,
    confirms: Confirms,
    /// Where the app notes what it measured (latency), next to brain.log.
    app_log: PathBuf,
    /// The speech model's folder (FREEFALL_MODELS_DIR for the brain).
    models_dir: PathBuf,
    /// The download, while it runs: set to cancel it.
    installing: Option<Arc<AtomicBool>>,
    /// The user muted the drop: the microphone stays closed.
    muted: bool,
}

impl Host {
    pub fn new(install_dir: PathBuf, data_dir: PathBuf, wake: Wake) -> Host {
        let py = PythonSource::from_env(&install_dir, |k| std::env::var(k).ok());
        let settings_path = data_dir.join("app.json");
        let settings = Settings::load(&settings_path);
        let version = brain::version(std::fs::read_to_string(install_dir.join("version.txt")).ok().as_deref());
        let state = State {
            mode: settings.mode.clone(),
            consented: settings.consented,
            version,
            // Until `speech-model status` answers: typed.
            voice: false,
            speech: None,
            ..State::default()
        };
        let mut host = Host {
            state,
            settings,
            settings_path,
            py,
            log_path: data_dir.join("logs").join("brain.log"),
            wake,
            brain: Arc::new(Mutex::new(None)),
            generation: 0,
            ours: false,
            keys: None,
            task: None,
            next_task: 1,
            target: None,
            out: Vec::new(),
            quitting: false,
            owner: None,
            starting_owner: None,
            live: None,
            next_live: 1,
            confirms: Arc::new(Mutex::new(HashMap::new())),
            app_log: data_dir.join("logs").join("app.log"),
            models_dir: data_dir.join(brain::MODELS_DIR),
            installing: None,
            muted: false,
        };
        host.refresh_keys(true);
        host.check_update();
        host.check_speech();
        host
    }

    /// What the window must do, in order; empties the list.
    pub fn take_actions(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.out)
    }

    fn post(&mut self, m: HostMsg) {
        self.out.push(Action::Post(m.to_json()));
    }

    fn notice(&mut self, level: &str, text: impl Into<String>) {
        self.post(HostMsg::notice(level, text));
    }

    fn send_state(&mut self) {
        let state = HostMsg::State(Box::new(self.state.clone())).to_json();
        self.out.push(Action::Post(state.clone()));
        self.out.push(Action::PostOverlay(state));
    }

    fn post_overlay(&mut self, m: HostMsg) {
        self.out.push(Action::PostOverlay(m.to_json()));
    }

    fn session_status(&self) -> HostMsg {
        HostMsg::Session {
            status: if self.live.is_some() { "listening" } else { "off" }.into(),
            muted: self.muted,
            detail: None,
        }
    }

    pub fn set_target(&mut self, target: Option<Target>) {
        if target.is_some() && self.target != target {
            self.target = target;
            self.state.target = self.target.as_ref().map(|t| t.shown.clone());
            self.send_state();
        }
    }

    // ------------------------------------------------------------- the page
    pub fn on_ui(&mut self, msg: UiMsg) {
        if self.quitting {
            return;
        }
        match msg {
            UiMsg::Ready => self.send_state(),
            UiMsg::Run { text, mode } => self.run(text, mode),
            UiMsg::Stop => {
                if let Some(t) = &self.task {
                    t.stop.store(true, Ordering::SeqCst);
                }
            }
            UiMsg::SetMode { mode } => {
                if bridge::valid_mode(&mode) && mode != self.settings.mode {
                    self.settings.mode = mode.clone();
                    self.state.mode = mode;
                    self.save_settings();
                }
            }
            UiMsg::SaveKey { vendor, key } => {
                self.key_action(
                    &["save", &vendor],
                    Some(key.0),
                    "Key saved. Freefall restarts its brain to use it.",
                );
            }
            UiMsg::RemoveKey { vendor } => self.key_action(&["remove", &vendor], None, "Key removed."),
            UiMsg::SignInClaude => {
                self.notice(
                    "info",
                    "Your browser opens: sign in to your Claude Console account and approve.",
                );
                self.key_action(&["sign-in"], None, "Signed in with Claude.");
            }
            UiMsg::SignOutClaude => self.key_action(&["sign-out"], None, "Signed out of Claude."),
            UiMsg::UseDemo => {
                self.settings.demo = true;
                self.save_settings();
                self.state.needs_setup = false;
                self.restart_brain();
            }
            UiMsg::Retry => self.restart_brain(),
            UiMsg::OpenLog => self.out.push(Action::OpenLog(self.log_path.clone())),
            UiMsg::CheckUpdate => self.check_update(),
            UiMsg::ApplyUpdate => self.apply_update(),
            UiMsg::Hide => self.out.push(Action::Hide),
            UiMsg::Quit => self.quit(),
            UiMsg::GiveConsent => {
                // Accepted from the panel page only (the window checks the source).
                self.settings.consented = true;
                self.state.consented = true;
                self.save_settings();
                self.send_state();
            }
            UiMsg::StartSession => self.start_session(),
            UiMsg::EndSession => self.end_session(),
            UiMsg::SessionText { text } => self.session_text(text),
            UiMsg::Confirm { id, allow } => self.answer(&id, allow),
            UiMsg::InstallSpeech => self.install_speech(),
            UiMsg::Mute { on } => self.mute(on),
            _ => {}
        }
    }

    /// A message from the floating drop's page. Consent and the speech
    /// download count only from the panel, never from here.
    pub fn on_overlay(&mut self, msg: UiMsg) {
        if self.quitting {
            return;
        }
        match msg {
            UiMsg::Ready => {
                let state = HostMsg::State(Box::new(self.state.clone()));
                self.post_overlay(state);
                let status = self.session_status();
                self.post_overlay(status);
            }
            UiMsg::EndSession => self.end_session(),
            UiMsg::SessionText { text } => self.session_text(text),
            UiMsg::Confirm { id, allow } => self.answer(&id, allow),
            UiMsg::Mute { on } => self.mute(on),
            _ => {}
        }
    }

    /// Ctrl+Space: before consent, the panel with its consent screen; after,
    /// start the live session or end it.
    pub fn hotkey(&mut self) {
        if !self.settings.consented {
            self.out.push(Action::Show {
                focus: Some(Some("session".into())),
            });
        } else if self.live.is_some() {
            self.end_session();
        } else {
            self.start_session();
        }
    }

    // ------------------------------------------------------------- live session
    fn start_session(&mut self) {
        if !self.settings.consented {
            // The host enforces consent: nothing starts without it.
            self.out.push(Action::Show {
                focus: Some(Some("session".into())),
            });
            return;
        }
        if self.live.is_some() {
            return;
        }
        if self.task.is_some() {
            return self.notice("info", "Freefall is still working on a task. Stop it first, or wait.");
        }
        if self.state.brain != "ready" || self.state.needs_setup {
            return self.notice("error", "Freefall is not ready yet.");
        }
        let Some(owner) = self.owner.clone() else {
            return self.notice(
                "error",
                "A live session needs the brain Freefall starts itself, and another Freefall brain is running \
                 (perhaps from freefall.cmd). Close it, then choose Retry.",
            );
        };
        let id = self.next_live;
        self.next_live += 1;
        let (tx, rx) = mpsc::channel();
        let voice = self.state.voice.then(|| Voice::new(tx.clone(), self.wake.clone()));
        self.live = Some(Live { id, inbox: tx, voice });
        self.out.push(Action::Hide);
        self.out.push(Action::OverlayShow);
        self.post_overlay(HostMsg::Session {
            status: "starting".into(),
            muted: self.muted,
            detail: None,
        });
        let wake = self.wake.clone();
        let confirms = self.confirms.clone();
        let log = self.app_log.clone();
        std::thread::spawn(move || run_live(id, owner, rx, confirms, wake, log));
    }

    fn end_session(&mut self) {
        if let Some(live) = &mut self.live {
            // The microphone closes first: nothing is heard after the end.
            if let Some(v) = &mut live.voice {
                v.stop();
            }
            let _ = live.inbox.send(SessionInput::End);
        }
        // Waiting confirmations end as a no.
        if let Ok(mut c) = self.confirms.lock() {
            c.clear();
        }
    }

    fn session_text(&mut self, text: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(live) = &self.live else { return };
        if live.inbox.send(SessionInput::Text(text.clone())).is_ok() {
            self.post_overlay(HostMsg::Heard { text, is_final: true });
        }
    }

    /// Mute: the microphone closes (what was being said is still sent);
    /// unmute opens it again.
    fn mute(&mut self, on: bool) {
        self.muted = on;
        if let Some(v) = self.live.as_mut().and_then(|l| l.voice.as_mut()) {
            if on {
                v.stop();
            } else {
                self.open_mic();
            }
        }
        let status = self.session_status();
        self.post_overlay(status);
    }

    /// Open the session's microphone, unless muted; says on the drop when
    /// there is none (the session is then typed).
    fn open_mic(&mut self) {
        if self.muted {
            return;
        }
        let Some(v) = self.live.as_mut().and_then(|l| l.voice.as_mut()) else {
            return;
        };
        if let Err(e) = v.listen() {
            note(&self.app_log, &format!("microphone: {e:?}"));
            self.post_overlay(HostMsg::Session {
                status: "listening".into(),
                muted: false,
                detail: Some(e.text()),
            });
        }
    }

    // ------------------------------------------------------------- speech
    fn speech_cmd(&self, action: &str) -> brain::PyCommand {
        let mut cmd = self.py.speech(action);
        cmd.env
            .push((brain::MODELS_ENV.into(), self.models_dir.to_string_lossy().into_owned()));
        cmd
    }

    fn check_speech(&mut self) {
        let cmd = self.speech_cmd("status");
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let out = proc::run(&cmd, None, Duration::from_secs(60));
            let status = out
                .map(|o| brain::speech_status(&o.stdout))
                .unwrap_or(SpeechStatus::Unsupported);
            wake.send(Event::Speech(status));
        });
    }

    fn on_speech_status(&mut self, status: SpeechStatus) {
        let offered = || bridge::Speech {
            ready: false,
            installing: false,
            progress: 0.0,
            size_mb: brain::SPEECH_SIZE_MB,
            name: brain::SPEECH_NAME.into(),
        };
        let (speech, voice) = match status {
            SpeechStatus::Ready => (
                Some(bridge::Speech {
                    ready: true,
                    progress: 1.0,
                    ..offered()
                }),
                true,
            ),
            SpeechStatus::Missing => (Some(offered()), false),
            // No speech on this PC (ARM64): nothing to offer, the session is typed.
            SpeechStatus::Unsupported => (None, false),
        };
        if self.installing.is_none() && (speech != self.state.speech || voice != self.state.voice) {
            self.state.speech = speech;
            self.state.voice = voice;
            self.send_state();
        }
    }

    /// Download the speech model, only when the user clicks (panel).
    fn install_speech(&mut self) {
        if self.state.speech.is_none() {
            return self.notice(
                "error",
                "Voice input is not available on this PC. You can type instead.",
            );
        }
        let Some(speech) = &mut self.state.speech else { return };
        if speech.ready || self.installing.is_some() {
            return;
        }
        speech.installing = true;
        speech.progress = 0.0;
        let cancel = Arc::new(AtomicBool::new(false));
        self.installing = Some(cancel.clone());
        self.send_state();
        let cmd = self.speech_cmd("install");
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let mut ended = false;
            let result = proc::stream(&cmd, &cancel, Duration::from_secs(90 * 60), |line| {
                if let Some(l) = brain::speech_line(line) {
                    ended |= !matches!(l, SpeechLine::Progress(_));
                    wake.send(Event::SpeechInstall(Some(l)));
                }
            });
            if !ended {
                wake.send(Event::SpeechInstall(match result {
                    Err(e) if e != "stopped" => Some(SpeechLine::Error(format!("The download stopped: {e}"))),
                    _ => None,
                }));
            }
        });
    }

    fn on_speech_install(&mut self, line: Option<SpeechLine>) {
        let Some(speech) = &mut self.state.speech else { return };
        let done = !matches!(line, Some(SpeechLine::Progress(_)));
        let mut notice = None;
        match line {
            Some(SpeechLine::Progress(p)) => {
                if (p - speech.progress).abs() < 0.01 {
                    return;
                }
                speech.progress = p;
            }
            Some(SpeechLine::Ready) => {
                speech.ready = true;
                speech.installing = false;
                speech.progress = 1.0;
                notice = Some(("info", "Voice input is ready.".to_string()));
            }
            Some(SpeechLine::Error(why)) => {
                speech.installing = false;
                speech.progress = 0.0;
                note(&self.app_log, &format!("speech download: {why}"));
                notice = Some(("error", why));
            }
            None => {
                speech.installing = false;
                speech.progress = 0.0;
                note(&self.app_log, "speech download: ended without an answer");
            }
        }
        let ready = speech.ready;
        if done {
            self.installing = None;
        }
        if let Some((level, text)) = notice {
            self.notice(level, text);
        }
        if ready && !self.state.voice {
            self.state.voice = true;
            // A session already open by typing starts listening now.
            if let Some(live) = &mut self.live
                && live.voice.is_none()
            {
                live.voice = Some(Voice::new(live.inbox.clone(), self.wake.clone()));
                self.open_mic();
            }
        }
        self.send_state();
    }

    /// Debug builds: the on-screen tests speak through a WAV file.
    #[cfg(debug_assertions)]
    pub fn test_wav(&mut self, path: &Path) {
        let result = match self.live.as_mut().and_then(|l| l.voice.as_mut()) {
            Some(v) => v.play_wav(path),
            None => Err("no live session with voice".into()),
        };
        if let Err(e) = result {
            note(&self.app_log, &format!("test wav: {e}"));
        }
    }

    fn answer(&mut self, id: &str, allow: bool) {
        if let Ok(mut c) = self.confirms.lock()
            && let Some(slot) = c.get_mut(id)
        {
            *slot = Some(allow);
        }
    }

    fn save_settings(&mut self) {
        if let Err(e) = self.settings.save(&self.settings_path) {
            self.notice("error", format!("Could not save your settings: {e}"));
        }
    }

    // ------------------------------------------------------------- keys
    fn refresh_keys(&mut self, then_brain: bool) {
        let py = self.py.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let out = proc::run(&py.module("freefall.winkeys", &["info"]), None, Duration::from_secs(90));
            let info = out.ok().and_then(|o| KeyInfo::parse(&o.stdout));
            wake.send(Event::Keys(info));
        });
        if then_brain {
            // The brain starts once the keys are known (Event::Keys).
            self.state.brain = "starting".into();
        }
    }

    fn key_action(&mut self, args: &[&str], stdin: Option<String>, done: &'static str) {
        let cmd = self.py.module("freefall.winkeys", args);
        let wake = self.wake.clone();
        let timeout = if args[0] == "sign-in" {
            Duration::from_secs(16 * 60)
        } else {
            Duration::from_secs(120)
        };
        std::thread::spawn(move || {
            let result = proc::run(&cmd, stdin.as_deref(), timeout).and_then(|o| brain::helper_outcome(&o.stdout));
            wake.send(Event::KeyDone { result, done });
        });
    }

    fn apply_keys(&mut self, info: Option<KeyInfo>) {
        let first = self.keys.is_none();
        match info {
            Some(info) => {
                self.state.providers = info.providers();
                self.state.claude_signed_in = info.claude_signed_in;
                self.state.needs_setup = !info.has_key && !self.settings.demo;
                self.keys = Some(info);
            }
            None => {
                // The key store did not answer: start anyway; tasks say why they fail.
                self.state.needs_setup = false;
                self.keys = Some(KeyInfo::default());
            }
        }
        if first || self.brain_idle() {
            if self.state.needs_setup {
                // The setup screen shows once the page sees a ready brain.
                self.state.brain = "ready".into();
                self.send_state();
            } else {
                self.start_brain();
            }
        } else {
            self.send_state();
        }
    }

    fn brain_idle(&self) -> bool {
        self.brain.lock().map(|b| b.is_none()).unwrap_or(true) && !self.ours && self.state.provider.is_empty()
    }

    // ------------------------------------------------------------- the brain
    fn restart_brain(&mut self) {
        self.stop_brain();
        self.start_brain();
    }

    fn stop_brain(&mut self) {
        self.generation += 1;
        if let Some(b) = self.brain.lock().ok().and_then(|mut b| b.take()) {
            b.stop();
        }
        self.ours = false;
        self.owner = None;
        self.state.provider.clear();
        self.end_session();
    }

    fn start_brain(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        self.state.brain = "starting".into();
        self.state.detail.clear();
        self.send_state();
        // Speech is always turned into text on this PC, never by a cloud
        // service. The model is named even before it is downloaded: the brain
        // loads it at the first utterance, so a download needs no restart
        // (and where it cannot run, as on ARM64, voice is simply off).
        let mut cmd = self.py.brain_with(self.settings.demo, Some(brain::SPEECH_MODEL));
        cmd.env
            .push((brain::MODELS_ENV.into(), self.models_dir.to_string_lossy().into_owned()));
        // A fresh owner token for the brain we may start: it then serves
        // this app only, and only this app may turn on Drive.
        let owner = match Owner::new() {
            Ok(o) => Arc::new(o),
            Err(e) => {
                self.state.brain = "error".into();
                self.state.detail = e;
                return self.send_state();
            }
        };
        cmd.env.push((owner::TOKEN_ENV.into(), owner.token().into()));
        self.starting_owner = Some(owner.clone());
        let log = self.log_path.clone();
        let slot = self.brain.clone();
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let report = |brain: &'static str, detail: String, provider: Option<String>| {
                wake.send(Event::Brain {
                    generation,
                    brain,
                    detail,
                    provider,
                })
            };
            if let Some(provider) = answering(None) {
                report("ready", "reused".into(), provider);
                return;
            }
            let started = match proc::Brain::start(&cmd, &log) {
                Ok(b) => b,
                Err(e) => return report("error", e, None),
            };
            if let Ok(mut s) = slot.lock()
                && let Some(old) = s.replace(started)
            {
                old.stop();
            }
            let begin = Instant::now();
            while begin.elapsed() < Duration::from_secs(90) {
                std::thread::sleep(Duration::from_millis(400));
                let exited = slot.lock().ok().and_then(|mut s| s.as_mut().and_then(|b| b.exited()));
                if let Some(code) = exited {
                    let tail = brain::log_tail(&std::fs::read_to_string(&log).unwrap_or_default(), 8);
                    return report("error", format!("The brain stopped (exit code {code}).\n{tail}"), None);
                }
                if let Some(provider) = answering(Some(&owner)) {
                    return report("ready", String::new(), provider);
                }
            }
            let tail = brain::log_tail(&std::fs::read_to_string(&log).unwrap_or_default(), 8);
            report(
                "error",
                format!("The brain did not answer within 90 seconds.\n{tail}"),
                None,
            )
        });
    }

    fn on_brain(&mut self, generation: u64, state: &str, detail: String, provider: Option<String>) {
        if generation != self.generation {
            return; // from a brain since stopped
        }
        self.state.brain = state.into();
        if state == "ready" {
            self.ours = detail != "reused";
            self.owner = if self.ours { self.starting_owner.take() } else { None };
            let provider = provider.unwrap_or_default();
            self.state.provider = bridge::provider_label(&provider);
            self.state.shares_with = bridge::shares_with(&provider);
            self.state.detail.clear();
        } else {
            self.state.detail = detail;
        }
        self.send_state();
    }

    // ------------------------------------------------------------- updates
    fn check_update(&mut self) {
        let cmd = self.py.module("freefall.winupdate", &["--check-json"]);
        let wake = self.wake.clone();
        std::thread::spawn(move || {
            let out = proc::run(&cmd, None, Duration::from_secs(30));
            wake.send(Event::Update(out.ok().and_then(|o| UpdateCheck::parse(&o.stdout))));
        });
    }

    fn apply_update(&mut self) {
        if self.task.is_some() {
            return self.notice("info", "Freefall updates when the task has finished.");
        }
        self.notice("info", "Downloading the update...");
        let cmd = self.py.module("freefall.winupdate", &["--hidden"]);
        let wake = self.wake.clone();
        std::thread::spawn(move || match proc::run(&cmd, None, Duration::from_secs(600)) {
            Ok(o) if o.code == brain::UPDATE_APPLYING => wake.send(Event::UpdateApplying),
            Ok(o) => wake.send(Event::UpdateFailed(
                o.stdout
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("No update was installed.")
                    .trim()
                    .into(),
            )),
            Err(e) => wake.send(Event::UpdateFailed(e)),
        });
    }

    // ------------------------------------------------------------- tasks
    fn run(&mut self, text: String, mode: String) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.task.is_some() || self.live.is_some() {
            return self.notice("info", "Freefall is still working. Stop it first, or wait.");
        }
        if self.state.brain != "ready" || self.state.needs_setup {
            return self.notice("error", "Freefall is not ready yet.");
        }
        let mode = match Mode::parse(&mode) {
            Some(Mode::DryRun) => Mode::DryRun,
            Some(Mode::Background) => Mode::Background,
            Some(Mode::Drive) => {
                return self.notice(
                    "error",
                    "Drive moves your pointer and types: it needs your consent first (start a live session).",
                );
            }
            _ => return self.notice("error", "Unknown mode."),
        };
        let private = match (mode, &self.target) {
            (Mode::Background, Some(t)) => Some(t.exe.clone()),
            (Mode::Background, None) => {
                return self.notice(
                    "error",
                    "Background works inside one app: click that app, then open Freefall again (Ctrl+Space).",
                );
            }
            _ => None,
        };
        let id = self.next_task;
        self.next_task += 1;
        let stop = Arc::new(AtomicBool::new(false));
        self.task = Some(Task { id, stop: stop.clone() });
        self.post(HostMsg::TaskStarted {
            id,
            text: text.clone(),
            mode: mode.as_str().into(),
        });
        let args = Args {
            brain: DEFAULT_BRAIN_URL.into(),
            text: Some(text),
            mode,
            private,
            fake: false,
            seconds: 15 * 60,
            yes: false,
        };
        let wake = self.wake.clone();
        let owner = self.owner.clone();
        std::thread::spawn(move || run_task(id, args, stop, owner, wake));
    }

    // ------------------------------------------------------------- events
    pub fn on_event(&mut self, e: Event) {
        if self.quitting {
            return;
        }
        match e {
            Event::Brain {
                generation,
                brain,
                detail,
                provider,
            } => self.on_brain(generation, brain, detail, provider),
            Event::Keys(info) => self.apply_keys(info),
            Event::KeyDone { result, done } => match result {
                Ok(()) => {
                    self.notice("info", done);
                    if done.starts_with("Key saved") || done.starts_with("Signed in") {
                        self.settings.demo = false;
                        self.save_settings();
                    }
                    // New keys: the brain loads them when it starts.
                    self.stop_brain();
                    self.refresh_keys(true);
                    self.send_state();
                }
                Err(e) => self.notice("error", e),
            },
            Event::Update(check) => {
                let new = check
                    .as_ref()
                    .and_then(|c| c.available())
                    .map(|v| Update { version: v.into() });
                if new != self.state.update {
                    self.state.update = new;
                    self.send_state();
                }
            }
            Event::UpdateApplying => self.quit(),
            Event::UpdateFailed(why) => self.notice("error", why),
            Event::Task(msgs) => {
                for m in msgs {
                    self.post(m);
                }
            }
            Event::TaskDone(id) => {
                if self.task.as_ref().is_some_and(|t| t.id == id) {
                    self.task = None;
                }
            }
            Event::Session(msgs) => {
                for mut m in msgs {
                    if let HostMsg::Session { muted, .. } = &mut m {
                        *muted = self.muted;
                    }
                    self.post_overlay(m);
                }
            }
            Event::SessionReady(id) => {
                if self.live.as_ref().is_some_and(|l| l.id == id) {
                    self.open_mic();
                }
            }
            Event::Hearing => {
                if self.live.as_ref().is_some_and(|l| l.voice.is_some()) {
                    self.post_overlay(HostMsg::Session {
                        status: "hearing".into(),
                        muted: self.muted,
                        detail: None,
                    });
                }
            }
            Event::Level(value) => {
                if self.live.is_some() {
                    self.post_overlay(HostMsg::Level { value });
                }
            }
            Event::Speech(status) => self.on_speech_status(status),
            Event::SpeechInstall(line) => self.on_speech_install(line),
            Event::Confirm { id, summary } => {
                self.out.push(Action::OverlayShow);
                self.post_overlay(HostMsg::ConfirmRequest { id, summary });
            }
            Event::ConfirmClosed(id) => self.post_overlay(HostMsg::ConfirmClosed { id }),
            Event::Latency { ms, spoken } => note(
                &self.app_log,
                &if spoken {
                    format!(
                        "latency: end of speech to first action {} ms (voice detection {} ms, then {ms} ms)",
                        ms + u64::from(crate::app::vad::END_SILENCE_MS),
                        crate::app::vad::END_SILENCE_MS
                    )
                } else {
                    format!("latency: request to first action {ms} ms")
                },
            ),
            Event::SessionFailed(why) => {
                self.notice("error", why);
                self.out.push(Action::Show { focus: Some(None) });
            }
            Event::SessionEnded(id) => {
                if self.live.as_ref().is_some_and(|l| l.id == id) {
                    if let Some(mut live) = self.live.take()
                        && let Some(v) = &mut live.voice
                    {
                        v.stop();
                    }
                    if let Ok(mut c) = self.confirms.lock() {
                        c.clear();
                    }
                    let off = self.session_status();
                    self.post_overlay(off);
                    self.out.push(Action::OverlayHide);
                }
            }
        }
    }

    pub fn quit(&mut self) {
        if self.quitting {
            return;
        }
        if let Some(t) = &self.task {
            t.stop.store(true, Ordering::SeqCst);
        }
        self.end_session();
        if let Some(cancel) = self.installing.take() {
            cancel.store(true, Ordering::SeqCst);
        }
        self.stop_brain();
        self.quitting = true;
        self.out.push(Action::Quit);
    }

    /// The window was shown by the user (tray, second launch, hotkey).
    pub fn shown(&mut self, reason: Option<String>) {
        self.out.push(Action::Show { focus: Some(reason) });
    }
}

/// A brain answers on the default address: its planner, or None. `owner`:
/// the token of the brain we started, which serves only sessions proving it.
fn answering(owner: Option<&Owner>) -> Option<Option<String>> {
    let a = Args {
        brain: DEFAULT_BRAIN_URL.into(),
        text: None,
        mode: Mode::DryRun,
        private: None,
        fake: true,
        seconds: 5,
        yes: false,
    };
    let mut provider = None;
    let backends = fakes::backends(None).0;
    let mut hooks = RunHooks::fake();
    hooks.owner_token = owner.map(|o| o.token().to_string());
    runner::run_with_events(
        crate::CLIENT_NAME,
        &a,
        backends,
        hooks,
        |_| {},
        |e| {
            if let RunEvent::Session { provider: p, .. } = e {
                provider = Some(p);
            }
        },
    )
    .ok()?;
    provider
}

/// One typed task on its own thread, with the real Windows backends (as the
/// command-line client's `real`). The app's Stop is Esc twice, fed to the
/// session through the same input monitor the keyboard hook feeds.
fn run_task(id: u64, args: Args, stop: Arc<AtomicBool>, owner: Option<Arc<Owner>>, wake: Wake) {
    let start = Instant::now();
    let ms = move || start.elapsed().as_millis() as u64;
    let mut steps = Steps::new(id);
    let result = (|| -> Result<(), String> {
        crate::win::init()?;
        let target = args.private.as_deref().map(crate::win::find_target).transpose()?;
        let backends = crate::win::backends(target, args.mode == Mode::Background)?;
        if stop.load(Ordering::SeqCst) {
            return Err("task stopped".into());
        }
        let monitor = crate::win::monitor::Monitor::start()?;
        let stop_asked = stop.clone();
        let hooks = RunHooks {
            target: target.unwrap_or(FAKE_TARGET),
            user_events: Box::new(move || {
                let mut events = monitor.drain();
                if stop_asked.swap(false, Ordering::SeqCst) {
                    events.extend(crate::hooks::esc_twice(crate::win::monitor::now()));
                }
                events
            }),
            // The app's own typed tasks: the user already picked the mode.
            consent: None,
            owner_token: owner.as_ref().map(|o| o.token().to_string()),
        };
        let wake = wake.clone();
        let steps = &mut steps;
        runner::run_with_events(
            crate::CLIENT_NAME,
            &args,
            backends,
            hooks,
            |_| {},
            |e| {
                let msgs = steps.on(&e, ms());
                if !msgs.is_empty() {
                    wake.send(Event::Task(msgs));
                }
            },
        )
    })();
    let end = steps.finish(&result, ms());
    wake.send(Event::Task(end));
    wake.send(Event::TaskDone(id));
}

/// Ask the user on the floating drop without blocking the session: the
/// question is shown, its answer polled, and it is closed once settled.
fn confirm_hook(wake: &Wake, confirms: &Confirms) -> ConfirmHook {
    let (ask_wake, asked) = (wake.clone(), confirms.clone());
    let answers = confirms.clone();
    let (shut_wake, shut) = (wake.clone(), confirms.clone());
    ConfirmHook {
        ask: Box::new(move |id: &str, summary: &str| {
            if let Ok(mut c) = asked.lock() {
                c.insert(id.to_string(), None);
            }
            ask_wake.send(Event::Confirm {
                id: id.into(),
                summary: summary.into(),
            });
        }),
        answer: Box::new(move |id: &str| answers.lock().ok().and_then(|c| c.get(id).copied().flatten())),
        closed: Box::new(move |id: &str| {
            if let Ok(mut c) = shut.lock() {
                c.remove(id);
            }
            shut_wake.send(Event::ConfirmClosed(id.into()));
        }),
    }
}

fn status(status: &str) -> HostMsg {
    HostMsg::Session {
        status: status.into(),
        muted: false,
        detail: None,
    }
}

/// Lines that act (not `say`, `wait`, `note`...): the first one's result is
/// the agent's first action, for the latency note.
fn acts(line: &str) -> bool {
    let verb = line.split_whitespace().next().unwrap_or_default();
    !matches!(verb, "say" | "wait" | "note" | "done" | "inspect" | "task" | "point")
}

/// The live session on its own thread: Drive on the whole screen, with the
/// user's recorded consent, the input monitor (takeover, Esc twice), the
/// floating drop's confirmations and the app launcher.
/// One line in app.log (local only: what the app measured and why a session
/// stopped; no screen content, no keys).
fn note(log: &Path, line: &str) {
    use std::io::Write;
    if let Some(dir) = log.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "{line}");
    }
}

fn run_live(id: u64, owner: Arc<Owner>, inbox: Receiver<SessionInput>, confirms: Confirms, wake: Wake, log: PathBuf) {
    #[cfg(debug_assertions)]
    let trace_log = log.clone();
    #[cfg(debug_assertions)]
    let started = Instant::now();
    let result = (|| -> Result<(), String> {
        crate::win::init()?;
        let backends = crate::win::backends(None, false)?;
        let monitor = crate::win::monitor::Monitor::start()?;
        // Whether the last request was spoken (an utterance) or typed.
        let spoken = Arc::new(AtomicBool::new(false));
        let spoke = spoken.clone();
        let opts = SessionOptions {
            brain: DEFAULT_BRAIN_URL.into(),
            mode: Mode::Drive,
            drive_consent: true,
            owner_token: Some(owner.token().to_string()),
        };
        let hooks = SessionHooks {
            user_events: Box::new(move || monitor.drain()),
            inbox: Box::new(move || match inbox.try_recv() {
                Ok(input) => {
                    match &input {
                        SessionInput::AudioEnd => spoke.store(true, Ordering::SeqCst),
                        SessionInput::Text(_) => spoke.store(false, Ordering::SeqCst),
                        _ => {}
                    }
                    Some(input)
                }
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => Some(SessionInput::End),
            }),
            confirm: confirm_hook(&wake, &confirms),
            launcher: Box::new(crate::gui::launch::open),
        };
        let mut submitted: Option<Instant> = None;
        let mut first_act: Option<String> = None;
        let mut heard_shown = false;
        // After a takeover the drop stays "paused" (you have control) until
        // the next request, even once the brain has stopped the task.
        let mut paused = false;
        // Time spent waiting for the user's answer to a confirmation is not
        // the agent's: it is left out of the latency.
        let mut waiting_since: Option<Instant> = None;
        let mut waited = Duration::ZERO;
        let wake = wake.clone();
        runner::run_session(crate::CLIENT_NAME, opts, backends, hooks, move |e| {
            // Debug builds: every session event, for the on-screen tests.
            #[cfg(debug_assertions)]
            note(
                &trace_log,
                &format!("session {:.2}s {e:?}", started.elapsed().as_secs_f64()),
            );
            let mut msgs = Vec::new();
            match e {
                RunEvent::Session { .. } => {
                    wake.send(Event::SessionReady(id));
                    msgs.push(status("listening"));
                }
                RunEvent::Submitted => {
                    submitted = Some(Instant::now());
                    first_act = None;
                    heard_shown = false;
                    paused = false;
                    waiting_since = None;
                    waited = Duration::ZERO;
                    msgs.push(status("thinking"));
                }
                RunEvent::Commands(cmds) => {
                    if first_act.is_none() {
                        first_act = cmds.iter().find(|(_, line)| acts(line)).map(|(c, _)| c.clone());
                    }
                    msgs.push(status("working"));
                }
                RunEvent::Result { cmd_id, .. } => {
                    if first_act.as_deref() == Some(cmd_id.as_str())
                        && let Some(t) = submitted.take()
                    {
                        if let Some(w) = waiting_since.take() {
                            waited += w.elapsed();
                        }
                        wake.send(Event::Latency {
                            ms: t.elapsed().saturating_sub(waited).as_millis() as u64,
                            spoken: spoken.load(Ordering::SeqCst),
                        });
                    }
                }
                RunEvent::Label(label) => {
                    // The drop says "working" as soon as the brain does, not
                    // only once the first batch has run.
                    if label == "Working" {
                        msgs.push(status("working"));
                    }
                    if label == "Waiting for you" {
                        waiting_since.get_or_insert_with(Instant::now);
                    } else if let Some(w) = waiting_since.take() {
                        waited += w.elapsed();
                    }
                }
                RunEvent::Say(text) => msgs.push(HostMsg::Say { id: None, text }),
                // What the brain heard: the task it started from an utterance
                // (a typed request is shown when it is sent).
                RunEvent::Task { state, title }
                    if state == "active" && !heard_shown && spoken.load(Ordering::SeqCst) && !title.is_empty() =>
                {
                    heard_shown = true;
                    msgs.push(HostMsg::Heard {
                        text: title,
                        is_final: true,
                    })
                }
                RunEvent::Task { state, .. } if matches!(state.as_str(), "done" | "stopped" | "failed") => {
                    if !paused {
                        msgs.push(status("listening"))
                    }
                }
                RunEvent::TakenOver => {
                    paused = true;
                    msgs.push(status("paused"))
                }
                // Speech that was not a request (a noise, "still transcribing"):
                // back to listening, with the brain's words unless nothing was said.
                RunEvent::BrainError { code, message } if code.starts_with("audio") => msgs.push(HostMsg::Session {
                    status: "listening".into(),
                    muted: false,
                    detail: (message != "No speech heard").then_some(message),
                }),
                RunEvent::BrainError { message, .. } => msgs.push(HostMsg::Session {
                    status: "error".into(),
                    muted: false,
                    detail: Some(message),
                }),
                _ => {}
            }
            if !msgs.is_empty() {
                wake.send(Event::Session(msgs));
            }
        })
    })();
    if let Err(e) = result {
        note(&log, &format!("live session stopped: {e}"));
        wake.send(Event::SessionFailed(format!("The live session stopped: {e}")));
    }
    wake.send(Event::SessionEnded(id));
}
