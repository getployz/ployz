//! This device's Cloud sign-in file, `cloud.json`, and the processes that read and write it
//! while a sign-in waits for the browser.
//!
//! `ployz login` without `--json` waits (`ployz::handlers::login::login`). Its
//! `start` reads the file with `replaceable` (`ployz_client::cloud::login::start`). It refreshes a SignedIn Cloud still honours, resumes a Pending that has not expired with one poll, and otherwise asks
//! Cloud for a new code and saves it as a Pending (`request_code`). `wait` then
//! polls until Cloud answers (`ployz_client::cloud::login::wait`). An approved code's token goes to `finish`, which saves a
//! SignedIn (`ployz_client::cloud::login::finish`). Denied or Expired goes to `forget`, whose `clear` removes the file,
//! whatever it holds (`ployz_client::cloud::login::forget`, `ployz_client::cloud::login::CredentialStore::clear`). `poll` reads invalid_grant as Expired (`ployz_client::cloud::login::poll`). Other
//! Cloud commands read the file through `ployz_client::cloud::login::signed_in`, which polls a Pending once and can
//! finish or forget it as well. `ployz logout` reads the file, signs a SignedIn out at Cloud and
//! clears it (`ployz_client::cloud::login::logout`).
//!
//! Each of these runs in its own `ployz` process, so one can step between any two of
//! another's file operations. No lock covers them, and no write compares the file with what
//! its process read. `save` writes a temp file and renames it over the file (`ployz_client::cloud::login::CredentialStore::save`), so a
//! reader sees the old file or the new one, never a partial one.
//!
//! Cloud answers the token poll from better-auth's device authorization plugin, which the
//! dashboard wires at `dashboard/src/modules/identity/auth.server.ts::cliSignInPlugins`. The first token request
//! for an approved code consumes its row. A later request finds no row and gets
//! invalid_grant, as `dashboard/src/modules/identity/auth.server.postgres.test.ts` pins.
//!
//! The finding: two `ployz login` processes wait on one code. The first to poll after the
//! browser approves gets the token and saves the SignedIn. The other's next poll gets
//! invalid_grant, reads it as Expired, and its `forget` removes the SignedIn the first just
//! saved.
//!
//! The fix variant takes a lock around each of its writes. Its `forget` removes the file
//! only while it holds the Pending of the code its process polled. Its `request_code` POSTs
//! without the lock, then under it saves only over the file as its process last knew it; if
//! the file changed, it throws the new code away and `start` reads the file again.

use std::fmt::Write as _;

use stateright::{Model, Property};

use crate::harness::{self, Variant, everywhere, took};

/// The most `ployz login` processes a model runs. The default model runs two.
const MAX_LOGINS: usize = 3;
/// The slot of the other Cloud command, whose `signed_in` reads the file.
const COMMAND: usize = MAX_LOGINS;
/// The slot of `ployz logout`.
const LOGOUT: usize = MAX_LOGINS + 1;
const PROCESSES: usize = MAX_LOGINS + 2;
/// Only `request_code` mints a code, and each login saves at most one.
const MAX_CODES: usize = MAX_LOGINS;

/// A device code Cloud minted, in the order it was minted. A SignedIn holds the token that
/// code was exchanged for, so the code names the token too.
#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct Code(u8);

impl Code {
    fn index(self) -> usize {
        usize::from(self.0)
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "c{}", self.0)
    }
}

impl std::fmt::Debug for Code {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self}")
    }
}

/// What `cloud.json` holds (`enum Stored`, `ployz_client::cloud::login::Stored`).
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum File {
    /// No file: `load` returns `Ok(None)` (`ployz_client::cloud::login::CredentialStore::load`).
    Absent,
    /// A file that is not a `Stored`: `load` returns `Corrupt` (`ployz_client::cloud::login::CredentialStore::load`), and `replaceable`
    /// reads it as none. Another release or an edit writes it, and the model
    /// starts from it. Under Broken, a save half-written reads this way too.
    Unreadable,
    /// `Stored::Pending` holding this device code.
    Pending(Code),
    /// `Stored::SignedIn` holding the token this code was exchanged for.
    SignedIn(Code),
}

impl std::fmt::Display for File {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => formatter.write_str("none"),
            Self::Unreadable => formatter.write_str("unreadable"),
            Self::Pending(code) => write!(formatter, "Pending({code})"),
            Self::SignedIn(code) => write!(formatter, "SignedIn({code})"),
        }
    }
}

/// Cloud's row for one device code, as better-auth's `redeemDeviceCode` reads it, and the
/// session its token opened.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Grant {
    /// Not minted yet.
    Unminted,
    /// Status pending: a poll gets authorization_pending.
    Waiting,
    /// The browser approved it: the next poll gets the token.
    Approved,
    /// The browser denied it: the next poll gets access_denied, which deletes the row.
    Denied,
    /// Past its expiry. The client's own clock says so first, and `poll` answers Expired
    /// without asking Cloud (`ployz_client::cloud::login::poll`).
    Lapsed,
    /// A poll got the token, which consumed the row; every later poll gets invalid_grant.
    /// `ended` says a logout signed the token's session out at Cloud.
    Spent { ended: bool },
    /// access_denied deleted the row; every later poll gets invalid_grant.
    Swept,
}

/// What `ployz_client::cloud::login::poll` returned, read from Cloud's answer.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Answer {
    /// authorization_pending (`ployz_client::cloud::login::poll`).
    Pending,
    /// The token (`ployz_client::cloud::login::poll`).
    Token,
    /// access_denied (`ployz_client::cloud::login::poll`).
    Denied,
    /// The code's expiry passed; `poll` answers Expired without asking (`ployz_client::cloud::login::poll`).
    Lapsed,
    /// invalid_grant for a code another poll spent; `poll` reads it as Expired (`ployz_client::cloud::login::poll`).
    Spent,
    /// invalid_grant for a code access_denied deleted; `poll` reads it as Expired (`ployz_client::cloud::login::poll`).
    Swept,
}

impl Answer {
    /// The error `forget` returns for it (`ployz_client::cloud::login::wait`, `ployz_client::cloud::login::poll_once`).
    fn outcome(self) -> Outcome {
        match self {
            Self::Denied => Outcome::Denied,
            Self::Lapsed | Self::Spent | Self::Swept => Outcome::Expired,
            Self::Pending | Self::Token => unreachable!("{self:?} forgets nothing"),
        }
    }
}

/// Where `forget` goes once it has cleared the file.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Then {
    /// The process returns the error.
    Return,
    /// `start`'s resume branch requests a new code (`ployz_client::cloud::login::start`).
    Request,
}

/// What a process returned.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Outcome {
    SignedIn,
    /// `LoginError::Expired`, "the sign-in code expired before it was approved".
    Expired,
    /// `LoginError::Denied`, "the sign-in was denied in the browser".
    Denied,
    /// `signed_in`'s `AwaitingApproval` (`ployz_client::cloud::login::signed_in`).
    AwaitingApproval,
    /// `signed_in`'s `SignedOut` (`ployz_client::cloud::login::signed_in`).
    SignedOut,
    /// `signed_in`'s `Corrupt` from `load` (`ployz_client::cloud::login::signed_in`).
    Unreadable,
    /// `logout` returned, after it read this.
    LoggedOut(File),
}

/// Where one process is: its next step.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Pc {
    /// Not started, or, under the fix, about to read the file again.
    Idle,
    /// `start` read a SignedIn whose session Cloud honours (`ployz_client::cloud::login::start`); its save is next.
    Refreshing(Code),
    /// `start` read a Pending that has not expired (`ployz_client::cloud::login::start`); `poll_once`'s poll is next.
    Resuming(Code),
    /// `request_code` is next (`ployz_client::cloud::login::start`, in the resume branch). `expect` is the file the
    /// fix's save must still find, and `None` when the save writes over anything, as the
    /// code's does.
    Requesting {
        expect: Option<File>,
    },
    /// `start` returned this code's Pending; the wait loop's poll is next (`ployz_client::cloud::login::wait`).
    Waiting(Code),
    /// `signed_in` loaded a Pending (`ployz_client::cloud::login::signed_in`); `poll_once`'s poll is next.
    Polling(Code),
    /// A poll returned the token; `finish`'s get-session and save are next (`ployz_client::cloud::login::finish`).
    Finishing(Code),
    /// A poll of `code` answered Denied or Expired; `forget` is next (`ployz_client::cloud::login::forget`).
    Forgetting {
        code: Code,
        answer: Answer,
        then: Then,
    },
    /// Under Broken, the fix's `forget` read its own Pending without the lock; its
    /// `remove_file` is next.
    Removing {
        code: Code,
        answer: Answer,
        then: Then,
    },
    /// Under Broken, the fix's `request_code` compared the file under the lock before its
    /// POST, found what `start` read, and released the lock; the POST and a save with no
    /// compare are next.
    Posting,
    /// Under Broken, a save wrote half of this, and the file reads unreadable until the rest
    /// is written.
    Torn(File),
    /// `logout` read this and, for a SignedIn, Cloud signed it out;
    /// `clear` is next.
    Clearing(File),
    Done(Outcome),
}

