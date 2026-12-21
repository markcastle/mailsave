//! An in-memory mail account for the backup engine's tests.
//!
//! It implements the engine's two boundaries directly
//! ([`SourceConnector`] and [`MailboxReader`]), with no protocol in
//! between, so a test can say exactly what the "server" holds and make any
//! call fail in any way at any moment: a `hook` closure sees every call
//! before it is answered and may change the mailbox, fail the call, or
//! leave it hanging.
//!
//! It also keeps the list of every call made, which is how tests check
//! that a rerun fetched nothing and that only reading operations exist.
//!
//! [`FakeTime`] is the matching time source: `sleep` returns at once and
//! is recorded, so retry and throttling tests run instantly.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mailsave_core::archive::{Flags, FolderWireName, SpecialUse};
use mailsave_core::backup::{
    ConnectProblem, FailureClass, SecurityUsed, SourceConnection, SourceConnector, SourceSession, TimeSource,
};
use mailsave_core::clock::Timestamp;
use mailsave_core::connection::{CommandCount, CommandReport};
use mailsave_core::ids::{SourceEpoch, SourceUid};
use mailsave_core::imap::{
    AppendOutcome, AppendRefusal, AssignedUid, Capabilities, CreateOutcome, ExaminedFolder, FetchedMessage,
    FlagOutcome, FolderListing, FolderRole, FolderStatus, ImapError, MailboxReader, MailboxWriter, MessageMetadata,
    MessageProblem, NameEncoding, NamespaceKind, NewMessage, QuirkReport, RemoteFolder, RoleSource, ServerDate,
};

pub fn uid(n: u32) -> SourceUid {
    SourceUid::new(n).unwrap()
}

/// One message on the fake server.
#[derive(Debug, Clone)]
pub struct MemMessage {
    pub flags: Vec<String>,
    pub date: ServerDate,
    pub bytes: Vec<u8>,
    /// The size the server announces; `None` announces the true size.
    pub announced: Option<u64>,
}

impl MemMessage {
    pub fn new(bytes: &[u8], flags: &[&str]) -> Self {
        Self {
            flags: flags.iter().map(|flag| (*flag).to_owned()).collect(),
            date: ServerDate::Valid(Timestamp::from_unix_seconds(1_600_000_000).unwrap()),
            bytes: bytes.to_vec(),
            announced: None,
        }
    }
}

/// One folder on the fake server.
#[derive(Debug, Clone)]
pub struct MemFolder {
    pub name: Vec<u8>,
    pub selectable: bool,
    pub role: Option<SpecialUse>,
    pub uid_validity: Option<u32>,
    pub read_only_confirmed: bool,
    pub messages: BTreeMap<u32, MemMessage>,
    pub next_uid: u32,
}

impl MemFolder {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            selectable: true,
            role: None,
            uid_validity: Some(1000),
            read_only_confirmed: true,
            messages: BTreeMap::new(),
            next_uid: 1,
        }
    }

    /// Adds a message under the next UID and returns that UID.
    pub fn add(&mut self, message: MemMessage) -> u32 {
        let uid = self.next_uid;
        self.next_uid += 1;
        self.messages.insert(uid, message);
        uid
    }

    pub fn with(mut self, messages: Vec<MemMessage>) -> Self {
        for message in messages {
            self.add(message);
        }
        self
    }
}

/// The whole fake account.
#[derive(Debug, Clone, Default)]
pub struct Mailbox {
    pub folders: Vec<MemFolder>,
    /// When set, fetching a message body marks it `\Seen`, as a server
    /// that ignores `PEEK` does.
    pub ignores_peek: bool,
    /// When set, an `APPEND` is answered without `APPENDUID`.
    pub no_uidplus: bool,
    /// When set, the server stores every appended message with an extra
    /// header line in front, as a server that converts mail does: the
    /// bytes and the size change, the content does not.
    pub rewrites: bool,
    /// When set, the server drops keywords and keeps system flags only.
    pub drops_keywords: bool,
    /// The most bytes all messages together may take.
    pub quota_bytes: Option<u64>,
    /// When set, every flag change is refused, as on a folder the account
    /// may read but not write.
    pub refuses_flag_changes: bool,
}

