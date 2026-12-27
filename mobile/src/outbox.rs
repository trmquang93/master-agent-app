//! Messages on their way: a message is in its chat from the tap on Send until the Mac's transcript shows it, so nothing typed is ever out
//! of sight. A working claude reads it at its next step; until then the bubble says so.
use crate::files::Attached;
use crate::model::Entry;
use crate::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// no answer from the Mac yet
    Sending,
    /// typed into the pane and submitted
    Delivered,
    /// the connection dropped before the Mac answered: it may have gone, so it is never sent again by itself
    Unsure,
}

/// A message whose files are on their way.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Upload {
    /// the request of the piece that is out, None between two
    pub piece: Option<u64>,
    pub queue: bool,
}

#[derive(Clone, Debug)]
pub struct Outgoing {
    pub key: Key,
    pub text: String,
    pub images: Vec<String>,
    pub files: Vec<Attached>,
    /// its files are not all on the Mac yet: the message itself has not gone
    pub uploading: Option<Upload>,
    /// the Mac lost the files and they were sent over again
    pub again: u8,
    /// see [`crate::Action::DiscardAndSend`]: it goes with the message once the files are up
    pub discard: Option<String>,
    pub rid: u64,
    /// the chat's last entry when it was sent
    pub after: Option<(u64, u64)>,
    pub state: Sent,
    /// its turn ended and the transcript never showed it (an older Mac): it stays where it was sent
    pub settled: bool,
}

fn words(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The transcript's new entries against what is on its way: what they show leaves the outbox. One prompt can hold several messages (claude
/// joins what waited for a turn), and one message is shown once.
pub fn arrived(outbox: &mut Vec<Outgoing>, key: &Key, fresh: &[Entry]) {
    for e in fresh.iter().filter(|e| e.k == "user" && matches!(e.from.as_str(), None | Some("" | "you"))) {
        let said = words(&e.text);
        let mut shown: Vec<String> = Vec::new();
        outbox.retain(|o| {
            let text = words(&o.text);
            let here = o.key == *key && o.uploading.is_none() && (o.files.is_empty() || !e.files.is_null()) && o.after.is_none_or(|a| (e.o, e.i) > a) && !shown.contains(&text) && (said.contains(&text) || (e.cut && text.starts_with(&said)));
            if here {
                shown.push(text);
            }
            !here
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(text: &str, after: u64) -> Outgoing {
        Outgoing { key: Key::new("m", "w", 1), text: text.into(), images: vec![], files: vec![], uploading: None, again: 0, discard: None, rid: 0, after: Some((after, 0)), state: Sent::Delivered, settled: false }
    }

    fn user(o: u64, text: &str) -> Entry {
        Entry { k: "user".into(), o, text: text.into(), ..Entry::default() }
    }

    fn left(outbox: &[Outgoing]) -> Vec<&str> {
        outbox.iter().map(|o| o.text.as_str()).collect()
    }

    #[test]
    fn a_message_leaves_when_the_transcript_shows_it_and_only_then() {
        let key = Key::new("m", "w", 1);
        let mut outbox = vec![out("run the tests", 10), out("yes", 10), out("yes", 10)];
        // said before it was sent, another pane's words, another session's: not this message
        arrived(&mut outbox, &key, &[user(5, "run the tests")]);
        arrived(&mut outbox, &Key::new("m", "w", 2), &[user(20, "run the tests")]);
        let mut peer = user(21, "run the tests");
        peer.from = "master".into();
        arrived(&mut outbox, &key, &[peer]);
        assert_eq!(left(&outbox), ["run the tests", "yes", "yes"]);
        // claude joined what waited, and filed a photo as a mark in front
        arrived(&mut outbox, &key, &[user(30, "[Image #1] run  the tests\nyes")]);
        assert_eq!(left(&outbox), ["yes"], "one of the two alike is still on its way");
        arrived(&mut outbox, &key, &[user(31, "yes")]);
        assert!(outbox.is_empty());
    }
}