/// One process's next step, or the browser's.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Action {
    /// The process in this slot takes its next step.
    Step(usize),
    /// A signed-in member approves the code at `/device`.
    Approve(Code),
    /// A signed-in member denies the code at `/device`.
    Deny(Code),
    /// The code passes its expiry.
    Lapse(Code),
}

/// Which kind of process took a step.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Role {
    Login,
    Command,
}

/// Which poll answered.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Poller {
    /// `start`'s `poll_once` (`ployz_client::cloud::login::start`).
    Resume,
    /// The wait loop's (`ployz_client::cloud::login::wait`).
    Wait,
    /// `signed_in`'s `poll_once` (`ployz_client::cloud::login::signed_in`).
    Command,
}

/// What a forget found in the file.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Found {
    Absent,
    Unreadable,
    /// The Pending of the code its process polled.
    Own,
    /// The Pending of another code.
    Other,
    SignedIn,
}

impl Found {
    fn of(file: File, polled: Code) -> Self {
        match file {
            File::Absent => Self::Absent,
            File::Unreadable => Self::Unreadable,
            File::Pending(code) if code == polled => Self::Own,
            File::Pending(_) => Self::Other,
            File::SignedIn(_) => Self::SignedIn,
        }
    }
}

/// The branch the last step took.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Branch {
    /// `start` read this and goes on to `request_code` (`ployz_client::cloud::login::start`).
    StartRequests(File),
    /// `request_code` saved a new Pending.
    Requested,
    /// The fix's `request_code` found the file changed since `start` read it, and `start`
    /// reads it again.
    RequestRereads,
    /// A poll answered.
    Polled { by: Poller, answer: Answer },
    /// `finish` saved a SignedIn (`ployz_client::cloud::login::finish`).
    Finished(Role),
    /// `start` saved the refreshed SignedIn (`ployz_client::cloud::login::start`).
    Refreshed,
    /// `forget` ran: what it found, whether it removed the file, the answer that sent it
    /// there, and where its process goes next.
    Forgot {
        role: Role,
        found: Found,
        removed: bool,
        answer: Answer,
        then: Then,
    },
    /// `signed_in` read a SignedIn and returned it (`ployz_client::cloud::login::signed_in`).
    CommandReturnsStored,
    /// `signed_in` found no file (`ployz_client::cloud::login::signed_in`).
    CommandSignedOut,
    /// `signed_in`'s `load` returned Corrupt (`ployz_client::cloud::login::signed_in`).
    CommandUnreadable,
    /// `logout` read a SignedIn, and Cloud signed its session out.
    LogoutSignsOut,
    /// `logout`'s `clear` removed the file: what logout read, and what the file held when
    /// `clear` removed it.
    LogoutCleared { read: File, found: File },
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct State {
    file: File,
    grants: [Grant; MAX_CODES],
    pcs: [Pc; PROCESSES],
    /// Each code whose token a process returned signed in since the last logout step.
    kept: [bool; MAX_CODES],
    /// The last step read the file while another process's save was half-written.
    torn_read: bool,
    took: Option<Branch>,
}

impl State {
    fn grant(&self, code: Code) -> Grant {
        *self
            .grants
            .get(code.index())
            .expect("a code the model can mint")
    }

    fn set_grant(&mut self, code: Code, grant: Grant) {
        *self
            .grants
            .get_mut(code.index())
            .expect("a code the model can mint") = grant;
    }

    fn pc(&self, who: usize) -> Pc {
        *self.pcs.get(who).expect("a process slot")
    }

    fn set_pc(&mut self, who: usize, pc: Pc) {
        *self.pcs.get_mut(who).expect("a process slot") = pc;
    }

    /// Cloud honours the session this code's token opened.
    fn honoured(&self, code: Code) -> bool {
        self.grant(code) == Grant::Spent { ended: false }
    }

    fn minted(&self) -> impl Iterator<Item = Code> + '_ {
        self.grants
            .iter()
            .take_while(|grant| **grant != Grant::Unminted)
            .enumerate()
            .map(|(index, _)| Code(u8::try_from(index).expect("a small index")))
    }

    /// Since the last logout step, no process returned a sign-in Cloud still honours, or
    /// `cloud.json` holds a SignedIn.
    fn approved_kept(&self) -> bool {
        !self
            .minted()
            .any(|code| self.kept(code) && self.honoured(code))
            || matches!(self.file, File::SignedIn(_))
    }

    /// A process returned `code`'s token signed in since the last logout step.
    fn kept(&self, code: Code) -> bool {
        *self
            .kept
            .get(code.index())
            .expect("a code the model can mint")
    }

    /// The file a reader sees, noting a half-written save under it.
    fn read(&mut self) -> File {
        self.torn_read =
            self.file == File::Unreadable && self.pcs.iter().any(|pc| matches!(pc, Pc::Torn(_)));
        self.file
    }
}

/// A guard of the code as it is taken out, to show the check catches what it prevents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Broken {
    /// `save` writes the file in place, in two steps, instead of a temp file renamed over
    /// it (`ployz_client::cloud::login::CredentialStore::save`).
    save_tears: bool,
}

/// A part of the fix taken out, to show the check catches what it prevents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag removes one independent part of the fix"
)]
struct Fix {
    /// The fix's `forget` removes the file whatever it holds, as the code's does.
    forgets_any_file: bool,
    /// The fix's `forget` compares and removes in two steps, with no lock between them.
    forget_unlocked: bool,
    /// The fix's `request_code` compares before its POST, and saves after it with no compare.
    compares_before_post: bool,
    /// The fix's `request_code` saves over whatever the file holds, as the code's does.
    request_overwrites: bool,
}

/// One `sometimes`: a branch the code handles, read from the state that took it. A row is
/// reached only on the code as it is when it is a removal the fix takes away.
type Coverage = harness::Coverage<SignInStore>;

fn polled(state: &State, by: Poller, answer: Answer) -> bool {
    took(state.took, Branch::Polled { by, answer })
}

fn forgot(state: &State, role: Role, found: Found, removed: bool) -> bool {
    matches!(
        state.took,
        Some(Branch::Forgot { role: r, found: f, removed: d, .. })
            if r == role && f == found && d == removed
    )
}

fn logins_waiting_on(state: &State, code: Code) -> usize {
    (0..MAX_LOGINS)
        .filter(|who| state.pc(*who) == Pc::Waiting(code))
        .count()
}