impl Mailbox {
    pub fn folder(&mut self, name: &str) -> &mut MemFolder {
        self.folders
            .iter_mut()
            .find(|folder| folder.name == name.as_bytes())
            .unwrap_or_else(|| panic!("no folder {name}"))
    }
}

/// A call the engine made, as the hook sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    Connect,
    ListFolders,
    Examine(Vec<u8>),
    ListUids,
    Metadata(Vec<u32>),
    Body(u32),
    Keepalive,
    Logout,
    Status(Vec<u8>),
    Create(Vec<u8>),
    /// An append to a folder, with the hash of the bytes sent.
    Append(Vec<u8>, usize),
    /// A flag change: folder, UID, flags added, flags removed.
    SetFlags(Vec<u8>, u32, Vec<String>, Vec<String>),
}

impl Call {
    fn verb(&self) -> &'static str {
        match self {
            Call::Connect => "LOGIN",
            Call::ListFolders => "LIST",
            Call::Examine(_) => "EXAMINE",
            Call::ListUids | Call::Metadata(_) | Call::Body(_) => "UID FETCH",
            Call::Keepalive => "NOOP",
            Call::Logout => "LOGOUT",
            Call::Status(_) => "STATUS",
            Call::Create(_) => "CREATE",
            Call::Append(..) => "APPEND",
            Call::SetFlags(..) => "UID STORE",
        }
    }
}

/// What the hook wants done with a call.
pub enum Reply {
    /// Answer it normally.
    Proceed,
    /// Fail it with this error. A session-level error also kills the session.
    Fail(ImapError),
    /// Do what the call asks, then fail it with this error: the server
    /// acted, the answer never arrived.
    FailAfter(ImapError),
    /// Never answer: the call hangs until it is dropped.
    Hang,
    /// For [`Call::Connect`] only: refuse the connection.
    Refuse(ConnectProblem),
}

pub type Hook = Box<dyn FnMut(&Call, &mut Mailbox) -> Reply + Send>;

struct Shared {
    mailbox: Mailbox,
    hook: Hook,
    calls: Vec<Call>,
    max_message_bytes: u64,
    capabilities: Vec<String>,
}

/// The fake account as a connector. Clone it to keep a handle for
/// inspecting and changing the mailbox while the engine holds the other.
#[derive(Clone)]
pub struct MemorySource(Arc<Mutex<Shared>>);

impl MemorySource {
    pub fn new(mailbox: Mailbox) -> Self {
        Self(Arc::new(Mutex::new(Shared {
            mailbox,
            hook: Box::new(|_, _| Reply::Proceed),
            calls: Vec::new(),
            max_message_bytes: 64 * 1024 * 1024,
            capabilities: vec!["IMAP4REV1".to_owned()],
        })))
    }

    pub fn set_hook(&self, hook: impl FnMut(&Call, &mut Mailbox) -> Reply + Send + 'static) {
        self.0.lock().unwrap().hook = Box::new(hook);
    }

    pub fn clear_hook(&self) {
        self.set_hook(|_, _| Reply::Proceed);
    }

    pub fn set_max_message_bytes(&self, limit: u64) {
        self.0.lock().unwrap().max_message_bytes = limit;
    }

    pub fn set_capabilities(&self, names: &[&str]) {
        self.0.lock().unwrap().capabilities = names.iter().map(|name| (*name).to_owned()).collect();
    }

    /// Changes the mailbox.
    pub fn edit<R>(&self, change: impl FnOnce(&mut Mailbox) -> R) -> R {
        change(&mut self.0.lock().unwrap().mailbox)
    }

    /// Every call made so far.
    pub fn calls(&self) -> Vec<Call> {
        self.0.lock().unwrap().calls.clone()
    }

    pub fn clear_calls(&self) {
        self.0.lock().unwrap().calls.clear();
    }

