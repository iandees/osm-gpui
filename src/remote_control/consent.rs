//! Consent for Remote Control requests that reach beyond the map: any web page
//! can send a request to localhost, so a request that would read a local
//! file, fetch an arbitrary address or add data waits for the user's answer in
//! a dialog (see `ui::remote_consent_dialog`) unless the user allowed that
//! kind of request for good in Settings.
//!
//! This module is the state machine and has no GUI code. A listener thread
//! calls [`Broker::ask`] and blocks; the UI thread finds the open question
//! with [`Broker::current`] and answers it with [`Broker::answer`].
//!
//! - One question is open at a time. Requests that arrive meanwhile wait their
//!   turn, up to [`MAX_WAITING`] of them; further ones are refused at once.
//! - Questions are rate limited, so a hostile page cannot keep a dialog on
//!   the screen: at most [`MAX_PROMPTS`] per [`PROMPT_WINDOW`].
//! - A question that is not answered in time counts as a refusal.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A kind of request the user can allow without being asked each time. The
/// set mirrors the per-command permissions of JOSM's Remote Control settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Permission {
    /// `load_and_zoom`, `load_object`: download from the OSM server.
    LoadApi,
    ChangeViewport,
    /// Selecting objects (the `select` parameter).
    ChangeSelection,
    ImportUrl,
    OpenFile,
    LoadData,
    Imagery,
    /// `add_node`, `add_way`, `addtags` and change files: change the data.
    EditData,
    /// `join_live_session`: share the pointer, view and pending edits with
    /// a live session's server.
    JoinLiveSession,
}

impl Permission {
    pub const ALL: [Permission; 9] = [
        Permission::LoadApi,
        Permission::ChangeViewport,
        Permission::ChangeSelection,
        Permission::ImportUrl,
        Permission::OpenFile,
        Permission::LoadData,
        Permission::Imagery,
        Permission::EditData,
        Permission::JoinLiveSession,
    ];

    /// The name stored in the settings file.
    pub fn key(self) -> &'static str {
        match self {
            Permission::LoadApi => "load_api",
            Permission::ChangeViewport => "change_viewport",
            Permission::ChangeSelection => "change_selection",
            Permission::ImportUrl => "import_url",
            Permission::OpenFile => "open_file",
            Permission::LoadData => "load_data",
            Permission::Imagery => "imagery",
            Permission::EditData => "edit_data",
            Permission::JoinLiveSession => "join_live_session",
        }
    }
}

/// The permissions a fresh settings file allows, as stored: only the ones
/// that touch nothing but the view and a plain download from the OSM server.
pub fn default_allowed() -> Vec<String> {
    [
        Permission::LoadApi,
        Permission::ChangeViewport,
        Permission::ChangeSelection,
    ]
    .map(|p| p.key().to_string())
    .to_vec()
}

/// Whether `allowed` (the stored keys) lists `permission`.
pub fn is_allowed(allowed: &[String], permission: Permission) -> bool {
    allowed.iter().any(|k| k == permission.key())
}

/// Add `permission` to, or remove it from, the stored keys.
pub fn set_allowed(allowed: &mut Vec<String>, permission: Permission, on: bool) {
    allowed.retain(|k| k != permission.key());
    if on {
        allowed.push(permission.key().to_string());
    }
}

/// Which line of the dialog a detail is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailKind {
    Url,
    File,
    Data,
    Name,
    Position,
    Tags,
}

/// What a request asks for, as the dialog shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptInfo {
    /// The command name, e.g. `import`.
    pub command: String,
    /// What allowing it for good would allow; the kinds not already allowed.
    pub permissions: Vec<Permission>,
    /// The page that sent the request, from the `Origin` or `Referer` header.
    /// `None` when the request had neither (a program, not a web page).
    pub origin: Option<String>,
    pub details: Vec<(DetailKind, String)>,
}

/// How the user answered. `AllowAlways` is stored by the UI; the broker only
/// treats it as an allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    AllowOnce,
    AllowAlways,
    Deny,
}

/// Why a request was not allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Denied,
    /// Nobody answered in time.
    TimedOut,
    /// Too many requests are already waiting for an answer.
    Busy,
    /// Too many questions were asked recently.
    RateLimited,
}

