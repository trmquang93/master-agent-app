//! Master Agent: the phone app. Every screen, rule and byte of the hub's protocol lives here in Rust; the hosts (ios/) draw the frames and
//! give the platform: camera, Keychain, Face ID, push, CryptoKit.
pub mod analytics;
pub mod events;
pub mod fuzzy;
mod link;
pub mod shortcuts;
pub mod model;
pub mod native;
pub mod notes;
pub mod photos;
pub mod stt;
pub mod files;
mod attach;
pub use attach::OLD_MAC;
pub mod outbox;
pub mod secret;
pub mod links;
pub mod paths;
pub mod pictures;
pub mod push;
pub mod remote;
pub mod review;
pub mod sample;
pub mod store;
mod ui;
pub use ui::{lines_cut, share_text, texts_laid, GUIDE_URL, INSTALL};
pub mod unlock;
pub mod idle;
pub mod usage;
pub mod widget;
pub mod wire;

use link::{Cmd, Link, Spec, Start};
use model::{Entry, Master, Pane};
use rustcanvas::draw::Edit;
use rustcanvas::{App, BackDrag, Cx, Env, FontSource, GestureEvent, Haptic, Input, InputTraits, Mailbox, Nav, PinchPhase, PluginEvent, Plugins, ReturnKey, Ui};
use rustcanvas_plugin_biometric::{BiometricEvent, Refusal as FaceRefusal};
use rustcanvas_plugin_push::PushEvent;
use rustcanvas_plugin_qr::{QrEvent, Refusal as ScanRefusal};
use rustcanvas_plugin_secure::{Scope, SecureEvent};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::{Look, RemoteAt, SavedMac, Store, Ticket};
use unlock::UnlockEvent;
use wire::B64;
use base64::Engine as _;

/// The "local network only" switch (PLAN section 4, App Review 4.2.7): off. On, the app refuses addresses outside the local network,
/// VPN ones included.
pub const LOCAL_ONLY: bool = false;
/// The one relay this build of the app uses, from `MA_RELAY_URL` at build time (build-ios.sh, build-android.sh). Nothing a Mac, a code
/// or a stored file names takes its place. None: no relay.
const BUILT_RELAY: Option<&str> = option_env!("MA_RELAY_URL");
/// What is said of a Mac that uses another relay.
pub(crate) const OTHER_RELAY: &str = "This app can't use this Mac's relay.";

pub(crate) fn built_relay() -> Option<String> {
    let url = BUILT_RELAY?.trim().trim_end_matches('/');
    wire::safe_relay(url).then(|| url.to_string())
}
pub const PRIVACY_URL: &str = "https://github.com/trmquang93/master-agent-app/blob/main/mobile/PRIVACY.md";
pub const HELP_URL: &str = "https://github.com/trmquang93/master-agent-app/blob/main/mobile/README.md";
pub const TERMS_URL: &str = "https://github.com/trmquang93/master-agent-app/blob/main/mobile/TERMS.md";
/// The store pages where a rating or review is written.
pub const APP_STORE_REVIEW_URL: &str = "https://apps.apple.com/app/id6851216797?action=write-review";
pub const PLAY_REVIEW_URL: &str = "https://play.google.com/store/apps/details?id=com.quangtran.masteragent";
/// How long the widget's tap on "Unlock Mac" waits for the Mac.
const WIDGET_TAP_MS: u64 = 20_000;
/// A Mac unheard for this long has forgotten the phone.
const FORGOTTEN_MS: u64 = 7 * 24 * 3600 * 1000;
/// How soon the second tap of a double tap follows the first.
const DOUBLE_TAP: Duration = Duration::from_millis(600);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// What this phone is called in the Mac's list of paired devices.
fn device_name(android: bool) -> String {
    (if android { "Android phone" } else { crate::native::device() }).into()
}

/// A pane of a Mac.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub mac: String,
    pub master: String,
    pub pane: u64,
}

impl Key {
    pub fn new(mac: &str, master: &str, pane: u64) -> Key {
        Key { mac: mac.into(), master: master.into(), pane }
    }
    fn id(&self) -> String {
        format!("{}/{}/{}", self.mac, self.master, self.pane)
    }
    fn parse(s: &str) -> Option<Key> {
        let mut p = s.splitn(3, '/');
        Some(Key { mac: p.next()?.into(), master: p.next()?.into(), pane: p.next()?.parse().ok()? })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Masters,
    Items,
    Settings,
}

/// Why a pairing did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fail {
    /// The hub refused the code: used or expired.
    Code,
    NotOurs,
    Newer,
    Unreachable,
    /// "local network only" and the code has no local address
    NotLocal,
    /// the Mac did not answer on the network, and its code names a relay this app cannot use
    OtherRelay,
    Camera,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Screen {
    Home,
    Master(String, String),
    Chat(Key),
    Pairing,
    Paired(String),
    PairFail(Fail),
    Consent,
    Update(String),
    Mac(String),
    /// One open item, whole: (mac, master, item id).
    Item(String, String, String),
    /// One worker of the Done section, whole: (mac, master, worker name).
    Done(String, String, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Switch {
    FaceId,
    Notify,
    NotifyWorkers,
    NotifyMaster,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Tab(Tab),
    /// At two columns: the masters over them, shown or put away.
    Sidebar,
    /// The pinned row at the foot of the sidebar: bring the questions into view.
    Needs,
    Back,
    Pair,
    Sample,
    LeaveSample,
    OpenMaster(String, String),
    /// The workers of a master's window: its own screen on a phone, the sidebar toggled beside the chat on a tablet.
    Workers(String, String),
    OpenChat(Key),
    /// (mac, master, item id)
    OpenItem(String, String, String),
    /// (mac, master, name of a worker in the Done section)
    OpenDone(String, String, String),
    /// A picture of the chat, full screen; a tap on it zooms in and out; and closing it.
    ViewPic(String),
    ZoomPic,
    ClosePic,
    /// Saves the picture on the full screen to the phone's photo library.
    SavePic,
    /// The markdown file on the full screen: closed, or handed to the phone's viewer to share.
    CloseDoc,
    ShareDoc,
    /// the picture at this place of the set on the full screen
    GoPic(usize),
    /// A link of an answer that was tapped, as written.
    OpenLink(String),
    /// The master's conversation with the item's id in its message box, not sent.
    AskMaster(String, String, String),
    /// A choice of the question the card showed when it was drawn, named by its id: never the one that stands there at the tap.
    Answer(usize, String),
    /// A plain key at a question whose choices could not be read, or in the key row, with the question on screen when it was drawn.
    Key(String, Option<String>),
    /// "Type something else" on a question's card: its text field in place of the choices; with no id, back to the choices.
    Other(String),
    /// The typed answer, for that row of the question named by the id.
    Reply(usize, String),
    /// Another question of the same call, this many to the right.
    Turn(isize, String),
    Send,
    /// After the warning that the Mac cannot keep what is typed there: send all the same, and the Mac deletes it. The token names the
    /// state of the Mac's box that was warned about.
    DiscardAndSend(Key, String),
    /// A tap on the suggested prompt, the one of that turn: the second of a double tap sends it.
    Suggestion(Key, u64),
    /// The "/" key: the list of commands over the message box.
    Commands,
    /// The "+" button: what can be added to a message.
    Attach,
    /// The microphone button: start, stop or cancel a dictation into the message box.
    Mic,
    /// Dictation models: start (or resume) their download.
    DictationDownload,
    /// Stop the download under way; what arrived stays to resume.
    DictationCancel,
    /// Settings: delete the downloaded models (asks first).
    DictationDelete,
    Pick(usize),
    /// Settings: the minutes of doing nothing before the check is asked again.
    IdleMinutes(u32),
    /// The button of a locked session.
    Unlock(Key),
    CloseSheet,
    AddPhoto,
    DropPhoto(usize),
    AddFile,
    DropFile(usize),
    /// Give up a message whose files are still on their way: it goes back to the message box.
    CancelUpload(u64),
    /// A file a message lists, by its entry and id.
    OpenFile(u64, u64, String),
    /// Interrupt the turn of the agent that is working: Esc, as on the Mac.
    Stop(Key),
    /// A message that may not have reached the Mac goes back to the message box.
    Recall(u64),
    /// The model pill: the sheet with the models and effort levels of that pane.
    Models(Key),
    PickModel(usize),
    PickEffort(String),
    MoreModels,
    /// Use the picked model and effort, for that session only.
    UseModel,
    /// The account pill by the master's model: the Mac's saved commands and who each is signed in to.
    Accounts(Key),
    PickAccount(usize),
    /// Switch to the picked one; with panes working, `cut` or `wait` says what the user chose.
    SwitchAccount(String),
    /// Give up a switch that waits for working panes.
    CancelSwitch,
    Expand(String),
    LoadOlder,
    Retry(String),
    /// the switcher of the Open items tab: Mac and master, `None` for all
    ItemsOf(Option<(String, String)>),
    OpenMac(String),
    Forget(String),
    ViewOnly(String),
    Confirm,
    Toggle(Switch),
    Look,
    /// "Open" on the screen that says a Mac is paired.
    OpenPaired(String),
    Consent(bool),
    /// From the update screen: open the Mac's masters to read.
    ReadOnly(String),
    Privacy,
    Help,
    Terms,
    /// The sheet that offers remote access.
    Subscribe,
    /// The plan chosen on the subscription sheet.
    PickPlan(remote::Plan),
    Buy,
    Restore,
    ManageSubscription,
    /// The App Store's sheet for an offer code.
    Redeem,
    /// The store's page where a review is written.
    Rate,
    Diagnostics,
    /// The first screen's install command: onto the clipboard, or with the other steps to the share sheet.
    CopyInstall,
    ShareInstall,
    Banner,
    /// "Unlock Mac": Face ID, then the password kept for that Mac goes to it.
    UnlockMac(String),
    ForgetPassword(String),
    /// The ring: the usage of the account that (mac, master) runs under.
    Usage(String, String),
    RefreshUsage,
    /// Three columns: the masters put away, or back.
    MastersColumn,
    /// Nothing: what a tap on a sheet's own background does.
    Noop,
}

/// The link's state, as the screens say it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Net {
    #[default]
    Connecting,
    Online,
    Offline,
    /// The Mac does not know this phone any more: pair again.
    Unpaired,
}

#[derive(Default)]
pub struct Mac {
    pub saved: SavedMac,
    pub sample: bool,
    pub net: Net,
    link: Option<Link>,
    key: Option<Vec<u8>>,
    pub rtt: Option<u64>,
    /// seconds until the next attempt
    pub retry_in: u64,
    /// an address of it said no, unsealed: the key is kept and the link keeps trying
    pub refused: bool,
    /// how the connection goes while online: `wifi`, `vpn` or `relay`
    pub via: Option<String>,
    /// the relay wants a pass and the app has none to show
    pub pass_needed: bool,
    /// `mac` or `app`: the side that is too old
    pub upgrade: Option<String>,
    pub version: String,
    ready: bool,
    /// its hub says what the screen is before `ready` (and can lock it)
    screen_told: bool,
    /// what it last said on this connection: `locked`, `unlocked`, `unknown`, `off`
    screen: Option<String>,
    /// its screen is locked and it lets this phone unlock it
    pub locked: bool,
    /// the password is on its way
    pub unlocking: bool,
}

impl Mac {
    pub fn can_control(&self) -> bool {
        self.saved.mode == "control" && self.upgrade.is_none()
    }
    pub fn master(&self, id: &str) -> Option<&Master> {
        self.saved.masters.iter().find(|m| m.id == id)
    }
    /// A window's state as this Mac says it now.
    pub fn take(&mut self, mut master: Master) {
        match self.saved.masters.iter_mut().find(|m| m.id == master.id) {
            Some(m) => {
                master.keep_questions(m);
                *m = master
            }
            None => self.saved.masters.push(master),
        }
    }
    /// Whether "Unlock Mac" is offered, on the Mac's network and through the relay alike.
    pub fn can_unlock(&self) -> bool {
        self.locked && !self.sample && self.net == Net::Online && self.can_control()
    }
}

/// What a reply answers.
#[derive(Clone, Debug)]
enum Pending {
    Feed { key: Key, older: bool },
    Screen(Key),
    Commands(Key),
    Models(Key),
    Model(Key),
    Accounts(Key),
    Switch(Key),
    /// (mac, master)
    Usage(String, String),
    Send(Key),
    /// a piece of the file `file` of the message `rid`
    Upload { rid: u64, file: usize },
    /// a piece of the file being fetched
    File { gen: u64 },
    /// one picture a feed left for later; `open`: a tap on its link waits to show it
    Pic { key: Key, id: String, open: bool },
    /// the picture on the full screen with the source's pixels
    Full { key: Key, id: String },
    Answer(Key),
    Keys,
    Ticket,
    /// the answer to a request for a secret
    Secret,
    Unlock(String),
    Other,
}

/// What waits for Face ID. The question it was about is kept: a changed one is refused by the hub.
#[derive(Clone, Debug)]
enum Guarded {
    /// Switching the Face ID check off.
    FaceIdOff,
    /// Waiting longer before the check is asked again.
    Idle(u32),
    /// Opening a session.
    Open,
    /// Coming back to the app from the background.
    Resume,
    /// Showing the sheet for a secret the Mac asks for, when no check passed since the app was last away.
    Secret,
}

/// A secret a Mac asks for: what it said, until it is over.
struct SecretAsk {
    mac: String,
    /// the hub's `secret` event
    asked: Value,
    /// its sheet is up
    shown: bool,
    /// the sheet gave its answer; a request the Mac tells of again did not get it
    answered: bool,
    /// when it was told: the hub's `left_ms` counts from then
    since: u64,
}

/// A typed answer to claude's question tool, not yet sent. Never stored.
struct Reply {
    key: Key,
    question: String,
    text: String,
}

/// The keys that take a question's card `by` questions on (negative: back). On the Mac ←→ move the caret in the text field's row and
/// do nothing on "Next", so the highlight goes up to a choice first.
fn turn_keys(ask: &model::Ask, by: isize) -> Option<Vec<String>> {
    let rows = &ask.form.as_ref()?.rows;
    let cursor = ask.options.iter().position(|o| o.cursor).unwrap_or(0);
    let up = rows.iter().position(|r| r.kind == "other").map_or(0, |other| (cursor + 1).saturating_sub(other));
    let side = if by > 0 { "Right" } else { "Left" };
    let keys: Vec<String> = std::iter::repeat_n("Up", up).chain(std::iter::repeat_n(side, by.unsigned_abs())).map(String::from).collect();
    (by != 0 && keys.len() <= 8).then_some(keys)
}

#[cfg(test)]
mod turn {
    use super::*;

    /// ←→ do nothing on the text field's row and on "Next": the highlight goes up to a choice first.
    #[test]
    fn the_highlight_leaves_the_field_before_the_tabs_turn() {
        let ask = |cursor: usize| -> model::Ask {
            let options: Vec<Value> = (0..5).map(|i| json!({"cursor": i == cursor})).collect();
            serde_json::from_value(json!({"options": options, "form": {"rows": [{"kind": "choice"}, {"kind": "choice"}, {"kind": "other"}, {"kind": "next"}, {"kind": "cancel"}]}})).unwrap()
        };
        let keys = |cursor, by| turn_keys(&ask(cursor), by).unwrap().join(" ");
        assert_eq!((keys(0, 1), keys(1, -2), keys(2, 1), keys(3, -1)), ("Right".into(), "Left Left".into(), "Up Right".into(), "Up Up Left".into()));
        assert!(turn_keys(&ask(0), 0).is_none());
    }
}

/// Something to do on the Mac from an open session.
enum Deed {
    Answer { key: Key, ask: String, choice: usize, text: Option<String> },
    Keys { key: Key, ask: Option<String>, keys: Vec<String> },
    Send { key: Key, text: String, images: Vec<String>, files: Vec<files::Attached>, queue: bool, discard: Option<String> },
}

/// How old the stored last action may grow while the app is used: a killed app asks that much sooner, never later.
const SAVE_ACTION_MS: i64 = 15_000;
/// How long a Stop waits for the turn to end before it can be pressed again.
const STOP_AGAIN_MS: u64 = 15_000;

/// The "/" list over the message box: open while the draft is a slash and one word.
pub struct Slash {
    pub key: Key,
    pub all: Vec<Command>,
    pub loading: bool,
    /// what the message box held when the "/" key opened the list: it follows the command picked
    held: String,
    /// put away with Escape: a command typed so far stays in the box, without the list
    pub dismissed: bool,
}

/// The word searched for, if the draft is a command being typed.
pub fn slash_query(draft: &str) -> Option<&str> {
    draft.strip_prefix('/').filter(|q| !q.chars().any(char::is_whitespace))
}

#[derive(Default)]
pub struct Chat {
    pub items: Vec<Entry>,
    offset: Option<u64>,
    start: u64,
    pub more: bool,
    /// the pane has no transcript: its screen lines
    pub rows: Vec<String>,
    loading: bool,
    /// the question changed under the finger: say so until the next answer
    pub stale: bool,
    pub error: Option<String>,
}

pub struct Command {
    pub name: String,
    pub desc: String,
}

pub enum Sheet {
    /// photos, or the command list
    Add,
    /// remote access, what it costs
    Subscribe,
    Confirm { title: String, body: String, button: String, action: Action },
    Model(ModelSheet),
    Account(AccountSheet),
    Usage { mac: String, master: String },
    /// the dictation models: offer the download, its progress, or a failure to retry
    Dictation,
}

/// The account switch of one master.
pub struct AccountSheet {
    /// the master's pane
    pub key: Key,
    /// None while the Mac is asked
    pub list: Option<Vec<model::AccountRow>>,
    pub error: Option<String>,
    pub pick: Option<usize>,
    /// panes working now: the user chooses to wait for them or cut them
    pub busy: Vec<String>,
    /// the switch is on its way
    pub sending: bool,
}

/// The model picker of one pane.
pub struct ModelSheet {
    pub key: Key,
    /// None while the Mac is asked
    pub list: Option<Vec<model::ModelChoice>>,
    pub error: Option<String>,
    pub pick: usize,
    pub effort: Option<String>,
    /// "More models" is open
    pub more: bool,
}

struct Pairing {
    conn: u64,
    link: Link,
    addrs: Vec<String>,
    /// the code offers the relay too
    anywhere: bool,
    /// the code names a relay this app cannot use
    other: bool,
}

#[derive(Default)]
struct PushState {
    token: String,
    service: String,
    /// the relay's ticket is on its way
    waiting: bool,
}

/// The Remote Access step the person asked for, until the store answers (`analytics::paywall_result`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PayFlow {
    Buy,
    Restore,
    Redeem,
}

pub struct Phone {
    /// Which platform's words the screens use (and which store sells remote access).
    pub android: bool,
    mailbox: Mailbox,
    store: Store,
    pub macs: Vec<Mac>,
    /// the real Macs, while the sample data is shown
    parked: Vec<Mac>,
    sample: Option<sample::Sample>,
    pub settings: store::Settings,
    consent_asked: bool,
    /// when the store's rating prompt is due
    pub review: review::Record,
    /// the code sheet was opened: say so when the subscription comes on
    redeeming: bool,
    /// the purchase, restore or redemption asked for, until the store answers
    pay_flow: Option<PayFlow>,
    /// the coarse screen last sent to analytics
    screen_logged: Option<analytics::View>,
    tickets: BTreeMap<String, Ticket>,
    pub nav: Nav<Screen>,
    pub tab: Tab,
    items_pick: Option<store::ItemsPick>,
    /// the same while the sample is shown: the sample never changes what is stored
    demo_pick: Option<store::ItemsPick>,
    /// the Open items tab was shown since the launch
    items_shown: bool,
    pub chats: HashMap<Key, Chat>,
    pub drafts: HashMap<Key, String>,
    /// per chat, the suggestion that something was already sent over: it is not offered again
    answered_suggestion: HashMap<Key, model::Suggestion>,
    /// the first tap of a double tap on a suggestion
    suggestion_tap: Option<(Key, model::Suggestion, Instant)>,
    /// what was sent and the transcript does not show yet
    pub outbox: Vec<outbox::Outgoing>,
    /// the pane whose model is being changed
    pub switching: Option<Key>,
    /// by (mac, master); kept in memory only
    pub usage: HashMap<(String, String), usage::Usage>,
    /// the masters whose ring or card was last drawn: their numbers are asked for
    usage_seen: RefCell<Vec<(String, String)>>,
    pub photos: Vec<String>,
    /// files on the message being written
    pub attached: Vec<files::Attached>,
    /// on-device dictation (src/stt.rs)
    pub stt: stt::Ui,
    /// where this app keeps its saved state; the dictation worker unpacks the bundled models under it
    data_dir: String,
    /// the file being fetched to be shown, and how many were
    pub download: Option<files::Download>,
    download_gen: u64,
    /// where fetched files are kept, for one run
    files_dir: std::path::PathBuf,
    /// the pictures of the chats the canvas holds, by name, with their size in pixels ((0, 0): one that cannot be drawn)
    pub pictures: std::collections::HashMap<String, (u32, u32)>,
    pub viewer: Option<pictures::Viewer>,
    /// a markdown file on the full screen
    pub reader: Option<files::Reader>,
    /// the one full picture kept, the last looked at
    pub full: Option<pictures::Full>,
    screen_size: std::cell::Cell<(f32, f32)>,
    /// how many columns the last frame's width has (`ui::class`)
    layout: u8,
    pub sidebar: bool,
    /// at three columns: the masters are put away, a sidebar as at two
    pub masters_hidden: bool,
    /// the choice the keyboard picked on a question's card: nothing is sent until Return
    picked: Option<(Key, String, usize)>,
    /// On a tablet: the workers sidebar beside the chat is open.
    pub workers_open: bool,
    /// the pane last shown in a chat: what the chat column shows again
    sel: Option<Key>,
    /// the column used last, which narrowing keeps: 0 the masters, 1 one master's workers, 2 the chat
    focus: u8,
    /// the top block of each chat at its last drawing, so that another width starts at the same message
    pub(crate) place: RefCell<HashMap<String, ui::Spot>>,
    pub expanded: HashSet<String>,
    /// something was opened since the chat was last drawn
    opened: Cell<bool>,
    /// the open group whose title is pinned to the top of the chat, and how far under that edge it begins
    pinned: RefCell<Option<(String, f32)>>,
    pub sheet: Option<Sheet>,
    pub slash: Option<Slash>,
    /// the session on screen at the last event
    session: Option<Key>,
    /// in the background, or not yet back from it
    away: bool,
    secret: Option<SecretAsk>,
    /// the last thing done since a check was passed (`idle::fresh`); none: the next look asks
    last_action: Option<idle::At>,
    /// the `boot` of the one last stored
    stored_action: Cell<i64>,
    /// when the thread that draws a screen left alone is due (`boot` ms); 0: none
    idle_wake: i64,
    /// a test's clock in place of the phone's
    pub clock: Option<idle::At>,
    /// the pane Stop was last pressed for, and when
    stopped: Option<(Key, u64)>,
    /// the session whose message box takes the keyboard as soon as it is open
    typing: Option<Key>,
    pub banner: Option<(Key, String, String)>,
    /// counts the banners, so that an old one's timer does not take a newer one away
    banners: u64,
    pub toast: Option<(String, u64)>,
    /// whether the phone itself is dark
    system_dark: bool,
    pending: HashMap<u64, (String, Pending)>,
    next_rid: u64,
    next_conn: u64,
    pairing: Option<Pairing>,
    guarded: Option<(u64, Guarded)>,
    /// the question whose answer is on its way to the Mac: its buttons are off until the Mac replied
    answering: Option<(Key, String)>,
    /// the answer being typed on a question's card
    reply: Option<Reply>,
    /// no state file at launch: a new install, while the Keychain may still hold an older one's keys
    fresh: bool,
    secure: HashMap<u64, String>,
    /// calls to the `unlock` plugin, by the Mac they are for
    unlock_calls: HashMap<u64, String>,
    /// the widget's "Unlock Mac" was tapped: the Mac, and until when it is waited for (unix ms)
    widget_tap: Option<(String, u64)>,
    /// the list of Macs last left for the widget
    widget_said: Option<String>,
    scan: Option<u64>,
    push: PushState,
    /// the rules last handed to `notes`, so that only a change is
    tidied: Vec<Value>,
    /// what was last said to be on screen
    front: Value,
    /// a tapped notification whose pane is not here yet
    open_later: Option<(String, String, u64)>,
    /// a tapped notification still sealed
    sealed_later: Option<String>,
    pub local_only: bool,
    /// debug aid: connect through the relay only
    pub relay_only: bool,
    /// the relay of this build ([BUILT_RELAY]); a test sets its own
    pub relay: Option<String>,
    pub sub: remote::Subscription,
    /// the plan chosen on the subscription sheet (not stored)
    pub plan: remote::Plan,
    /// the relay's pass; kept in memory only
    pass: Option<String>,
    /// the pass is on its way
    fetching: bool,
    /// the app clock of the last frame, for the toast
    now: u64,
    /// earlier messages arrived above this entry: the view says how far down it now is, the next tick scrolls by it
    anchor: Option<(Key, (u64, u64))>,
    anchor_dy: Cell<Option<f32>>,
    /// how far each code box was swiped when last drawn (`ui::sideways`)
    slid: std::cell::RefCell<HashMap<String, f32>>,
    /// pictures of the open chat that came into view without their bytes (entry, id): asked for at the next tick
    wanted: std::cell::RefCell<Vec<((u64, u64), String)>>,
}

const PUSH_KEYS: &str = "push.keys";
const PUSH_PREFS: &str = "push.prefs";
const PUSH_TICKET: &str = "push.ticket";
/// The ids of the Macs a key is kept for: what a new install removes, since the Keychain outlives the app.
const DEVICE_INDEX: &str = "device.index";

impl App for Phone {
    type Action = Action;