    /// The UIDs whose bodies were fetched, in order.
    pub fn bodies_fetched(&self) -> Vec<u32> {
        self.calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Body(uid) => Some(uid),
                _ => None,
            })
            .collect()
    }

    pub fn connections(&self) -> usize {
        self.calls().iter().filter(|call| **call == Call::Connect).count()
    }

    fn ask(&self, call: Call) -> Reply {
        let mut shared = self.0.lock().unwrap();
        shared.calls.push(call.clone());
        let Shared { mailbox, hook, .. } = &mut *shared;
        hook(&call, mailbox)
    }
}

impl SourceConnector for MemorySource {
    type Session = MemorySession;

    async fn connect(&mut self) -> Result<SourceConnection<MemorySession>, ConnectProblem> {
        match self.ask(Call::Connect) {
            Reply::Refuse(problem) => return Err(problem),
            Reply::Fail(error) | Reply::FailAfter(error) => {
                return Err(ConnectProblem {
                    class: FailureClass::Network,
                    code: "connection_lost".into(),
                    message: error.to_string(),
                    remedy: "Try again.".into(),
                });
            }
            Reply::Hang => std::future::pending::<()>().await,
            Reply::Proceed => {}
        }
        let capabilities = Capabilities::from_names(self.0.lock().unwrap().capabilities.clone());
        Ok(SourceConnection {
            session: MemorySession {
                source: self.clone(),
                capabilities,
                open: None,
                dead: false,
                verbs: vec!["LOGIN"],
            },
            security: SecurityUsed {
                profile: "strict".into(),
                transport: "implicit_tls".into(),
                encrypted: true,
                tls_version: Some("TLS 1.3".into()),
                cipher_suite: Some("TLS_AES_128_GCM_SHA256".into()),
            },
        })
    }
}

/// One session on the fake account.
pub struct MemorySession {
    source: MemorySource,
    capabilities: Capabilities,
    open: Option<Vec<u8>>,
    dead: bool,
    verbs: Vec<&'static str>,
}

impl MemorySession {
    /// Runs the hook for a call, then `answer` on the mailbox.
    async fn call<R>(
        &mut self,
        call: Call,
        answer: impl FnOnce(&mut Mailbox, Option<&[u8]>, u64) -> Result<R, ImapError>,
    ) -> Result<R, ImapError> {
        if self.dead {
            return Err(ImapError::SessionUnusable);
        }
        self.verbs.push(call.verb());
        let mut after = None;
        match self.source.ask(call) {
            Reply::Proceed | Reply::Refuse(_) => {}
            Reply::Hang => std::future::pending::<()>().await,
            Reply::FailAfter(error) => after = Some(error),
            Reply::Fail(error) => {
                if error.scope() == mailsave_core::imap::FailureScope::Session {
                    self.dead = true;
                }
                return Err(error);
            }
        }
        let answered = {
            let mut shared = self.source.0.lock().unwrap();
            let limit = shared.max_message_bytes;
            answer(&mut shared.mailbox, self.open.as_deref(), limit)
        };
        match after {
            None => answered,
            Some(error) => {
                if error.scope() == mailsave_core::imap::FailureScope::Session {
                    self.dead = true;
                }
                Err(error)
            }
        }
    }
}

fn metadata_of(uid: u32, message: &MemMessage) -> MessageMetadata {
    MessageMetadata {
        uid: SourceUid::new(uid).unwrap(),
        flags: Flags::new(message.flags.iter().cloned()).unwrap(),
        server_date: message.date,
        announced_size: Some(message.announced.unwrap_or(message.bytes.len() as u64)),
        recovered: false,
    }
}

fn open_folder<'m>(mailbox: &'m mut Mailbox, open: Option<&[u8]>) -> Result<&'m mut MemFolder, ImapError> {
    let name = open.ok_or(ImapError::NoFolderExamined)?;
    mailbox
        .folders
        .iter_mut()
        .find(|folder| folder.name == name)
        .ok_or(ImapError::NoFolderExamined)
}