/// Each branch the bounds reach, on the code as it is, on the fix, or on both.
/// `current_code_breaks_only_the_finding` and `the_fix_keeps_an_approved_sign_in` expect
/// every row their model reaches.
const COVERAGE: &[Coverage] = &[
    Coverage {
        name: "start finds no cloud.json and requests a code",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::StartRequests(File::Absent)),
    },
    Coverage {
        name: "start reads an unreadable cloud.json as none and requests a code",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::StartRequests(File::Unreadable)),
    },
    Coverage {
        name: "start skips an expired Pending and requests a code",
        on: everywhere,
        omit: None,
        reached: |_, state| matches!(state.took, Some(Branch::StartRequests(File::Pending(code))) if state.grant(code) == Grant::Lapsed),
    },
    Coverage {
        name: "start finds a SignedIn whose session Cloud ended and requests a code",
        on: everywhere,
        omit: None,
        reached: |_, state| matches!(state.took, Some(Branch::StartRequests(File::SignedIn(code))) if !state.honoured(code)),
    },
    Coverage {
        name: "request_code saves a new Pending",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Requested) && matches!(state.file, File::Pending(_))
        },
    },
    Coverage {
        name: "start refreshes a stored SignedIn and returns it",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Refreshed)
                && matches!(state.file, File::SignedIn(code) if state.honoured(code))
        },
    },
    Coverage {
        name: "start's refresh saves a SignedIn whose session a logout ended meanwhile",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Refreshed)
                && matches!(state.file, File::SignedIn(code) if !state.honoured(code))
        },
    },
    Coverage {
        name: "a second waiter resumes the code",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            polled(state, Poller::Resume, Answer::Pending)
                && state
                    .minted()
                    .any(|code| logins_waiting_on(state, code) >= 2)
        },
    },
    Coverage {
        name: "start's poll_once gets the token of a stored Pending",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Resume, Answer::Token),
    },
    Coverage {
        name: "start's poll_once gets access_denied",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Resume, Answer::Denied),
    },
    Coverage {
        name: "start's poll_once gets invalid_grant for a spent code",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Resume, Answer::Spent),
    },
    Coverage {
        name: "a waiter signs in",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Finished(Role::Login))
                && matches!(state.file, File::SignedIn(_))
        },
    },
    Coverage {
        name: "the wait loop gets access_denied",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Wait, Answer::Denied),
    },
    Coverage {
        name: "the wait loop finds its code expired",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Wait, Answer::Lapsed),
    },
    Coverage {
        name: "the wait loop gets invalid_grant for a spent code",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Wait, Answer::Spent),
    },
    Coverage {
        name: "the wait loop gets invalid_grant for a code access_denied deleted",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Wait, Answer::Swept),
    },
    Coverage {
        name: "signed_in answers SignedOut with no cloud.json",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::CommandSignedOut),
    },
    Coverage {
        name: "signed_in fails on an unreadable cloud.json",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::CommandUnreadable),
    },
    Coverage {
        name: "signed_in returns a stored SignedIn",
        on: everywhere,
        omit: None,
        reached: |_, state| took(state.took, Branch::CommandReturnsStored),
    },
    Coverage {
        name: "signed_in's poll_once answers AwaitingApproval",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            polled(state, Poller::Command, Answer::Pending)
                && state.pc(COMMAND) == Pc::Done(Outcome::AwaitingApproval)
        },
    },
    Coverage {
        name: "signed_in's poll_once gets the token and finish saves SignedIn",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Finished(Role::Command))
                && matches!(state.file, File::SignedIn(_))
        },
    },
    Coverage {
        name: "signed_in's poll_once gets invalid_grant for a spent code",
        on: everywhere,
        omit: None,
        reached: |_, state| polled(state, Poller::Command, Answer::Spent),
    },
    Coverage {
        name: "logout signs a SignedIn out at Cloud",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::LogoutSignsOut)
                && matches!(state.pc(LOGOUT), Pc::Clearing(File::SignedIn(code)) if !state.honoured(code))
        },
    },
    Coverage {
        name: "logout clears a Pending it did not send to Cloud",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::LogoutCleared {
                    read: File::Pending(_),
                    ..
                })
            ) && state.file == File::Absent
        },
    },
    Coverage {
        name: "logout clears an unreadable cloud.json",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::LogoutCleared {
                    read: File::Unreadable,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "logout finds no cloud.json",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::LogoutCleared {
                    read: File::Absent,
                    ..
                })
            )
        },
    },
    Coverage {
        name: "a logout's clear removes a SignedIn saved after its read",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            matches!(
                state.took,
                Some(Branch::LogoutCleared { read, found: found @ File::SignedIn(_) }) if read != found
            )
        },
    },
    Coverage {
        name: "a waiter signs in after a logout read its Pending and cleared cloud.json",
        on: everywhere,
        omit: None,
        reached: |_, state| {
            took(state.took, Branch::Finished(Role::Login))
                && matches!(
                    (state.file, state.pc(LOGOUT)),
                    (File::SignedIn(signed), Pc::Done(Outcome::LoggedOut(File::Pending(read))))
                        if signed == read
                )
        },
    },
    Coverage {
        name: "a forget removes a SignedIn",
        on: |model| model.fix.is_shipped(),
        omit: None,
        reached: |_, state| {
            forgot(state, Role::Login, Found::SignedIn, true)
                || forgot(state, Role::Command, Found::SignedIn, true)
        },
    },
    Coverage {
        name: "the fix's forget removes its own Pending",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            forgot(state, Role::Login, Found::Own, true) && state.file == File::Absent
        },
    },
    Coverage {
        name: "the fix's forget leaves a SignedIn",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            forgot(state, Role::Login, Found::SignedIn, false)
                && matches!(state.file, File::SignedIn(_))
        },
    },
    Coverage {
        name: "the fix's forget leaves another code's Pending",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            forgot(state, Role::Login, Found::Other, false)
                && matches!(state.file, File::Pending(_))
        },
    },
    Coverage {
        name: "the fix's forget finds no cloud.json",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| forgot(state, Role::Login, Found::Absent, false),
    },
    Coverage {
        name: "signed_in's forget leaves a SignedIn under the fix",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            forgot(state, Role::Command, Found::SignedIn, false)
                && matches!(state.file, File::SignedIn(_))
        },
    },
    Coverage {
        name: "the fix's request_code finds cloud.json changed and start reads it again",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| took(state.took, Branch::RequestRereads),
    },
    Coverage {
        name: "under the fix, a waiter whose poll got invalid_grant still fails Expired beside the SignedIn",
        on: |model| model.fix.is_proposed(),
        omit: None,
        reached: |_, state| {
            state.took
                == Some(Branch::Forgot {
                    role: Role::Login,
                    found: Found::SignedIn,
                    removed: false,
                    answer: Answer::Spent,
                    then: Then::Return,
                })
        },
    },
];

#[derive(Clone, Copy, Debug)]
struct SignInStore {
    /// How many `ployz login` processes run, at most `MAX_LOGINS`.
    logins: usize,
    /// The fix: a locked `forget` that removes only its own Pending, and a locked
    /// `request_code` save that writes only over the file `start` read.
    fix: Variant<Fix>,
    broken: Broken,
}

/// The fix's `forget` removes the file only while it holds the Pending of the code its
/// process polled.
fn forgets(file: File, polled: Code) -> bool {
    file == File::Pending(polled)
}

impl SignInStore {
    fn role(who: usize) -> Role {
        if who == COMMAND {
            Role::Command
        } else {
            Role::Login
        }
    }

    /// What `request_code`'s save must still find: the file `start` read under the fix, and
    /// nothing, so it writes over anything, as the code does.
    fn expect(&self, read: File) -> Option<File> {
        (self.fix.is_proposed() && !self.proposal().request_overwrites).then_some(read)
    }

    /// The fix's `forget` reads and compares the file before it removes it.
    fn compares(&self) -> bool {
        self.fix.is_proposed() && !self.proposal().forgets_any_file
    }

    /// The proposal's parts taken out, none on the shipped code.
    fn proposal(&self) -> Fix {
        self.fix.proposal().unwrap_or_default()
    }

    /// `request_code`: Cloud mints the next code.
    fn mint(state: &mut State) -> Code {
        let code = Code(u8::try_from(state.minted().count()).expect("a small count"));
        state.set_grant(code, Grant::Waiting);
        code
    }

    /// `ployz_client::cloud::login::poll` for `code`, and what the token request does to Cloud's row.
    fn poll(state: &mut State, code: Code) -> Answer {
        match state.grant(code) {
            Grant::Lapsed => Answer::Lapsed,
            Grant::Waiting => Answer::Pending,
            Grant::Approved => {
                state.set_grant(code, Grant::Spent { ended: false });
                Answer::Token
            }
            Grant::Denied => {
                state.set_grant(code, Grant::Swept);
                Answer::Denied
            }
            Grant::Spent { .. } => Answer::Spent,
            Grant::Swept => Answer::Swept,
            Grant::Unminted => unreachable!("{code} was polled before it was minted"),
        }
    }

    /// Where a save of `file` leaves its process: a Pending's login waits, and a
    /// SignedIn's process returns it.
    fn saved(state: &mut State, file: File) -> Pc {
        match file {
            File::Pending(code) => Pc::Waiting(code),
            File::SignedIn(code) => {
                *state
                    .kept
                    .get_mut(code.index())
                    .expect("a code the model can mint") = true;
                Pc::Done(Outcome::SignedIn)
            }
            File::Absent | File::Unreadable => unreachable!("save writes a Stored"),
        }
    }

    /// `ployz_client::cloud::login::CredentialStore::save`: a temp file renamed over `cloud.json`, or, under Broken, the first
    /// half of a write in place.
    fn save(&self, state: &mut State, file: File) -> Pc {
        if self.broken.save_tears {
            state.file = File::Unreadable;
            Pc::Torn(file)
        } else {
            state.file = file;
            Self::saved(state, file)
        }
    }

    /// `forget` after a poll of `code` answered: `clear` (`ployz_client::cloud::login::forget`, `ployz_client::cloud::login::CredentialStore::clear`), or the fix's
    /// locked compare and removal.
    /// The code's `clear` reads nothing, so only the fix's compare reads the file.
    fn forget(&self, state: &mut State, who: usize, code: Code, answer: Answer, then: Then) -> Pc {
        let found = Found::of(
            if self.compares() {
                state.read()
            } else {
                state.file
            },
            code,
        );
        let removes = !self.compares() || forgets(state.file, code);
        if removes && self.compares() && self.proposal().forget_unlocked {
            return Pc::Removing { code, answer, then };
        }
        if removes {
            state.file = File::Absent;
        }
        state.took = Some(Branch::Forgot {
            role: Self::role(who),
            found,
            removed: removes,
            answer,
            then,
        });
        self.after_forget(code, answer, then, removes)
    }

    /// Where a process goes once its `forget` ran. The resume branch's `request_code` must
    /// still find the file as this process last knew it: none after it removed its own
    /// Pending, and otherwise the Pending its `start` read, which the file no longer holds.
    fn after_forget(&self, code: Code, answer: Answer, then: Then, removed: bool) -> Pc {
        match then {
            Then::Return => Pc::Done(answer.outcome()),
            Then::Request => Pc::Requesting {
                expect: self.expect(if removed {
                    File::Absent
                } else {
                    File::Pending(code)
                }),
            },
        }
    }

    /// `request_code`'s POST and save. Under the fix the POST runs without the
    /// lock, and the save then compares the file with `expect` under it: on a match it
    /// saves, and otherwise it throws the new code away and `start` reads the file again.
    /// The POST changes only Cloud's new row, which no other process reads, so the model
    /// takes the POST, the compare and the save as one step, and leaves a thrown-away code
    /// unminted: no process ever knows it.
    fn request(&self, state: &mut State, expect: Option<File>) -> Pc {
        if let Some(expected) = expect
            && state.read() != expected
        {
            state.took = Some(Branch::RequestRereads);
            return Pc::Idle;
        }
        if expect.is_some() && self.proposal().compares_before_post {
            return Pc::Posting;
        }
        self.post_and_save(state)
    }