impl Refusal {
    /// The HTTP status and message sent back.
    pub fn reply(self) -> (u16, &'static str) {
        match self {
            Refusal::Denied => (403, "The user denied this request\r\n"),
            Refusal::TimedOut => (
                403,
                "The request was not approved in time; nothing was done\r\n",
            ),
            Refusal::Busy => (
                429,
                "Another request is waiting for the user's approval; try again later\r\n",
            ),
            Refusal::RateLimited => (
                429,
                "Too many requests needed approval recently; try again later\r\n",
            ),
        }
    }
}

/// Most requests waiting for a turn besides the one being asked about.
pub const MAX_WAITING: usize = 3;
/// Most questions put to the user per [`PROMPT_WINDOW`].
pub const MAX_PROMPTS: usize = 8;
pub const PROMPT_WINDOW: Duration = Duration::from_secs(60);
/// How long a question stays open.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a request waits for the question before it.
pub const QUEUE_TIMEOUT: Duration = Duration::from_secs(60);

struct Active {
    id: u64,
    info: PromptInfo,
    answer: Option<Answer>,
}

struct State {
    next_id: u64,
    /// Tickets of the requests waiting for their turn, in arrival order.
    queue: VecDeque<u64>,
    active: Option<Active>,
    /// When the recent questions were put.
    asked: VecDeque<Instant>,
}

/// Hands questions from listener threads to the UI and the answers back.
pub struct Broker {
    state: Mutex<State>,
    changed: Condvar,
    notifier: OnceLock<Box<dyn Fn() + Send + Sync>>,
    window: Duration,
    max_prompts: usize,
}

impl Default for Broker {
    fn default() -> Self {
        Self::with_limits(PROMPT_WINDOW, MAX_PROMPTS)
    }
}

impl Broker {
    pub fn with_limits(window: Duration, max_prompts: usize) -> Self {
        Self {
            state: Mutex::new(State {
                next_id: 1,
                queue: VecDeque::new(),
                active: None,
                asked: VecDeque::new(),
            }),
            changed: Condvar::new(),
            notifier: OnceLock::new(),
            window,
            max_prompts,
        }
    }

    /// Call `f` (from a listener thread) whenever the open question changes,
    /// so the UI can look at [`current`](Self::current). Only the first
    /// call has an effect.
    pub fn set_notifier(&self, f: impl Fn() + Send + Sync + 'static) {
        let _ = self.notifier.set(Box::new(f));
    }