impl MailboxReader for MemorySession {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    async fn list_folders(&mut self) -> Result<FolderListing, ImapError> {
        self.call(Call::ListFolders, |mailbox, _, _| {
            Ok(FolderListing {
                folders: mailbox
                    .folders
                    .iter()
                    .map(|folder| RemoteFolder {
                        wire_name: FolderWireName::new(folder.name.clone()).unwrap(),
                        display_name: String::from_utf8_lossy(&folder.name).into_owned(),
                        name_encoding: NameEncoding::ModifiedUtf7,
                        delimiter: Some('/'),
                        attributes: if folder.selectable {
                            Flags::empty()
                        } else {
                            Flags::new(["\\Noselect"]).unwrap()
                        },
                        selectable: folder.selectable,
                        role: folder.role.map(|role| FolderRole {
                            role,
                            source: RoleSource::SpecialUse,
                        }),
                        namespace: NamespaceKind::Personal,
                    })
                    .collect(),
                namespaces: None,
            })
        })
        .await
    }

    async fn examine(&mut self, folder: &FolderWireName) -> Result<ExaminedFolder, ImapError> {
        let name = folder.as_bytes().to_vec();
        self.open = None;
        let examined = self
            .call(Call::Examine(name.clone()), |mailbox, _, _| {
                let found = mailbox
                    .folders
                    .iter()
                    .find(|candidate| candidate.name == name)
                    .ok_or_else(|| ImapError::FolderUnavailable {
                        folder: String::from_utf8_lossy(&name).into_owned(),
                        text: "no such folder".into(),
                    })?;
                Ok(ExaminedFolder {
                    exists: Some(found.messages.len() as u32),
                    uid_validity: found.uid_validity.map(SourceEpoch::new),
                    uid_next: Some(found.next_uid),
                    read_only: found.read_only_confirmed,
                })
            })
            .await?;
        self.open = Some(folder.as_bytes().to_vec());
        Ok(examined)
    }

    async fn folder_status(&mut self, folder: &FolderWireName) -> Result<FolderStatus, ImapError> {
        let name = folder.as_bytes().to_vec();
        self.call(Call::Status(name.clone()), |mailbox, _, _| {
            let found = mailbox.folders.iter().find(|candidate| candidate.name == name);
            Ok(FolderStatus {
                messages: found.map(|folder| folder.messages.len() as u32),
                uid_next: found.map(|folder| folder.next_uid),
                uid_validity: found.and_then(|folder| folder.uid_validity.map(SourceEpoch::new)),
            })
        })
        .await
    }

    async fn list_uids(&mut self) -> Result<Vec<SourceUid>, ImapError> {
        self.call(Call::ListUids, |mailbox, open, _| {
            Ok(open_folder(mailbox, open)?.messages.keys().map(|n| uid(*n)).collect())
        })
        .await
    }

    async fn fetch_metadata(&mut self, uids: &[SourceUid]) -> Result<Vec<MessageMetadata>, ImapError> {
        let wanted: Vec<u32> = uids.iter().map(|uid| uid.get()).collect();
        self.call(Call::Metadata(wanted.clone()), |mailbox, open, _| {
            let folder = open_folder(mailbox, open)?;
            Ok(wanted
                .iter()
                .filter_map(|n| folder.messages.get(n).map(|message| metadata_of(*n, message)))
                .collect())
        })
        .await
    }

    async fn fetch_message(&mut self, uid: SourceUid) -> Result<FetchedMessage, ImapError> {
        self.call(Call::Body(uid.get()), |mailbox, open, limit| {
            let ignores_peek = mailbox.ignores_peek;
            let folder = open_folder(mailbox, open)?;
            let message = folder
                .messages
                .get_mut(&uid.get())
                .ok_or(ImapError::MessageUnavailable {
                    uid,
                    problem: MessageProblem::NotReturned,
                })?;
            if message.bytes.len() as u64 > limit {
                return Err(ImapError::MessageTooLarge {
                    uid,
                    limit_bytes: limit,
                });
            }
            let fetched = FetchedMessage {
                metadata: metadata_of(uid.get(), message),
                bytes: message.bytes.clone(),
            };
            if ignores_peek && !message.flags.iter().any(|flag| flag == "\\Seen") {
                message.flags.push("\\Seen".to_owned());
            }
            Ok(fetched)
        })
        .await
    }