    /// `request_code`'s POST mints a code, and its save writes the Pending.
    fn post_and_save(&self, state: &mut State) -> Pc {
        let code = Self::mint(state);
        state.took = Some(Branch::Requested);
        self.save(state, File::Pending(code))
    }

    /// A poll by `poller` of `code`, and where its answer sends the process.
    fn polls(&self, state: &mut State, poller: Poller, code: Code) -> Pc {
        let answer = Self::poll(state, code);
        state.took = Some(Branch::Polled { by: poller, answer });
        let then = if poller == Poller::Resume {
            Then::Request
        } else {
            Then::Return
        };
        match answer {
            Answer::Pending => match poller {
                Poller::Resume => Pc::Waiting(code),
                Poller::Command => Pc::Done(Outcome::AwaitingApproval),
                Poller::Wait => unreachable!("a waiter polls only once Cloud would answer"),
            },
            Answer::Token => Pc::Finishing(code),
            Answer::Denied | Answer::Lapsed | Answer::Spent | Answer::Swept => {
                Pc::Forgetting { code, answer, then }
            }
        }
    }

    fn step(&self, state: &mut State, who: usize) {
        let next = match state.pc(who) {
            Pc::Idle if who == LOGOUT => {
                let read = state.read();
                if let File::SignedIn(code) = read {
                    state.set_grant(code, Grant::Spent { ended: true });
                    state.took = Some(Branch::LogoutSignsOut);
                }
                state.kept = [false; MAX_CODES];
                Pc::Clearing(read)
            }
            Pc::Idle if who == COMMAND => match state.read() {
                File::Absent => {
                    state.took = Some(Branch::CommandSignedOut);
                    Pc::Done(Outcome::SignedOut)
                }
                File::Unreadable => {
                    state.took = Some(Branch::CommandUnreadable);
                    Pc::Done(Outcome::Unreadable)
                }
                File::SignedIn(code) => {
                    state.took = Some(Branch::CommandReturnsStored);
                    Self::saved(state, File::SignedIn(code))
                }
                File::Pending(code) => Pc::Polling(code),
            },
            Pc::Idle => match state.read() {
                File::SignedIn(code) if state.honoured(code) => Pc::Refreshing(code),
                File::Pending(code) if state.grant(code) != Grant::Lapsed => Pc::Resuming(code),
                read @ (File::Absent | File::Unreadable | File::Pending(_) | File::SignedIn(_)) => {
                    state.took = Some(Branch::StartRequests(read));
                    Pc::Requesting {
                        expect: self.expect(read),
                    }
                }
            },
            Pc::Refreshing(code) => {
                state.took = Some(Branch::Refreshed);
                self.save(state, File::SignedIn(code))
            }
            Pc::Finishing(code) => {
                state.took = Some(Branch::Finished(Self::role(who)));
                self.save(state, File::SignedIn(code))
            }
            Pc::Requesting { expect } => self.request(state, expect),
            Pc::Resuming(code) => self.polls(state, Poller::Resume, code),
            Pc::Waiting(code) => self.polls(state, Poller::Wait, code),
            Pc::Polling(code) => self.polls(state, Poller::Command, code),
            Pc::Forgetting { code, answer, then } => self.forget(state, who, code, answer, then),
            Pc::Removing { code, answer, then } => {
                let found = Found::of(state.file, code);
                state.file = File::Absent;
                state.took = Some(Branch::Forgot {
                    role: Self::role(who),
                    found,
                    removed: true,
                    answer,
                    then,
                });
                self.after_forget(code, answer, then, true)
            }
            Pc::Posting => self.post_and_save(state),
            Pc::Torn(file) => {
                state.file = file;
                Self::saved(state, file)
            }
            Pc::Clearing(read) => {
                state.took = Some(Branch::LogoutCleared {
                    read,
                    found: state.file,
                });
                state.file = File::Absent;
                state.kept = [false; MAX_CODES];
                Pc::Done(Outcome::LoggedOut(read))
            }
            Pc::Done(_) => unreachable!("a returned process takes no step"),
        };
        state.set_pc(who, next);
    }

    /// Whether the process in slot `who` runs in this model and has a step to take.
    fn offers(&self, state: &State, who: usize) -> bool {
        match state.pc(who) {
            Pc::Idle => who < self.logins || who == COMMAND || who == LOGOUT,
            // A poll that gets authorization_pending changes nothing, so the wait loop
            // polls only once Cloud would answer otherwise.
            Pc::Waiting(code) => state.grant(code) != Grant::Waiting,
            Pc::Done(_) => false,
            Pc::Refreshing(_)
            | Pc::Resuming(_)
            | Pc::Requesting { .. }
            | Pc::Polling(_)
            | Pc::Finishing(_)
            | Pc::Forgetting { .. }
            | Pc::Removing { .. }
            | Pc::Posting
            | Pc::Torn(_)
            | Pc::Clearing(_) => true,
        }
    }
}

impl Model for SignInStore {
    type State = State;
    type Action = Action;

    /// An unreadable `cloud.json`, and none, with every process yet to start. Stateright
    /// explores the last start state first, so a story that either can start shows none.
    fn init_states(&self) -> Vec<State> {
        let start = State {
            file: File::Absent,
            grants: [Grant::Unminted; MAX_CODES],
            pcs: [Pc::Idle; PROCESSES],
            kept: [false; MAX_CODES],
            torn_read: false,
            took: None,
        };
        vec![
            State {
                file: File::Unreadable,
                ..start
            },
            start,
        ]
    }

    /// Each process's next step in slot order, then the browser's, code by code. The order
    /// decides only which of the shortest paths a story shows.
    fn actions(&self, state: &State, actions: &mut Vec<Action>) {
        actions.extend(
            (0..PROCESSES)
                .filter(|who| self.offers(state, *who))
                .map(Action::Step),
        );
        for code in state.minted() {
            match state.grant(code) {
                Grant::Waiting => actions.extend([
                    Action::Approve(code),
                    Action::Deny(code),
                    Action::Lapse(code),
                ]),
                Grant::Approved | Grant::Denied => actions.push(Action::Lapse(code)),
                Grant::Unminted | Grant::Lapsed | Grant::Spent { .. } | Grant::Swept => {}
            }
        }
    }

    fn next_state(&self, last: &State, action: Action) -> Option<State> {
        let mut state = *last;
        state.took = None;
        state.torn_read = false;
        match action {
            Action::Step(who) => self.step(&mut state, who),
            Action::Approve(code) => state.set_grant(code, Grant::Approved),
            Action::Deny(code) => state.set_grant(code, Grant::Denied),
            Action::Lapse(code) => state.set_grant(code, Grant::Lapsed),
        }
        Some(state)
    }

    fn properties(&self) -> Vec<Property<Self>> {
        let mut properties = vec![
            Property::always(APPROVED_SIGN_IN_KEPT, |_, state: &State| {
                state.approved_kept()
            }),
            Property::always(NO_TORN_READ, |_, state: &State| !state.torn_read),
        ];
        properties.extend(harness::sometimes(COVERAGE, self));
        properties
    }
}

const APPROVED_SIGN_IN_KEPT: &str = "once a process returned a sign-in Cloud still honours, cloud.json holds a SignedIn until a logout steps";
const NO_TORN_READ: &str = "no process reads cloud.json while another's save is half-written";

/// The name a story gives the process in slot `who`.
fn name(who: usize) -> &'static str {
    match who {
        0 => "Login A",
        1 => "Login B",
        2 => "Login C",
        COMMAND => "Command",
        LOGOUT => "Logout",
        _ => unreachable!("slot {who} holds no process"),
    }
}

/// `path` in the code's words: each step, then the file, Cloud's codes and each process.
fn story(model: &SignInStore, path: &[(State, Option<Action>)]) -> String {
    let mut story = String::new();
    // Stateright pairs each state with the action taken from it; the row lists the action
    // that led to the state instead, so the last row shows the broken state.
    let mut led_by: Option<(State, Action)> = None;
    for (n, (state, action)) in path.iter().enumerate() {
        let what = led_by.map_or_else(
            || {
                if state.pcs.iter().all(|pc| *pc == Pc::Idle) {
                    format!(
                        "start: cloud.json is {}; no process has started",
                        state.file
                    )
                } else {
                    format!("from the state above: cloud.json is {}", state.file)
                }
            },
            |(before, action)| reads_as(model, &before, action, state),
        );
        // A row that skips a guard is reached by a flag or by a direct edit to the model;
        // it names Broken only when a flag is set.
        let what = if model.broken == Broken::default() && model.proposal() == Fix::default() {
            what.replace(" (under Broken)", "")
        } else {
            what
        };
        led_by = action.map(|action| (*state, action));
        let codes: Vec<String> = state
            .minted()
            .map(|code| format!("{code} {:?}", state.grant(code)))
            .collect();
        let processes: Vec<String> = (0..PROCESSES)
            .filter(|who| *who < model.logins || *who >= MAX_LOGINS)
            .map(|who| format!("{}: {:?}", name(who), state.pc(who)))
            .collect();
        let _ = writeln!(
            story,
            "{n:2}. {what}\n    cloud.json: {} | Cloud: {} | {}",
            state.file,
            if codes.is_empty() {
                "no code".to_owned()
            } else {
                codes.join(", ")
            },
            processes.join(" | "),
        );
    }
    story
}