    fn new(env: &Env) -> Self {
        let store = Store::new(&env.data_dir);
        let fresh = store.fresh();
        let files_dir = std::path::Path::new(&env.data_dir).join("files");
        let _ = std::fs::remove_dir_all(&files_dir);
        let stt_models = if stt::available() && stt::installed(&stt::models_dir(&env.data_dir)) { stt::Models::Ready } else { stt::Models::Missing };
        let state = store.load();
        let macs = state.macs.into_iter().map(|saved| Mac { saved, ..Mac::default() }).collect();
        Phone {
            mailbox: env.mailbox.clone(),
            store,
            macs,
            parked: Vec::new(),
            sample: None,
            settings: state.settings,
            consent_asked: state.consent_asked,
            review: state.review,
            redeeming: false,
            pay_flow: None,
            screen_logged: None,
            tickets: state.tickets,
            nav: Nav::new(Screen::Home),
            tab: Tab::Masters,
            items_pick: state.items_pick,
            demo_pick: None,
            items_shown: false,
            chats: HashMap::new(),
            drafts: HashMap::new(),
            answered_suggestion: HashMap::new(),
            suggestion_tap: None,
            outbox: Vec::new(),
            switching: None,
            usage: HashMap::new(),
            usage_seen: Default::default(),
            photos: Vec::new(),
            attached: Vec::new(),
            stt: stt::Ui { models: stt_models, ..Default::default() },
            data_dir: env.data_dir.clone(),
            download: None,
            download_gen: 0,
            files_dir,
            pictures: Default::default(),
            viewer: None,
            reader: None,
            full: None,
            screen_size: Default::default(),
            layout: 1,
            sidebar: false,
            masters_hidden: false,
            picked: None,
            workers_open: true,
            sel: None,
            focus: 0,
            place: Default::default(),
            expanded: HashSet::new(),
            opened: Cell::new(false),
            pinned: RefCell::new(None),
            sheet: None,
            slash: None,
            session: None,
            away: false,
            secret: None,
            last_action: state.last_action,
            stored_action: Cell::new(0),
            idle_wake: 0,
            clock: None,
            stopped: None,
            typing: None,
            banner: None,
            banners: 0,
            toast: None,
            system_dark: native::native().system_dark(),
            pending: HashMap::new(),
            next_rid: 1,
            next_conn: 1,
            pairing: None,
            guarded: None,
            answering: None,
            reply: None,
            fresh,
            secure: HashMap::new(),
            unlock_calls: HashMap::new(),
            widget_tap: None,
            widget_said: None,
            scan: None,
            push: PushState::default(),
            tidied: Vec::new(),
            front: Value::Null,
            open_later: None,
            sealed_later: None,
            local_only: LOCAL_ONLY,
            relay_only: cfg!(debug_assertions) && std::env::var_os("MA_RELAY_ONLY").is_some(),
            relay: built_relay(),
            sub: Default::default(),
            plan: Default::default(),
            android: cfg!(target_os = "android"),
            pass: None,
            fetching: false,
            now: 0,
            anchor: None,
            anchor_dy: Cell::new(None),
            slid: Default::default(),
            wanted: Default::default(),
        }
    }

    fn view(&self, ui: &mut Ui<Action>) {
        ui::view(self, ui);
        self.publish_shortcuts();
    }

    /// The full-screen picture is pinched and dragged: zoomed, a drag looks around; fitted, it swipes to the next one.
    fn on_gesture(&mut self, id: &str, event: GestureEvent, cx: &mut Cx) -> bool {
        self.acted(cx);
        if id != "viewer" {
            return false;
        }
        let shots = self.gallery();
        let Some(at) = self.viewer.as_ref().and_then(|v| shots.iter().position(|(_, s)| s.of() == v.of)) else { return false };
        let count = shots.len();
        drop(shots);
        let size = self.viewed_size();
        let (width, now) = (self.screen_size.get().0, self.now);
        let Some(v) = self.viewer.as_mut() else { return false };
        match event {
            GestureEvent::DragStart { .. } => {
                v.from = (v.zoom, v.pan);
                v.slide = None;
                v.paging = v.zoom <= 1.0 && count > 1;
            }
            // two fingers zoom: a swipe one of them had begun is off
            GestureEvent::Pinch { phase: PinchPhase::Begin, .. } => (v.from, v.swipe, v.paging) = ((v.zoom, v.pan), 0.0, false),
            GestureEvent::DragMove { dx, .. } if v.paging => v.pull(dx, at, count),
            GestureEvent::DragMove { dx, dy, .. } => v.pan = (v.from.1 .0 + dx, v.from.1 .1 + dy),
            GestureEvent::Pinch { phase: PinchPhase::Change, scale, .. } => v.zoom = v.from.0 * scale,
            GestureEvent::DragEnd { vx, .. } if v.paging => {
                let step = v.turn(vx, width, at, count);
                let from = v.swipe + step as f32 * (width + pictures::PAGE_GAP);
                (v.swipe, v.paging) = (0.0, false);
                if step != 0 {
                    self.go_picture(at.saturating_add_signed(step), cx);
                }
                if let Some(v) = self.viewer.as_mut() {
                    v.slide = Some((from, now));
                }
                cx.animate(300.0);
                return true;
            }
            _ => return false,
        }
        if let Some(size) = size {
            v.hold(size, v.area.get());
        }
        true
    }

    fn update(&mut self, action: Action, cx: &mut Cx) {
        // coming home, and nothing else, is when the rating may be asked
        let homeward = matches!(action, Action::Back | Action::Tab(Tab::Masters));
        // before the action: one that comes after the time ran out finds everything locked
        self.acted(cx);
        self.act(action, cx);
        if homeward {
            self.maybe_ask_review(cx);
        }
        self.settle_screen(cx);
        self.watch();
    }

    fn tick(&mut self, now: u64, cx: &mut Cx) {
        if self.now == 0 {
            self.start(cx);
            self.arm_idle();
            self.track(cx);
        }
        self.now = now.max(1);
        if self.stt.phase != stt::Phase::Idle {
            let gone = self.stt.key.as_ref().is_none_or(|k| self.composer_key().as_ref() != Some(k));
            if gone || self.locked() || self.away {
                self.stt_cancel(cx);
            }
        }
        if self.stt.queued.is_some() {
            let gone = self.stt.queued.as_ref().is_none_or(|k| self.composer_key().as_ref() != Some(k));
            if gone || self.locked() || self.away {
                self.stt.queued = None;
            }
        }
        // a touch or a scroll the host saw and no action says
        if TOUCHED.take() {
            self.acted(cx);
        }
        if self.lapse(cx) {
            self.settle_screen(cx);
        }
        // what is said behind the lock waits to be read (Android's file picker and viewer count as leaving the app)
        let covered = self.covered();
        if !covered && self.toast.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.toast = None;
        }
        let width = self.screen_size.get().0;
        if width > 0.0 && ui::class(width) != self.layout {
            self.cross(ui::class(width), cx);
        }
        if let Some(dy) = self.anchor_dy.take() {
            if let Some((key, _)) = self.anchor.take() {
                cx.scroll_by(&ui::scroll_id(&key), dy);
            }
        }
        self.want_usage(cx);
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        if let Some(key) = self.open_chat().cloned() {
            for (entry, id) in wanted {
                self.ask_picture(key.clone(), entry, id, false, cx);
            }
        }
    }

    fn on_host(&mut self, event: PluginEvent, cx: &mut Cx) -> bool {
        self.host_event(event, cx);
        self.widget_unlock(cx);
        self.publish_widget(cx);
        self.settle_screen(cx);
        self.watch();
        true
    }

    fn back(&self) -> Option<Action> {
        self.plain_back()
    }

    fn back_drag(&mut self, event: BackDrag, cx: &mut Cx) -> bool {
        self.acted(cx);
        // the swipe back from the edge closes the picture or the file; the chat under it stays where it is
        if self.viewer.is_some() || self.reader.is_some() {
            if matches!(event, BackDrag::Commit { .. }) {
                (self.viewer, self.reader) = (None, None);
            }
            return true;
        }
        let moved = self.nav.back_drag(event, cx);
        self.watch();
        moved
    }

    fn caret_editing() -> bool {
        true
    }

    fn on_edit(&mut self, field: &str, edit: Edit, cx: &mut Cx) -> bool {
        if field.starts_with("reply:") {
            if !self.reply.as_ref().is_some_and(|r| ui::field_id(&r.key) == field) {
                return false;
            }
            self.acted(cx);
            return self.reply.as_mut().is_some_and(|r| edit.apply(&mut r.text));
        }
        let Some(key) = field.strip_prefix("composer:").and_then(Key::parse) else { return false };
        self.focus = 2;
        self.acted(cx);
        let changed = edit.apply(self.drafts.entry(key).or_default());
        self.sync_slash(cx);
        changed
    }

    fn on_input(&mut self, field: &str, input: Input, cx: &mut Cx) -> bool {
        self.acted(cx);
        // a typed answer is one line on the Mac: Return keeps the keyboard and adds nothing
        if input == Input::Submit && field.starts_with("reply:") {
            return true;
        }
        // Return makes a new line: a message is sent with its button, or with Shift+Return on a hardware keyboard
        if input == Input::Submit && field.starts_with("composer:") {
            if !SHIFT_HELD.get() {
                cx.insert_newline();
            } else if self.send_shown() {
                self.update(Action::Send, cx);
            }
            return true;
        }
        false
    }

    fn return_key(&self, _field: &str) -> ReturnKey {
        ReturnKey::Return
    }

    /// The message box is prose, but it goes to a terminal: no curly quotes and no dash made of "--". A command
    /// name being typed after "/" is taken as it is.
    fn input_traits(&self, field: &str) -> InputTraits {
        let draft = field.strip_prefix("composer:").and_then(Key::parse).and_then(|k| self.drafts.get(&k));
        if draft.is_some_and(|d| slash_query(d).is_some()) {
            InputTraits::PLAIN
        } else {
            InputTraits { smart_punctuation: false, ..InputTraits::default() }
        }
    }

    fn dark(&self) -> bool {
        match self.settings.look {
            Look::System => self.system_dark,
            Look::Dark => true,
            Look::Light => false,
        }
    }

    fn fonts() -> Option<FontSource> {
        Some(
            FontSource::new(include_bytes!("../assets/fonts/Inter-Regular.otf"), Some(include_bytes!("../assets/fonts/Inter-SemiBold.otf")))
                .with_mono(include_bytes!("../assets/fonts/JetBrainsMonoNL-Regular.ttf"), Some(include_bytes!("../assets/fonts/JetBrainsMonoNL-Bold.ttf"))),
        )
    }

    fn plugins() -> Plugins {
        Plugins::builtin()
            .with(rustcanvas_plugin_qr::Qr::new())
            .with(rustcanvas_plugin_secure::Secure::new())
            .with(rustcanvas_plugin_biometric::Biometric::new())
            .with(rustcanvas_plugin_push::Push::new())
            .with(photos::Photos::default())
            .with(stt::Stt::default())
            .with(notes::Notes::default())
            .with(secret::SecretInput::default())
            .with(remote::Remote::default())
            .with(review::Review::default())
            .with(analytics::Analytics::new())
            .with(unlock::Unlock::default())
            .with(widget::Widget::default())
    }

    fn screen(&self) -> String {
        match self.nav.top() {
            Screen::Home => format!("{:?}", self.tab),
            Screen::Master(..) => "Workers".into(),
            Screen::Chat(_) => "Chat".into(),
            Screen::Pairing => "Pairing".into(),
            Screen::Paired(_) => "Paired".into(),
            Screen::PairFail(_) => "PairFail".into(),
            Screen::Consent => "Consent".into(),
            Screen::Update(_) => "Update".into(),
            Screen::Mac(_) => "Mac".into(),
            Screen::Item(..) => "Item".into(),
            Screen::Done(..) => "Done".into(),
        }
    }

    fn state(&self) -> Value {
        json!({
            "screen": self.screen(),
            "sample": self.sample.is_some(),
            "macs": self.macs.iter().map(|m| json!({"name": m.saved.name, "net": format!("{:?}", m.net), "mode": m.saved.mode, "masters": m.saved.masters.len(),
                "asks": m.saved.masters.iter().flat_map(|w| &w.panes).filter(|p| p.ask.is_some()).count()})).collect::<Vec<_>>(),
        })
    }

    /// `-autoplay N`, for screenshots of screens that need several taps: 1 opens the sample data.
    fn autoplay(&mut self, n: u32, cx: &mut Cx) {
        ui::autoplay(self, n, cx);
    }

    fn action_id(a: &Action) -> String {
        use Action as A;
        match a {
            A::Tab(t) => format!("tab:{t:?}").to_lowercase(),
            A::Back => "back".into(),
            A::Pair => "pair".into(),
            A::Sample => "sample".into(),
            A::LeaveSample => "leave-sample".into(),
            A::OpenMaster(m, w) => format!("master:{m}/{w}"),
            A::Workers(m, w) => format!("workers:{m}/{w}"),
            A::OpenChat(k) => format!("chat:{}", k.id()),
            A::OpenItem(m, w, i) => format!("item:{m}/{w}/{i}"),
            A::OpenDone(m, w, n) => format!("done:{m}/{w}/{n}"),
            A::ViewPic(name) => format!("view:{name}"),
            A::ZoomPic => "zoom-pic".into(),
            A::ClosePic => "close-pic".into(),
            A::SavePic => "save-pic".into(),
            A::CloseDoc => "close-doc".into(),
            A::ShareDoc => "share-doc".into(),
            A::GoPic(at) => format!("pic:{at}"),
            A::OpenLink(to) => format!("link:{to}"),
            A::AskMaster(m, w, i) => format!("ask-master:{m}/{w}/{i}"),
            A::Answer(n, ask) => format!("answer:{n}:{ask}"),
            A::Key(k, Some(ask)) => format!("key:{k}:{ask}"),
            A::Key(k, None) => format!("key:{k}"),
            A::Other(ask) => format!("other:{ask}"),
            A::Reply(n, ask) => format!("reply:{n}:{ask}"),
            A::Turn(by, ask) => format!("turn:{by}:{ask}"),
            A::Send => "send".into(),
            A::Commands => "commands".into(),
            A::Attach => "add".into(),
            A::Mic => "dictate".into(),
            A::DictationDownload => "dictation-download".into(),
            A::DictationCancel => "dictation-cancel".into(),
            A::DictationDelete => "dictation-delete".into(),
            A::Unlock(k) => format!("unlock:{}", k.id()),
            A::IdleMinutes(n) => format!("idle:{n}"),
            A::Pick(n) => format!("pick:{n}"),
            A::CloseSheet => "close".into(),
            A::AddPhoto => "photo".into(),
            A::DropPhoto(n) => format!("drop-photo:{n}"),
            A::AddFile => "add-file".into(),
            A::DropFile(n) => format!("drop-file:{n}"),
            A::CancelUpload(n) => format!("cancel-upload:{n}"),
            A::OpenFile(o, i, id) => format!("open-file:{o}:{i}:{id}"),
            A::Stop(k) => format!("stop:{}", k.id()),
            A::Recall(n) => format!("recall:{n}"),
            A::Models(k) => format!("models:{}", k.id()),
            A::PickModel(n) => format!("model:{n}"),
            A::PickEffort(e) => format!("effort:{e}"),
            A::MoreModels => "more-models".into(),
            A::UseModel => "use-model".into(),
            A::Accounts(k) => format!("accounts:{}", k.id()),
            A::PickAccount(n) => format!("account:{n}"),
            A::SwitchAccount(running) => format!("switch-account:{running}"),
            A::CancelSwitch => "cancel-switch".into(),
            A::Expand(id) => format!("expand:{id}"),
            A::LoadOlder => "older".into(),
            A::Retry(m) => format!("retry:{m}"),
            A::ItemsOf(Some((m, w))) => format!("items-of:{m}/{w}"),
            A::ItemsOf(None) => "items-of:all".into(),
            A::OpenMac(m) => format!("mac:{m}"),
            A::Forget(m) => format!("forget:{m}"),
            A::ViewOnly(m) => format!("view-only:{m}"),
            A::Confirm => "confirm".into(),
            A::DiscardAndSend(k, t) => format!("discard-send:{t}@{}/{}/{}", k.mac, k.master, k.pane),
            A::Toggle(s) => format!("toggle:{s:?}").to_lowercase(),
            A::Look => "look".into(),
            A::OpenPaired(m) => format!("open-paired:{m}"),
            A::Consent(y) => format!("consent:{y}"),
            A::ReadOnly(m) => format!("read-only:{m}"),
            A::Privacy => "privacy".into(),
            A::Help => "help".into(),
            A::Terms => "terms".into(),
            A::Subscribe => "subscribe".into(),
            A::PickPlan(p) => format!("plan:{}", p.id()),
            A::Buy => "buy".into(),
            A::Restore => "restore".into(),
            A::ManageSubscription => "manage-subscription".into(),
            A::Redeem => "redeem".into(),
            A::Rate => "rate".into(),
            A::Diagnostics => "diagnostics".into(),
            A::CopyInstall => "copy-install".into(),
            A::ShareInstall => "share-install".into(),
            A::Banner => "banner".into(),
            A::UnlockMac(m) => format!("unlock-mac:{m}"),
            A::ForgetPassword(m) => format!("forget-password:{m}"),
            A::Sidebar => "sidebar".into(),
            A::Needs => "needs".into(),
            A::Usage(m, w) => format!("usage:{m}/{w}"),
            A::RefreshUsage => "refresh-usage".into(),
            A::Suggestion(k, turn) => format!("suggest:{turn}@{}/{}/{}", k.mac, k.master, k.pane),
            A::Noop => "noop".into(),
            A::MastersColumn => "masters-column".into(),
        }
    }

    fn parse_action(id: &str) -> Option<Action> {
        use Action as A;
        let (name, arg) = id.trim().split_once(':').unwrap_or((id.trim(), ""));
        let arg_s = || arg.to_string();
        Some(match name {
            "tab" => A::Tab(match arg {
                "masters" => Tab::Masters,
                "items" => Tab::Items,
                "settings" => Tab::Settings,
                _ => return None,
            }),
            "back" => A::Back,
            "pair" => A::Pair,
            "sample" => A::Sample,
            "masters-column" => A::MastersColumn,
            "leave-sample" => A::LeaveSample,
            "master" => arg.split_once('/').map(|(m, w)| A::OpenMaster(m.into(), w.into()))?,
            "workers" => arg.split_once('/').map(|(m, w)| A::Workers(m.into(), w.into()))?,
            "chat" => A::OpenChat(Key::parse(arg)?),
            "view" => A::ViewPic(arg.into()),
            "zoom-pic" => A::ZoomPic,
            "close-pic" => A::ClosePic,
            "save-pic" => A::SavePic,
            "close-doc" => A::CloseDoc,
            "share-doc" => A::ShareDoc,
            "pic" => A::GoPic(arg.parse().ok()?),
            "link" => A::OpenLink(arg.into()),
            "item" | "ask-master" => {
                let (m, rest) = arg.split_once('/')?;
                let (w, i) = rest.split_once('/')?;
                let (m, w, i) = (m.into(), w.into(), i.into());
                if name == "item" { A::OpenItem(m, w, i) } else { A::AskMaster(m, w, i) }
            }
            "done" => {
                let (m, rest) = arg.split_once('/')?;
                let (w, n) = rest.split_once('/')?;
                A::OpenDone(m.into(), w.into(), n.into())
            }
            "answer" => arg.split_once(':').and_then(|(n, ask)| Some(A::Answer(n.parse().ok()?, ask.into())))?,
            "key" => match arg.split_once(':') {
                Some((k, ask)) => A::Key(k.into(), Some(ask.into())),
                None => A::Key(arg_s(), None),
            },
            "other" => A::Other(arg_s()),
            "reply" => arg.split_once(':').and_then(|(n, ask)| Some(A::Reply(n.parse().ok()?, ask.into())))?,
            "turn" => arg.split_once(':').and_then(|(n, ask)| Some(A::Turn(n.parse().ok()?, ask.into())))?,
            "send" => A::Send,
            "commands" => A::Commands,
            "add" => A::Attach,
            "dictate" => A::Mic,
            "dictation-download" => A::DictationDownload,
            "dictation-cancel" => A::DictationCancel,
            "dictation-delete" => A::DictationDelete,
            "unlock" => A::Unlock(Key::parse(arg)?),
            "idle" => A::IdleMinutes(arg.parse().ok()?),
            "pick" => A::Pick(arg.parse().ok()?),
            "close" => A::CloseSheet,
            "photo" => A::AddPhoto,
            "drop-photo" => A::DropPhoto(arg.parse().ok()?),
            "add-file" => A::AddFile,
            "drop-file" => A::DropFile(arg.parse().ok()?),
            "cancel-upload" => A::CancelUpload(arg.parse().ok()?),
            "open-file" => {
                let (o, rest) = arg.split_once(':')?;
                let (i, id) = rest.split_once(':')?;
                A::OpenFile(o.parse().ok()?, i.parse().ok()?, id.into())
            }
            "stop" => A::Stop(Key::parse(arg)?),
            "recall" => A::Recall(arg.parse().ok()?),
            "models" => A::Models(Key::parse(arg)?),
            "model" => A::PickModel(arg.parse().ok()?),
            "effort" => A::PickEffort(arg.into()),
            "more-models" => A::MoreModels,
            "use-model" => A::UseModel,
            "accounts" => A::Accounts(Key::parse(arg)?),
            "account" => A::PickAccount(arg.parse().ok()?),
            "switch-account" => A::SwitchAccount(arg_s()),
            "cancel-switch" => A::CancelSwitch,
            "expand" => A::Expand(arg_s()),
            "older" => A::LoadOlder,
            "retry" => A::Retry(arg_s()),
            "items-of" if arg == "all" => A::ItemsOf(None),
            "items-of" => arg.split_once('/').map(|(m, w)| A::ItemsOf(Some((m.into(), w.into()))))?,
            "mac" => A::OpenMac(arg_s()),
            "forget" => A::Forget(arg_s()),
            "view-only" => A::ViewOnly(arg_s()),
            "confirm" => A::Confirm,
            "discard-send" => {
                let (token, key) = arg.split_once('@')?;
                A::DiscardAndSend(Key::parse(key)?, token.into())
            }
            "suggest" => {
                let (turn, key) = arg.split_once('@')?;
                A::Suggestion(Key::parse(key)?, turn.parse().ok()?)
            }
            "toggle" => A::Toggle(match arg {
                "faceid" => Switch::FaceId,
                "notify" => Switch::Notify,
                "notifyworkers" => Switch::NotifyWorkers,
                "notifymaster" => Switch::NotifyMaster,
                _ => return None,
            }),
            "look" => A::Look,
            "open-paired" => A::OpenPaired(arg_s()),
            "consent" => A::Consent(arg.parse().ok()?),
            "read-only" => A::ReadOnly(arg_s()),
            "privacy" => A::Privacy,
            "help" => A::Help,
            "terms" => A::Terms,
            "subscribe" => A::Subscribe,
            "plan" => A::PickPlan(match arg {
                "yearly" => remote::Plan::Yearly,
                "monthly" => remote::Plan::Monthly,
                _ => return None,
            }),
            "buy" => A::Buy,
            "restore" => A::Restore,
            "manage-subscription" => A::ManageSubscription,
            "redeem" => A::Redeem,
            "rate" => A::Rate,
            "diagnostics" => A::Diagnostics,
            "copy-install" => A::CopyInstall,
            "share-install" => A::ShareInstall,
            "banner" => A::Banner,
            "unlock-mac" => A::UnlockMac(arg_s()),
            "forget-password" => A::ForgetPassword(arg_s()),
            "sidebar" => A::Sidebar,
            "needs" => A::Needs,
            "usage" => arg.split_once('/').map(|(m, w)| A::Usage(m.into(), w.into()))?,
            "refresh-usage" => A::RefreshUsage,
            "noop" => A::Noop,
            _ => return None,
        })
    }
}