    async fn keepalive(&mut self) -> Result<(), ImapError> {
        self.call(Call::Keepalive, |_, _, _| Ok(())).await
    }

    fn take_quirks(&mut self) -> QuirkReport {
        QuirkReport::default()
    }
}

impl MailboxWriter for MemorySession {
    async fn create_folder(&mut self, folder: &FolderWireName) -> Result<CreateOutcome, ImapError> {
        let name = folder.as_bytes().to_vec();
        self.call(Call::Create(name.clone()), |mailbox, _, _| {
            if mailbox.folders.iter().any(|existing| existing.name == name) {
                return Ok(CreateOutcome::Refused {
                    text: "[ALREADYEXISTS] Mailbox already exists".into(),
                });
            }
            let mut created = MemFolder::new("");
            created.name = name;
            created.uid_validity = Some(2000 + mailbox.folders.len() as u32);
            mailbox.folders.push(created);
            Ok(CreateOutcome::Created)
        })
        .await
    }

    async fn append(&mut self, folder: &FolderWireName, message: &NewMessage<'_>) -> Result<AppendOutcome, ImapError> {
        let name = folder.as_bytes().to_vec();
        let bytes = message.bytes.to_vec();
        let flags: Vec<String> = message.flags.iter().map(str::to_owned).collect();
        let date = message.internal_date;
        self.call(Call::Append(name.clone(), bytes.len()), |mailbox, _, _| {
            let used: u64 = mailbox
                .folders
                .iter()
                .flat_map(|folder| folder.messages.values())
                .map(|message| message.bytes.len() as u64)
                .sum();
            if mailbox
                .quota_bytes
                .is_some_and(|quota| used + bytes.len() as u64 > quota)
            {
                return Ok(AppendOutcome::Refused {
                    reason: AppendRefusal::OverQuota,
                    text: "[OVERQUOTA] Quota exceeded".into(),
                });
            }
            let (no_uidplus, rewrites, drops_keywords) = (mailbox.no_uidplus, mailbox.rewrites, mailbox.drops_keywords);
            let Some(found) = mailbox.folders.iter_mut().find(|candidate| candidate.name == name) else {
                return Ok(AppendOutcome::Refused {
                    reason: AppendRefusal::FolderMissing,
                    text: "[TRYCREATE] Mailbox doesn't exist".into(),
                });
            };
            let stored = if rewrites {
                [b"X-Rewritten-By: server\r\n".as_slice(), &bytes].concat()
            } else {
                bytes
            };
            let uid = found.add(MemMessage {
                flags: flags
                    .into_iter()
                    .filter(|flag| !drops_keywords || flag.starts_with('\\'))
                    .collect(),
                date: date.map_or(ServerDate::Missing, ServerDate::Valid),
                bytes: stored,
                announced: None,
            });
            Ok(AppendOutcome::Stored {
                assigned: match (no_uidplus, found.uid_validity) {
                    (false, Some(validity)) => Some(AssignedUid {
                        epoch: SourceEpoch::new(validity),
                        uid: SourceUid::new(uid).unwrap(),
                    }),
                    _ => None,
                },
            })
        })
        .await
    }

    async fn set_flags(
        &mut self,
        folder: &FolderWireName,
        epoch: SourceEpoch,
        uid: SourceUid,
        add: &Flags,
        remove: &Flags,
    ) -> Result<FlagOutcome, ImapError> {
        assert!(
            !add.iter()
                .chain(remove.iter())
                .any(|flag| flag.eq_ignore_ascii_case("\\Deleted")),
            "a flag change must never name \\Deleted"
        );
        let add = add.iter().map(str::to_owned).collect();
        let remove = remove.iter().map(str::to_owned).collect();
        self.change_flags(folder.as_bytes().to_vec(), epoch, uid, add, remove)
            .await
    }
}