/// What a poll's answer did, in the code's words.
fn answered(answer: Answer, code: Code) -> String {
    match answer {
        Answer::Pending => {
            format!(
                "Cloud answers authorization_pending for {code} (`ployz_client::cloud::login::poll`)"
            )
        }
        Answer::Token => format!(
            "Cloud grants {code}'s token and consumes the code; finish's get-session and save are next (`ployz_client::cloud::login::poll`, `ployz_client::cloud::login::finish`)"
        ),
        Answer::Denied => format!(
            "Cloud answers access_denied for {code} and deletes it (`ployz_client::cloud::login::poll`)"
        ),
        Answer::Lapsed => {
            format!(
                "{code} has expired, so poll answers Expired without asking Cloud (`ployz_client::cloud::login::poll`)"
            )
        }
        Answer::Spent => format!(
            "Cloud answers invalid_grant, because {code} is spent, and poll reads it as Expired (`ployz_client::cloud::login::poll`)"
        ),
        Answer::Swept => format!(
            "Cloud answers invalid_grant, because access_denied deleted {code}, and poll reads it as Expired (`ployz_client::cloud::login::poll`)"
        ),
    }
}

/// What a save wrote at `cite`, and what its process does next.
fn saves(who: usize, before: &State, after: &State, file: File, cite: &str) -> String {
    if matches!(after.pc(who), Pc::Torn(_)) {
        format!(
            "save starts writing {file} in place, and cloud.json reads unreadable until it ends (under Broken) ({cite})"
        )
    } else {
        format!(
            "save writes {file} over {} ({cite}){}",
            before.file,
            saved_then(who, file)
        )
    }
}

/// What a process does once its save of `file` is written.
fn saved_then(who: usize, file: File) -> &'static str {
    match file {
        File::Pending(_) => {
            "; ployz login prints \"Open <url> and confirm the code <code>.\" and waits (`ployz::handlers::login::login`, `ployz::handlers::login::announce`)"
        }
        File::SignedIn(_) if who == COMMAND => {
            "; signed_in returns it, and the command acts with it (`ployz_client::cloud::login::signed_in`)"
        }
        File::SignedIn(_) => {
            "; ployz login prints \"Signed in to <cloud> as <email> in Organization <slug>.\" (`ployz::handlers::login::login`)"
        }
        File::Absent | File::Unreadable => "",
    }
}

/// `action` from `before` under `model`, read with `after` for the branch it took.
#[expect(
    clippy::too_many_lines,
    reason = "one arm per statement of the code the model copies"
)]
fn reads_as(model: &SignInStore, before: &State, action: Action, after: &State) -> String {
    let who = match action {
        Action::Approve(code) => {
            return format!(
                "Browser: a signed-in member approves {code} at /device (`dashboard/src/modules/identity/auth.server.ts::cliSignInPlugins`)"
            );
        }
        Action::Deny(code) => {
            return format!("Browser: a signed-in member denies {code} at /device");
        }
        Action::Lapse(code) => {
            return format!(
                "Clock: {code} passes its expiry, better-auth's default 30 minutes, which `dashboard/src/modules/identity/auth.server.ts::cliSignInPlugins` keeps"
            );
        }
        Action::Step(who) => who,
    };
    let torn = if after.torn_read {
        " while another process's save is half-written (under Broken)"
    } else {
        ""
    };
    let what = match (before.pc(who), after.pc(who)) {
        (Pc::Idle, Pc::Clearing(read)) => match read {
            File::SignedIn(code) => format!(
                "logout: replaceable reads SignedIn({code}), and POST /api/cli/logout signs its session out at Cloud; clear is next"
            ),
            File::Pending(code) => format!(
                "logout: replaceable reads Pending({code}), which it does not send to Cloud; clear is next"
            ),
            File::Absent | File::Unreadable => format!(
                "logout: replaceable reads {read} as none{torn}; clear is next"
            ),
        },
        (Pc::Idle, Pc::Done(Outcome::SignedOut)) => {
            "signed_in: load finds no cloud.json and returns SignedOut, \"Not signed in to Cloud.\" (`ployz_client::cloud::login::signed_in`)".to_owned()
        }
        (Pc::Idle, Pc::Done(Outcome::Unreadable)) => format!(
            "signed_in: load returns Corrupt{torn}, \"The sign-in stored at ... is unreadable.\" (`ployz_client::cloud::login::CredentialStore::load`, `ployz_client::cloud::login::signed_in`)"
        ),
        (Pc::Idle, Pc::Done(Outcome::SignedIn)) => format!(
            "signed_in: load reads {} and returns it (`ployz_client::cloud::login::signed_in`)",
            before.file
        ),
        (Pc::Idle, Pc::Polling(code)) => format!(
            "signed_in: load reads Pending({code}) (`ployz_client::cloud::login::signed_in`); poll_once's poll is next"
        ),
        (Pc::Idle, Pc::Refreshing(code)) => format!(
            "start: replaceable reads SignedIn({code}) (`ployz_client::cloud::login::start`), and get-session honours its token; the save is next"
        ),
        (Pc::Idle, Pc::Resuming(code)) => format!(
            "start: replaceable reads Pending({code}) (`ployz_client::cloud::login::start`), for this Cloud and not expired, so poll_once is next"
        ),
        (Pc::Idle, Pc::Requesting { .. }) => format!(
            "start: replaceable reads {}; request_code is next (`ployz_client::cloud::login::start`)",
            match before.file {
                File::Absent => "no cloud.json (`ployz_client::cloud::login::CredentialStore::load`, `ployz_client::cloud::login::start`)".to_owned(),
                File::Unreadable =>
                    format!("an unreadable cloud.json as none{torn} (`ployz_client::cloud::login::CredentialStore::replaceable`, `ployz_client::cloud::login::start`)"),
                File::Pending(code) =>
                    format!("Pending({code}), which has expired, so start skips it (`ployz_client::cloud::login::start`)"),
                File::SignedIn(code) => format!(
                    "SignedIn({code}), and get-session answers 401 for its ended session, so start falls through (`ployz_client::cloud::login::start`, `ployz_client::cloud::login::session`)"
                ),
            }
        ),
        (Pc::Refreshing(code), _) => format!(
            "start: {}",
            saves(who, before, after, File::SignedIn(code), ":484-485")
        ),
        (Pc::Finishing(code), _) => format!(
            "finish: get-session honours {code}'s token, and {}",
            saves(who, before, after, File::SignedIn(code), ":693-702")
        ),
        (Pc::Requesting { expect }, next) => match (after.took, next, expect) {
            (Some(Branch::RequestRereads), _, Some(expected)) => format!(
                "request_code: POST /api/auth/device/code mints a code; under the lock its save finds {} where {expected} was expected, so the fix throws the code away (no process knows it, so the model leaves it unminted) and start reads cloud.json again",
                before.file
            ),
            (_, Pc::Posting, _) => format!(
                "request_code: under the lock, its compare finds cloud.json still {}, as expected, and it releases the lock for the POST (under Broken)",
                before.file
            ),
            (_, _, guard) => format!(
                "request_code: POST /api/auth/device/code mints a code, and {}",
                saves(
                    who,
                    before,
                    after,
                    File::Pending(after.minted().last().expect("request_code minted a code")),
                    if guard.is_some() {
                        ":612-631; under the lock the fix's save found the file it expected"
                    } else {
                        ":612-631"
                    }
                ),
            ),
        },
        (Pc::Resuming(code), next) => format!(
            "start: poll_once's poll: {}{}",
            answered(polled_answer(after), code),
            match next {
                Pc::Waiting(_) =>
                    "; start returns the Pending as resumed (`ployz_client::cloud::login::start`), and ployz login prints the code and waits (`ployz::handlers::login::login`)",
                Pc::Forgetting { .. } =>
                    "; forget is next (`ployz_client::cloud::login::poll_once`), then request_code (`ployz_client::cloud::login::start`)",
                Pc::Idle
                | Pc::Refreshing(_)
                | Pc::Resuming(_)
                | Pc::Requesting { .. }
                | Pc::Polling(_)
                | Pc::Finishing(_)
                | Pc::Removing { .. }
                | Pc::Posting
                | Pc::Torn(_)
                | Pc::Clearing(_)
                | Pc::Done(_) => "",
            }
        ),
        (Pc::Waiting(code), _) => format!(
            "wait: after its sleep, poll: {}{}",
            answered(polled_answer(after), code),
            if matches!(after.pc(who), Pc::Forgetting { .. }) {
                "; forget is next (`ployz_client::cloud::login::wait`)"
            } else {
                ""
            }
        ),
        (Pc::Polling(code), Pc::Done(Outcome::AwaitingApproval)) => format!(
            "signed_in: poll_once's poll: {}; signed_in returns AwaitingApproval, \"sign-in is waiting for approval at <url>\" (`ployz_client::cloud::login::signed_in`)",
            answered(Answer::Pending, code)
        ),
        (Pc::Polling(code), _) => format!(
            "signed_in: poll_once's poll: {}{}",
            answered(polled_answer(after), code),
            if matches!(after.pc(who), Pc::Forgetting { .. }) {
                "; forget is next (`ployz_client::cloud::login::poll_once`)"
            } else {
                ""
            }
        ),
        (Pc::Forgetting { code, answer, then }, next) => {
            let (removed, read) = match after.took {
                Some(Branch::Forgot { removed, .. }) => (removed, false),
                _ => (false, matches!(next, Pc::Removing { .. })),
            };
            let did = if read {
                format!(
                    "forget reads {} and finds its own Pending without the lock (under Broken); remove_file is next",
                    before.file
                )
            } else if !model.compares() {
                format!(
                    "forget: clear removes cloud.json, which held {}{} (`ployz_client::cloud::login::forget`, `ployz_client::cloud::login::CredentialStore::clear`)",
                    before.file,
                    if model.fix.is_proposed() { " (under Broken)" } else { "" }
                )
            } else if removed {
                format!(
                    "forget removes its own Pending({code}) under the lock (the fix)"
                )
            } else {
                format!(
                    "forget finds {}, not Pending({code}), and leaves it (the fix)",
                    before.file
                )
            };
            if read {
                did
            } else {
                format!("{did}; {}", forget_then(who, answer, then))
            }
        }
        (Pc::Removing { answer, then, .. }, _) => format!(
            "forget: remove_file removes cloud.json, which now holds {} (under Broken); {}",
            before.file,
            forget_then(who, answer, then)
        ),
        (Pc::Posting, _) => format!(
            "request_code: POST /api/auth/device/code mints a code, and {}",
            saves(
                who,
                before,
                after,
                File::Pending(after.minted().last().expect("request_code minted a code")),
                "no compare since the lock was released, under Broken"
            )
        ),
        (Pc::Torn(file), _) => format!(
            "save finishes writing {file} (under Broken){}",
            saved_then(who, file)
        ),
        (Pc::Clearing(read), _) => format!(
            "logout: clear removes cloud.json, which holds {}; logout prints \"{}\"",
            before.file,
            if matches!(read, File::Absent | File::Unreadable) {
                "Not signed in."
            } else {
                "Signed out of <cloud>."
            }
        ),
        (
            Pc::Idle | Pc::Done(_),
            Pc::Idle
            | Pc::Refreshing(_)
            | Pc::Resuming(_)
            | Pc::Requesting { .. }
            | Pc::Polling(_)
            | Pc::Finishing(_)
            | Pc::Forgetting { .. }
            | Pc::Removing { .. }
            | Pc::Posting
            | Pc::Torn(_)
            | Pc::Clearing(_)
            | Pc::Waiting(_)
            | Pc::Done(_),
        ) => unreachable!("{:?} cannot lead to {:?}", before.pc(who), after.pc(who)),
    };
    format!("{}: {what}", name(who))
}