    fn notify_ui(&self) {
        if let Some(f) = self.notifier.get() {
            f();
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The open question, for the UI to show: its id and what it asks.
    pub fn current(&self) -> Option<(u64, PromptInfo)> {
        self.lock()
            .active
            .as_ref()
            .filter(|a| a.answer.is_none())
            .map(|a| (a.id, a.info.clone()))
    }

    /// Record the user's `answer` to question `id`. `false` when that
    /// question is no longer open (it timed out).
    pub fn answer(&self, id: u64, answer: Answer) -> bool {
        let mut st = self.lock();
        match st.active.as_mut() {
            Some(a) if a.id == id && a.answer.is_none() => {
                a.answer = Some(answer);
                drop(st);
                self.changed.notify_all();
                true
            }
            _ => false,
        }
    }

    /// Put `info` to the user and block until they answer, up to
    /// `answer_wait`, after waiting up to `queue_wait` for earlier questions.
    ///
    /// `already_allowed` is checked once it is this request's turn: an earlier
    /// "always allow" may have settled it, in which case no question is
    /// asked and the result is `Ok`.
    pub fn ask(
        &self,
        info: PromptInfo,
        already_allowed: &dyn Fn() -> bool,
        queue_wait: Duration,
        answer_wait: Duration,
    ) -> Result<(), Refusal> {
        let result = self.take_turn(info, already_allowed, queue_wait, answer_wait);
        // Whatever happened, whoever is next may go.
        self.changed.notify_all();
        result
    }

    fn take_turn(
        &self,
        info: PromptInfo,
        already_allowed: &dyn Fn() -> bool,
        queue_wait: Duration,
        answer_wait: Duration,
    ) -> Result<(), Refusal> {
        let mut st = self.lock();
        if st.queue.len() >= MAX_WAITING {
            return Err(Refusal::Busy);
        }
        let ticket = st.next_id;
        st.next_id += 1;
        st.queue.push_back(ticket);

        // Wait for this request's turn.
        let (mut st, wait) = self
            .changed
            .wait_timeout_while(st, queue_wait, |s| {
                !(s.queue.front() == Some(&ticket) && s.active.is_none())
            })
            .unwrap_or_else(|e| e.into_inner());
        if wait.timed_out() {
            st.queue.retain(|&t| t != ticket);
            return Err(Refusal::Busy);
        }
        st.queue.pop_front();

        if already_allowed() {
            return Ok(());
        }
        let now = Instant::now();
        while st
            .asked
            .front()
            .is_some_and(|&t| now.saturating_duration_since(t) >= self.window)
        {
            st.asked.pop_front();
        }
        if st.asked.len() >= self.max_prompts {
            return Err(Refusal::RateLimited);
        }
        st.asked.push_back(now);
        st.active = Some(Active {
            id: ticket,
            info,
            answer: None,
        });
        drop(st);
        self.notify_ui();

        // Wait for the answer.
        let (mut st, _) = self
            .changed
            .wait_timeout_while(self.lock(), answer_wait, |s| {
                s.active.as_ref().is_some_and(|a| a.answer.is_none())
            })
            .unwrap_or_else(|e| e.into_inner());
        let answer = st.active.take().and_then(|a| a.answer);
        drop(st);
        self.notify_ui();
        match answer {
            Some(Answer::Deny) => Err(Refusal::Denied),
            Some(_) => Ok(()),
            None => Err(Refusal::TimedOut),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn info(command: &str) -> PromptInfo {
        PromptInfo {
            command: command.to_string(),
            permissions: vec![Permission::ImportUrl],
            origin: Some("https://example.org".to_string()),
            details: vec![(DetailKind::Url, "https://example.org/a.osm".to_string())],
        }
    }

    const SHORT: Duration = Duration::from_millis(150);
    const LONG: Duration = Duration::from_secs(10);

    /// Wait until the broker has an open question.
    pub(crate) fn wait_current(broker: &Broker) -> (u64, PromptInfo) {
        for _ in 0..2000 {
            if let Some(c) = broker.current() {
                return c;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no question was opened");
    }

    fn ask_in_thread(
        broker: &Arc<Broker>,
        command: &'static str,
        answer_wait: Duration,
    ) -> std::thread::JoinHandle<Result<(), Refusal>> {
        let b = broker.clone();
        std::thread::spawn(move || b.ask(info(command), &|| false, LONG, answer_wait))
    }

    #[test]
    fn permissions_are_stored_by_key_and_only_the_safe_ones_are_default() {
        let mut stored = default_allowed();
        for safe in [
            Permission::LoadApi,
            Permission::ChangeViewport,
            Permission::ChangeSelection,
        ] {
            assert!(is_allowed(&stored, safe), "{safe:?}");
        }
        for risky in [
            Permission::ImportUrl,
            Permission::OpenFile,
            Permission::LoadData,
            Permission::Imagery,
            Permission::EditData,
            Permission::JoinLiveSession,
        ] {
            assert!(!is_allowed(&stored, risky), "{risky:?}");
        }
        set_allowed(&mut stored, Permission::ImportUrl, true);
        set_allowed(&mut stored, Permission::ImportUrl, true);
        assert_eq!(stored.iter().filter(|k| *k == "import_url").count(), 1);
        set_allowed(&mut stored, Permission::LoadApi, false);
        assert!(!is_allowed(&stored, Permission::LoadApi));
    }

    #[test]
    fn answers_are_reported_and_a_question_is_answered_once() {
        let broker = Arc::new(Broker::default());
        for (answer, expected) in [
            (Answer::AllowOnce, Ok(())),
            (Answer::AllowAlways, Ok(())),
            (Answer::Deny, Err(Refusal::Denied)),
        ] {
            let t = ask_in_thread(&broker, "import", LONG);
            let (id, shown) = wait_current(&broker);
            assert_eq!(shown.command, "import");
            assert!(broker.answer(id, answer));
            assert_eq!(t.join().unwrap(), expected);
            assert!(broker.current().is_none());
            // The question is gone: answering again is refused.
            assert!(!broker.answer(id, answer));
        }
        assert_eq!(Refusal::Denied.reply().0, 403);
    }

    #[test]
    fn an_unanswered_question_times_out_and_closes() {
        let broker = Arc::new(Broker::default());
        let t = ask_in_thread(&broker, "import", SHORT);
        let (id, _) = wait_current(&broker);
        assert_eq!(t.join().unwrap(), Err(Refusal::TimedOut));
        assert!(broker.current().is_none());
        // A late answer finds nothing to answer.
        assert!(!broker.answer(id, Answer::AllowOnce));
        assert_eq!(Refusal::TimedOut.reply().0, 403);
    }

    #[test]
    fn requests_take_turns_one_question_at_a_time() {
        let broker = Arc::new(Broker::default());
        let first = ask_in_thread(&broker, "import", LONG);
        let (id1, _) = wait_current(&broker);
        let second = ask_in_thread(&broker, "open_file", LONG);
        // The second request does not replace the first question.
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(broker.current().unwrap().0, id1);
        broker.answer(id1, Answer::AllowOnce);
        assert_eq!(first.join().unwrap(), Ok(()));
        let (id2, shown2) = wait_current(&broker);
        assert_ne!(id1, id2);
        assert_eq!(shown2.command, "open_file");
        broker.answer(id2, Answer::Deny);
        assert_eq!(second.join().unwrap(), Err(Refusal::Denied));
    }

    #[test]
    fn a_waiting_request_is_settled_by_an_earlier_always_allow() {
        let broker = Arc::new(Broker::default());
        let allowed = Arc::new(AtomicUsize::new(0));
        let first = ask_in_thread(&broker, "import", LONG);
        let (id1, _) = wait_current(&broker);
        let second = {
            let (b, allowed) = (broker.clone(), allowed.clone());
            std::thread::spawn(move || {
                b.ask(
                    info("import"),
                    &|| allowed.load(Ordering::SeqCst) == 1,
                    LONG,
                    LONG,
                )
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        // The UI stores the permission, then answers.
        allowed.store(1, Ordering::SeqCst);
        broker.answer(id1, Answer::AllowAlways);
        assert_eq!(first.join().unwrap(), Ok(()));
        assert_eq!(second.join().unwrap(), Ok(()));
        assert!(broker.current().is_none());
    }

    #[test]
    fn too_many_waiting_requests_are_refused_at_once() {
        let broker = Arc::new(Broker::default());
        let open = ask_in_thread(&broker, "import", LONG);
        let (id, _) = wait_current(&broker);
        let waiting: Vec<_> = (0..MAX_WAITING)
            .map(|_| ask_in_thread(&broker, "import", LONG))
            .collect();
        // Let them all join the queue.
        std::thread::sleep(Duration::from_millis(150));
        let extra = broker.ask(info("import"), &|| false, LONG, LONG);
        assert_eq!(extra, Err(Refusal::Busy));
        assert_eq!(Refusal::Busy.reply().0, 429);
        // A request that gives up waiting for its turn is refused too.
        let r = broker.ask(info("import"), &|| false, SHORT, LONG);
        assert_eq!(r, Err(Refusal::Busy));
        // Deny the open question and each waiting one, in the order queued.
        broker.answer(id, Answer::Deny);
        assert_eq!(open.join().unwrap(), Err(Refusal::Denied));
        for _ in 0..waiting.len() {
            let (id, _) = wait_current(&broker);
            broker.answer(id, Answer::Deny);
        }
        for t in waiting {
            assert_eq!(t.join().unwrap(), Err(Refusal::Denied));
        }
    }

    #[test]
    fn questions_are_rate_limited_and_the_limit_ages_out() {
        let broker = Arc::new(Broker::with_limits(Duration::from_millis(400), 2));
        for _ in 0..2 {
            let t = ask_in_thread(&broker, "import", LONG);
            let (id, _) = wait_current(&broker);
            broker.answer(id, Answer::Deny);
            assert_eq!(t.join().unwrap(), Err(Refusal::Denied));
        }
        let r = broker.ask(info("import"), &|| false, LONG, LONG);
        assert_eq!(r, Err(Refusal::RateLimited));
        assert!(broker.current().is_none());
        assert_eq!(Refusal::RateLimited.reply().0, 429);
        // A request the user already allowed needs no question, so it is not
        // limited either.
        assert_eq!(broker.ask(info("import"), &|| true, LONG, LONG), Ok(()));
        // Later the old questions no longer count.
        std::thread::sleep(Duration::from_millis(450));
        let t = ask_in_thread(&broker, "import", LONG);
        let (id, _) = wait_current(&broker);
        broker.answer(id, Answer::AllowOnce);
        assert_eq!(t.join().unwrap(), Ok(()));
    }

    #[test]
    fn the_notifier_hears_about_each_change() {
        let broker = Arc::new(Broker::default());
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        broker.set_notifier(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        let t = ask_in_thread(&broker, "import", LONG);
        let (id, _) = wait_current(&broker);
        assert_eq!(count.load(Ordering::SeqCst), 1);
        broker.answer(id, Answer::AllowOnce);
        t.join().unwrap().unwrap();
        // Opened, then closed.
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
}