impl Phone {
    /// What goes back, or closes what is over the screen.
    fn plain_back(&self) -> Option<Action> {
        if self.reader.is_some() {
            return Some(Action::CloseDoc);
        }
        if self.viewer.is_some() {
            return Some(Action::ClosePic);
        }
        if self.sheet.is_some() {
            return Some(Action::CloseSheet);
        }
        if self.sidebar {
            return Some(Action::Sidebar);
        }
        // columns stand side by side: nothing to go back to
        (self.nav.can_pop() && !ui::wide(self, self.screen_size.get().0)).then_some(Action::Back)
    }

    /// In the background, or behind the check that covers the app.
    fn covered(&self) -> bool {
        self.away || matches!(self.guarded, Some((_, Guarded::Resume)))
    }

    // ---- lookups --------------------------------------------------------------------------------------------------------------------

    pub fn mac(&self, id: &str) -> Option<&Mac> {
        self.macs.iter().find(|m| m.saved.id == id)
    }
    fn mac_mut(&mut self, id: &str) -> Option<&mut Mac> {
        self.macs.iter_mut().find(|m| m.saved.id == id)
    }
    pub fn pane(&self, k: &Key) -> Option<(&Mac, &Master, &Pane)> {
        let mac = self.mac(&k.mac)?;
        let master = mac.master(&k.master)?;
        Some((mac, master, master.pane(k.pane)?))
    }
    /// The master picked in the Open items tab.
    pub fn items_pick(&self) -> Option<&store::ItemsPick> {
        if self.sample.is_some() { self.demo_pick.as_ref() } else { self.items_pick.as_ref() }
    }

    /// The code being paired offers the relay.
    pub fn pairing_anywhere(&self) -> bool {
        self.pairing.as_ref().is_some_and(|p| p.anywhere)
    }

    /// Whether `url` is the relay this app was built with.
    pub(crate) fn ours(&self, url: Option<&str>) -> bool {
        url.is_some() && url == self.relay.as_deref()
    }

    /// The Mac names a relay this app cannot use: nothing is connected or sent there.
    pub fn other_relay(&self, mac: &Mac) -> bool {
        let named = [mac.saved.remote.as_ref().map(|r| r.url.as_str()), mac.saved.relay.as_deref()];
        named.into_iter().flatten().any(|url| !self.ours(Some(url)))
    }

    pub fn sample_on(&self) -> bool {
        self.sample.is_some()
    }

    /// Every open question, the longest waiting first.
    pub fn asks(&self) -> Vec<(Key, &Mac, &Master, &Pane)> {
        let now = now_ms();
        let mut all: Vec<(Key, &Mac, &Master, &Pane)> = self
            .macs
            .iter()
            .filter(|m| m.net != Net::Unpaired)
            .flat_map(|mac| mac.saved.masters.iter().flat_map(move |w| w.panes.iter().filter(|p| p.ask.is_some()).map(move |p| (Key::new(&mac.saved.id, &w.id, p.pane), mac, w, p))))
            .collect();
        all.sort_by_key(|(_, _, w, p)| std::cmp::Reverse(w.age(p, now)));
        all
    }

    // ---- state ----------------------------------------------------------------------------------------------------------------------

    fn save(&self) {
        let real = if self.sample.is_some() { &self.parked } else { &self.macs };
        let macs = real.iter().map(|m| m.saved.clone()).collect();
        self.store.save(&store::State { macs, settings: self.settings.clone(), consent_asked: self.consent_asked, items_pick: self.items_pick.clone(), tickets: self.tickets.clone(), review: self.review, last_action: self.last_action });
        self.stored_action.set(self.last_action.map_or(0, |a| a.boot));
    }

    /// At the first frame: the keys from the Keychain, then the links.
    fn start(&mut self, cx: &mut Cx) {
        remote::status(cx);
        analytics::app_open(cx);
        // a ticket is good at the relay that made it, and an update may have been built with another
        let relay = self.relay.clone();
        self.tickets.retain(|url, _| Some(url) == relay.as_ref());
        if std::mem::take(&mut self.fresh) {
            let token = rustcanvas_plugin_secure::get(cx, DEVICE_INDEX, Scope::App);
            self.secure.insert(token, DEVICE_INDEX.into());
            for key in [PUSH_KEYS, PUSH_PREFS, PUSH_TICKET, widget::MACS] {
                rustcanvas_plugin_secure::delete(cx, key, Scope::Shared);
            }
        }
        for i in 0..self.macs.len() {
            let id = self.macs[i].saved.id.clone();
            let token = rustcanvas_plugin_secure::get(cx, &format!("device.{id}"), Scope::App);
            self.secure.insert(token, id);
        }
        if self.settings.notify {
            rustcanvas_plugin_push::register(cx, false);
        }
    }

    fn connect(&mut self, id: &str) {
        let conn = self.next_conn;
        self.next_conn += 1;
        let (local_only, relay_only) = (self.local_only, self.relay_only);
        let mailbox = self.mailbox.clone();
        let (pass, relay) = (self.pass.clone(), self.relay.clone());
        let name = device_name(self.android);
        let Some(mac) = self.mac_mut(id) else { return };
        let Some(key) = mac.key.clone() else { return };
        let addrs = mac.saved.addrs.iter().filter(|a| !local_only || wire::is_local(a)).cloned().collect();
        let remote = mac.saved.remote.clone().filter(|_| !local_only);
        let spec = Spec { conn, addrs, remote, relay, pass, relay_only, start: Start::Paired { device: mac.saved.device.clone(), key }, name, probe: false };
        mac.net = Net::Connecting;
        mac.ready = false;
        mac.link = Some(Link::open(spec, mailbox));
    }

    fn disconnect_all(&mut self) {
        for m in &mut self.macs {
            m.link = None;
            // nothing of the screen is known without a connection
            (m.ready, m.screen) = (false, None);
        }
    }

    /// The push key of every paired Mac. While the sample is shown they are the parked ones: the sample never changes what is stored.
    pub fn push_keys(&self) -> Vec<Value> {
        let real = if self.sample.is_some() { &self.parked } else { &self.macs };
        real.iter().filter_map(|m| m.key.as_ref().map(|k| json!({"mac": m.saved.id, "key": B64.encode(wire::push_key(k))}))).collect()
    }

    /// The notification extension gets the push key of every Mac, never the device keys; and which kinds to keep quiet.
    fn share_push_keys(&mut self, cx: &mut Cx) {
        let keys = self.push_keys();
        rustcanvas_plugin_secure::set(cx, PUSH_KEYS, &Value::Array(keys).to_string(), Scope::Shared);
        let prefs = json!({"workers": self.settings.notify_workers, "master": self.settings.notify_master}).to_string();
        rustcanvas_plugin_secure::set(cx, PUSH_PREFS, &prefs, Scope::Shared);
        let real = if self.sample.is_some() { &self.parked } else { &self.macs };
        let ids: Vec<&str> = real.iter().map(|m| m.saved.id.as_str()).collect();
        rustcanvas_plugin_secure::set(cx, DEVICE_INDEX, &json!(ids).to_string(), Scope::App);
    }

    /// What is typed as an answer to this question, while its text field is open.
    pub fn typed(&self, key: &Key, question: &str) -> Option<&str> {
        self.reply.as_ref().filter(|r| r.key == *key && r.question == question).map(|r| r.text.as_str())
    }

    /// The answer to this question is on its way.
    pub fn answering(&self, key: &Key, ask: &str) -> bool {
        self.answering.as_ref().is_some_and(|(k, a)| k == key && a == ask)
    }

    // ---- requests -------------------------------------------------------------------------------------------------------------------

    fn request(&mut self, mac: &str, mut req: Value, what: Pending, cx: &mut Cx) {
        let rid = self.next_rid;
        self.next_rid += 1;
        req["rid"] = rid.into();
        self.pending.insert(rid, (mac.to_string(), what));
        let Some(m) = self.macs.iter().find(|m| m.saved.id == mac) else { return };
        if m.sample {
            let now = now_ms();
            let Some(sample) = &mut self.sample else { return };
            let done = sample.request(mac, &req, now);
            if let Some(state) = done.changed {
                self.on_message(mac, json!({"ev": "master", "master": state}), cx);
            }
            if let Some((ms, window, pane)) = done.later {
                self.sample_later(ms, json!({"window": window, "pane": pane}));
            }
            self.on_message(mac, done.reply, cx);
        } else if let (Some(link), Net::Online) = (&m.link, m.net) {
            link.send(Cmd::Send(req));
        } else {
            if let Some((_, Pending::Send(_))) = self.pending.remove(&rid) {
                self.unsend(rid);
            }
            self.answering = None;
            self.say("Your Mac is not answering. Nothing was sent.", cx);
        }
    }

    pub fn say(&mut self, text: &str, cx: &mut Cx) {
        self.toast = Some((text.to_string(), cx.now + 3500));
        cx.animate(3600.0);
        cx.announce(text);
    }

    fn fetch_chat(&mut self, key: Key, cx: &mut Cx) {
        let Some((mac, _, pane)) = self.pane(&key) else { return };
        if mac.net != Net::Online {
            return;
        }
        let (has_feed, chat) = (pane.chat, self.chats.get(&key));
        if chat.is_some_and(|c| c.loading) {
            return;
        }
        let after = chat.and_then(|c| c.offset);
        let id = key.mac.clone();
        self.chats.entry(key.clone()).or_default().loading = true;
        if has_feed {
            let mut req = json!({"op": "feed", "master": key.master, "pane": key.pane});
            if let Some(a) = after {
                req["after"] = a.into();
            }
            self.request(&id, req, Pending::Feed { key, older: false }, cx);
        } else {
            self.request(&id, json!({"op": "screen", "master": key.master, "pane": key.pane, "lines": 100}), Pending::Screen(key), cx);
        }
    }

    /// The view saw a picture it does not have: it is asked for at the next tick, unless it is on its way or the Mac is away.
    pub(crate) fn want_picture(&self, ui: &mut Ui<Action>, entry: (u64, u64), id: &str) {
        let Some(key) = self.open_chat() else { return };
        if self.asking(key, id) || !self.mac(&key.mac).is_some_and(|m| m.net == Net::Online) {
            return;
        }
        self.wanted.borrow_mut().push((entry, id.to_string()));
        ui.animate_until(self.now + 100);
    }

    fn asking(&self, key: &Key, id: &str) -> bool {
        self.pending.values().any(|(_, p)| matches!(p, Pending::Pic { key: k, id: x, .. } if k == key && x == id))
    }

    /// The Mac finds the picture again in its transcript, by the entry and the id: no file is named.
    fn ask_picture(&mut self, key: Key, (o, i): (u64, u64), id: String, open: bool, cx: &mut Cx) {
        if self.asking(&key, &id) || !self.mac(&key.mac).is_some_and(|m| m.net == Net::Online) {
            return;
        }
        let (mac, req) = (key.mac.clone(), json!({"op": "pic", "master": key.master, "pane": key.pane, "o": o, "i": i, "pic": id}));
        self.request(&mac, req, Pending::Pic { key, id, open }, cx);
    }