/// The answer a poll step got.
fn polled_answer(after: &State) -> Answer {
    match after.took {
        Some(Branch::Polled { answer, .. }) => answer,
        other => unreachable!("a poll step took {other:?}"),
    }
}

/// What a process does once its `forget` is done.
fn forget_then(who: usize, answer: Answer, then: Then) -> String {
    match (then, answer.outcome()) {
        (Then::Request, _) => {
            "start's resume branch goes on to request_code (`ployz_client::cloud::login::start`)".to_owned()
        }
        (Then::Return, Outcome::Expired) if who == COMMAND => {
            "signed_in returns Expired, \"the sign-in code expired before it was approved\" (`ployz_client::cloud::login::forget`)".to_owned()
        }
        (Then::Return, Outcome::Expired) => {
            "ployz login fails, \"the sign-in code expired before it was approved\", next: ployz login (`ployz_client::cloud::login::forget`, `ployz::handlers::login::login`, `ployz_client::failure::Failure::from`)".to_owned()
        }
        (Then::Return, outcome) => format!("it returns {outcome:?} (`ployz_client::cloud::login::forget`)"),
    }
}

#[cfg(test)]
mod tests {
    use stateright::Checker;

    use super::*;
    use crate::harness::{self, Narrated, breaks, breaks_where, check, follow_from, last};

    type Path = harness::Path<SignInStore>;

    impl Narrated for SignInStore {
        fn story(&self, path: &[(State, Option<Action>)]) -> String {
            story(self, path)
        }
    }

    /// Steps `actions` from the start with no `cloud.json`.
    fn follow(model: SignInStore, actions: &[Action]) -> Path {
        let start = model
            .init_states()
            .into_iter()
            .find(|start| start.file == File::Absent)
            .expect("a start with no cloud.json");
        follow_from(model, start, actions)
    }

    const A: usize = 0;
    const B: usize = 1;

    /// The code as it is, with two `ployz login` processes.
    fn as_is() -> SignInStore {
        SignInStore {
            logins: 2,
            fix: Variant::Shipped,
            broken: Broken::default(),
        }
    }

    /// The fix: a locked `forget` of its own Pending, and a locked `request_code` save over
    /// the file `start` read.
    fn proposed() -> SignInStore {
        proposed_without(Fix::default())
    }

    fn as_is_without(broken: Broken) -> SignInStore {
        SignInStore { broken, ..as_is() }
    }

    fn proposed_without(fix: Fix) -> SignInStore {
        SignInStore {
            fix: Variant::Proposed(fix),
            ..as_is()
        }
    }

    /// Each step `who` took, as the process's place before and after it.
    fn moves(path: &Path, who: usize) -> Vec<(Pc, Pc)> {
        path.windows(2)
            .filter_map(|pair| match pair {
                [(before, Some(Action::Step(stepped))), (after, _)] if *stepped == who => {
                    Some((before.pc(who), after.pc(who)))
                }
                _ => None,
            })
            .collect()
    }

    /// `who` took a step from a place that satisfies `from` to one that satisfies `to`.
    fn moved(path: &Path, who: usize, from: fn(Pc) -> bool, to: fn(Pc) -> bool) -> bool {
        moves(path, who)
            .into_iter()
            .any(|(before, after)| from(before) && to(after))
    }

    /// The branch the last step took.
    fn last_took(path: &Path) -> Option<Branch> {
        last(path).took
    }

    /// The finding's schedule: A requests c0 and waits, B resumes c0 and waits, the browser
    /// approves, A's poll gets the token and A saves, and B's poll gets invalid_grant and B
    /// forgets.
    const THE_FINDING: [Action; 9] = [
        Action::Step(A),
        Action::Step(A),
        Action::Step(B),
        Action::Step(B),
        Action::Approve(Code(0)),
        Action::Step(A),
        Action::Step(A),
        Action::Step(B),
        Action::Step(B),
    ];

    /// The resume branch's schedule: A requests c0 and waits, B's `start` reads Pending(c0),
    /// the browser approves, A's poll gets the token and A saves, B's one poll gets
    /// invalid_grant, B forgets, and B's `request_code` runs.
    const THE_LATE_RESUME: [Action; 9] = [
        Action::Step(A),
        Action::Step(A),
        Action::Step(B),
        Action::Approve(Code(0)),
        Action::Step(A),
        Action::Step(A),
        Action::Step(B),
        Action::Step(B),
        Action::Step(B),
    ];

    /// The finding. Login A's `start` finds no file, and `request_code` saves Pending(c0).
    /// Login B's `start` reads it, its poll gets authorization_pending, and it waits too
    /// (`ployz_client::cloud::login::start`). The browser approves; A's poll gets the token, and `finish` saves
    /// SignedIn(c0). B's next poll gets invalid_grant for the spent code, which `poll` reads
    /// as Expired (`ployz_client::cloud::login::poll`), and B's `forget` removes the file (`ployz_client::cloud::login::wait`, `ployz_client::cloud::login::forget`). A printed
    /// "Signed in", B printed "the sign-in code expired before it was approved", and
    /// `cloud.json` is gone.
    ///
    /// The checker keeps one path to each state, the first in BFS order. A shorter path ends
    /// in the same state: B requests c0, and A's `start` resumes it after the approval and
    /// gets the token with its one poll. So the test replays this schedule with `follow`,
    /// and then asks the checker for its first path to the same broken state.
    #[test]
    fn current_code_lets_a_losing_waiter_forget_an_approved_sign_in() {
        let c0 = Code(0);
        let path = follow(as_is(), &THE_FINDING);
        assert!(moved(
            &path,
            A,
            |pc| matches!(pc, Pc::Requesting { .. }),
            |pc| pc == Pc::Waiting(Code(0))
        ));
        assert!(moved(
            &path,
            B,
            |pc| pc == Pc::Resuming(Code(0)),
            |pc| pc == Pc::Waiting(Code(0))
        ));
        assert!(moved(
            &path,
            A,
            |pc| pc == Pc::Waiting(Code(0)),
            |pc| pc == Pc::Finishing(Code(0))
        ));
        assert!(moved(
            &path,
            B,
            |pc| pc == Pc::Waiting(Code(0)),
            |pc| matches!(
                pc,
                Pc::Forgetting {
                    answer: Answer::Spent,
                    then: Then::Return,
                    ..
                }
            )
        ));
        let broken = last(&path);
        assert_eq!(broken.file, File::Absent);
        assert_eq!(broken.pc(A), Pc::Done(Outcome::SignedIn));
        assert_eq!(broken.pc(B), Pc::Done(Outcome::Expired));
        assert!(broken.kept(c0));
        assert!(broken.honoured(c0), "Cloud still honours A's session");
        assert!(!broken.approved_kept());
        let found = breaks_where(as_is(), APPROVED_SIGN_IN_KEPT, move |path| {
            last(path) == broken
        });
        assert_eq!(last(&found), broken);
    }