impl MemorySession {
    /// The flag change itself, after the hook.
    async fn change_flags(
        &mut self,
        name: Vec<u8>,
        epoch: SourceEpoch,
        uid: SourceUid,
        add: Vec<String>,
        remove: Vec<String>,
    ) -> Result<FlagOutcome, ImapError> {
        let call = Call::SetFlags(name.clone(), uid.get(), add.clone(), remove.clone());
        self.call(call, |mailbox, _, _| {
            let (refuses, drops_keywords) = (mailbox.refuses_flag_changes, mailbox.drops_keywords);
            let Some(folder) = mailbox.folders.iter_mut().find(|candidate| candidate.name == name) else {
                return Err(ImapError::FolderUnavailable {
                    folder: String::from_utf8_lossy(&name).into_owned(),
                    text: "no such folder".into(),
                });
            };
            if folder.uid_validity != Some(epoch.get()) {
                return Ok(FlagOutcome::FolderReplaced);
            }
            if refuses {
                return Ok(FlagOutcome::Refused {
                    text: "[NOPERM] Permission denied".into(),
                });
            }
            let Some(message) = folder.messages.get_mut(&uid.get()) else {
                return Ok(FlagOutcome::MessageGone);
            };
            for flag in add {
                let known = message.flags.iter().any(|have| have.eq_ignore_ascii_case(&flag));
                if !known && (!drops_keywords || flag.starts_with('\\')) {
                    message.flags.push(flag);
                }
            }
            message
                .flags
                .retain(|have| !remove.iter().any(|flag| flag.eq_ignore_ascii_case(have)));
            Ok(FlagOutcome::Set {
                now: Flags::new(message.flags.iter().cloned()).unwrap(),
            })
        })
        .await
    }
}

impl SourceSession for MemorySession {
    fn commands(&self) -> CommandReport {
        let mut sent: Vec<CommandCount> = Vec::new();
        for verb in &self.verbs {
            match sent.iter_mut().find(|entry| entry.command == *verb) {
                Some(entry) => entry.count += 1,
                None => sent.push(CommandCount {
                    command: (*verb).to_owned(),
                    count: 1,
                }),
            }
        }
        CommandReport {
            sent,
            read_only: true,
            violations: Vec::new(),
        }
    }

    async fn logout(&mut self) {
        if !self.dead {
            self.verbs.push("LOGOUT");
            let _ = self.source.ask(Call::Logout);
            self.dead = true;
        }
    }
}

/// Time that passes only when asked to: `sleep` returns at once, adds to
/// the elapsed time and is recorded.
#[derive(Clone, Default)]
pub struct FakeTime(Arc<Mutex<FakeTimeState>>);

#[derive(Default)]
struct FakeTimeState {
    elapsed: Duration,
    sleeps: Vec<Duration>,
    jitter: f64,
    on_sleep: Option<Box<dyn FnMut(Duration) + Send>>,
}

impl FakeTime {
    pub fn new() -> Self {
        let time = Self::default();
        // Full jitter, so waits are the nominal backoff: 1 s, 2 s, 4 s.
        time.0.lock().unwrap().jitter = 1.0;
        time
    }

    pub fn advance(&self, by: Duration) {
        self.0.lock().unwrap().elapsed += by;
    }

    /// Runs `callback` every time something sleeps.
    pub fn on_sleep(&self, callback: impl FnMut(Duration) + Send + 'static) {
        self.0.lock().unwrap().on_sleep = Some(Box::new(callback));
    }

    pub fn sleeps(&self) -> Vec<Duration> {
        self.0.lock().unwrap().sleeps.clone()
    }
}

impl TimeSource for FakeTime {
    fn elapsed(&self) -> Duration {
        self.0.lock().unwrap().elapsed
    }

    async fn sleep(&mut self, duration: Duration) {
        let callback = {
            let mut state = self.0.lock().unwrap();
            state.elapsed += duration;
            state.sleeps.push(duration);
            state.on_sleep.take()
        };
        if let Some(mut callback) = callback {
            callback(duration);
            self.0.lock().unwrap().on_sleep.get_or_insert(callback);
        }
        // Let other tasks of the test run, as a real wait would.
        tokio::task::yield_now().await;
    }

    fn jitter(&mut self) -> f64 {
        self.0.lock().unwrap().jitter
    }
}