    /// The set of the picture on the full screen, as its chat has it now.
    pub(crate) fn gallery(&self) -> Vec<ui::Shot<'_>> {
        let Some(v) = &self.viewer else { return Vec::new() };
        self.chats.get(&v.key).map(|c| ui::gallery(c, v.entry, &self.pictures)).unwrap_or_default()
    }

    /// The name and size a picture of a chat is drawn with full screen: the source's own pixels once they are here, else the light copy.
    pub(crate) fn drawn<'a>(&'a self, key: &Key, shot: &'a pictures::Listed) -> Option<(&'a str, (u32, u32))> {
        let full = self.full.as_ref().filter(|f| f.key == *key && f.id == shot.id).map(|f| &f.name);
        let name = full.or(shot.name.as_ref())?;
        self.pictures.get(name).filter(|s| s.0 > 0).map(|s| (name.as_str(), *s))
    }

    /// The picture on the full screen as base64: the source's own pixels once they are here, else the light copy.
    fn viewed_data(&self) -> Option<&str> {
        let v = self.viewer.as_ref()?;
        let (_, shot) = self.gallery().into_iter().find(|(_, s)| s.of() == v.of)?;
        match self.full.as_ref().filter(|f| f.key == v.key && !shot.id.is_empty() && f.id == shot.id) {
            Some(full) => Some(&full.d),
            None => shot.d,
        }
    }

    /// The name of the picture on the full screen; None while it is not here yet.
    pub fn viewed(&self) -> Option<String> {
        let v = self.viewer.as_ref()?;
        self.gallery().iter().find(|(_, s)| s.of() == v.of).and_then(|(_, s)| self.drawn(&v.key, s).map(|d| d.0.to_string()))
    }

    fn viewed_size(&self) -> Option<(u32, u32)> {
        self.viewed().and_then(|name| self.pictures.get(&name).copied())
    }

    /// Another picture of the set on the full screen.
    fn go_picture(&mut self, at: usize, cx: &mut Cx) {
        let Some((entry, of)) = self.gallery().get(at).map(|(e, s)| (*e, s.of().to_string())) else { return };
        if let Some(v) = self.viewer.as_mut().filter(|v| v.of != of) {
            v.show(entry, of);
            self.ask_full(cx);
        }
    }

    /// The viewer is on a picture the chat holds a light copy of: the one with the source's pixels is asked for and shown in its place. The
    /// light copy stays on screen until it arrives, and for good with a Mac that cannot send it. One is asked for at a time, so that swiping
    /// past a row does not fetch it all.
    fn ask_full(&mut self, cx: &mut Cx) {
        let Some(v) = &self.viewer else { return };
        let key = v.key.clone();
        let found = self.gallery().iter().find(|(_, s)| s.of() == v.of).map(|((o, i), s)| (*o, *i, s.id.to_string()));
        let Some((o, i, id)) = found.filter(|(.., id)| !id.is_empty()) else { return };
        if self.full.as_ref().is_some_and(|f| f.key == key && f.id == id) {
            return;
        }
        let asked = self.pending.values().any(|(_, p)| matches!(p, Pending::Full { .. }));
        if asked || !self.mac(&key.mac).is_some_and(|m| m.net == Net::Online) {
            return;
        }
        let (mac, req) = (key.mac.clone(), json!({"op": "pic", "master": key.master, "pane": key.pane, "o": o, "i": i, "pic": id, "full": true}));
        self.request(&mac, req, Pending::Full { key, id }, cx);
    }

    /// The full picture arrived: it takes the place of the one kept before.
    fn keep_full(&mut self, key: Key, id: String, d: &str, cx: &mut Cx) {
        // late, after the swipe went on: it must not push out the one of the picture now shown
        let on_screen = |f: &pictures::Full| self.viewer.as_ref().is_some_and(|v| v.key == f.key && v.of == f.id && v.of != id);
        if self.full.as_ref().is_some_and(on_screen) {
            return;
        }
        let name = format!("full:{}.{id}", key.pane);
        let Some(size) = pictures::png_of(d).and_then(|png| cx.put_image(name.clone(), png)) else { return };
        let shown = self.viewer.as_ref().is_some_and(|v| v.key == key && v.of == id);
        if let Some(old) = self.full.replace(pictures::Full { key, id, name: name.clone(), d: d.to_string() }).filter(|old| old.name != name) {
            cx.remove_image(old.name.clone());
            self.pictures.remove(&old.name);
        }
        self.pictures.insert(name, size);
        if let Some(v) = self.viewer.as_mut().filter(|_| shown) {
            v.hold(size, v.area.get());
        }
    }

    /// The name the canvas draws picture `id` of a chat by, once it is here.
    fn picture_named(&self, key: &Key, id: &str) -> Option<String> {
        self.chats.get(key)?.items.iter().rev().find_map(|e| pictures::listed(e).into_iter().find(|p| p.id == id)?.name)
    }

    /// A tap on a link of an answer that names a picture: shown, or asked for first.
    fn open_picture_link(&mut self, to: &str, cx: &mut Cx) -> bool {
        let Some(key) = self.open_chat().cloned() else { return false };
        let found = self.chats.get(&key).and_then(|c| {
            c.items.iter().rev().find_map(|e| pictures::listed(e).into_iter().find(|p| p.path == Some(to)).map(|p| ((e.o, e.i), p.id.to_string(), p.name)))
        });
        let Some((entry, id, name)) = found else { return false };
        match name.or_else(|| self.picture_named(&key, &id)) {
            Some(name) => self.act(Action::ViewPic(name), cx),
            None => self.ask_picture(key, entry, id, true, cx),
        }
        true
    }

    /// The chat on screen, if any (on a tablet too: it is the top of the stack).
    pub fn open_chat(&self) -> Option<&Key> {
        match self.nav.top() {
            Screen::Chat(k) => Some(k),
            _ => None,
        }
    }

    // ---- columns --------------------------------------------------------------------------------------------------------------------

    /// The width shows more than one column.
    fn columns(&self) -> bool {
        self.layout > 1
    }

    /// The place the columns are about.
    pub(crate) fn shown_tab(&self) -> Tab {
        match self.nav.top() {
            Screen::Item(..) => Tab::Items,
            Screen::Mac(_) => Tab::Settings,
            Screen::Master(..) | Screen::Chat(_) | Screen::Done(..) => Tab::Masters,
            _ => self.tab,
        }
    }

    /// The pane of the chat column.
    pub(crate) fn shown_pane(&self) -> Option<Key> {
        self.open_chat().cloned()
    }

    /// The window whose workers the middle column lists, as (mac, master).
    pub(crate) fn shown_window(&self) -> Option<(String, String)> {
        let open = self.nav.stack().iter().rev().find_map(|s| match s {
            Screen::Chat(k) => Some((k.mac.clone(), k.master.clone())),
            Screen::Master(m, w) | Screen::Done(m, w, _) => Some((m.clone(), w.clone())),
            _ => None,
        });
        open.filter(|(m, w)| self.mac(m).is_some_and(|m| m.master(w).is_some())).or_else(|| self.first_window())
    }

    /// The window of the question that waits longest, else the first one.
    fn first_window(&self) -> Option<(String, String)> {
        let ask = self.asks().first().map(|(k, ..)| (k.mac.clone(), k.master.clone()));
        ask.or_else(|| self.macs.iter().find_map(|m| m.saved.masters.first().map(|w| (m.saved.id.clone(), w.id.clone()))))
    }

    /// The open item beside the list: the one opened, else the first.
    pub(crate) fn shown_item(&self) -> Option<(String, String, String)> {
        match self.nav.top() {
            Screen::Item(m, w, i) => Some((m.clone(), w.clone(), i.clone())),
            _ => ui::first_item(self),
        }
    }

    /// The Mac beside the settings: the one opened, else the first.
    pub(crate) fn shown_mac(&self) -> Option<String> {
        match self.nav.top() {
            Screen::Mac(m) => Some(m.clone()),
            _ => self.macs.first().map(|m| m.saved.id.clone()),
        }
    }

    /// Questions that wait in other windows than this one.
    pub(crate) fn asks_elsewhere(&self, window: Option<&(String, String)>) -> usize {
        self.asks().iter().filter(|(k, ..)| window.is_none_or(|(m, w)| k.mac != *m || k.master != *w)).count()
    }

    fn master_key(&self, mac: &str, master: &str) -> Option<Key> {
        let pane = self.mac(mac)?.master(master)?.master_pane;
        Some(Key::new(mac, master, pane))
    }

    /// In columns the chat beside the lists is a real chat on the stack, so that writing and answering work as on the phone.
    /// Nothing is prompted for here: a session nobody tapped shows its lock.
    fn fill_columns(&mut self, cx: &mut Cx) {
        if !self.columns() || self.shown_tab() != Tab::Masters {
            return;
        }
        let window = match self.nav.top() {
            Screen::Home => None,
            Screen::Master(m, w) => Some((m.clone(), w.clone())),
            _ => return,
        };
        // a master's chat or a tap on a master is about its own pane; else what was shown last, or who waits
        let key = match &window {
            Some((m, w)) => self.master_key(m, w),
            None => {
                let last = self.sel.clone().filter(|k| self.pane(k).is_some());
                last.or_else(|| self.asks().first().map(|a| a.0.clone())).or_else(|| self.first_window().and_then(|(m, w)| self.master_key(&m, &w)))
            }
        };
        let Some(key) = key.filter(|k| self.pane(k).is_some()) else { return };
        // a tap on a master asks for Face ID, as its screen does on the phone
        let tapped = window.is_some() && self.session != self.composer_key();
        if window.is_some() {
            self.nav.pop(cx);
        }
        self.nav.push(Screen::Chat(key.clone()), cx);
        if !tapped {
            self.session = Some(key.clone());
        }
        self.fetch_chat(key, cx);
    }

    /// A Done worker on its own: the stack the phone knows, Back going to the workers it came from.
    fn done_stack(&mut self, done: Screen, cx: &mut Cx) {
        let Screen::Done(mac, w, name) = done else { return };
        let chat = self.master_key(&mac, &w).map(Screen::Chat);
        while self.nav.can_pop() {
            self.nav.pop(cx);
        }
        if let Some(ch) = chat {
            self.nav.push(ch, cx);
        }
        self.nav.push(Screen::Master(mac.clone(), w.clone()), cx);
        self.nav.push(Screen::Done(mac, w, name), cx);
    }

    /// The window was resized across a breakpoint.
    fn cross(&mut self, class: u8, cx: &mut Cx) {
        let from = std::mem::replace(&mut self.layout, class);
        self.sidebar = false;
        if class == 1 {
            // a Done worker stood in the chat's place: on one screen it follows the workers, as on the phone
            if let Screen::Done(..) = self.nav.top() {
                let done = self.nav.top().clone();
                self.done_stack(done, cx);
            } else {
                // the workers screen is the middle column's, not a screen of the stack on the phone
                if self.open_chat().is_some() && self.focus < 2 {
                    while self.open_chat().is_some() {
                        self.nav.pop(cx);
                    }
                }
                while let Screen::Master(m, w) = self.nav.top().clone() {
                    self.nav.pop(cx);
                    if self.open_chat().is_none() && self.focus >= 1 {
                        if let Some(k) = self.master_key(&m, &w) {
                            self.nav.push(Screen::Chat(k), cx);
                        }
                        break;
                    }
                }
            }
            // a resize asks for nothing
            self.session = self.composer_key();
        } else if from == 1 {
            // in columns the workers are the middle column's, never a screen of their own: drop them from the stack
            let stack = self.nav.stack().to_vec();
            if stack.iter().any(|s| matches!(s, Screen::Master(..))) {
                let top = stack.last().cloned().unwrap_or(Screen::Home);
                let mut kept = vec![stack[0].clone()];
                match &top {
                    Screen::Master(m, w) => {
                        let chat = stack.iter().rev().skip(1).find(|s| matches!(s, Screen::Chat(_))).cloned();
                        if let Some(c) = chat {
                            kept.push(c);
                        } else if let Some(k) = self.master_key(m, w) {
                            kept.push(Screen::Chat(k));
                        }
                    }
                    Screen::Done(..) => {
                        if let Some(c) = stack.iter().rev().skip(1).find(|s| matches!(s, Screen::Chat(_))).cloned() {
                            kept.push(c);
                        }
                        kept.push(top.clone());
                    }
                    Screen::Chat(_) => kept.push(top.clone()),
                    Screen::Home => {}
                    _ => kept.push(top.clone()),
                }
                while self.nav.can_pop() {
                    self.nav.pop(cx);
                }
                for s in kept.into_iter().skip(1) {
                    self.nav.push(s, cx);
                }
            }
            self.focus = match self.nav.top() {
                Screen::Chat(_) | Screen::Done(..) => 2,
                Screen::Master(..) => 1,
                _ => 0,
            };
        }
        self.settle_screen(cx);
        self.watch();
    }

    /// What an action says about the column in use.
    fn used(&mut self, action: &Action) {
        use Action as A;
        self.focus = match action {
            A::Tab(_) => 0,
            A::OpenMaster(..) | A::OpenChat(_) | A::OpenDone(..) | A::Unlock(_) | A::Answer(..) | A::Key(..) | A::Other(_) | A::Reply(..) | A::Turn(..) | A::Send | A::Attach | A::Mic | A::Commands | A::AskMaster(..) | A::Models(_) | A::Accounts(_) | A::Stop(_) | A::LoadOlder | A::Expand(_) | A::Recall(_) => 2,
            _ => self.focus,
        };
        if matches!(action, A::Tab(_) | A::OpenMaster(..) | A::OpenChat(_) | A::OpenDone(..) | A::OpenMac(_) | A::Pair | A::Sample | A::LeaveSample) {
            self.sidebar = false;
        }
    }

    /// Links of the Mac whose chat is open beat every 2 seconds, for its news.
    fn watch(&self) {
        let open = self.open_chat().map(|k| k.mac.clone());
        for m in &self.macs {
            if let Some(l) = &m.link {
                l.send(Cmd::Watch(open.as_deref() == Some(m.saved.id.as_str())));
            }
        }
    }

    // ---- actions --------------------------------------------------------------------------------------------------------------------

    fn act(&mut self, action: Action, cx: &mut Cx) {
        self.used(&action);
        match action {
            Action::Sidebar => self.sidebar = !self.sidebar,
            Action::MastersColumn => (self.masters_hidden, self.sidebar) = (!self.masters_hidden, false),
            Action::Needs => cx.scroll_by("masters", 100_000.0),
            Action::Tab(t) => {
                self.tab = t;
                while self.nav.can_pop() {
                    self.nav.pop(cx);
                }
                // the switcher starts at its left end: the remembered master may be beyond the screen
                if t == Tab::Items && !std::mem::replace(&mut self.items_shown, true) {
                    if let Some(dx) = ui::reveal(self) {
                        cx.scroll_by(ui::STRIP, dx);
                    }
                }
            }
            Action::ViewPic(name) => {
                let found = self.open_chat().filter(|_| !self.locked() && self.pictures.get(&name).is_some_and(|s| s.0 > 0)).and_then(|key| {
                    let items = &self.chats.get(key)?.items;
                    let (entry, of) = items.iter().find_map(|e| {
                        pictures::listed(e).into_iter().find(|p| p.name.as_ref() == Some(&name)).map(|p| ((e.o, e.i), p.of().to_string()))
                    })?;
                    Some(pictures::Viewer::new(key.clone(), entry, of))
                });
                if let Some(v) = found {
                    cx.dismiss_keyboard();
                    self.viewer = Some(v);
                    self.ask_full(cx);
                }
            }
            Action::ZoomPic => {
                let size = self.viewed_size();
                if let Some((v, size)) = self.viewer.as_mut().zip(size) {
                    (v.zoom, v.pan) = (if v.zoom > 1.0 { 1.0 } else { 2.5 }, (0.0, 0.0));
                    v.hold(size, v.area.get());
                }
            }
            Action::GoPic(at) => self.go_picture(at, cx),
            Action::ClosePic => self.viewer = None,
            Action::SavePic => match self.viewed_data().map(str::to_string) {
                Some(d) => photos::save(cx, &d),
                None => self.say("The picture is still loading.", cx),
            },
            Action::CloseDoc => self.reader = None,
            Action::ShareDoc => {
                if let Some(d) = &self.reader {
                    photos::open(cx, &d.path, &d.name, &d.kind);
                }
            }
            Action::OpenLink(to) => {
                self.feature(analytics::Feature::OpenLink, cx);
                if links::web(&to) {
                    cx.open_url(&to);
                } else if !self.open_file_link(&to, cx) && !self.open_picture_link(&to, cx) {
                    self.open_path(&to, cx);
                }
            }
            Action::Back => {
                cx.dismiss_keyboard();
                self.sheet = None;
                self.viewer = None;
                self.reader = None;
                self.nav.pop(cx);
            }
            Action::Pair => {
                self.sheet = None;
                self.scan = Some(rustcanvas_plugin_qr::scan(cx, rustcanvas_plugin_qr::Scan { title: "Pair a Mac", hints: &["On the Mac: press Ctrl-] then m, s", &crate::native::worded("Point this phone at the code")] }));
            }
            Action::Sample => self.enter_sample(cx),
            Action::LeaveSample => self.leave_sample(cx),
            Action::OpenMaster(mac, master) => {
                if self.columns() {
                    self.tab = Tab::Masters;
                    if let Some(key) = self.master_key(&mac, &master) {
                        self.show_chat(key, cx);
                        return;
                    }
                }
                if self.mac(&mac).is_some_and(|m| m.upgrade.as_deref() == Some("mac")) && self.nav.top() == &Screen::Home {
                    self.nav.push(Screen::Update(mac), cx);
                } else if let Some(key) = self.master_key(&mac, &master) {
                    self.show_chat(key, cx);
                } else if self.nav.top() != &Screen::Master(mac.clone(), master.clone()) {
                    self.nav.push(Screen::Master(mac, master), cx);
                }
            }
            Action::Workers(mac, master) => {
                if self.columns() {
                    self.workers_open = !self.workers_open;
                    self.focus = if self.workers_open { 1 } else { 2 };
                } else if self.nav.top() != &Screen::Master(mac.clone(), master.clone()) {
                    self.nav.push(Screen::Master(mac, master), cx);
                }
            }
            Action::ReadOnly(mac) => {
                self.nav.pop(cx);
                if let Some(master) = self.mac(&mac).and_then(|m| m.saved.masters.first()).map(|w| w.id.clone()) {
                    if let Some(key) = self.master_key(&mac, &master) {
                        self.show_chat(key, cx);
                    }
                }
            }
            Action::OpenChat(key) => self.show_chat(key, cx),
            Action::OpenDone(mac, master, name) => {
                // beside the list the next one takes its place
                if self.columns() && matches!(self.nav.top(), Screen::Done(..)) {
                    self.nav.pop(cx);
                }
                self.nav.push(Screen::Done(mac, master, name), cx)
            }
            Action::OpenItem(mac, master, id) => {
                // beside the list the next one takes its place
                if self.columns() && matches!(self.nav.top(), Screen::Item(..)) {
                    self.nav.pop(cx);
                }
                self.nav.push(Screen::Item(mac, master, id), cx)
            }
            Action::AskMaster(mac, master, id) => {
                let Some(pane) = self.mac(&mac).and_then(|m| m.master(&master)).map(|w| w.master_pane) else { return };
                let key = Key::new(&mac, &master, pane);
                if self.pane(&key).is_none() {
                    return self.say("The master of this item is not running.", cx);
                }
                let draft = self.drafts.entry(key.clone()).or_default();
                if !draft.split_whitespace().any(|w| w == id) {
                    let kept = draft.trim_end();
                    *draft = if kept.is_empty() { format!("{id} ") } else { format!("{kept} {id} ") };
                }
                self.typing = Some(key.clone());
                self.show_chat(key, cx);
            }
            Action::Answer(choice, ask) => {
                let Some(key) = self.open_chat().cloned() else { return };
                self.deed(Deed::Answer { key, ask, choice, text: None }, cx);
            }
            Action::Other(ask) => {
                let Some(key) = self.open_chat().cloned() else { return };
                let shown = self.pane(&key).and_then(|(_, _, p)| p.ask.as_ref()).filter(|a| a.id == ask).and_then(|a| a.form.as_ref());
                match shown.map(|f| (f.question.clone(), f.text.clone())) {
                    Some((question, text)) => {
                        cx.focus_field(&ui::field_id(&key));
                        self.reply = Some(Reply { key, question, text });
                    }
                    None => {
                        self.reply = None;
                        cx.dismiss_keyboard();
                    }
                }
            }
            Action::Reply(choice, ask) => {
                let Some(key) = self.open_chat().cloned() else { return };
                let Some(text) = self.reply.as_ref().filter(|r| r.key == key).map(|r| r.text.trim().to_string()) else { return };
                let shown = self.pane(&key).and_then(|(_, _, p)| p.ask.as_ref()).filter(|a| a.id == ask).and_then(|a| a.form.as_ref());
                if !shown.is_some_and(|f| ui::sendable(f, &text)) {
                    return;
                }
                cx.dismiss_keyboard();
                self.deed(Deed::Answer { key, ask, choice, text: Some(text) }, cx);
            }
            Action::Turn(by, ask) => {
                let Some(key) = self.open_chat().cloned() else { return };
                let Some(keys) = self.pane(&key).and_then(|(_, _, p)| p.ask.as_ref()).filter(|a| a.id == ask).and_then(|a| turn_keys(a, by)) else { return };
                self.deed(Deed::Keys { key, ask: Some(ask), keys }, cx);
            }
            Action::Key(k, ask) => {
                let Some(key) = self.open_chat().cloned() else { return };
                self.deed(Deed::Keys { key, ask, keys: vec![k] }, cx);
            }
            Action::Send => self.send(None, cx),
            Action::Suggestion(key, turn) => self.suggestion_tapped(key, turn, cx),
            Action::DiscardAndSend(key, token) => {
                if self.composer_key().as_ref() == Some(&key) {
                    self.send(Some(token), cx);
                }
            }
            Action::Recall(rid) => {
                self.unsend(rid);
            }
            Action::Stop(key) => {
                // one Esc a turn: a second one on the idle prompt would open Claude Code's rewind menu. Sent without a question's
                // id, so the Mac refuses it should a dialog have come up meanwhile: Stop never answers anything.
                if self.composer_key().as_ref() != Some(&key) || !self.pane(&key).is_some_and(|(_, _, p)| p.busy()) || self.stopping(&key) || self.locked() {
                    return;
                }
                self.feature(analytics::Feature::StopTurn, cx);
                self.stopped = Some((key.clone(), self.now));
                self.deed(Deed::Keys { key, ask: None, keys: vec!["Esc".into()] }, cx);
            }
            Action::Commands => {
                let Some(key) = self.composer_key() else { return };
                let draft = self.drafts.entry(key.clone()).or_default();
                let held = if slash_query(draft).is_some() { String::new() } else { std::mem::replace(draft, "/".into()).trim().to_string() };
                self.sheet = None;
                self.sync_slash(cx);
                if let Some(s) = self.slash.as_mut() {
                    s.dismissed = false;
                    if !held.is_empty() {
                        s.held = held;
                    }
                }
                cx.focus_field(&format!("composer:{}", key.id()));
            }
            Action::Attach => {
                self.stt_cancel(cx);
                cx.dismiss_keyboard();
                self.sheet = Some(Sheet::Add);
                self.feature(analytics::Feature::Attach, cx);
            }
            Action::Mic => self.mic(cx),
            Action::Pick(n) => {
                let Some(slash) = self.slash.take() else { return };
                if let Some(c) = slash.all.get(n) {
                    self.drafts.insert(slash.key.clone(), format!("{} {}", c.name, slash.held));
                    cx.focus_field(&format!("composer:{}", slash.key.id()));
                }
                cx.animate(50.0);
            }
            Action::Unlock(key) => {
                // on a wide screen a session can be shown that nothing opened yet
                // a Done worker's hidden summary is opened where it is
                if self.composer_key().as_ref() != Some(&key) && !matches!(self.nav.top(), Screen::Done(..)) {
                    self.show_chat(key.clone(), cx);
                    self.session = Some(key.clone());
                }
                if self.locked() {
                    self.ask_face(Guarded::Open, "Open the session", cx);
                }
            }
            Action::IdleMinutes(n) => self.set_idle(n, cx),
            Action::CloseSheet => {
                // dismissing the offer gives up the dictation that asked for the download
                if matches!(self.sheet, Some(Sheet::Dictation)) && !matches!(self.stt.models, stt::Models::Downloading { .. }) {
                    self.stt.queued = None;
                }
                self.sheet = None;
            }
            Action::DictationDownload => self.stt_download(cx),
            Action::DictationCancel => self.stt_download_cancel(cx),
            Action::DictationDelete => {
                if self.stt.models == stt::Models::Ready {
                    self.sheet = Some(Sheet::Confirm {
                        title: "Delete the dictation models?".into(),
                        body: "Dictation won't work until you download them again.".into(),
                        button: "Delete".into(),
                        action: Action::DictationDelete,
                    });
                }
            }
            Action::Usage(mac, master) => {
                cx.dismiss_keyboard();
                self.sheet = Some(Sheet::Usage { mac: mac.clone(), master: master.clone() });
                self.feature(analytics::Feature::Usage, cx);
                self.ask_usage(mac, master, usage::ON_OPEN_MS, false, cx);
            }
            Action::RefreshUsage => {
                if let Some(Sheet::Usage { mac, master }) = &self.sheet {
                    let (mac, master) = (mac.clone(), master.clone());
                    self.ask_usage(mac, master, 0, true, cx);
                }
            }
            Action::Models(key) => self.open_models(key, cx),
            Action::PickModel(n) => {
                if let Some(Sheet::Model(s)) = &mut self.sheet {
                    if let Some(m) = s.list.as_ref().and_then(|l| l.get(n)) {
                        // a level the model does not have becomes one it has
                        s.effort = s.effort.take().filter(|e| m.efforts.contains(e)).or_else(|| m.efforts.iter().find(|e| *e == "high").or(m.efforts.first()).cloned());
                        s.pick = n;
                    }
                }
            }
            Action::PickEffort(e) => {
                if let Some(Sheet::Model(s)) = &mut self.sheet {
                    s.effort = Some(e);
                }
            }
            Action::MoreModels => {
                if let Some(Sheet::Model(s)) = &mut self.sheet {
                    s.more = !s.more;
                }
            }
            Action::UseModel => self.use_model(cx),
            Action::Accounts(key) => self.open_accounts(key, cx),
            Action::PickAccount(n) => {
                if let Some(Sheet::Account(s)) = &mut self.sheet {
                    if !s.sending && s.list.as_ref().and_then(|l| l.get(n)).is_some_and(|r| r.state == "other") {
                        (s.pick, s.error) = (Some(n), None);
                        s.busy.clear();
                    }
                }
            }
            Action::SwitchAccount(running) => self.switch_account(&running, cx),
            Action::CancelSwitch => {
                let Some(Sheet::Account(s)) = &self.sheet else { return };
                let key = s.key.clone();
                self.sheet = None;
                let req = json!({"op": "switch", "master": key.master, "pane": key.pane, "cancel": true});
                self.request(&key.mac, req, Pending::Other, cx);
            }
            Action::AddPhoto => {
                self.sheet = None;
                self.feature(analytics::Feature::Photo, cx);
                self.pick_photos(cx);
            }
            Action::AddFile => {
                self.sheet = None;
                self.feature(analytics::Feature::File, cx);
                self.pick_files(cx);
            }
            Action::DropFile(n) => {
                if n < self.attached.len() {
                    self.attached.remove(n).discard();
                }
            }
            Action::CancelUpload(rid) => {
                if self.outbox.iter().any(|o| o.rid == rid && o.uploading.is_some()) {
                    self.unsend(rid);
                }
            }
            Action::OpenFile(o, i, id) => self.open_file((o, i), &id, cx),
            Action::DropPhoto(n) => {
                if n < self.photos.len() {
                    self.photos.remove(n);
                }
            }
            Action::Expand(id) => {
                if !self.expanded.remove(&id) {
                    self.expanded.insert(id);
                    self.opened.set(true);
                } else if let Some((_, depth)) = self.pinned.take().filter(|p| p.0 == id) {
                    // closed from its pinned title: the group's row lands where the title was, a little under the edge
                    if let Some(key) = self.open_chat() {
                        cx.scroll_by(&ui::scroll_id(key), -(depth + 8.0));
                    }
                }
            }
            Action::LoadOlder => {
                let Some(key) = self.open_chat().cloned() else { return };
                let Some(c) = self.chats.get(&key).filter(|c| c.more && !c.loading) else { return };
                let (before, id) = (c.start, key.mac.clone());
                self.chats.entry(key.clone()).or_default().loading = true;
                self.request(&id, json!({"op": "feed", "master": key.master, "pane": key.pane, "before": before}), Pending::Feed { key, older: true }, cx);
            }
            Action::Retry(mac) => {
                if let Some(l) = self.mac(&mac).and_then(|m| m.link.as_ref()) {
                    l.send(Cmd::Retry);
                }
            }
            Action::ItemsOf(pick) => {
                let pick = pick.map(|(mac, master)| {
                    let path = self.mac(&mac).and_then(|m| m.master(&master)).map(|w| w.path.clone()).unwrap_or_default();
                    store::ItemsPick { mac, master, path }
                });
                if self.sample.is_some() {
                    self.demo_pick = pick;
                } else {
                    self.items_pick = pick;
                    self.save();
                }
            }
            Action::OpenMac(mac) => {
                if self.columns() && matches!(self.nav.top(), Screen::Mac(_)) {
                    self.nav.pop(cx);
                }
                self.nav.push(Screen::Mac(mac), cx)
            }
            Action::Forget(mac) => {
                let name = self.mac(&mac).map(|m| m.saved.name.clone()).unwrap_or_default();
                self.sheet = Some(Sheet::Confirm {
                    title: format!("Forget {name}?"),
                    body: crate::native::worded("This phone stops being paired with it. To come back, scan a new code on the Mac."),
                    button: "Forget this Mac".into(),
                    action: Action::Forget(mac),
                });
            }
            Action::ViewOnly(mac) => {
                self.sheet = Some(Sheet::Confirm {
                    title: "Drop to view only?".into(),
                    body: crate::native::worded("This phone will only read. Only the Mac can give control back."),
                    button: "View only".into(),
                    action: Action::ViewOnly(mac),
                });
            }
            Action::Confirm => {
                if let Some(Sheet::Confirm { action, .. }) = self.sheet.take() {
                    match action {
                        Action::Forget(mac) => self.forget(&mac, cx),
                        a @ Action::DiscardAndSend(..) => self.act(a, cx),
                        Action::DictationDelete => self.stt_delete(cx),
                        Action::ViewOnly(mac) => {
                            self.request(&mac, json!({"op": "view_only"}), Pending::Other, cx);
                            if let Some(m) = self.mac_mut(&mac) {
                                m.saved.mode = "view".into();
                            }
                            self.save();
                        }
                        _ => {}
                    }
                }
            }
            Action::Toggle(s) => self.toggle(s, cx),
            Action::Look => {
                self.settings.look = match self.settings.look {
                    Look::System => Look::Dark,
                    Look::Dark => Look::Light,
                    Look::Light => Look::System,
                };
                self.save();
            }
            // the first Mac that can send notifications asks about them, once
            Action::OpenPaired(mac) => {
                self.nav.pop(cx);
                let reachable = self.macs.iter().any(|m| m.saved.id == mac && !m.sample && self.ours(m.saved.relay.as_deref()));
                if reachable && !self.consent_asked {
                    self.nav.push(Screen::Consent, cx);
                }
            }
            Action::Consent(yes) => {
                self.consent_asked = true;
                if yes {
                    self.settings.notify = true;
                    rustcanvas_plugin_push::register(cx, false);
                    self.feature(analytics::Feature::Notifications, cx);
                }
                self.save();
                self.nav.pop(cx);
            }
            Action::Privacy => cx.open_url(PRIVACY_URL),
            Action::Help => cx.open_url(HELP_URL),
            Action::Terms => cx.open_url(TERMS_URL),
            Action::Subscribe => {
                self.plan = remote::Plan::Monthly;
                self.sheet = Some(Sheet::Subscribe);
                remote::status(cx);
                if self.sample.is_none() {
                    analytics::paywall_view(cx);
                }
            }
            Action::PickPlan(plan) => self.plan = plan,
            Action::Buy => {
                if self.sample.is_none() {
                    self.pay_flow = Some(PayFlow::Buy);
                    analytics::paywall_start(cx);
                }
                remote::buy(cx, self.plan);
            }
            Action::Restore => {
                if self.sample.is_none() {
                    self.pay_flow = Some(PayFlow::Restore);
                }
                remote::restore(cx);
            }
            Action::ManageSubscription => remote::manage(cx),
            Action::Redeem => {
                if self.sample.is_none() {
                    self.pay_flow = Some(PayFlow::Redeem);
                }
                self.redeeming = true;
                remote::redeem(cx);
            }
            Action::Rate => {
                self.feature(analytics::Feature::ReviewStore, cx);
                cx.open_url(if self.android { PLAY_REVIEW_URL } else { APP_STORE_REVIEW_URL });
            }
            Action::CopyInstall => {
                cx.copy(ui::INSTALL);
                self.say("Command copied. Paste it in a terminal on your Mac.", cx);
            }
            Action::ShareInstall => cx.share(&ui::share_text()),
            Action::Diagnostics => {
                self.feature(analytics::Feature::Diagnostics, cx);
                cx.copy(&self.diagnostics());
                self.say("Diagnostics copied. They hold no chat content.", cx);
            }
            Action::UnlockMac(id) => {
                // one prompt and one password on its way at a time
                if !self.mac(&id).is_some_and(|m| m.can_unlock() && !m.unlocking) || self.unlock_calls.values().any(|m| *m == id) {
                    return;
                }
                self.feature(analytics::Feature::UnlockMac, cx);
                self.ask_password(&id, cx);
            }
            Action::ForgetPassword(id) => {
                unlock::forget(cx, &id);
                if let Some(m) = self.mac_mut(&id) {
                    m.saved.password = false;
                }
                self.save();
                self.say(&crate::native::worded("The Mac's password is removed from this phone."), cx);
            }
            Action::Noop => {}
            Action::Banner => {
                if let Some((key, _, _)) = self.banner.take() {
                    self.show_chat(key, cx);
                }
            }
        }
    }

    /// The pane the composer writes to: the open chat, or the master of the open window.
    // ---- dictation (src/stt.rs) --------------------------------------------------------------------------

    fn mic(&mut self, cx: &mut Cx) {
        if !stt::available() {
            self.say("Dictation isn't available in this build.", cx);
            return;
        }
        let Some(key) = self.composer_key() else { return };
        if self.locked() || ui::blocked(self, &key).is_some() {
            return;
        }
        match self.stt.phase {
            stt::Phase::Idle => {
                self.feature(analytics::Feature::Dictation, cx);
                if self.stt.models != stt::Models::Ready {
                    // the models are not on the phone yet: offer their download (or show where it is)
                    self.stt.queued = Some(key);
                    self.sheet = Some(Sheet::Dictation);
                    self.acted(cx);
                    cx.animate(120.0);
                    return;
                }
                self.stt_begin(&key, cx);
            }
            // the microphone is still being started (or its permission asked): drop it
            stt::Phase::Starting => self.stt_cancel(cx),
            stt::Phase::Listening => {
                self.stt.phase = stt::Phase::Transcribing;
                self.acted(cx);
                stt::stop(cx);
            }
            stt::Phase::Transcribing => {}
        }
    }

    fn stt_begin(&mut self, key: &Key, cx: &mut Cx) {
        self.stt.phase = stt::Phase::Starting;
        self.stt.key = Some(key.clone());
        cx.dismiss_keyboard();
        self.acted(cx);
        stt::start(cx);
    }

    /// Stops a dictation that is under way, if any; what was said is dropped.
    fn stt_cancel(&mut self, cx: &mut Cx) {
        if self.stt.phase != stt::Phase::Idle {
            stt::cancel(cx);
            self.stt.phase = stt::Phase::Idle;
            self.stt.key = None;
        }
    }

    fn stt_dir(&self) -> std::path::PathBuf {
        stt::models_dir(&self.data_dir)
    }

    /// Starts or resumes the download of the model packs, from the first one not on disk yet.
    fn stt_download(&mut self, cx: &mut Cx) {
        if !stt::available() || matches!(self.stt.models, stt::Models::Downloading { .. } | stt::Models::Ready) {
            return;
        }
        let dir = self.stt_dir();
        if let Err(e) = std::fs::create_dir_all(&dir) {
            self.stt.models = stt::Models::Failed { error: format!("The models folder could not be made: {e}") };
            return;
        }
        // a finished pack of the wrong size, or a partial past the pack's end, is fetched again from the start
        for m in &stt::MODELS {
            let whole = std::fs::metadata(stt::model_path(&dir, m)).map_or(0, |meta| meta.len());
            if whole > 0 && whole != m.bytes {
                let _ = std::fs::remove_file(stt::model_path(&dir, m));
            }
            let part = std::fs::metadata(stt::part_path(&dir, m)).map_or(0, |meta| meta.len());
            if part > m.bytes {
                let _ = std::fs::remove_file(stt::part_path(&dir, m));
            }
        }
        let Some((index, have)) = stt::next_missing(&dir) else {
            self.stt.models = stt::Models::Ready;
            self.stt_installed(cx);
            return;
        };
        self.stt.gen = self.stt.gen.wrapping_add(1).max(1);
        self.stt.models = stt::Models::Downloading { file: index, got: stt::bytes_before(index) + have };
        self.acted(cx);
        stt::fetch(cx, &dir.to_string_lossy(), self.stt.gen, index);
        cx.animate(120.0);
    }

    /// Stops the download under way (the part that arrived stays, to resume) or clears a failure and closes the sheet.
    fn stt_download_cancel(&mut self, cx: &mut Cx) {
        let was = matches!(self.stt.models, stt::Models::Downloading { .. });
        if was {
            stt::fetch_cancel(cx);
        }
        if matches!(self.stt.models, stt::Models::Downloading { .. } | stt::Models::Failed { .. }) {
            self.stt.models = stt::Models::Missing;
        }
        if matches!(self.sheet, Some(Sheet::Dictation)) {
            self.sheet = None;
        }
        self.stt.queued = None;
        self.stt.gen = self.stt.gen.wrapping_add(1).max(1);
        if was {
            self.say("Download cancelled.", cx);
        }
        self.acted(cx);
    }

    fn stt_delete(&mut self, cx: &mut Cx) {
        if matches!(self.stt.models, stt::Models::Downloading { .. }) {
            stt::fetch_cancel(cx);
        }
        self.stt.gen = self.stt.gen.wrapping_add(1).max(1);
        stt::reset();
        match stt::delete_models(&self.stt_dir()) {
            Ok(()) => {
                self.stt.models = stt::Models::Missing;
                self.stt.queued = None;
                self.say("Dictation models deleted.", cx);
                self.acted(cx);
            }
            Err(e) => self.say(&format!("Could not delete the dictation models: {e}"), cx),
        }
    }

    /// Every pack is on disk and checked: close the sheet, say so, and start the dictation that waited for it.
    fn stt_installed(&mut self, cx: &mut Cx) {
        if matches!(self.sheet, Some(Sheet::Dictation)) {
            self.sheet = None;
        }
        self.say("Dictation is ready.", cx);
        if let Some(key) = self.stt.queued.take() {
            if self.composer_key().as_ref() == Some(&key) && !self.locked() && !self.away && self.stt.phase == stt::Phase::Idle {
                self.stt_begin(&key, cx);
            }
        }
    }

    fn stt_event(&mut self, what: stt::Event, cx: &mut Cx) {
        match what {
            stt::Event::Started => {
                if self.stt.phase == stt::Phase::Starting {
                    self.stt.phase = stt::Phase::Listening;
                    cx.animate(120.0);
                } else {
                    // started after it was cancelled: stop it
                    stt::cancel(cx);
                }
            }
            stt::Event::Denied => {
                if matches!(self.stt.phase, stt::Phase::Starting | stt::Phase::Listening) {
                    self.stt.phase = stt::Phase::Idle;
                    self.stt.key = None;
                    self.say("Allow the microphone in Settings to dictate.", cx);
                }
            }
            stt::Event::Failed(_) => {
                if matches!(self.stt.phase, stt::Phase::Starting | stt::Phase::Listening | stt::Phase::Transcribing) {
                    self.stt.phase = stt::Phase::Idle;
                    self.stt.key = None;
                    self.say("The microphone could not be used. Try again.", cx);
                }
            }
            stt::Event::Audio { pcm } => {
                if self.stt.phase != stt::Phase::Transcribing {
                    return;
                }
                let Some(key) = self.stt.key.clone() else {
                    self.stt.phase = stt::Phase::Idle;
                    return;
                };
                if self.composer_key().as_ref() != Some(&key) {
                    self.stt.phase = stt::Phase::Idle;
                    self.stt.key = None;
                    return;
                }
                if stt::usable(&pcm).is_err() {
                    self.stt.phase = stt::Phase::Idle;
                    self.stt.key = None;
                    self.say("Didn't catch any speech. Tap the mic and try again.", cx);
                    return;
                }
                stt::spawn(self.mailbox.clone(), pcm, self.data_dir.clone());
            }
            stt::Event::Result { ok, text, lang, why } => {
                if self.stt.phase != stt::Phase::Transcribing {
                    return;
                }
                let key = self.stt.key.take();
                self.stt.phase = stt::Phase::Idle;
                let Some(key) = key.filter(|k| self.composer_key().as_ref() == Some(k) && !self.locked()) else {
                    return;
                };
                let text = text.trim();
                if ok && !text.is_empty() {
                    self.stt.last = Some((text.to_string(), lang));
                    let draft = self.drafts.entry(key.clone()).or_default();
                    if !draft.is_empty() && !draft.chars().last().is_some_and(char::is_whitespace) {
                        draft.push(' ');
                    }
                    draft.push_str(text);
                    self.acted(cx);
                    self.sync_slash(cx);
                    cx.focus_field(&format!("composer:{}", key.id()));
                    cx.animate(60.0);
                } else if why == "nospeech" {
                    self.say("Didn't catch any speech. Tap the mic and try again.", cx);
                } else if why == "models" && !stt::installed(&self.stt_dir()) {
                    self.stt.models = stt::Models::Missing;
                    self.say("Tap the microphone to download the dictation models.", cx);
                } else {
                    self.say("Dictation isn't available. Try again.", cx);
                }
            }
            stt::Event::Download { gen, file, done } => {
                if gen != self.stt.gen {
                    return;
                }
                let stt::Models::Downloading { file: index, .. } = self.stt.models else { return };
                let Some(spec) = stt::MODELS.get(index).filter(|m| m.gz == file) else { return };
                let got = (stt::bytes_before(index) + done.min(spec.bytes)).min(stt::total_bytes());
                self.stt.models = stt::Models::Downloading { file: index, got };
            }
            stt::Event::DownloadDone { gen, file } => {
                if gen != self.stt.gen {
                    return;
                }
                let stt::Models::Downloading { file: index, .. } = self.stt.models else { return };
                let Some(spec) = stt::MODELS.get(index).filter(|m| m.gz == file) else { return };
                // the size and sha256 are checked on the worker thread; `install` comes back
                self.stt.models = stt::Models::Downloading { file: index, got: (stt::bytes_before(index) + spec.bytes).min(stt::total_bytes()) };
                stt::install(self.mailbox.clone(), self.data_dir.clone(), index, gen);
            }
            stt::Event::Install { gen, file, ok, .. } => {
                if gen != self.stt.gen {
                    return;
                }
                let stt::Models::Downloading { file: index, .. } = self.stt.models else { return };
                if stt::MODELS.get(index).is_none_or(|m| m.gz != file) {
                    return;
                }
                if ok {
                    let dir = self.stt_dir();
                    if let Some((next, have)) = stt::next_missing(&dir) {
                        self.stt.models = stt::Models::Downloading { file: next, got: stt::bytes_before(next) + have };
                        stt::fetch(cx, &dir.to_string_lossy(), self.stt.gen, next);
                    } else {
                        self.stt.models = stt::Models::Ready;
                        self.stt_installed(cx);
                    }
                    cx.animate(120.0);
                } else {
                    // not the pinned pack: drop it so a retry starts it over instead of resuming bad bytes
                    let dir = self.stt_dir();
                    let _ = std::fs::remove_file(stt::part_path(&dir, &stt::MODELS[index]));
                    self.stt.models = stt::Models::Failed { error: "The downloaded file didn't match. Tap Try again.".into() };
                    cx.animate(120.0);
                }
            }
            stt::Event::DownloadFailed { gen, error, .. } => {
                if gen != self.stt.gen {
                    return;
                }
                if !matches!(self.stt.models, stt::Models::Downloading { .. }) {
                    return;
                }
                let reason = match error.trim().strip_prefix("HTTP ") {
                    Some(code) => format!("The model server answered {code}. Try again later."),
                    None => "Check your connection and try again.".into(),
                };
                self.stt.models = stt::Models::Failed { error: reason };
                cx.animate(120.0);
            }
        }
    }

    pub fn composer_key(&self) -> Option<Key> {
        match self.nav.top() {
            Screen::Chat(k) => Some(k.clone()),
            Screen::Master(mac, master) => self.mac(mac)?.master(master).map(|w| Key::new(mac, master, w.master_pane)),
            _ => None,
        }
    }

    fn show_chat(&mut self, key: Key, cx: &mut Cx) {
        if self.pane(&key).is_none() {
            return;
        }
        // beside the list it is already there; a tap on it asks to open it
        if self.columns() && self.open_chat() == Some(&key) {
            if self.locked() {
                self.ask_face(Guarded::Open, "Open the session", cx);
            }
            return;
        }
        self.sheet = None;
        self.viewer = None;
        self.reader = None;
        // beside the list, coming back to the chat that was there keeps what was attached to it
        if !(self.columns() && self.sel.as_ref() == Some(&key)) {
            self.photos.clear();
            self.drop_attached();
        }
        cx.dismiss_keyboard();
        if let Some(c) = self.chats.get_mut(&key) {
            (c.stale, c.loading, c.error) = (false, false, None);
        }
        // one chat on the stack: "next question" replaces it, or goes back to a chat already under it.
        if self.columns() {
            self.tab = Tab::Masters;
            while self.nav.can_pop() {
                self.nav.pop(cx);
            }
            self.nav.push(Screen::Chat(key.clone()), cx);
        } else {
            let same = Screen::Chat(key.clone());
            if let Some(at) = self.nav.stack().iter().position(|s| *s == same) {
                while self.nav.depth() > at + 1 {
                    self.nav.pop(cx);
                }
                if self.nav.top() != &same {
                    self.nav.push(same, cx);
                }
            } else {
                if matches!(self.nav.top(), Screen::Chat(_)) {
                    self.nav.pop(cx);
                }
                self.nav.push(Screen::Chat(key.clone()), cx);
            }
        }
        self.fetch_chat(key, cx);
    }

    /// Send is there to tap: not under a sheet or a picture, and the pane takes messages.
    fn send_shown(&self) -> bool {
        self.sheet.is_none() && self.viewer.is_none() && self.composer_key().is_some_and(|k| ui::blocked(self, &k).is_none())
    }

    /// `discard`: see [`Action::DiscardAndSend`].
    fn send(&mut self, discard: Option<String>, cx: &mut Cx) {
        self.stt_cancel(cx);
        let Some(key) = self.composer_key() else { return };
        let text = self.drafts.get(&key).map(|d| d.trim().to_string()).unwrap_or_default();
        if text.is_empty() && self.photos.is_empty() && self.attached.is_empty() {
            return;
        }
        if let Some(why) = self.files_refused(&key, &self.attached) {
            return self.say(&why, cx);
        }
        let queue = self.pane(&key).is_some_and(|(_, _, p)| p.busy());
        self.deed(Deed::Send { key, text, images: self.photos.clone(), files: self.attached.clone(), queue, discard }, cx);
    }

    /// A double tap sends the suggestion that both taps were on; a single tap sends nothing.
    fn suggestion_tapped(&mut self, key: Key, turn: u64, cx: &mut Cx) {
        let Some(s) = self.offered(&key).filter(|s| s.turn == turn).cloned() else { return };
        match self.suggestion_tap.take() {
            Some((k, first, at)) if k == key && first == s && at.elapsed() < DOUBLE_TAP => {
                self.deed(Deed::Send { key, text: s.text, images: Vec::new(), files: Vec::new(), queue: false, discard: None }, cx);
            }
            _ => self.suggestion_tap = Some((key, s, Instant::now())),
        }
    }

    // ---- unlocking a Mac ------------------------------------------------------------------------------------------------------------

    /// Face ID, every time.
    fn ask_password(&mut self, id: &str, cx: &mut Cx) {
        let name = self.mac(id).map(|m| m.saved.name.clone()).unwrap_or_default();
        let token = unlock::read(cx, id, &name);
        self.unlock_calls.insert(token, id.into());
    }

    fn unlock_event(&mut self, event: UnlockEvent, cx: &mut Cx) {
        let (UnlockEvent::Password { token, .. } | UnlockEvent::Saved { token } | UnlockEvent::Failed { token, .. }) = &event;
        let Some(id) = self.unlock_calls.remove(token) else { return };
        let Some(m) = self.mac_mut(&id) else { return };
        match event {
            UnlockEvent::Password { password: Some(password), .. } => {
                m.saved.password = true;
                let still = m.can_unlock();
                if still {
                    m.unlocking = true;
                }
                self.save();
                if still {
                    self.request(&id, json!({"op": "unlock", "password": password}), Pending::Unlock(id.clone()), cx);
                } else {
                    self.say("The screen is no longer locked. Nothing was sent.", cx);
                }
            }
            // the first time, or Face ID was enrolled again: the phone lost what it kept
            UnlockEvent::Password { password: None, .. } => {
                m.saved.password = false;
                let name = m.saved.name.clone();
                let token = unlock::save(cx, &id, &name);
                self.unlock_calls.insert(token, id);
            }
            UnlockEvent::Saved { .. } => {
                m.saved.password = true;
                self.save();
                self.ask_password(&id, cx);
            }
            UnlockEvent::Failed { why, .. } => {
                if why != "cancelled" {
                    self.say(&why, cx);
                }
            }
        }
    }

    // ---- the home-screen widget -----------------------------------------------------------------------------------------------------

    /// A link the app was opened with. Only the widget's: the hosts pass no other app's on.
    fn opened(&mut self, url: &str, cx: &mut Cx) {
        let Some(mac) = url.strip_prefix("masteragent://widget/unlock?mac=") else { return };
        if self.sample.is_some() {
            self.leave_sample(cx);
        }
        self.sheet = None;
        self.widget_tap = Some((mac.to_string(), now_ms() + WIDGET_TAP_MS));
    }

    /// The widget's tap on "Unlock Mac": once this Mac says on this connection that its screen is locked, the same as the app's button.
    fn widget_unlock(&mut self, cx: &mut Cx) {
        let Some((id, until)) = self.widget_tap.clone() else { return };
        // in front, and no other prompt up
        if self.away || self.guarded.is_some() {
            return;
        }
        let said = if now_ms() > until {
            Some("Couldn't reach your Mac. Nothing was sent.")
        } else {
            let Some(m) = self.mac(&id) else {
                self.widget_tap = None;
                return;
            };
            if m.link.is_none() || m.net != Net::Online || !m.ready {
                return;
            }
            match m.screen.as_deref() {
                _ if m.can_unlock() => None,
                Some("unlocked") => Some("Your Mac is already unlocked."),
                Some("off") => Some("Unlocking from the phone is off on the Mac."),
                None if m.screen_told => Some("Unlocking from the phone is off on the Mac."),
                // not known yet
                _ => return,
            }
        };
        self.widget_tap = None;
        match said {
            Some(words) => self.say(words, cx),
            None => {
                if !self.mac(&id).is_some_and(|m| m.unlocking) && !self.unlock_calls.values().any(|m| *m == id) {
                    self.ask_password(&id, cx);
                }
            }
        }
    }

    /// The Macs the widget may show: paired, with their keys.
    fn widget_macs(&self) -> Option<Vec<widget::WidgetMac>> {
        let real = if self.sample.is_some() { &self.parked } else { &self.macs };
        // until every key is read, who is paired is not known
        if self.secure.values().any(|w| real.iter().any(|m| m.saved.id == *w)) {
            return None;
        }
        let mac = |m: &Mac| widget::WidgetMac {
            id: m.saved.id.clone(),
            name: m.saved.name.clone(),
            device: m.saved.device.clone(),
            addrs: m.saved.addrs.clone(),
            remote: m.saved.remote.clone().filter(|r| self.ours(Some(&r.url))),
            pass: self.pass.clone().filter(|_| self.ours(m.saved.remote.as_ref().map(|r| r.url.as_str()))),
        };
        Some(real.iter().filter(|m| m.key.is_some() && m.net != Net::Unpaired).map(mac).collect())
    }

    /// Kept where the widget reads it, only when it changed.
    fn publish_widget(&mut self, cx: &mut Cx) {
        if self.now == 0 {
            return;
        }
        let Some(macs) = self.widget_macs() else { return };
        let now = serde_json::to_string(&macs).unwrap_or_default();
        if self.widget_said.as_ref() == Some(&now) {
            return;
        }
        // the screen of a Mac that was removed goes with it
        let before: Vec<widget::WidgetMac> = self.widget_said.as_deref().and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default();
        for gone in before.iter().filter(|b| !macs.iter().any(|m| m.id == b.id)) {
            rustcanvas_plugin_secure::delete(cx, &widget::state_key(&gone.id), Scope::Shared);
        }
        if macs.is_empty() {
            rustcanvas_plugin_secure::delete(cx, widget::MACS, Scope::Shared);
        } else {
            rustcanvas_plugin_secure::set(cx, widget::MACS, &now, Scope::Shared);
        }
        self.widget_said = Some(now);
        widget::reload(cx, serde_json::json!({ "macs": macs.len() }));
    }

    fn widget_heard(&mut self, mac: &str, state: &str, cx: &mut Cx) {
        if self.sample.is_some() {
            return;
        }
        rustcanvas_plugin_secure::set(cx, &widget::state_key(mac), &widget::record(state, now_ms(), None), Scope::Shared);
        widget::reload(cx, serde_json::json!({ "mac": mac, "state": state }));
    }

    /// For tests: what a widget would be handed to ask this Mac, its entry and its device key.
    #[doc(hidden)]
    pub fn widget_entry(&self, mac: &str) -> Option<(String, String)> {
        let entry = self.widget_macs()?.into_iter().find(|m| m.id == mac)?;
        let key = base64::Engine::encode(&wire::B64, self.mac(mac)?.key.as_ref()?);
        Some((serde_json::to_string(&entry).ok()?, key))
    }

    fn widget_leaving(&mut self, cx: &mut Cx) {
        let known: Vec<(String, String)> = self.macs.iter().filter(|m| m.link.is_some() && m.net == Net::Online && m.ready).filter_map(|m| Some((m.saved.id.clone(), m.screen.clone()?))).collect();
        for (mac, state) in known {
            self.widget_heard(&mac, &state, cx);
        }
    }

    // ---- the check --------------------------------------------------------------------------------------------------------------------

    /// Face ID opens the sessions: until it has, and again after too long with nothing done, nothing of one is read,
    /// answered or sent. In the background they are locked, so that the app switcher shows none.
    pub fn locked(&self) -> bool {
        self.settings.face_id && (self.away || !self.trusted())
    }

    fn time(&self) -> idle::At {
        self.clock.unwrap_or_else(idle::now)
    }

    /// A check was passed, and the person has been at the app since.
    fn trusted(&self) -> bool {
        idle::fresh(self.last_action, self.time(), self.settings.idle_minutes)
    }

    /// A check passed: the time of doing nothing counts from here.
    fn trust(&mut self) {
        self.last_action = Some(self.time());
        self.save();
        self.arm_idle();
    }

    /// The person did something. It keeps a passed check good, and never passes one.
    fn acted(&mut self, cx: &mut Cx) {
        self.lapse(cx);
        if self.away || self.last_action.is_none() {
            return;
        }
        let now = self.time();
        self.last_action = Some(now);
        if now.boot.saturating_sub(self.stored_action.get()) >= SAVE_ACTION_MS {
            self.save();
        }
    }

    /// The time ran out, or can no longer be believed: the check is forgotten and what only it shows is put away. True: just now.
    fn lapse(&mut self, cx: &mut Cx) -> bool {
        if self.last_action.is_none() || self.trusted() {
            return false;
        }
        self.last_action = None;
        self.save();
        if self.settings.face_id {
            self.viewer = None;
            self.reader = None;
            if matches!(self.sheet, Some(Sheet::Model(_) | Sheet::Account(_))) {
                self.sheet = None;
            }
            cx.animate(50.0);
        }
        true
    }

    /// Rust draws only when something happens: a screen left alone is drawn again when its time is up.
    fn arm_idle(&mut self) {
        let Some(last) = self.last_action else { return };
        let due = last.boot + i64::from(idle::minutes(self.settings.idle_minutes)) * 60_000 + 100;
        if self.idle_wake != 0 && self.idle_wake <= due {
            return;
        }
        self.idle_wake = due;
        let wait = Duration::from_millis(due.saturating_sub(self.time().boot).max(100) as u64);
        let mailbox = self.mailbox.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            mailbox.post(PluginEvent::new("idle", "due", &json!({})));
        });
    }

    /// Waiting longer takes the check, every time: a phone in another hand must not keep itself open. Shorter takes nothing.
    fn set_idle(&mut self, minutes: u32, cx: &mut Cx) {
        if !self.settings.face_id || !idle::MINUTES.contains(&minutes) {
            return;
        }
        let now = idle::minutes(self.settings.idle_minutes);
        if minutes < now {
            self.settings.idle_minutes = minutes;
            self.save();
            self.arm_idle();
        } else if minutes > now && self.guarded.is_none() {
            let token = rustcanvas_plugin_biometric::authenticate(cx, "Wait longer before asking again", true);
            self.guarded = Some((token, Guarded::Idle(minutes)));
        }
    }

    /// After every event: a session that was just opened asks, if the check is not good any more.
    fn settle_screen(&mut self, cx: &mut Cx) {
        self.fill_columns(cx);
        if let Some(k) = self.open_chat() {
            self.sel = Some(k.clone());
        }
        let shown = self.composer_key();
        if shown != self.session {
            self.session = shown.clone();
            if shown.is_some() && self.locked() && !self.away {
                self.ask_face(Guarded::Open, "Open the session", cx);
            }
        }
        // "Send to master": the keyboard comes up once the session is open to type in
        if let Some(key) = self.typing.take() {
            if self.composer_key().as_ref() == Some(&key) {
                if self.locked() {
                    self.typing = Some(key);
                } else {
                    cx.focus_field(&format!("composer:{}", key.id()));
                }
            }
        }
        self.sync_slash(cx);
        self.sync_pictures(cx);
        self.tidy_notes(cx);
        self.want_usage(cx);
        self.sync_front(cx);
        self.track(cx);
    }

    /// One coarse feature, only outside the made-up demo.
    fn feature(&mut self, feature: analytics::Feature, cx: &mut Cx) {
        if self.sample.is_none() {
            analytics::feature(cx, feature);
        }
    }

    /// The coarse screen on top, sent when it changes; the demo is left out of the reports.
    fn track(&mut self, cx: &mut Cx) {
        if self.sample.is_some() {
            return;
        }
        let shown = analytics::View::of(self.nav.top(), self.tab);
        if self.screen_logged != Some(shown) {
            self.screen_logged = Some(shown);
            analytics::screen(cx, shown);
        }
    }

    /// What is being read goes to the Swift half: a notification about it shows no banner while the app is open.
    fn sync_front(&mut self, cx: &mut Cx) {
        let pane = |k: Key| (!self.locked()).then(|| format!("{}:{}:{}", k.mac, k.master, k.pane));
        let front = json!({
            "question": ui::read_pane(self, self.screen_size.get().0).and_then(pane),
            "chat": self.open_chat().cloned().and_then(pane),
            "secret": self.secret.as_ref().filter(|s| s.shown && !s.answered).and_then(|s| s.asked["id"].as_str()),
        });
        if front != self.front {
            notes::front(cx, &front);
            self.front = front;
        }
    }

    /// Delivered notifications that are over, or about the question being read, are removed. Only a Mac that just said what it
    /// holds, or that unpaired this phone, has a rule: what an unreachable Mac announced stays.
    fn tidy_notes(&mut self, cx: &mut Cx) {
        if self.away || self.sample.is_some() {
            return;
        }
        let reading = self.composer_key().filter(|_| !self.locked());
        // a turn that ended is read in its chat only: the list beside it says no more than that it ended
        let chat = self.open_chat().filter(|_| !self.locked()).cloned();
        let rules: Vec<Value> = self
            .macs
            .iter()
            .filter_map(|mac| {
                let mut keep = Vec::new();
                match mac.net {
                    Net::Unpaired => {}
                    Net::Online if mac.ready => {
                        for w in &mac.saved.masters {
                            let waiting = w.panes.iter().filter(|p| reading.as_ref() != Some(&Key::new(&mac.saved.id, &w.id, p.pane)));
                            keep.extend(waiting.filter_map(|p| p.ask.as_ref().map(|a| format!("{}:{}:{}", w.id, p.pane, a.id))));
                            let unread = w.panes.iter().filter(|p| chat.as_ref() != Some(&Key::new(&mac.saved.id, &w.id, p.pane)));
                            keep.extend(unread.filter_map(|p| p.stop.as_ref().map(|s| format!("{}:{}:{s}", w.id, p.pane))));
                        }
                        // a secret still waited for has no window and no pane
                        let secret = self.secret.as_ref().filter(|s| s.mac == mac.saved.id && !s.answered);
                        keep.extend(secret.and_then(|s| s.asked["id"].as_str()).map(|id| format!(":0:{id}")));
                    }
                    _ => return None,
                }
                Some(json!({"mac": mac.saved.id, "keep": keep}))
            })
            .collect();
        if rules != self.tidied {
            if !rules.is_empty() {
                notes::tidy(cx, &rules);
            }
            self.tidied = rules;
        }
    }

    /// Gives the canvas the pictures the chats hold and the previews of those attached to the message being written, and takes
    /// back those no longer there.
    fn sync_pictures(&mut self, cx: &mut Cx) {
        let in_chats = self.chats.values().flat_map(|c| &c.items).flat_map(pictures::of).map(|(n, d)| (n, (d, false)));
        let attached = self.photos.iter().map(|d| (pictures::thumb_name(d), (d.as_str(), true)));
        let wanted: std::collections::HashMap<String, (&str, bool)> = in_chats.chain(attached).collect();
        let new: Vec<(String, Option<Vec<u8>>)> = wanted
            .iter()
            .filter(|(n, _)| !self.pictures.contains_key(*n))
            .map(|(n, &(d, preview))| (n.clone(), if preview { pictures::thumb_of(d) } else { pictures::png_of(d) }))
            .collect();
        // the full picture stays while its chat still lists it
        let listed = |f: &pictures::Full| self.chats.get(&f.key).is_some_and(|c| c.items.iter().any(|e| pictures::listed(e).iter().any(|p| p.id == f.id)));
        self.full = self.full.take().filter(listed);
        let full = self.full.as_ref().map(|f| &f.name);
        let gone: Vec<String> = self.pictures.keys().filter(|n| !wanted.contains_key(*n) && full != Some(*n)).cloned().collect();
        for (name, png) in new {
            let size = png.and_then(|png| cx.put_image(name.clone(), png)).unwrap_or((0, 0));
            self.pictures.insert(name, size);
        }
        for name in gone {
            cx.remove_image(name.clone());
            self.pictures.remove(&name);
        }
        // the chat no longer lists the picture on the full screen
        let listed = |v: &pictures::Viewer| {
            let items = self.chats.get(&v.key).map(|c| &c.items);
            items.is_some_and(|items| items.iter().any(|e| (e.o, e.i) == v.entry && pictures::listed(e).iter().any(|p| p.of() == v.of)))
        };
        if self.viewer.as_ref().is_some_and(|v| !listed(v)) {
            self.viewer = None;
        }
    }

    /// Opens, closes or keeps the "/" list as the draft says.
    fn sync_slash(&mut self, cx: &mut Cx) {
        let key = self.composer_key().filter(|_| !self.locked());
        let typing = key.as_ref().is_some_and(|k| self.drafts.get(k).is_some_and(|d| slash_query(d).is_some()));
        if let Some(open) = self.slash.take() {
            if typing && Some(&open.key) == key.as_ref() {
                self.slash = Some(open);
                return;
            }
            // closed without a pick: what was there before the "/" key comes back
            if !open.held.is_empty() {
                self.drafts.entry(open.key).or_default().push_str(&open.held);
            }
        }
        let Some(key) = key.filter(|_| typing) else { return };
        let id = key.mac.clone();
        self.slash = Some(Slash { key: key.clone(), all: Vec::new(), loading: true, held: String::new(), dismissed: false });
        self.request(&id, json!({"op": "commands", "master": key.master, "pane": key.pane}), Pending::Commands(key), cx);
    }

    fn ask_face(&mut self, what: Guarded, reason: &str, cx: &mut Cx) {
        if self.guarded.is_none() {
            let token = rustcanvas_plugin_biometric::authenticate(cx, reason, true);
            self.guarded = Some((token, what));
        }
    }

    /// The sheet for the secret asked for, once nothing stands in front of it.
    fn show_secret(&mut self, cx: &mut Cx) {
        if self.away || self.secret.as_ref().is_none_or(|s| s.shown) {
            return;
        }
        if self.settings.face_id && !self.trusted() {
            return self.ask_face(Guarded::Secret, "Unlock to type a secret for your Mac", cx);
        }
        let Some(s) = self.secret.as_mut() else { return };
        let Some(mac) = self.macs.iter().find(|m| m.saved.id == s.mac) else { return };
        let Some(key) = &mac.key else { return };
        let mut args = s.asked.clone();
        args["mac"] = mac.saved.name.clone().into();
        // a sheet brought back after a failed send has less time than the first one had
        args["left_ms"] = args["left_ms"].as_u64().unwrap_or(0).saturating_sub(now_ms().saturating_sub(s.since)).into();
        args["device_key"] = B64.encode(key).into();
        s.shown = true;
        secret::show(cx, args);
    }

    fn secret_done(&mut self, mac_id: &str, msg: &Value, cx: &mut Cx) {
        if !self.secret.as_ref().is_some_and(|s| s.mac == mac_id && s.asked["id"] == msg["id"]) {
            return;
        }
        self.secret = None;
        secret::close(cx);
        match msg["status"].as_str().unwrap_or("") {
            "done" => self.say("Done on the Mac.", cx),
            "timed_out" => self.say("Too late: the Mac stopped waiting.", cx),
            "failed" | "refused" => {
                let why = msg["error"].as_str().unwrap_or("it did not work").to_string();
                self.say(&format!("Not done: {why}"), cx);
            }
            _ => {}
        }
    }

    /// What was waiting for the check goes ahead.
    fn passed(&mut self, what: Guarded) {
        match what {
            Guarded::Secret | Guarded::Open | Guarded::Resume => {}
            Guarded::Idle(minutes) => {
                self.settings.idle_minutes = minutes;
                self.save();
                self.arm_idle();
            }
            Guarded::FaceIdOff => {
                self.settings.face_id = false;
                self.save();
            }
        }
    }

    /// An Esc is on its way to this pane: the button waits for the turn to end, a few seconds at most.
    pub fn stopping(&self, key: &Key) -> bool {
        self.stopped.as_ref().is_some_and(|(k, at)| k == key && self.now.saturating_sub(*at) < STOP_AGAIN_MS)
    }

    /// Answering and sending, from an open session only: one tap, one answer.
    fn deed(&mut self, what: Deed, cx: &mut Cx) {
        let (Deed::Answer { key, .. } | Deed::Keys { key, .. } | Deed::Send { key, .. }) = &what;
        if self.locked() {
            return self.ask_face(Guarded::Open, "Open the session", cx);
        }
        // a second tap while the first answer is on its way
        if let Deed::Answer { ask, .. } | Deed::Keys { ask: Some(ask), .. } = &what {
            if self.answering(key, ask) {
                return;
            }
        }
        if !self.mac(&key.mac).is_some_and(Mac::can_control) {
            return self.say(&crate::native::worded("This phone can only view. Change it on the Mac."), cx);
        }
        match &what {
            Deed::Answer { .. } => self.feature(analytics::Feature::AnswerQuestion, cx),
            Deed::Keys { ask: Some(_), .. } => self.feature(analytics::Feature::AnswerQuestion, cx),
            Deed::Send { .. } => self.feature(analytics::Feature::SendMessage, cx),
            Deed::Keys { ask: None, .. } => {}
        }
        cx.haptic(Haptic::Light);
        match what {
            Deed::Answer { key, ask, choice, text } => {
                if let Some(c) = self.chats.get_mut(&key) {
                    c.stale = false;
                }
                self.answering = Some((key.clone(), ask.clone()));
                let id = key.mac.clone();
                let mut req = json!({"op": "answer", "master": key.master, "pane": key.pane, "ask": ask, "choice": choice});
                if let Some(text) = text {
                    req["text"] = text.into();
                }
                self.request(&id, req, Pending::Answer(key), cx);
            }
            Deed::Keys { key, ask, keys } => {
                let id = key.mac.clone();
                let mut req = json!({"op": "keys", "master": key.master, "pane": key.pane, "keys": keys});
                if let Some(a) = ask {
                    self.answering = Some((key.clone(), a.clone()));
                    req["ask"] = a.into();
                }
                self.request(&id, req, Pending::Keys, cx);
            }
            Deed::Send { key, text, images, files, queue, discard } => {
                if let Some(s) = self.pane(&key).and_then(|(_, _, p)| p.suggestion.clone()) {
                    self.answered_suggestion.insert(key.clone(), s);
                }
                let id = key.mac.clone();
                let after = self.chats.get(&key).and_then(|c| c.items.last()).map(|e| (e.o, e.i));
                let rid = self.next_rid;
                let uploading = (!files.is_empty()).then_some(outbox::Upload { piece: None, queue });
                let req = uploading.is_none().then(|| {
                    let mut req = json!({"op": "send", "master": key.master, "pane": key.pane, "text": text, "images": images, "queue": queue});
                    if let Some(token) = &discard {
                        req["discard"] = token.clone().into();
                    }
                    req
                });
                self.outbox.push(outbox::Outgoing { key: key.clone(), text, images, files, uploading, again: 0, discard, rid, after, state: outbox::Sent::Sending, settled: false });
                // it is in the chat from here on: a second tap finds an empty box
                self.drafts.remove(&key);
                self.photos.clear();
                self.attached.clear();
                cx.scroll_to_end(&ui::scroll_id(&key));
                match req {
                    Some(req) => self.request(&id, req, Pending::Send(key), cx),
                    // the files go first: the message follows the last of them
                    None => {
                        self.next_rid += 1;
                        self.pump_upload(rid, cx);
                    }
                }
            }
        }
    }

    /// Asks for the usage of the account `master` runs under, when what is held was asked for `older` ms ago or more.
    fn ask_usage(&mut self, mac: String, master: String, older: u64, refresh: bool, cx: &mut Cx) {
        let Some((pane, true)) = self.mac(&mac).and_then(|m| m.master(&master).map(|w| (w.master_pane, m.net == Net::Online))) else { return };
        let now = now_ms();
        let held = self.usage.entry((mac.clone(), master.clone())).or_default();
        if held.loading || (held.asked > 0 && now.saturating_sub(held.asked) < older) {
            return;
        }
        (held.loading, held.asked) = (true, now);
        let mut req = json!({"op": "usage", "master": master, "pane": pane});
        if refresh {
            req["refresh"] = true.into();
        }
        cx.animate(50.0);
        self.request(&mac.clone(), req, Pending::Usage(mac, master), cx);
    }

    /// The numbers behind the rings and cards on screen.
    fn want_usage(&mut self, cx: &mut Cx) {
        if self.away {
            return;
        }
        let seen = self.usage_seen.borrow().clone();
        for (mac, master) in seen {
            self.ask_usage(mac, master, usage::EVERY_MS, false, cx);
        }
    }

    fn open_models(&mut self, key: Key, cx: &mut Cx) {
        if self.locked() {
            return self.ask_face(Guarded::Open, "Open the session", cx);
        }
        let ready = self.pane(&key).is_some_and(|(m, _, p)| m.can_control() && m.net == Net::Online && p.alive() && p.model.is_some());
        if !ready || self.switching.is_some() {
            return;
        }
        cx.dismiss_keyboard();
        let id = key.mac.clone();
        let req = json!({"op": "models", "master": key.master, "pane": key.pane});
        self.sheet = Some(Sheet::Model(ModelSheet { key: key.clone(), list: None, error: None, pick: 0, effort: None, more: false }));
        self.feature(analytics::Feature::ModelPicker, cx);
        self.request(&id, req, Pending::Models(key), cx);
    }

    fn use_model(&mut self, cx: &mut Cx) {
        let Some(Sheet::Model(s)) = &self.sheet else { return };
        let Some(m) = s.list.as_ref().and_then(|l| l.get(s.pick)) else { return };
        let (key, value, effort) = (s.key.clone(), m.value.clone(), s.effort.clone());
        self.sheet = None;
        if !self.mac(&key.mac).is_some_and(Mac::can_control) {
            return self.say(&crate::native::worded("This phone can only view. Change it on the Mac."), cx);
        }
        cx.haptic(Haptic::Light);
        let mut req = json!({"op": "model", "master": key.master, "pane": key.pane, "value": value});
        if let Some(e) = effort {
            req["effort"] = e.into();
        }
        let id = key.mac.clone();
        self.switching = Some(key.clone());
        self.request(&id, req, Pending::Model(key), cx);
    }

    fn open_accounts(&mut self, key: Key, cx: &mut Cx) {
        if self.locked() {
            return self.ask_face(Guarded::Open, "Open the session", cx);
        }
        let Some((_, master, _)) = self.pane(&key).filter(|(m, ..)| m.can_control() && m.net == Net::Online) else { return };
        let Some(account) = &master.account else { return };
        // a switch that waits is shown as it is: nothing to ask the Mac for
        let waiting = account.waiting.is_some();
        cx.dismiss_keyboard();
        self.sheet = Some(Sheet::Account(AccountSheet { key: key.clone(), list: None, error: None, pick: None, busy: Vec::new(), sending: false }));
        self.feature(analytics::Feature::AccountSwitch, cx);
        if !waiting {
            let req = json!({"op": "accounts", "master": key.master, "pane": key.pane});
            self.request(&key.mac.clone(), req, Pending::Accounts(key), cx);
        }
    }

    fn switch_account(&mut self, running: &str, cx: &mut Cx) {
        let Some(Sheet::Account(s)) = &mut self.sheet else { return };
        let Some(row) = s.pick.and_then(|n| s.list.as_ref().and_then(|l| l.get(n))).filter(|_| !s.sending) else { return };
        let mut req = json!({"op": "switch", "master": s.key.master, "pane": s.key.pane, "name": row.name});
        if !running.is_empty() {
            req["running"] = running.into();
        }
        let key = s.key.clone();
        (s.sending, s.error) = (true, None);
        cx.haptic(Haptic::Light);
        self.request(&key.mac.clone(), req, Pending::Switch(key), cx);
    }

    /// The Mac took nothing: the words go back to the message box, before anything typed since. False: nothing was on its way any more.
    fn unsend(&mut self, rid: u64) -> bool {
        let Some(n) = self.outbox.iter().position(|o| o.rid == rid) else { return false };
        let o = self.outbox.remove(n);
        if !o.text.is_empty() {
            let draft = self.drafts.entry(o.key.clone()).or_default();
            *draft = if draft.is_empty() { o.text } else { format!("{}\n{draft}", o.text) };
        }
        if self.composer_key().as_ref() == Some(&o.key) {
            self.photos.splice(0..0, o.images);
            self.photos.truncate(files::MAX_ATTACHED);
            self.attached.splice(0..0, o.files);
            while self.photos.len() + self.attached.len() > files::MAX_ATTACHED {
                if let Some(f) = self.attached.pop() {
                    f.discard();
                }
            }
        } else {
            o.files.iter().for_each(files::Attached::discard);
        }
        true
    }

    fn toggle(&mut self, s: Switch, cx: &mut Cx) {
        match s {
            // off takes the same check it removes: an unlocked phone in another hand cannot drop it
            Switch::FaceId if self.settings.face_id => {
                if self.guarded.is_none() {
                    let token = rustcanvas_plugin_biometric::authenticate(cx, "Switch off the check", true);
                    self.guarded = Some((token, Guarded::FaceIdOff));
                }
            }
            // nothing was checked while it was off
            Switch::FaceId => (self.settings.face_id, self.last_action) = (true, None),
            Switch::NotifyWorkers => self.settings.notify_workers = !self.settings.notify_workers,
            Switch::NotifyMaster => self.settings.notify_master = !self.settings.notify_master,
            Switch::Notify => {
                self.settings.notify = !self.settings.notify;
                if self.settings.notify {
                    self.consent_asked = true;
                    rustcanvas_plugin_push::register(cx, false);
                    self.feature(analytics::Feature::Notifications, cx);
                } else {
                    let ids: Vec<String> = self.macs.iter().filter(|m| m.net == Net::Online && !m.sample).map(|m| m.saved.id.clone()).collect();
                    for id in ids {
                        self.request(&id, json!({"op": "push_register", "ticket": null}), Pending::Other, cx);
                    }
                    self.tickets.clear();
                }
            }
        }
        self.share_push_keys(cx);
        self.save();
    }

    // ---- sample data ----------------------------------------------------------------------------------------------------------------

    fn enter_sample(&mut self, cx: &mut Cx) {
        if self.sample.is_some() {
            self.tab = Tab::Masters;
            while self.nav.can_pop() {
                self.nav.pop(cx);
            }
            return;
        }
        // real links rest while the sample is shown
        self.disconnect_all();
        let sample = sample::Sample::new();
        let now = now_ms();
        let real = std::mem::take(&mut self.macs);
        for (id, name, mode, offline) in sample::MACS {
            let masters = sample.masters(id, now).into_iter().filter_map(|v| serde_json::from_value::<Master>(v).ok()).map(|mut w| {
                w.received = now - if offline { 2 * 3600 * 1000 } else { 0 };
                w
            });
            let saved = SavedMac { id: id.into(), name: name.into(), mode: mode.into(), seen: now - if offline { 2 * 3600 * 1000 } else { 0 }, masters: masters.collect(), ..SavedMac::default() };
            self.macs.push(Mac { saved, sample: true, net: if offline { Net::Offline } else { Net::Online }, rtt: Some(if id == "sample-mbp" { 24 } else { 61 }), ready: true, ..Mac::default() });
        }
        self.parked = real;
        self.sample = Some(sample);
        self.tab = Tab::Masters;
        while self.nav.can_pop() {
            self.nav.pop(cx);
        }
        // the sample notification, without having to do anything first
        self.sample_later(4_000, json!({"window": "api", "pane": 1}));
    }

    fn sample_later(&self, ms: u64, what: Value) {
        let mailbox = self.mailbox.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(ms));
            mailbox.post(PluginEvent::new("sample", "later", &what));
        });
    }

    fn leave_sample(&mut self, cx: &mut Cx) {
        if self.sample.take().is_none() {
            return;
        }
        self.macs = std::mem::take(&mut self.parked);
        self.chats.retain(|k, _| !k.mac.starts_with("sample-"));
        self.drafts.retain(|k, _| !k.mac.starts_with("sample-"));
        self.usage.retain(|k, _| !k.0.starts_with("sample-"));
        self.usage_seen.borrow_mut().clear();
        self.outbox.retain(|o| !o.key.mac.starts_with("sample-"));
        self.banner = None;
        self.sheet = None;
        self.tab = Tab::Masters;
        while self.nav.can_pop() {
            self.nav.pop(cx);
        }
        let ids: Vec<String> = self.macs.iter().map(|m| m.saved.id.clone()).collect();
        for id in ids {
            self.connect(&id);
        }
    }

    // ---- what the hosts and the links say ----------------------------------------------------------------------------------------------

    fn host_event(&mut self, ev: PluginEvent, cx: &mut Cx) {
        // a key of a hardware keyboard: only the host says it, never a tapped action or a link
        if ev.ns == shortcuts::NS {
            self.acted(cx);
            return self.press(ev.value()["chord"].as_str().unwrap_or(""), cx);
        }
        if ev.ns == link::NS {
            return self.link_event(&ev.name, ev.value(), cx);
        }
        if ev.ns == "pass" {
            return self.got_pass(ev.value(), cx);
        }
        if let Some(e) = remote::parse(&ev) {
            return self.remote_event(e, cx);
        }
        if ev.ns == "idle" {
            self.idle_wake = 0;
            self.lapse(cx);
            return self.arm_idle();
        }
        if ev.ns == "sample" {
            let v = ev.value();
            // the banner leaves by itself: it lies over the Back button
            if let Some(n) = v["banner"].as_u64() {
                if n == self.banners {
                    self.banner = None;
                }
                return;
            }
            let (window, pane) = (v["window"].as_str().unwrap_or("").to_string(), v["pane"].as_u64().unwrap_or(0));
            if let Some((mac, state)) = self.sample.as_mut().and_then(|s| s.later(&window, pane, now_ms())) {
                self.on_message(mac, json!({"ev": "master", "master": state}), cx);
                let key = Key::new(mac, &window, pane);
                // the sample notification: what a push would have said, while this pane is not on screen
                if self.open_chat() != Some(&key) {
                    if let Some((m, w, p)) = self.pane(&key).filter(|(_, _, p)| p.ask.is_some()) {
                        self.banner = Some((key, format!("{} needs you", w.name), format!("{} is waiting for an answer · {}", p.name, m.saved.name)));
                        self.banners += 1;
                        self.sample_later(6_000, json!({"banner": self.banners}));
                    }
                } else {
                    self.fetch_chat(key, cx);
                }
            }
            return;
        }
        if ev.ns == "lifecycle" {
            match ev.name.as_str() {
                "Url" => self.opened(ev.value()["url"].as_str().unwrap_or(""), cx),
                "Background" => {
                    self.stt_cancel(cx);
                    // the home screen is next: what is known right now is as of now
                    self.widget_leaving(cx);
                    self.widget_tap = None;
                    // the sessions are locked while away; a prompt the system took down with the app is asked afresh
                    self.away = true;
                    // what arrived while away is looked at again
                    self.tidied.clear();
                    // a tap made before leaving sends no password afterwards
                    self.unlock_calls.clear();
                    self.viewer = None;
                    self.reader = None;
                    // the sheet goes with the app; the Mac tells of the request again when it is back
                    if self.secret.take().is_some_and(|s| s.shown) {
                        secret::close(cx);
                    }
                    self.guarded.take_if(|(_, g)| !matches!(g, Guarded::FaceIdOff | Guarded::Idle(_)));
                    if self.pairing.is_none() && self.scan.is_none() && self.guarded.is_none() {
                        self.disconnect_all();
                    }
                    self.save();
                }
                "Foreground" => {
                    // sent at every return to the front, Face ID's own prompt included: only one from the background counts
                    // the widget's "Unlock Mac" asks for Face ID itself, to read the password: no second prompt, and it opens no session
                    let back = std::mem::take(&mut self.away);
                    self.lapse(cx);
                    self.arm_idle();
                    // what was said while away gets its full time now, with or without a prompt to cover it
                    if let Some((_, until)) = self.toast.as_mut().filter(|_| back) {
                        *until = cx.now + 3500;
                        cx.animate(3600.0);
                    }
                    if back && self.settings.face_id && !self.trusted() && !self.macs.is_empty() && self.widget_tap.is_none() {
                        self.session = self.composer_key();
                        self.ask_face(Guarded::Resume, "Unlock Master Agent", cx);
                    }
                    self.system_dark = native::native().system_dark();
                    let ids: Vec<String> = self.macs.iter().filter(|m| !m.sample && m.link.is_none() && m.net != Net::Unpaired).map(|m| m.saved.id.clone()).collect();
                    for id in ids {
                        self.connect(&id);
                    }
                    if self.settings.notify && self.sample.is_none() {
                        let token = rustcanvas_plugin_secure::get(cx, PUSH_TICKET, Scope::Shared);
                        self.secure.insert(token, PUSH_TICKET.into());
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(u) = UnlockEvent::parse(&ev) {
            return self.unlock_event(u, cx);
        }
        if let Some((id, mut said)) = secret::parse(&ev) {
            let Some(mac) = self.secret.as_mut().filter(|s| s.asked["id"] == id.as_str()).map(|s| {
                s.answered = true;
                s.mac.clone()
            }) else {
                return;
            };
            said["op"] = "secret".into();
            said["id"] = id.into();
            if !self.mac(&mac).is_some_and(|m| m.net == Net::Online) {
                self.say("Not connected to the Mac: nothing was sent.", cx);
            }
            self.request(&mac, said, Pending::Secret, cx);
            return;
        }
        if let Some(what) = stt::parse(&ev) {
            self.stt_event(what, cx);
            return;
        }
        if let Some(what) = photos::parse(&ev) {
            self.picked(what, cx);
            return;
        }
        if let Some(q) = QrEvent::parse(&ev) {
            self.scan = None;
            match q {
                QrEvent::Scanned { text, .. } => self.scanned(&text, cx),
                QrEvent::Refused { why: ScanRefusal::Cancelled, .. } => {}
                QrEvent::Refused { .. } => self.nav.push(Screen::PairFail(Fail::Camera), cx),
            }
        } else if let Some(s) = SecureEvent::parse(&ev) {
            match s {
                SecureEvent::Value { token, value, .. } => {
                    let Some(what) = self.secure.remove(&token) else { return };
                    if what == DEVICE_INDEX {
                        let ids: Vec<String> = value.and_then(|v| serde_json::from_str(&v).ok()).unwrap_or_default();
                        for id in ids.iter().filter(|id| !self.macs.iter().any(|m| m.saved.id == **id)) {
                            rustcanvas_plugin_secure::delete(cx, &format!("device.{id}"), Scope::App);
                            unlock::forget(cx, id);
                            rustcanvas_plugin_secure::delete(cx, &widget::state_key(id), Scope::Shared);
                        }
                        rustcanvas_plugin_secure::delete(cx, DEVICE_INDEX, Scope::App);
                        // a state file from now on: the next launch is not a new install. Not before: the cleanup must have happened.
                        self.save();
                        return;
                    }
                    if what == PUSH_TICKET {
                        if let Some(t) = value.filter(|t| !t.is_empty()) {
                            self.got_ticket(&t, cx);
                        }
                        return;
                    }
                    match value.and_then(|v| B64.decode(v).ok()) {
                        Some(key) => {
                            if let Some(m) = self.mac_mut(&what) {
                                m.key = Some(key);
                            }
                            self.open_sealed(cx);
                            if self.sample.is_none() {
                                self.connect(&what);
                            }
                        }
                        None => {
                            if let Some(m) = self.mac_mut(&what) {
                                m.net = Net::Unpaired;
                            }
                        }
                    }
                }
                SecureEvent::Failed { token, why } => {
                    if self.secure.remove(&token).is_some_and(|w| w != PUSH_TICKET && w != DEVICE_INDEX) {
                        self.say(&format!("The Keychain refused: {why}"), cx);
                    }
                }
                SecureEvent::Done { .. } => {}
            }
        } else if let Some(b) = BiometricEvent::parse(&ev) {
            match b {
                BiometricEvent::Passed { token } => {
                    if let Some((_, what)) = self.guarded.take_if(|(t, _)| *t == token) {
                        self.trust();
                        self.passed(what);
                        self.show_secret(cx);
                        // a word the prompt covered is shown its full time from here
                        if let Some((_, until)) = &mut self.toast {
                            *until = cx.now + 3500;
                            cx.animate(3600.0);
                        }
                    }
                }
                BiometricEvent::Refused { token, why } => {
                    let Some((_, what)) = self.guarded.take_if(|(t, _)| *t == token) else { return };
                    // a phone with no passcode has nothing to check with: let the person drop the check rather than lock them out
                    if matches!(what, Guarded::FaceIdOff | Guarded::Idle(_)) && why == FaceRefusal::Unavailable {
                        return self.passed(what);
                    }
                    if why != FaceRefusal::Cancelled {
                        let text = if why == FaceRefusal::Unavailable { if self.android { "Set a screen lock on this phone, or switch the check off in Settings." } else { "Set a passcode or Face ID on this phone, or switch the check off in Settings." } } else if matches!(what, Guarded::Idle(_)) { "Not recognised. Nothing was changed." } else { "Not recognised. The session stays locked." };
                        self.say(&crate::native::worded(text), cx);
                    }
                }
                BiometricEvent::Status { .. } => {}
            }
        } else if let Some(p) = PushEvent::parse(&ev) {
            self.push_event(p, cx);
        }
    }

    fn scanned(&mut self, text: &str, cx: &mut Cx) {
        // the demo code is matched whole, before anything reads it as a pairing: it carries no address and no secret
        if text.trim() == sample::DEMO_URL {
            self.enter_sample(cx);
            return self.say("Demo opened. Nothing here is real.", cx);
        }
        let url = match wire::parse_pairing(text) {
            Ok(u) => u,
            Err(e) => {
                let why = if e == wire::UrlError::Newer { Fail::Newer } else { Fail::NotOurs };
                return self.nav.push(Screen::PairFail(why), cx);
            }
        };
        let mut addrs: Vec<String> = url.hosts.iter().map(|h| wire::address(h, url.port)).collect();
        if self.local_only {
            addrs.retain(|a| wire::is_local(a));
            if addrs.is_empty() {
                return self.nav.push(Screen::PairFail(Fail::NotLocal), cx);
            }
        }
        if self.sample.is_some() {
            self.leave_sample(cx);
        }
        let conn = self.next_conn;
        self.next_conn += 1;
        let remote = url.remote.filter(|_| !self.local_only);
        let anywhere = remote.as_ref().is_some_and(|r| self.ours(Some(&r.url)));
        let other = remote.is_some() && !anywhere;
        let spec = Spec { conn, addrs: addrs.clone(), remote, relay: self.relay.clone(), pass: None, relay_only: self.relay_only, start: Start::Pair { secret: url.secret }, name: device_name(self.android), probe: false };
        self.pairing = Some(Pairing { conn, link: Link::open(spec, self.mailbox.clone()), addrs, anywhere, other });
        while self.nav.can_pop() {
            self.nav.pop(cx);
        }
        self.nav.push(Screen::Pairing, cx);
    }

    fn link_event(&mut self, name: &str, v: Value, cx: &mut Cx) {
        let conn = v["conn"].as_u64().unwrap_or(0);
        if self.pairing.as_ref().is_some_and(|p| p.conn == conn) {
            match name {
                "welcome" => self.paired(v, cx),
                "denied" | "unreachable" => {
                    let other = self.pairing.take().is_some_and(|p| p.other);
                    let why = match name {
                        "denied" => Fail::Code,
                        _ if other => Fail::OtherRelay,
                        _ => Fail::Unreachable,
                    };
                    while self.nav.can_pop() {
                        self.nav.pop(cx);
                    }
                    self.nav.push(Screen::PairFail(why), cx);
                }
                _ => {}
            }
            return;
        }
        let Some(mac) = self.macs.iter_mut().find(|m| m.link.as_ref().is_some_and(|l| l.conn == conn)) else { return };
        let id = mac.saved.id.clone();
        match name {
            "connecting" => {
                if mac.net != Net::Offline {
                    mac.net = Net::Connecting;
                }
            }
            "down" => {
                mac.net = Net::Offline;
                mac.ready = false;
                mac.via = None;
                mac.retry_in = v["in"].as_u64().unwrap_or(0);
                self.lost(&id);
            }
            // moving from the relay to one of the Mac's addresses: a `welcome` follows
            "switch" => self.lost(&id),
            "relay" => {
                if v["status"] == 402 {
                    self.need_pass(&id);
                }
            }
            "denied" => {
                mac.net = Net::Unpaired;
                mac.link = None;
                mac.key = None;
                rustcanvas_plugin_secure::delete(cx, &format!("device.{id}"), Scope::App);
                self.share_push_keys(cx);
            }
            "refused" => mac.refused = true,
            "rtt" => mac.rtt = v["ms"].as_u64(),
            "unsent" => {
                if let Some(rid) = v["rid"].as_u64() {
                    let lost = self.pending.remove(&rid);
                    if lost.as_ref().is_some_and(|(_, p)| matches!(p, Pending::Answer(_) | Pending::Keys)) {
                        self.answering = None;
                    }
                    if matches!(lost, Some((_, Pending::Send(_)))) {
                        self.unsend(rid);
                    }
                    match &lost {
                        // it goes on when the Mac is back
                        Some((_, Pending::Upload { rid: message, .. })) => {
                            let message = *message;
                            if let Some(u) = self.outbox.iter_mut().find(|o| o.rid == message).and_then(|o| o.uploading.as_mut()) {
                                u.piece = None;
                            }
                        }
                        Some((_, Pending::File { .. })) => self.download = None,
                        _ => {}
                    }
                    if let Some((_, Pending::Usage(m, w))) = &lost {
                        if let Some(u) = self.usage.get_mut(&(m.clone(), w.clone())) {
                            (u.loading, u.error) = (false, Some("The connection dropped.".into()));
                        }
                    }
                    if matches!(lost, Some((_, Pending::Switch(_) | Pending::Accounts(_)))) {
                        if let Some(Sheet::Account(s)) = &mut self.sheet {
                            (s.sending, s.error) = (false, Some("The connection dropped.".into()));
                        }
                    }
                    if matches!(lost, Some((_, Pending::Model(_)))) {
                        self.switching = None;
                        self.say("The connection dropped. The model was not changed.", cx);
                    }
                    if let Some((mac, _)) = lost.as_ref().filter(|(_, p)| matches!(p, Pending::Unlock(_))) {
                        if let Some(m) = self.macs.iter_mut().find(|m| m.saved.id == *mac) {
                            m.unlocking = false;
                        }
                    }
                    if lost.is_some_and(|(_, p)| matches!(p, Pending::Send(_) | Pending::Answer(_) | Pending::Keys | Pending::Secret | Pending::Unlock(_))) {
                        self.say("The connection dropped. Nothing was sent.", cx);
                    }
                }
            }
            "beat" => {
                if let Some(k) = self.open_chat().filter(|k| k.mac == id).cloned() {
                    self.fetch_chat(k, cx);
                }
            }
            "welcome" => {
                mac.via = v["via"].as_str().map(String::from);
                mac.pass_needed = false;
                self.welcomed(&id, &v["msg"], cx)
            }
            "msg" => self.on_message(&id, v["msg"].clone(), cx),
            _ => {}
        }
    }

    /// Requests on the way to a Mac are lost with their connection.
    fn lost(&mut self, id: &str) {
        self.pending.retain(|_, (m, _)| m != id);
        self.files_lost(id);
        for o in self.outbox.iter_mut().filter(|o| o.key.mac == id && o.uploading.is_none() && o.state == outbox::Sent::Sending) {
            o.state = outbox::Sent::Unsure;
        }
        self.answering = self.answering.take().filter(|(k, _)| k.mac != id);
        self.switching = self.switching.take().filter(|k| k.mac != id);
        if let Some(Sheet::Account(s)) = &mut self.sheet {
            if s.key.mac == id && (s.sending || s.list.is_none()) {
                (s.sending, s.error) = (false, Some("The connection dropped.".into()));
            }
        }
        // asked again once it is back: its Mac may have been updated
        for (_, u) in self.usage.iter_mut().filter(|(k, _)| k.0 == id) {
            (u.loading, u.asked) = (false, 0);
        }
        for (k, c) in &mut self.chats {
            if k.mac == id {
                c.loading = false;
            }
        }
    }

    // ---- remote access --------------------------------------------------------------------------------------------------------------

    /// The relay of this Mac refused the phone for want of a pass: asks it for one, with the subscription's proof (App Store signed transaction or
    /// Google Play purchase token).
    fn need_pass(&mut self, id: &str) {
        if !self.mac(id).is_some_and(|m| self.ours(m.saved.remote.as_ref().map(|r| r.url.as_str()))) {
            return;
        }
        let Some(url) = self.relay.clone() else { return };
        // the one there was did not open the door
        self.pass = None;
        if !self.sub.has_proof() {
            if let Some(m) = self.mac_mut(id) {
                m.pass_needed = true;
            }
            return;
        }
        if !std::mem::replace(&mut self.fetching, true) {
            let body = if !self.sub.token.is_empty() {
                json!({ "token": self.sub.token, "product": self.sub.product }).to_string()
            } else {
                json!({ "jws": self.sub.jws }).to_string()
            };
            let mailbox = self.mailbox.clone();
            std::thread::spawn(move || {
                let got = native::native().fetch(format!("{url}/v1/pass"), body);
                let pass = serde_json::from_str::<Value>(&got.body).ok().and_then(|v| v["pass"].as_str().map(String::from));
                mailbox.post(PluginEvent::new("pass", "answered", &json!({ "status": got.status, "pass": pass })));
            });
        }
    }

    fn got_pass(&mut self, v: Value, cx: &mut Cx) {
        self.fetching = false;
        let relay = self.relay.clone();
        let at = |m: &Mac| m.saved.remote.as_ref().is_some_and(|r| Some(&r.url) == relay.as_ref());
        match (v["status"].as_u64(), v["pass"].as_str()) {
            (Some(200), Some(pass)) => {
                self.pass = Some(pass.to_string());
                for m in self.macs.iter_mut().filter(|m| at(m)) {
                    m.pass_needed = false;
                    if let Some(l) = &m.link {
                        l.send(Cmd::Pass(pass.to_string()));
                        l.send(Cmd::Retry);
                    }
                }
            }
            // the relay does not take this transaction: the store is asked again, and the offer stands
            (Some(402 | 403), _) => {
                for m in self.macs.iter_mut().filter(|m| at(m)) {
                    m.pass_needed = true;
                }
                remote::status(cx);
            }
            // nobody answered: the link's next attempt asks again
            _ => {}
        }
    }

    fn remote_event(&mut self, e: remote::Event, cx: &mut Cx) {
        match e {
            remote::Event::State(sub) => {
                let new = sub.active && (sub.jws != self.sub.jws || sub.token != self.sub.token);
                let bought = new && matches!(self.sheet, Some(Sheet::Subscribe));
                let redeemed = sub.active && !self.sub.active && std::mem::take(&mut self.redeeming);
                let active = sub.active;
                self.sub = sub;
                if let Some(flow) = self.pay_flow.take().filter(|_| self.sample.is_none()) {
                    let result = match flow {
                        PayFlow::Buy => if active { analytics::PayResult::Purchased } else { analytics::PayResult::Failed },
                        PayFlow::Restore => if active { analytics::PayResult::Restored } else { analytics::PayResult::Failed },
                        PayFlow::Redeem => if active { analytics::PayResult::Redeemed } else { analytics::PayResult::Failed },
                    };
                    analytics::paywall_result(cx, result);
                } else if redeemed && self.sample.is_none() {
                    analytics::paywall_result(cx, analytics::PayResult::Redeemed);
                }
                if bought {
                    self.sheet = None;
                }
                if bought || redeemed {
                    cx.haptic(Haptic::Success);
                    self.say("Remote access is on.", cx);
                }
                if new {
                    let waiting: Vec<String> = self.macs.iter().filter(|m| m.pass_needed).map(|m| m.saved.id.clone()).collect();
                    for id in waiting {
                        self.need_pass(&id);
                    }
                }
            }
            remote::Event::Failed(why) => {
                if self.pay_flow.take().is_some() && self.sample.is_none() {
                    analytics::paywall_result(cx, analytics::PayResult::Failed);
                }
                self.say(&why, cx)
            }
            remote::Event::Outcome(what) => {
                if self.pay_flow.take().is_some() && self.sample.is_none() {
                    match what.as_str() {
                        "pending" => analytics::paywall_result(cx, analytics::PayResult::Pending),
                        "cancelled" => analytics::paywall_result(cx, analytics::PayResult::Cancelled),
                        _ => {}
                    }
                }
            }
            remote::Event::Path => {
                for l in self.macs.iter().filter_map(|m| m.link.as_ref()) {
                    l.send(Cmd::Probe);
                }
            }
        }
    }

    fn welcomed(&mut self, id: &str, w: &Value, cx: &mut Cx) {
        // whatever was on its way when the last connection went is not answered any more
        self.answering = self.answering.take().filter(|(k, _)| k.mac != id);
        for (_, u) in self.usage.iter_mut().filter(|(k, _)| k.0 == id) {
            (u.loading, u.asked) = (false, 0);
        }
        let Some(mac) = self.mac_mut(id) else { return };
        mac.net = Net::Online;
        (mac.ready, mac.refused) = (false, false);
        // the hub says it again if it still holds
        (mac.locked, mac.unlocking, mac.screen) = (false, false, None);
        mac.screen_told = w["screen_state"] == true;
        apply_welcome(mac, w);
        // the windows of the last connection go; the new ones follow
        mac.saved.masters.retain(|m| m.received > 0);
        for m in &mut mac.saved.masters {
            m.received = 0;
        }
        if let Some(l) = &mac.link {
            l.send(Cmd::Addrs(mac.saved.addrs.clone()));
            l.send(Cmd::Remote(mac.saved.remote.clone()));
        }
        if let Some(k) = self.open_chat().filter(|k| k.mac == id).cloned() {
            if let Some(c) = self.chats.get_mut(&k) {
                c.loading = false;
            }
        }
        self.save();
        cx.animate(50.0);
    }

    fn paired(&mut self, v: Value, cx: &mut Cx) {
        let Some(pairing) = self.pairing.take() else { return };
        let w = &v["msg"];
        let id = w["mac"]["id"].as_str().unwrap_or("").to_string();
        let (Some(key), false) = (v["key"].as_str().and_then(|k| B64.decode(k).ok()), id.is_empty()) else { return };
        // a new pairing: what was checked before it does not count
        self.last_action = None;
        // pairing again replaces the old entry of that Mac
        self.macs.retain(|m| m.saved.id != id);
        let mut mac = Mac { saved: SavedMac { id: id.clone(), addrs: pairing.addrs, device: w["device"].as_str().unwrap_or("").to_string(), ..SavedMac::default() }, net: Net::Online, ..Mac::default() };
        apply_welcome(&mut mac, w);
        analytics::pairing_done(cx, &mac.saved.mode);
        mac.via = v["via"].as_str().map(String::from);
        rustcanvas_plugin_secure::set(cx, &format!("device.{id}"), &B64.encode(&key), Scope::App);
        mac.key = Some(key);
        pairing.link.send(Cmd::Addrs(mac.saved.addrs.clone()));
        pairing.link.send(Cmd::Remote(mac.saved.remote.clone()));
        mac.link = Some(pairing.link);
        self.macs.push(mac);
        self.share_push_keys(cx);
        self.save();
        cx.haptic(Haptic::Success);
        while self.nav.can_pop() {
            self.nav.pop(cx);
        }
        self.tab = Tab::Masters;
        self.nav.push(Screen::Paired(id), cx);
    }

    fn on_message(&mut self, mac_id: &str, msg: Value, cx: &mut Cx) {
        let now = now_ms();
        let Some(mac) = self.macs.iter_mut().find(|m| m.saved.id == mac_id) else { return };
        mac.saved.seen = now;
        match msg["ev"].as_str().unwrap_or("") {
            "master" => {
                let Ok(mut master) = serde_json::from_value::<Master>(msg["master"].clone()) else { return };
                master.received = now;
                // a switch that waited for working panes and then did nothing says why, once
                let note = master.account.as_ref().map(|a| a.note.clone()).filter(|n| !n.is_empty() && mac.master(&master.id).and_then(|w| w.account.as_ref()).is_some_and(|a| a.note != *n));
                // the wait is over while its sheet is up: the sheet has nothing left to say, and its list of accounts is old
                let waited = mac.master(&master.id).and_then(|w| w.account.as_ref()).is_some_and(|a| a.waiting.is_some()) && master.account.as_ref().is_none_or(|a| a.waiting.is_none());
                if waited && matches!(&self.sheet, Some(Sheet::Account(s)) if s.key.mac == mac_id && s.key.master == master.id) {
                    self.sheet = None;
                }
                mac.take(master);
                if mac.ready {
                    self.save();
                }
                if let Some(note) = note {
                    self.say(&note, cx);
                }
                self.open_waiting(cx);
                cx.animate(50.0);
            }
            "gone" => {
                let gone = msg["master"].as_str().unwrap_or("");
                mac.saved.masters.retain(|m| m.id != gone);
                self.save();
            }
            "ready" => {
                mac.ready = true;
                // windows the Mac no longer has
                mac.saved.masters.retain(|m| m.received > 0);
                // such a hub says the screen before `ready`, or this phone may not hear of it
                let silent = (mac.screen_told && mac.screen.is_none()).then(|| if mac.saved.mode == "control" { "off" } else { "view" });
                let relay = mac.saved.relay.clone();
                let resume = mac.saved.id.clone();
                self.save();
                if let Some(state) = silent {
                    self.widget_heard(mac_id, state, cx);
                }
                if self.settings.notify {
                    if let Some(t) = relay.as_ref().and_then(|r| self.tickets.get(r)).map(|t| t.ticket.clone()) {
                        self.request(mac_id, json!({"op": "push_register", "ticket": t, "clears": true, "stops": true}), Pending::Ticket, cx);
                    }
                    self.register_relay(cx);
                }
                self.open_waiting(cx);
                if let Some(k) = self.open_chat().filter(|k| k.mac == mac_id).cloned() {
                    self.fetch_chat(k, cx);
                }
                self.resume_uploads(&resume, cx);
            }
            "addrs" => {
                let addrs: Vec<String> = msg["addrs"].as_array().into_iter().flatten().filter_map(|a| a.as_str().map(String::from)).collect();
                if !addrs.is_empty() {
                    mac.saved.addrs = addrs.clone();
                    if let Some(l) = &mac.link {
                        l.send(Cmd::Addrs(addrs));
                    }
                    self.save();
                }
            }
            "remote" => {
                mac.saved.remote = remote_of(&msg["remote"]);
                if let Some(l) = &mac.link {
                    l.send(Cmd::Remote(mac.saved.remote.clone()));
                }
                self.save();
            }
            "mode" => {
                mac.saved.mode = msg["mode"].as_str().unwrap_or("view").to_string();
                self.save();
            }
            "screen" => {
                mac.locked = msg["locked"] == true;
                mac.screen = msg["state"].as_str().map(String::from);
                cx.animate(50.0);
                // a hub from before `state` says nothing the widget may claim
                if let Some(state) = mac.screen.clone() {
                    self.widget_heard(mac_id, &state, cx);
                }
            }
            "reply" => self.reply(mac_id, msg, cx),
            // a form is a secret with fields: the same sheet, checks and answer
            "secret" | "form" => {
                // told again after a reconnect: a sheet already up stays, with what is typed in it
                if !self.secret.as_ref().is_some_and(|s| s.mac == mac_id && s.asked["id"] == msg["id"] && !s.answered) {
                    self.secret = Some(SecretAsk { mac: mac_id.to_string(), asked: msg, shown: false, answered: false, since: now_ms() });
                }
                self.show_secret(cx);
            }
            "secret_done" => self.secret_done(mac_id, &msg, cx),
            _ => {}
        }
    }

    /// The store's rating prompt: on the home screen with nothing waiting, asked or in the way. Never during a question or an unlock.
    fn maybe_ask_review(&mut self, cx: &mut Cx) {
        let home = self.nav.top() == &Screen::Home && self.tab == Tab::Masters;
        let busy = self.sample.is_some()
            || self.sheet.is_some()
            || self.viewer.is_some()
            || self.reader.is_some()
            || self.secret.is_some()
            || self.guarded.is_some()
            || self.answering.is_some()
            || self.banner.is_some()
            || self.pairing.is_some()
            || !self.unlock_calls.is_empty()
            || self.widget_tap.is_some()
            || self.macs.iter().any(|m| m.unlocking)
            || !self.asks().is_empty();
        let now = now_ms();
        if home && !busy && self.review.due(now) {
            self.review.asked = now;
            self.save();
            review::ask(cx);
        }
    }

    fn reply(&mut self, mac_id: &str, msg: Value, cx: &mut Cx) {
        let Some((_, what)) = msg["rid"].as_u64().and_then(|r| self.pending.remove(&r)) else { return };
        if matches!(what, Pending::Answer(_) | Pending::Keys) {
            self.answering = None;
        }
        let ok = msg["ok"] == true;
        let code = msg["code"].as_str().unwrap_or("");
        // an answer the Mac took is a use of the app the rating counts
        if ok && matches!(what, Pending::Answer(_)) && self.mac(mac_id).is_some_and(|m| !m.sample) {
            self.review.answered(now_ms());
            self.save();
        }
        match what {
            Pending::Feed { key, older } => {
                let chat = self.chats.entry(key.clone()).or_default();
                chat.loading = false;
                if !ok {
                    chat.error = Some(refusal(code, &msg));
                    return;
                }
                chat.error = None;
                if msg["none"] == true {
                    chat.offset = None;
                    return;
                }
                let new: Vec<Entry> = msg["items"].as_array().into_iter().flatten().filter_map(|v| serde_json::from_value(v.clone()).ok()).collect();
                let mut fresh: Vec<Entry> = Vec::new();
                if older {
                    self.anchor = chat.items.first().map(|e| (key.clone(), (e.o, e.i)));
                    let have: HashSet<(u64, u64)> = chat.items.iter().map(|e| (e.o, e.i)).collect();
                    let mut all: Vec<Entry> = new.into_iter().filter(|e| !have.contains(&(e.o, e.i))).collect();
                    all.append(&mut chat.items);
                    chat.items = all;
                } else {
                    if msg["reset"] == true {
                        chat.items.clear();
                    }
                    for e in new {
                        match chat.items.iter_mut().find(|x| (x.o, x.i) == (e.o, e.i)) {
                            Some(x) => *x = e,
                            None => {
                                fresh.push(e.clone());
                                chat.items.push(e);
                            }
                        }
                    }
                    chat.offset = msg["offset"].as_u64();
                }
                if older || msg["reset"] == true {
                    chat.more = msg["more"] == true;
                    chat.start = msg["start"].as_u64().unwrap_or(0);
                }
                let last = chat.items.last().map(|e| (e.o, e.i));
                let ends: Vec<(u64, u64)> = chat.items.iter().filter(|e| e.end).map(|e| (e.o, e.i)).collect();
                if msg["reset"] == true && !older {
                    // another transcript (a new session): where a message was sent no longer says anything
                    for o in self.outbox.iter_mut().filter(|o| o.key == key && o.after > last) {
                        o.after = None;
                    }
                }
                outbox::arrived(&mut self.outbox, &key, &fresh);
                // its turn is over and the transcript never showed it: it stays where it was sent, not under all that follows
                if !self.pane(&key).is_some_and(|(_, _, p)| p.busy()) {
                    for o in self.outbox.iter_mut().filter(|o| o.key == key && o.state == outbox::Sent::Delivered) {
                        o.settled |= ends.iter().any(|e| Some(*e) > o.after);
                    }
                }
                cx.animate(50.0);
            }
            Pending::Screen(key) => {
                let chat = self.chats.entry(key).or_default();
                chat.loading = false;
                if ok {
                    chat.rows = msg["rows"].as_array().into_iter().flatten().filter_map(|r| r.as_str().map(String::from)).collect();
                }
            }
            Pending::Commands(key) => {
                let Some(slash) = self.slash.as_mut().filter(|s| s.key == key) else { return };
                slash.loading = false;
                slash.all = msg["items"].as_array().into_iter().flatten().filter_map(|c| {
                    let name = c["n"].as_str()?;
                    let name = if name.starts_with('/') { name.to_string() } else { format!("/{name}") };
                    Some(Command { name, desc: c["d"].as_str().unwrap_or("").to_string() })
                }).collect();
            }
            Pending::Models(key) => {
                let pane = self.pane(&key).and_then(|(_, _, p)| p.model.clone()).unwrap_or_default();
                let Some(Sheet::Model(s)) = &mut self.sheet else { return };
                if s.key != key {
                    return;
                }
                let list: Vec<model::ModelChoice> = serde_json::from_value(msg["models"].clone()).unwrap_or_default();
                if !ok || list.is_empty() {
                    s.error = Some(msg["error"].as_str().unwrap_or("The Mac listed no model.").to_string());
                    return;
                }
                // two rows can run the same model ("Default" and its own name): the named one is what the session is on
                let bare = |id: &str| id.split('[').next().unwrap_or("").to_string();
                // right after a command at the Mac only its name is known
                let on = |m: &model::ModelChoice| if pane.id.is_empty() { m.name == pane.name } else { bare(&m.id) == bare(&pane.id) };
                s.pick = list.iter().position(|m| on(m) && m.value != "default").or_else(|| list.iter().position(on)).unwrap_or(0);
                s.effort = pane.effort.clone().filter(|e| list[s.pick].efforts.contains(e));
                s.more = list[s.pick].more;
                s.list = Some(list);
            }
            Pending::Accounts(key) => {
                let Some(Sheet::Account(s)) = &mut self.sheet else { return };
                if s.key != key {
                    return;
                }
                if !ok {
                    s.error = Some(refusal(code, &msg));
                    return;
                }
                let list: Vec<model::AccountRow> = serde_json::from_value(msg["rows"].clone()).unwrap_or_default();
                // only one to go to: it is picked already
                let others: Vec<usize> = (0..list.len()).filter(|i| list[*i].state == "other").collect();
                s.pick = (others.len() == 1).then(|| others[0]);
                s.list = Some(list);
            }
            Pending::Switch(key) => {
                let shown = matches!(&self.sheet, Some(Sheet::Account(s)) if s.key == key);
                if let Some(Sheet::Account(s)) = self.sheet.as_mut().filter(|_| shown) {
                    s.sending = false;
                    s.busy = msg["busy"].as_array().into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect();
                    if !ok {
                        s.error = Some(refusal(code, &msg));
                    }
                    if !ok || !s.busy.is_empty() {
                        return;
                    }
                }
                if !ok {
                    return self.say(&refusal(code, &msg), cx);
                }
                // `waiting`: the window's own state says it, and the sheet shows that
                let Some(name) = msg["name"].as_str() else { return };
                if shown {
                    self.sheet = None;
                }
                if msg["asked"] == true {
                    self.say("Your Mac asks whether to resume the conversations. Answer it here.", cx);
                    self.show_chat(key, cx);
                } else {
                    self.say(&format!("The master opens with {name}. Nothing of the old account is resumed."), cx);
                }
            }
            Pending::Model(key) => {
                self.switching = None;
                if ok {
                    // the window's own state says it too, a moment later
                    let now: Option<model::ModelUse> = serde_json::from_value(msg["model"].clone()).ok();
                    if let Some(p) = self.macs.iter_mut().find(|m| m.saved.id == key.mac).and_then(|m| m.saved.masters.iter_mut().find(|w| w.id == key.master)).and_then(|w| w.panes.iter_mut().find(|p| p.pane == key.pane)) {
                        p.model = now.or(p.model.take());
                    }
                } else {
                    let why = match msg["code"].as_str() {
                        Some("draft") => "Text is typed on the Mac: the model was not changed.",
                        _ => msg["error"].as_str().unwrap_or("The model was not changed."),
                    };
                    self.say(why, cx);
                }
            }
            Pending::Full { key, id } => {
                if let Some(d) = msg["pic"]["d"].as_str().filter(|_| ok) {
                    self.keep_full(key, id.clone(), d, cx);
                    cx.animate(50.0);
                }
                // the swipe went on while this one was on its way
                if self.viewer.as_ref().is_some_and(|v| v.of != id) {
                    self.ask_full(cx);
                }
            }
            Pending::Pic { key, id, open } => {
                let Some(chat) = self.chats.get_mut(&key) else { return };
                pictures::fill(&mut chat.items, &id, Some(&msg["pic"]).filter(|p| ok && p["d"].is_string()));
                if open && self.open_chat() == Some(&key) {
                    self.sync_pictures(cx);
                    match self.picture_named(&key, &id) {
                        Some(name) => self.act(Action::ViewPic(name), cx),
                        None => self.say("That picture is not there any more.", cx),
                    }
                }
                cx.animate(50.0);
            }
            Pending::Send(key) => {
                let rid = msg["rid"].as_u64().unwrap_or_default();
                if ok {
                    // a command makes no prompt in the transcript to wait for
                    // the Mac has its files: the copies here are done with
                    if let Some(o) = self.outbox.iter_mut().find(|o| o.rid == rid) {
                        o.files.iter().for_each(files::Attached::discard);
                        o.state = outbox::Sent::Delivered;
                    }
                    self.outbox.retain(|o| o.rid != rid || !o.text.starts_with('/'));
                    cx.scroll_to_end(&ui::scroll_id(&key));
                    if let Some(c) = self.chats.get_mut(&key) {
                        c.loading = false;
                    }
                    // (something the Mac has to say besides: where it kept text it could not put back)
                    let note = msg["result"]["note"].as_str();
                    if self.open_chat() == Some(&key) {
                        self.fetch_chat(key, cx);
                        if let Some(note) = note {
                            self.say(note, cx);
                        }
                    } else {
                        self.say(note.unwrap_or("Sent."), cx);
                    }
                } else if code == "no_upload" && self.send_again(rid, cx) {
                } else if self.unsend(rid) {
                    // the Mac cannot keep what is typed there: the person decides, on the chat they sent from
                    let token = msg["discard"].as_str().filter(|_| code == "draft" && self.composer_key().as_ref() == Some(&key));
                    if let Some(token) = token {
                        cx.dismiss_keyboard();
                        self.sheet = Some(Sheet::Confirm {
                            title: "Delete the text on the Mac?".into(),
                            body: format!("{} Sending deletes what is typed there. It cannot be brought back.", msg["error"].as_str().unwrap_or("")),
                            button: "Delete it and send".into(),
                            action: Action::DiscardAndSend(key, token.to_string()),
                        });
                    } else {
                        let text = refusal(code, &msg);
                        self.say(&text, cx);
                    }
                }
            }
            Pending::Answer(key) => {
                if ok {
                    cx.haptic(Haptic::Success);
                    self.reply = self.reply.take().filter(|r| r.key != key);
                    if let Some(c) = self.chats.get_mut(&key) {
                        (c.stale, c.loading) = (false, false);
                    }
                    self.fetch_chat(key, cx);
                } else if code == "dialog" {
                    cx.haptic(Haptic::Warning);
                    self.chats.entry(key).or_default().stale = true;
                    cx.announce_assertive("The question changed while you tapped. Nothing was sent.");
                } else {
                    let text = refusal(code, &msg);
                    self.say(&text, cx);
                }
            }
            Pending::Keys => {
                if !ok {
                    let text = refusal(code, &msg);
                    self.say(&text, cx);
                } else if let Some(k) = self.open_chat().filter(|k| k.mac == mac_id).cloned() {
                    self.fetch_chat(k, cx);
                }
            }
            Pending::Unlock(id) => {
                if let Some(m) = self.mac_mut(&id) {
                    m.unlocking = false;
                    m.locked &= !ok;
                }
                if ok {
                    cx.haptic(Haptic::Success);
                    self.say("Mac unlocked.", cx);
                } else {
                    cx.haptic(Haptic::Warning);
                    let text = refusal(code, &msg);
                    self.say(&text, cx);
                }
            }
            Pending::Secret => {
                if !ok {
                    let text = refusal(code, &msg);
                    self.say(&text, cx);
                    // the request still waits on the Mac: the sheet comes back
                    if code != "gone" && code != "view_only" {
                        if let Some(s) = self.secret.as_mut() {
                            (s.shown, s.answered) = (false, false);
                        }
                        self.show_secret(cx);
                    }
                }
            }
            Pending::Usage(mac, master) => {
                self.usage.entry((mac, master)).or_default().take(&msg, now_ms());
                cx.animate(50.0);
            }
            Pending::Upload { rid, file } => self.uploaded(rid, file, &msg, cx),
            Pending::File { gen } => self.fetched(gen, &msg, cx),
            Pending::Ticket | Pending::Other => {}
        }
    }

    fn forget(&mut self, id: &str, cx: &mut Cx) {
        if self.mac(id).is_some_and(|m| m.net == Net::Online) {
            self.request(id, json!({"op": "logout"}), Pending::Other, cx);
        }
        self.macs.retain(|m| m.saved.id != id);
        if !id.starts_with("sample-") {
            notes::tidy(cx, &[json!({"mac": id, "keep": []})]);
            rustcanvas_plugin_secure::delete(cx, &format!("device.{id}"), Scope::App);
            unlock::forget(cx, id);
            self.share_push_keys(cx);
        }
        self.chats.retain(|k, _| k.mac != id);
        self.outbox.retain(|o| o.key.mac != id);
        self.usage.retain(|k, _| k.0 != id);
        self.usage_seen.borrow_mut().clear();
        self.save();
        while self.nav.can_pop() {
            self.nav.pop(cx);
        }
    }

    // ---- notifications --------------------------------------------------------------------------------------------------------------

    fn push_event(&mut self, p: PushEvent, cx: &mut Cx) {
        match p {
            PushEvent::Registered { device, .. } | PushEvent::TokenChanged(device) => {
                self.push.token = device.token;
                self.push.service = push::service(&device.environment).to_string();
                self.share_push_keys(cx);
                self.register_relay(cx);
            }
            PushEvent::Failed { why, .. } => {
                self.settings.notify = false;
                self.save();
                let text = match (why == "denied", self.android) {
                    (true, true) => "Notifications are off for this app in the phone's Settings.",
                    (true, false) => "Notifications are off for this app in the iPhone's Settings.",
                    (false, true) => "Google did not answer: notifications are not on yet.",
                    (false, false) => "Apple did not answer: notifications are not on yet.",
                };
                self.say(&crate::native::worded(text), cx);
            }
            PushEvent::Received(note) => {
                if let Some(t) = push::ticket_of(&note.data) {
                    let t = t.to_string();
                    self.got_ticket(&t, cx);
                }
            }
            PushEvent::Opened(note) => {
                if let Some(t) = push::ticket_of(&note.data) {
                    let t = t.to_string();
                    self.got_ticket(&t, cx);
                } else if let Some(target) = push::target_of(&note.data) {
                    self.open_later = Some(target);
                    self.open_waiting(cx);
                } else if let Some(sealed) = note.data["ma"].as_str() {
                    // the extension did not word this one: open it here, once the keys are read
                    self.sealed_later = Some(sealed.to_string());
                    self.open_sealed(cx);
                }
            }
            PushEvent::Permission { .. } => {}
        }
    }

    fn open_sealed(&mut self, cx: &mut Cx) {
        let Some(sealed) = &self.sealed_later else { return };
        let keys = self.macs.iter().filter_map(|m| m.key.as_deref());
        if let Some(target) = keys.into_iter().find_map(|k| push::open_note(k, sealed)) {
            self.sealed_later = None;
            self.open_later = Some(target);
            self.open_waiting(cx);
        }
    }

    fn open_waiting(&mut self, cx: &mut Cx) {
        let Some((mac, master, pane)) = self.open_later.clone() else { return };
        let key = Key::new(&mac, &master, pane);
        if self.sample.is_none() && self.pane(&key).is_some() {
            self.open_later = None;
            // a notification is about the newest: a chat left scrolled up opens there again
            cx.scroll_to_end(&ui::scroll_id(&key));
            self.show_chat(key, cx);
        }
    }

    /// Asks the relay for a ticket when there is no fresh one and a Mac sends its notifications through it.
    fn register_relay(&mut self, _cx: &mut Cx) {
        if self.push.token.is_empty() || !self.settings.notify || self.push.waiting {
            return;
        }
        let Some(relay) = self.relay.clone() else { return };
        let fresh = self.tickets.get(&relay).is_some_and(|t| t.token == self.push.token && now_ms().saturating_sub(t.at) < push::RENEW_MS);
        if fresh || !self.macs.iter().any(|m| !m.sample && self.ours(m.saved.relay.as_deref())) {
            return;
        }
        self.push.waiting = true;
        let (service, token, mailbox) = (self.push.service.clone(), self.push.token.clone(), self.mailbox.clone());
        std::thread::spawn(move || {
            let status = push::register(&relay, &service, &token);
            mailbox.post(PluginEvent::new("relay", "registered", &json!({"status": status})));
        });
    }

    fn got_ticket(&mut self, ticket: &str, cx: &mut Cx) {
        let Some(relay) = self.relay.clone().filter(|_| std::mem::take(&mut self.push.waiting)) else { return };
        self.tickets.insert(relay.clone(), Ticket { ticket: ticket.to_string(), token: self.push.token.clone(), at: now_ms() });
        self.save();
        rustcanvas_plugin_secure::delete(cx, PUSH_TICKET, Scope::Shared);
        let ids: Vec<String> = self.macs.iter().filter(|m| m.net == Net::Online && !m.sample && m.saved.relay.as_deref() == Some(relay.as_str())).map(|m| m.saved.id.clone()).collect();
        for id in ids {
            self.request(&id, json!({"op": "push_register", "ticket": ticket, "clears": true, "stops": true}), Pending::Ticket, cx);
        }
    }

    /// For a bug report: what the app knows about itself. No chat, no command, no path, no address.
    pub fn diagnostics(&self) -> String {
        let mut s = format!("Master Agent {} (protocol {})\n", env!("CARGO_PKG_VERSION"), wire::PROTO);
        for (i, m) in self.macs.iter().enumerate() {
            s += &format!(
                "mac {}: {:?}, {}, hub {}, upgrade {}, {} windows, {} addresses, relay {}, remote {}, via {}\n",
                i + 1,
                m.net,
                m.saved.mode,
                if m.version.is_empty() { "?" } else { &m.version },
                m.upgrade.as_deref().unwrap_or("-"),
                m.saved.masters.len(),
                m.saved.addrs.len(),
                if m.saved.relay.is_some() { "yes" } else { "no" },
                if m.saved.remote.is_some() { "yes" } else { "no" },
                m.via.as_deref().unwrap_or("-"),
            );
        }
        s += &format!("settings: face id {}, notifications {}, token {}, tickets {}\n", self.settings.face_id, self.settings.notify, if self.push.token.is_empty() { "none" } else { &self.push.service }, self.tickets.len());
        s
    }

    /// Whether a paired Mac has not been heard for so long that it has forgotten the phone.
    pub fn forgotten(&self, m: &Mac) -> bool {
        !m.sample && m.net != Net::Online && m.saved.seen > 0 && now_ms().saturating_sub(m.saved.seen) > FORGOTTEN_MS
    }
}

fn apply_welcome(mac: &mut Mac, w: &Value) {
    let text = |v: &Value| v.as_str().map(String::from);
    mac.saved.name = text(&w["mac"]["name"]).unwrap_or_else(|| "Mac".into());
    mac.saved.mode = text(&w["mode"]).unwrap_or_else(|| "view".into());
    mac.saved.relay = text(&w["relay"]);
    mac.saved.remote = remote_of(&w["remote"]);
    // a hub that does not say at all is from before remote access
    mac.saved.outdated = w.get("remote").is_none();
    mac.upgrade = text(&w["upgrade"]);
    mac.version = text(&w["version"]).unwrap_or_default();
    let addrs: Vec<String> = w["addrs"].as_array().into_iter().flatten().filter_map(text).collect();
    if !addrs.is_empty() {
        // the address that just answered stays first
        let mut all = addrs;
        for a in &mac.saved.addrs {
            if !all.contains(a) {
                all.push(a.clone());
            }
        }
        all.truncate(12);
        mac.saved.addrs = all;
    }
}

fn remote_of(v: &Value) -> Option<RemoteAt> {
    wire::remote_at(v["url"].as_str()?, v["room"].as_str()?)
}

/// A refused request, in words.
pub fn refusal(code: &str, msg: &Value) -> String {
    match code {
        "view_only" => return crate::native::worded("This phone can only view. Change it on the Mac."),
        "version" => "This Mac's master-agent is too old to take that.",
        "dialog" => "A question is open there. Answer it first.",
        "draft" => "Text is typed on the Mac: nothing was sent. Send or clear it there.",
        "dead" => "That pane has ended.",
        "no_pane" | "gone" => "That window is gone.",
        "not_submitted" => "Typed on the Mac, but the turn did not start.",
        "image" => "That picture could not be sent.",
        "empty" => "Nothing to send.",
        _ => return msg["error"].as_str().unwrap_or("The Mac refused.").to_string(),
    }
    .to_string()
}

rustcanvas::host!(Phone);

thread_local! {
    static SHIFT_HELD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TOUCHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The host says so at each touch, key or scroll: what keeps a passed check good, also where no action follows (a scroll).
#[uniffi::export]
pub fn user_active() {
    TOUCHED.set(true);
}

/// The host says so around the one Return of a hardware keyboard it forwards with Shift held (`UiApp::key`, which has no
/// modifiers): that one does what a tap on Send does.
#[uniffi::export]
pub fn set_shift_held(held: bool) {
    SHIFT_HELD.set(held);
}