    /// The same broken state by another route: B's `start` read the file before A saved,
    /// and B's `request_code` saves its new Pending over A's SignedIn. B's POST to
    /// /api/auth/device/code has to outlast A's approval, poll and save.
    #[test]
    fn a_slow_code_request_overwrites_an_approved_sign_in() {
        let path = breaks_where(as_is(), APPROVED_SIGN_IN_KEPT, |path| {
            let [.., (before, Some(Action::Step(B))), (after, None)] = path.as_slice() else {
                return false;
            };
            matches!(before.pc(B), Pc::Requesting { .. })
                && before.approved_kept()
                && matches!(before.file, File::SignedIn(_))
                && matches!(after.file, File::Pending(_))
        });
        let broken = last(&path);
        assert_eq!(broken.file, File::Pending(Code(1)));
        assert_eq!(broken.pc(A), Pc::Done(Outcome::SignedIn));
        assert_eq!(broken.pc(B), Pc::Waiting(Code(1)));
        assert!(moved(
            &path,
            B,
            |pc| pc == Pc::Idle,
            |pc| matches!(pc, Pc::Requesting { .. })
        ));
    }

    /// `start`'s resume branch (`ployz_client::cloud::login::start`). B reads Pending(c0) before A saves, and its one
    /// poll lands after A's poll spent c0. B's `forget` removes A's SignedIn (`ployz_client::cloud::login::poll_once`), and its
    /// `request_code` then saves a new Pending, so `cloud.json` ends holding B's code
    /// and B waits on it.
    #[test]
    fn a_late_resume_replaces_an_approved_sign_in() {
        let path = breaks_where(as_is(), APPROVED_SIGN_IN_KEPT, |path| {
            let [.., (before, Some(Action::Step(B))), (_, None)] = path.as_slice() else {
                return false;
            };
            matches!(
                before.pc(B),
                Pc::Forgetting {
                    answer: Answer::Spent,
                    then: Then::Request,
                    ..
                }
            ) && before.approved_kept()
                && matches!(before.file, File::SignedIn(_))
        });
        let broken = last(&path);
        assert_eq!(broken.file, File::Absent);
        assert_eq!(broken.pc(A), Pc::Done(Outcome::SignedIn));
        assert!(matches!(broken.pc(B), Pc::Requesting { .. }));
        let model = as_is();
        let then = model
            .next_state(&broken, Action::Step(B))
            .expect("B requests a code");
        println!(
            "[a_late_resume_replaces_an_approved_sign_in] then:\n{}",
            story(&model, &[(broken, Some(Action::Step(B))), (then, None)])
        );
        assert_eq!(then.file, File::Pending(Code(1)));
        assert_eq!(then.pc(B), Pc::Waiting(Code(1)));
        assert!(!then.approved_kept());
    }

    /// Another Cloud command's `signed_in` loads Pending(c0) before a login saves, and its
    /// one poll gets invalid_grant afterwards. Its `forget` removes the SignedIn (`ployz_client::cloud::login::signed_in`,
    /// `ployz_client::cloud::login::poll_once`).
    #[test]
    fn a_cloud_command_forgets_an_approved_sign_in() {
        let path = breaks_where(as_is(), APPROVED_SIGN_IN_KEPT, |path| {
            last_took(path)
                == Some(Branch::Forgot {
                    role: Role::Command,
                    found: Found::SignedIn,
                    removed: true,
                    answer: Answer::Spent,
                    then: Then::Return,
                })
        });
        let broken = last(&path);
        assert_eq!(broken.pc(COMMAND), Pc::Done(Outcome::Expired));
        assert_eq!(broken.file, File::Absent);
    }

    /// A Cloud command's `signed_in` loads Pending(c0) and its one poll gets the token, so
    /// its `finish` saves SignedIn(c0) (`ployz_client::cloud::login::signed_in`, `ployz_client::cloud::login::poll_once`, `ployz_client::cloud::login::finish`). Login A's next poll then gets
    /// invalid_grant for the code the command spent, and A's `forget` removes the command's
    /// sign-in (`ployz_client::cloud::login::wait`, `ployz_client::cloud::login::forget`). A prints "the sign-in code expired before it was approved".
    #[test]
    fn a_waiter_forgets_a_sign_in_a_cloud_command_finished() {
        let path = breaks_where(as_is(), APPROVED_SIGN_IN_KEPT, |path| {
            let [.., (before, Some(Action::Step(A))), (_, None)] = path.as_slice() else {
                return false;
            };
            matches!(
                before.pc(A),
                Pc::Forgetting {
                    then: Then::Return,
                    ..
                }
            ) && before.approved_kept()
                && matches!(before.file, File::SignedIn(_))
                && moved(
                    path,
                    COMMAND,
                    |pc| matches!(pc, Pc::Finishing(_)),
                    |pc| pc == Pc::Done(Outcome::SignedIn),
                )
        });
        let broken = last(&path);
        assert_eq!(broken.file, File::Absent);
        assert_eq!(broken.pc(COMMAND), Pc::Done(Outcome::SignedIn));
        assert_eq!(broken.pc(A), Pc::Done(Outcome::Expired));
    }

    /// The property watches every token returned since the last logout, not only the last.
    /// Three logins: B's `start` reads no file before A saves c0, and C reads SignedIn(c0) and
    /// waits to save its refresh. A logout signs c0 out and clears the file. B requests c1,
    /// the command loads Pending(c1), and B signs in with c1. C's stale refresh saves the
    /// ended c0 and returns it, and the command's poll then gets invalid_grant and removes the
    /// file. B's c1 is still honoured and no file holds a SignedIn. A predicate that read only
    /// the last returned token, c0, would hold here.
    #[test]
    fn a_stale_refresh_does_not_hide_a_live_sign_in() {
        const C: usize = 2;
        let model = SignInStore {
            logins: 3,
            ..as_is()
        };
        let path = follow(
            model,
            &[
                Action::Step(A),
                Action::Step(B),
                Action::Step(A),
                Action::Approve(Code(0)),
                Action::Step(A),
                Action::Step(A),
                Action::Step(C),
                Action::Step(LOGOUT),
                Action::Step(LOGOUT),
                Action::Step(B),
                Action::Step(COMMAND),
                Action::Approve(Code(1)),
                Action::Step(B),
                Action::Step(B),
                Action::Step(C),
                Action::Step(COMMAND),
                Action::Step(COMMAND),
            ],
        );
        let broken = last(&path);
        assert_eq!(broken.file, File::Absent);
        assert_eq!(broken.pc(B), Pc::Done(Outcome::SignedIn));
        assert_eq!(broken.pc(C), Pc::Done(Outcome::SignedIn));
        assert!(broken.kept(Code(0)) && !broken.honoured(Code(0)));
        assert!(broken.kept(Code(1)) && broken.honoured(Code(1)));
        assert!(!broken.approved_kept());
    }

    /// The code as it is breaks only `APPROVED_SIGN_IN_KEPT`, and reaches every row the fix
    /// does not add.
    #[test]
    fn current_code_breaks_only_the_finding() {
        let model = as_is();
        let checker = check(model);
        println!("as is: {} states", checker.unique_state_count());
        assert!(checker.discovery(APPROVED_SIGN_IN_KEPT).is_some());
        assert!(
            checker.discovery(NO_TORN_READ).is_none(),
            "{NO_TORN_READ} breaks"
        );
        harness::assert_reached(COVERAGE, &model, &checker);
    }

    /// If `save` wrote the file in place, a reader would see it half-written: `start` reads
    /// it as none and requests a code (`ployz_client::cloud::login::CredentialStore::replaceable`, `ployz_client::cloud::login::start`).
    #[test]
    fn save_writes_a_temp_file_and_renames_it() {
        let path = breaks(as_is_without(Broken { save_tears: true }), NO_TORN_READ);
        let broken = last(&path);
        assert!(broken.torn_read);
        assert_eq!(broken.file, File::Unreadable);
        assert!(broken.pcs.iter().any(|pc| matches!(pc, Pc::Torn(_))));
    }

    /// The code's `forget` only calls `clear`, a bare `remove_file` (`ployz_client::cloud::login::forget`, `ployz_client::cloud::login::CredentialStore::clear`),
    /// so it reads nothing, even while another process's save is half-written. A requests
    /// c0, B's `start` finds it, and the browser denies it. A's poll gets access_denied, B's
    /// resume branch forgets c0 and starts saving Pending(c1), and A's `forget` removes the
    /// file while that save is half-written.
    #[test]
    fn forget_reads_nothing() {
        let path = follow(
            as_is_without(Broken { save_tears: true }),
            &[
                Action::Step(A),
                Action::Step(A),
                Action::Step(A),
                Action::Step(B),
                Action::Deny(Code(0)),
                Action::Step(A),
                Action::Step(B),
                Action::Step(B),
                Action::Step(B),
                Action::Step(A),
            ],
        );
        let after = last(&path);
        assert!(forgot(&after, Role::Login, Found::Unreadable, true));
        assert!(!after.torn_read);
        assert_eq!(after.pc(A), Pc::Done(Outcome::Denied));
    }

    /// The fix holds, and every `sometimes` it reaches is reached.
    #[test]
    fn the_fix_keeps_an_approved_sign_in() {
        let checker = check(proposed());
        println!("fixed: {} states", checker.unique_state_count());
        checker.assert_properties();
    }

    /// The finding's schedule under the fix: B's `forget` finds A's SignedIn, not its own
    /// Pending, and leaves it. B still fails Expired.
    #[test]
    fn the_fix_keeps_the_finding_s_sign_in() {
        let path = follow(proposed(), &THE_FINDING);
        let kept = last(&path);
        assert_eq!(kept.file, File::SignedIn(Code(0)));
        assert_eq!(kept.pc(A), Pc::Done(Outcome::SignedIn));
        assert_eq!(kept.pc(B), Pc::Done(Outcome::Expired));
        assert!(kept.approved_kept());
    }

    /// Without the device-code comparison, the fix's `forget` removes whatever the file
    /// holds, and the finding comes back.
    #[test]
    fn the_fix_needs_the_comparison() {
        let path = breaks(
            proposed_without(Fix {
                forgets_any_file: true,
                ..Fix::default()
            }),
            APPROVED_SIGN_IN_KEPT,
        );
        assert!(matches!(
            last_took(&path),
            Some(Branch::Forgot {
                found: Found::SignedIn,
                removed: true,
                ..
            })
        ));
    }

    /// Without the lock, `forget`'s compare still loses: it reads its own Pending, a
    /// `finish` save lands, and `remove_file` removes the SignedIn.
    #[test]
    fn the_fix_needs_the_forget_lock() {
        let unlocked = proposed_without(Fix {
            forget_unlocked: true,
            ..Fix::default()
        });
        let path = breaks_where(unlocked, APPROVED_SIGN_IN_KEPT, |path| {
            forgot(&last(path), Role::Login, Found::SignedIn, true)
        });
        assert!(path.windows(2).any(|pair| matches!(
            pair,
            [(before, _), (after, _)]
                if before.file != after.file && matches!(after.file, File::SignedIn(_))
                    && after.pcs.iter().any(|pc| matches!(pc, Pc::Removing { .. }))
        )));
    }

    /// The POST runs without the lock, so `request_code` must compare at its save. A
    /// compare made before the POST finds the file `start` read, a `finish` save lands
    /// while the POST runs, and the Pending is written over the SignedIn: the slow code
    /// request route, back.
    #[test]
    fn the_fix_compares_at_the_save() {
        let early = proposed_without(Fix {
            compares_before_post: true,
            ..Fix::default()
        });
        let path = breaks_where(early, APPROVED_SIGN_IN_KEPT, |path| {
            let [.., (before, Some(Action::Step(who))), (after, None)] = path.as_slice() else {
                return false;
            };
            before.pc(*who) == Pc::Posting
                && before.approved_kept()
                && matches!(before.file, File::SignedIn(_))
                && matches!(after.file, File::Pending(_))
        });
        assert!(matches!(last(&path).file, File::Pending(_)));
    }

    /// Without the guard on `request_code`'s save, a `start` that read the file before a
    /// login saved its SignedIn writes a Pending over it. The resume branch is one such
    /// `start`: its `forget` leaves A's SignedIn, and its `request_code` replaces it.
    #[test]
    fn the_fix_needs_the_request_guard() {
        let overwrites = proposed_without(Fix {
            request_overwrites: true,
            ..Fix::default()
        });
        let path = breaks(overwrites, APPROVED_SIGN_IN_KEPT);
        assert_eq!(last_took(&path), Some(Branch::Requested));
        assert!(matches!(last(&path).file, File::Pending(_)));
        let path = follow(overwrites, &THE_LATE_RESUME);
        let left = path
            .iter()
            .find(|(state, _)| {
                state.took
                    == Some(Branch::Forgot {
                        role: Role::Login,
                        found: Found::SignedIn,
                        removed: false,
                        answer: Answer::Spent,
                        then: Then::Request,
                    })
            })
            .expect("B's forget left A's SignedIn")
            .0;
        assert_eq!(left.file, File::SignedIn(Code(0)));
        let replaced = last(&path);
        assert_eq!(replaced.file, File::Pending(Code(1)));
        assert_eq!(replaced.pc(B), Pc::Waiting(Code(1)));
        assert!(!replaced.approved_kept());
    }

    /// The same schedule under the fix: B's `request_code` finds A's SignedIn where its
    /// `start` read Pending(c0), so `start` reads the file again, refreshes the SignedIn
    /// and returns it.
    #[test]
    fn the_fix_rereads_after_the_resume_branch() {
        let mut schedule = THE_LATE_RESUME.to_vec();
        schedule.extend([Action::Step(B), Action::Step(B)]);
        let path = follow(proposed(), &schedule);
        assert!(
            path.iter()
                .any(|(state, _)| state.took == Some(Branch::RequestRereads))
        );
        let kept = last(&path);
        assert_eq!(kept.file, File::SignedIn(Code(0)));
        assert_eq!(kept.pc(B), Pc::Done(Outcome::SignedIn));
        assert!(kept.approved_kept());
    }

    /// A resume branch whose `forget` removed its own Pending expects no file, so its
    /// `request_code` saves at once. A requests c0, B's `start` reads Pending(c0), the browser
    /// denies c0, B's one poll gets access_denied (`ployz_client::cloud::login::poll_once`, `ployz_client::cloud::login::poll`), and B's `forget` removes
    /// Pending(c0).
    #[test]
    fn the_fix_requests_after_forgetting_its_own_pending() {
        let path = follow(
            proposed(),
            &[
                Action::Step(A),
                Action::Step(A),
                Action::Step(B),
                Action::Deny(Code(0)),
                Action::Step(B),
                Action::Step(B),
                Action::Step(B),
            ],
        );
        assert!(
            path.iter()
                .any(|(state, _)| forgot(state, Role::Login, Found::Own, true))
        );
        assert!(
            path.iter()
                .all(|(state, _)| state.took != Some(Branch::RequestRereads))
        );
        let after = last(&path);
        assert_eq!(after.took, Some(Branch::Requested));
        assert_eq!(after.file, File::Pending(Code(1)));
    }

    /// The fix's `forget` removes the file only while it holds the polled code's Pending:
    /// not when there is none, not when it is unreadable, not another code's Pending, and
    /// not a SignedIn.
    #[test]
    fn the_fix_forgets_only_the_polled_pending() {
        let polled = Code(0);
        assert!(forgets(File::Pending(polled), polled));
        for file in [
            File::Absent,
            File::Unreadable,
            File::Pending(Code(1)),
            File::SignedIn(polled),
        ] {
            assert!(!forgets(file, polled), "the fix forgets {file}");
        }
        // No step leaves cloud.json unreadable once a process saved, so the model never
        // reaches a forget beside one. Step one from a state built for it.
        let start = proposed()
            .init_states()
            .into_iter()
            .find(|start| start.file == File::Unreadable)
            .expect("an unreadable start");
        let mut beside = start;
        beside.set_grant(polled, Grant::Swept);
        beside.set_pc(
            B,
            Pc::Forgetting {
                code: polled,
                answer: Answer::Swept,
                then: Then::Return,
            },
        );
        let fixed_step = proposed()
            .next_state(&beside, Action::Step(B))
            .expect("B forgets");
        assert_eq!(fixed_step.file, File::Unreadable);
        assert_eq!(
            fixed_step.took,
            Some(Branch::Forgot {
                role: Role::Login,
                found: Found::Unreadable,
                removed: false,
                answer: Answer::Swept,
                then: Then::Return,
            })
        );
        let as_is_step = as_is()
            .next_state(&beside, Action::Step(B))
            .expect("B forgets");
        assert_eq!(as_is_step.file, File::Absent);
    }

    /// Under the fix, the finding's loser keeps the sign-in but still reports that its code
    /// expired.
    #[test]
    fn the_fix_still_reports_expired() {
        let path = breaks(
            proposed(),
            "under the fix, a waiter whose poll got invalid_grant still fails Expired beside the SignedIn",
        );
        assert!(matches!(last(&path).file, File::SignedIn(_)));
    }
}
