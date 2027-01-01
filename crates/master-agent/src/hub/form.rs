//! A whole form of a Safari page asked for at once (docs/hub/protocol.md, "Forms"). The page's own document is read and filled with page
//! script, fields inside a frame through Safari's accessibility tree ([super::frames]). The checks are those of [super::secret]: https,
//! the same site, the page looked at again next to the typing. What the person types is in no result, log or event.
use super::frames;
use super::secret::{self, clean, origin, page_after, page_allowed, plain, safari, same_site, script, shown_path, words, Put, Ready, Session, Typed, BUTTONS};
use super::wire::{self, B64};
use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;
use zeroize::Zeroizing;

const HELPERS: &str = include_str!("form_page.js");
const READ: &str = include_str!("form_read.js");
const DIALOG: &str = include_str!("form_dialog.js");
const MAX_FIELDS: usize = 40;
/// The longest one answer of a field, and all of them as the phone sends them.
const MAX_ONE: usize = 4096;
const MAX_ANSWERS: usize = 32768;

/// A field the person is asked for. Every word of it comes from the page: cleaned and cut, and never taken for the Mac's own.
#[derive(Clone, Debug)]
pub struct Field {
    label: String,
    kind: String,
    options: Vec<String>,
    /// what the page holds now (an option's index; "1"/"0" for a box); never read of a password, card number or code
    value: String,
    required: bool,
    secret: bool,
    /// the value came from whoever asked
    suggested: Option<String>,
    at: At,
}

#[derive(Clone, Debug)]
enum At {
    /// the page's own document: the elements (several for radios) and what each looked like
    Page { ks: Vec<u64>, sigs: Vec<String>, to: Value, name: String },
    /// inside a frame or a shadow root: its origin, its label and which of the like-labelled ones it is
    Frame { origin: String, frames: Vec<String>, label: String, nth: usize },
}

pub struct Form {
    asker: Session,
    window: u64,
    tab: u64,
    host: String,
    href: String,
    pub(super) fields: Vec<Field>,
    then: Then,
    /// boxes only the person may tick, and captchas, not yet done
    consent: u64,
    left: u64,
}

#[derive(Clone)]
enum Then {
    Nothing,
    Submit,
    /// the button's words and where it posts
    Click { text: String, label: String, to: Value },
}

/// The request's own part: which tab, what is suggested, and what happens after.
pub struct Wanted {
    pub window: u64,
    pub tab: u64,
    pub submit: bool,
    pub click: Option<String>,
    pub prefill: Vec<(String, String)>,
}

impl Wanted {
    pub fn parse(v: &Value) -> Result<Wanted, String> {
        let n = |k: &str| v[k].as_u64().filter(|n| *n > 0).ok_or(format!("the request needs {k}"));
        let click = v["click"].as_str().filter(|s| !s.is_empty()).map(String::from);
        let submit = v["submit"] == true;
        if submit && click.is_some() {
            return Err("the request takes submit or click, not both".into());
        }
        let prefill = v["prefill"]
            .as_array()
            .into_iter()
            .flatten()
            .take(MAX_FIELDS)
            .filter_map(|p| Some((p["field"].as_str()?.to_string(), p["value"].as_str()?.to_string())))
            .collect();
        Ok(Wanted { window: n("window")?, tab: n("tab")?, submit, click, prefill })
    }
}

/// A word of the page as it is shown: one line, nothing unseen, none of the marks the prompt uses.
fn page_text(s: &str, max: usize) -> String {
    clean(&words(s), max)
}

fn code(e: &str) -> &'static str {
    match e {
        "moved" => "the page changed",
        "form" => "the form changed",
        "button" => "the button changed",
        "disabled" => "the button stays disabled",
        "invalid" => "the form is not complete",
        _ => "the page's script failed",
    }
}

fn run(window: u64, tab: u64, body: &str) -> Result<(String, Value), String> {
    let (url, out) = safari(window, tab, body)?;
    let p: Value = serde_json::from_str(&out).map_err(|_| "the page gave no answer (is it loaded?)")?;
    Ok((url, p))
}

pub fn ready(asker: &Session, want: &Wanted) -> Result<Ready, String> {
    asker.may_use(want.window)?;
    let b = match (&want.click, want.submit) {
        (Some(t), _) => json!({"text": t}),
        (None, true) => json!({"submit": true}),
        _ => Value::Null,
    };
    let look = script(&format!(
        "var B={b};{HELPERS}{READ}var a=f?url(f.getAttribute('action')||''):null;{BUTTONS}var bs=buttons();return JSON.stringify({{href:location.href,host:location.hostname,fields:fields,left:left,iframes:document.querySelectorAll('iframe').length,action:a,form:!!f,get:!!(f&&String(f.getAttribute('method')||'get').toLowerCase()==='get'),count:bs.length,button:bs[0]?about(bs[0]):null}})"
    ));
    let (url, p) = run(want.window, want.tab, &look)?;
    if let Some(e) = p["e"].as_str() {
        return Err(code(e).into());
    }
    let (scheme, host) = origin(&url).ok_or("the page's address is not readable")?;
    if !page_allowed(&scheme, &host) {
        return Err(format!("the page is {scheme}://{host}: a form is only filled on an https page"));
    }
    if p["host"].as_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase()) != Some(host.clone()) {
        return Err("the page changed while it was looked at".into());
    }
    let href = p["href"].as_str().ok_or("the page's address is not readable")?.to_string();
    let count = |k: &str| p["left"][k].as_u64().unwrap_or(0);
    let (consent, captcha, mut other) = (count("consent"), count("captcha"), count("other"));

    // a place the values would be posted to: on the page's own site, and named when it is another host of it
    let mut sent_to: Option<String> = None;
    let mut posts = |to: &Value| -> Result<(), String> {
        let Some(to) = to.as_str() else { return Ok(()) };
        let (s, h) = origin(to).ok_or("the form sends to an address that is not readable")?;
        if !page_allowed(&s, &h) || !same_site(&h, &host) {
            return Err(format!("the form posts to {h} but the page is on {host}"));
        }
        if h != host {
            sent_to = Some(h);
        }
        Ok(())
    };
    let mut fields = vec![];
    for f in p["fields"].as_array().into_iter().flatten() {
        if fields.len() == MAX_FIELDS {
            other += 1;
            continue;
        }
        posts(&f["to"])?;
        let s = |k: &str| f[k].as_str().unwrap_or("").to_string();
        let kind = s("type");
        let ks: Vec<u64> = f["ks"].as_array().into_iter().flatten().filter_map(Value::as_u64).collect();
        let sigs: Vec<String> = f["sigs"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
        if ks.is_empty() || ks.len() != sigs.len() {
            return Err("the page gave no usable answer".into());
        }
        let options: Vec<String> = f["options"].as_array().into_iter().flatten().map(|o| page_text(o.as_str().unwrap_or(""), 60)).collect();
        let mut label = page_text(&s("label"), 80);
        if label.is_empty() {
            label = format!("Field {}", fields.len() + 1);
        }
        let value: String = s("value").chars().filter(|c| kind == "textarea" || !c.is_control()).collect();
        let secret = f["secret"] == true;
        fields.push(Field { label, options, value, required: f["required"] == true, secret, suggested: None, at: At::Page { ks, sigs, to: f["to"].clone(), name: s("name") }, kind });
    }

    if p["iframes"].as_u64().unwrap_or(0) > 0 {
        match frames::with_frames(asker, want.window, want.tab, |_, rows, now| Ok((frames::fields_in_frames(rows), now.to_string()))) {
            Ok(((found, left), now)) => {
                if now != href {
                    return Err("the page changed while it was looked at".into());
                }
                other += left;
                for f in found {
                    if fields.len() == MAX_FIELDS {
                        other += 1;
                        continue;
                    }
                    let label = page_text(&f.label, 80);
                    fields.push(Field {
                        label: if label.is_empty() { format!("Field {}", fields.len() + 1) } else { label },
                        kind: if f.secure { "password" } else { "text" }.into(),
                        options: vec![],
                        value: String::new(),
                        required: false,
                        secret: f.secure,
                        suggested: None,
                        at: At::Frame { origin: f.origin, frames: f.frames, label: f.label, nth: f.nth },
                    });
                }
            }
            // the frames cannot be read (no Accessibility permission, say): what is in them stays the person's
            Err(_) => other += 1,
        }
    }
    if fields.is_empty() {
        return Err("no form field that can be filled is visible on the page".into());
    }
    prefill(&mut fields, &want.prefill);

    let in_address = "that form would put the values in the page's address: it is not submitted";
    let get = p["button"]["get"] == true;
    let (then, then_words) = match (&want.click, want.submit) {
        (Some(text), _) => {
            if p["count"] != 1 {
                return Err(if p["count"] == 0 { "no button matches click" } else { "several buttons match click: name one" }.into());
            }
            let label = p["button"]["label"].as_str().unwrap_or("").to_string();
            let shown = clean(&label, 60);
            if shown.is_empty() || shown != label.replace('\u{fe0f}', "") {
                return Err("the button has no name that can be shown as it is".into());
            }
            if get {
                return Err(in_address.into());
            }
            posts(&p["button"]["to"])?;
            posts(&p["action"])?;
            (Then::Click { text: text.clone(), label, to: p["button"]["to"].clone() }, format!("the button “{shown}” is pressed"))
        }
        (None, true) => {
            if p["form"] != true {
                return Err("the fields are in no form: name the button to press with click".into());
            }
            if get || (p["button"].is_null() && p["get"] == true) {
                return Err(in_address.into());
            }
            posts(&p["action"])?;
            (Then::Submit, "the form is submitted".to_string())
        }
        _ => (Then::Nothing, "nothing else: the fields are only filled".to_string()),
    };

    let mut warnings = vec![];
    if host.split('.').any(|l| l.starts_with("xn--")) {
        warnings.push("The site's name uses letters from another alphabet: it may imitate a known one.".to_string());
    }
    let mut rows = vec![("Site", host.clone()), ("Page", shown_path(&href)), ("Fields", fields.len().to_string())];
    if let Some(h) = sent_to {
        rows.push(("Sent to", h));
    }
    rows.push(("Then", then_words));
    let mut others: Vec<String> = fields.iter().filter_map(|f| match &f.at { At::Frame { origin, .. } if *origin != format!("{scheme}://{host}") => Some(origin.clone()), _ => None }).collect();
    others.sort();
    others.dedup();
    for o in others {
        warnings.push(format!("Some fields are in a frame of {o}: what you type there goes to it."));
    }
    if consent + captcha > 0 {
        let pressed = if matches!(then, Then::Nothing) { "" } else { " Nothing is submitted while they wait." };
        warnings.push(format!("Terms, consent and captcha boxes are left for you on the Mac ({}).{pressed}", consent + captcha));
    }
    if other > 0 {
        warnings.push(format!("Not in this form, fill them on the page: {other} field(s)."));
    }
    let title = format!("Fill in a form on {host}");
    let form = Form { asker: asker.clone(), window: want.window, tab: want.tab, host, href, fields, then, consent: consent + captcha, left: consent + captcha + other };
    Ok(Ready { title, rows, warnings, put: Put::Form(Box::new(form)) })
}

/// A suggested value goes to the field whose label or name is what was named, else the only one that contains it. Never to a secret.
fn prefill(fields: &mut [Field], suggested: &[(String, String)]) {
    for (name, value) in suggested {
        let want = name.to_lowercase();
        let names = |f: &Field| -> Vec<String> {
            let mut n = vec![f.label.to_lowercase()];
            match &f.at {
                At::Page { name, .. } => n.push(name.to_lowercase()),
                At::Frame { label, .. } => n.push(label.to_lowercase()),
            }
            n
        };
        let open = |f: &Field| !f.secret && f.suggested.is_none();
        let exact = fields.iter().position(|f| open(f) && names(f).contains(&want));
        let near: Vec<usize> = fields.iter().enumerate().filter(|(_, f)| open(f) && names(f).iter().any(|n| n.contains(&want))).map(|(i, _)| i).collect();
        let Some(i) = exact.or_else(|| (near.len() == 1).then(|| near[0])) else { continue };
        let f = &mut fields[i];
        let v = value.to_lowercase();
        f.suggested = match f.kind.as_str() {
            "select" | "radio" => f.options.iter().position(|o| o.to_lowercase() == v).map(|i| i.to_string()),
            "checkbox" => match v.as_str() {
                "1" | "yes" | "true" | "on" => Some("1".into()),
                "0" | "no" | "false" | "off" => Some("0".into()),
                _ => None,
            },
            _ => (plain(value, f.kind == "textarea") && value.len() <= MAX_ONE).then(|| value.clone()),
        };
    }
}

impl Form {
    /// What the dialogs are told of the fields: the same on the Mac and on the phone.
    pub fn shown(&self) -> Value {
        let page = self.href.split_once("://").and_then(|(s, r)| Some(format!("{s}://{}", r.split(['/', '?', '#']).next()?)));
        self.fields
            .iter()
            .map(|f| {
                let frame = match &f.at {
                    At::Frame { origin, .. } if Some(origin) != page.as_ref() => origin.clone(),
                    _ => String::new(),
                };
                json!({"label": f.label, "type": f.kind, "options": f.options, "value": f.suggested.as_ref().unwrap_or(&f.value),
                       "required": f.required, "secret": f.secret, "suggested": f.suggested.is_some(), "origin": frame})
            })
            .collect()
    }

    /// The answers ({"values":[...]}, in the fields' order) typed into the page. What comes back names each field by what the page
    /// called it before anything was typed, and says what happened to it.
    pub fn fill(&self, answers: &str) -> Result<Value, String> {
        let nothing = |e: &str| format!("nothing was filled: {e}");
        let got: Value = serde_json::from_str(answers).map_err(|_| nothing("the answers are not readable"))?;
        let got = got["values"].as_array().filter(|a| a.len() == self.fields.len()).ok_or_else(|| nothing("the answers do not match the form"))?;
        let mut results: Vec<&str> = vec![""; self.fields.len()];
        let mut page = vec![];
        let mut framed = vec![];
        for (i, f) in self.fields.iter().enumerate() {
            let v = got[i].as_str().unwrap_or("");
            let pick = matches!(f.kind.as_str(), "select" | "radio");
            let good = v.len() <= MAX_ONE
                && !v.contains(['\0', '\r'])
                && (f.kind == "textarea" || !v.contains('\n'))
                && (!pick || v.is_empty() || v.parse::<usize>().is_ok_and(|n| n < f.options.len()))
                && (f.kind != "checkbox" || v == "0" || v == "1");
            if !good {
                results[i] = "not_filled: the answer does not fit the field";
            } else if v.is_empty() && (pick || f.value.is_empty()) {
                results[i] = "left_empty";
            } else if v == f.value && !f.secret {
                results[i] = "unchanged";
            } else {
                match &f.at {
                    At::Page { ks, sigs, to, .. } => page.push((i, json!({"ks": ks, "sigs": sigs, "to": to, "type": f.kind, "v": v}))),
                    At::Frame { .. } => framed.push((i, v)),
                }
            }
        }
        self.asker.may_use(self.window).map_err(|e| nothing(&e))?;
        let check = format!("if(location.href!=={})return say('moved');", Value::from(self.href.as_str()));
        if !page.is_empty() {
            let w = Zeroizing::new(Value::from(page.iter().map(|p| p.1.clone()).collect::<Vec<_>>()).to_string());
            let body = Zeroizing::new(script(&format!(
                "{check}{HELPERS}var W={};var r=W.map(function(w){{var es=w.ks.map(function(k){{return all[k]}});if(es.some(function(e,i){{return !e||sig(e)!==w.sigs[i]||sends(e)!==w.to}}))return 'changed';var e=es[0],v=w.v;if(e.disabled||e.readOnly)return 'disabled';var fire=function(x){{x.dispatchEvent(new Event('input',{{bubbles:true}}));x.dispatchEvent(new Event('change',{{bubbles:true}}))}};if(w.type==='radio'){{var x=es[Number(v)];if(!x.checked)x.click();return x.checked?'ok':'notkept'}}if(w.type==='checkbox'){{if(e.checked!==(v==='1'))e.click();return e.checked===(v==='1')?'ok':'notkept'}}if(w.type==='select'){{e.selectedIndex=Number(v);fire(e);return e.selectedIndex===Number(v)?'ok':'notkept'}}e.focus();Object.getOwnPropertyDescriptor(e.tagName==='TEXTAREA'?HTMLTextAreaElement.prototype:HTMLInputElement.prototype,'value').set.call(e,v);fire(e);var kept=e.value.length===v.length;e.blur();return kept?'ok':'notkept'}});W=null;return JSON.stringify({{r:r}})",
                w.as_str()
            )));
            let (_, out) = run(self.window, self.tab, &body).map_err(|e| nothing(&e))?;
            if let Some(e) = out["e"].as_str() {
                return Err(nothing(code(e)));
            }
            for (n, (i, _)) in page.iter().enumerate() {
                results[*i] = match out["r"][n].as_str() {
                    Some("ok") => "filled",
                    Some("changed") => "not_filled: the field changed",
                    Some("disabled") => "not_filled: the field is disabled",
                    Some("notkept") => "not_filled: the page did not keep the value",
                    _ => "not_filled: the page gave no answer",
                };
            }
        }
        if !framed.is_empty() {
            let filled = frames::with_frames(&self.asker, self.window, self.tab, |ax, rows, now| {
                if now != self.href {
                    return Err("the page changed".into());
                }
                self.asker.may_use(self.window)?;
                Ok(framed
                    .iter()
                    .map(|(i, v)| {
                        let At::Frame { origin, frames, label, nth } = &self.fields[*i].at else { return (*i, "not_filled: the field changed") };
                        // the same document of the same origin as was shown, or nothing is typed
                        match frames::field_again(rows, frames, origin, label, *nth, self.fields[*i].secret) {
                            Some(row) => (*i, if ax.fill(row, v).is_ok() { "filled" } else { "not_filled: the frame did not take it" }),
                            None => (*i, "not_filled: the frame or the field changed"),
                        }
                    })
                    .collect::<Vec<_>>())
            });
            match filled {
                Ok(r) => r.into_iter().for_each(|(i, w)| results[i] = w),
                Err(_) => framed.iter().for_each(|(i, _)| results[*i] = "not_filled: the page or its frames could not be verified"),
            }
        }
        let count = |w: &str| results.iter().filter(|r| r.starts_with(w)).count();
        let (filled, failed) = (count("filled"), count("not_filled"));
        if failed > 0 && filled == 0 {
            let why = results.iter().find_map(|r| r.strip_prefix("not_filled: ")).unwrap_or("");
            return Err(nothing(why));
        }
        let fields: Vec<Value> = self.fields.iter().zip(&results).enumerate().map(|(i, (f, r))| json!({"i": i, "label": clean(&f.label, 60), "result": r})).collect();
        let mut out = json!({"host": self.host, "fields": fields, "filled": filled, "left_for_user": self.left});
        if !matches!(self.then, Then::Nothing) {
            let held = if failed > 0 {
                Some("a field could not be filled")
            } else if self.consent > 0 {
                Some("terms, consent or captcha boxes wait for the user")
            } else {
                None
            };
            match held.map_or_else(|| self.press(), |w| Err(w.to_string())) {
                Ok(action) => {
                    out["action"] = action.into();
                    out["page"] = page_after(self.window, self.tab, &self.href);
                }
                Err(e) => out["error"] = format!("filled, but not submitted: {e}").into(),
            }
        }
        Ok(out)
    }

    fn press(&self) -> Result<String, String> {
        // the page reacts to what was typed (a button that was off comes on)
        std::thread::sleep(Duration::from_millis(300));
        let first = self.fields.iter().find_map(|f| match &f.at {
            At::Page { ks, .. } => ks.first().copied(),
            At::Frame { .. } => None,
        });
        let (b, action) = match &self.then {
            Then::Submit => (json!({"submit": true}), "submitted the form".to_string()),
            Then::Click { text, label, .. } => (json!({"text": text}), format!("pressed “{}”", clean(label, 60))),
            Then::Nothing => return Err("nothing to press".into()),
        };
        let press = match &self.then {
            Then::Click { label, to, .. } => format!(
                "var bs=buttons();var x=bs[0];if(bs.length!==1||name(x)!=={}||about(x).to!=={to}||about(x).get)return say('button');if(x.disabled)return say('disabled');if(f&&x.form===f&&!x.formNoValidate&&!f.checkValidity())return say('invalid');setTimeout(function(){{x.click()}},100);return say('done')",
                Value::from(label.as_str())
            ),
            _ => "if(!f||!f.requestSubmit)return say('form');if(!f.checkValidity())return say('invalid');var x=buttons()[0];if(x&&(x.disabled||about(x).get))return say('disabled');setTimeout(function(){f.requestSubmit(x||undefined)},100);return say('done')".into(),
        };
        let body = script(&format!(
            "if(location.href!=={})return say('moved');var B={b};{HELPERS}var e0=all[{}];var f=e0?e0.form:null;{BUTTONS}{press}",
            Value::from(self.href.as_str()),
            first.map_or(-1, |k| k as i64)
        ));
        self.asker.may_use(self.window)?;
        let (_, out) = run(self.window, self.tab, &body)?;
        match out["e"].as_str() {
            Some("done") => Ok(action),
            other => Err(code(other.unwrap_or("")).into()),
        }
    }
}

// ---- the dialog on the Mac ----------------------------------------------------------------------------------------

pub fn dialog(message: &str, fields: &Value, wait: Duration, then: impl FnOnce(Typed) + Send + 'static) -> std::io::Result<secret::Dialog> {
    let render = std::env::var("MASTER_AGENT_FORM_RENDER").ok().filter(|_| cfg!(debug_assertions));
    let data = json!({"message": message, "fields": fields, "wait": wait.as_secs().max(1), "render": render});
    // on stdin with the script: the page's values are not for the list of processes
    let source = format!("var D={data};\n{DIALOG}");
    let mut c = std::process::Command::new(secret::program("MASTER_AGENT_OSASCRIPT", "/usr/bin/osascript"));
    c.args(["-l", "JavaScript", "-"]);
    secret::Dialog::spawn(c, source, |v| (v.len() <= MAX_ANSWERS && serde_json::from_str::<Value>(v).is_ok_and(|v| v["values"].is_array())).then(|| v.to_string()), then)
}

// ---- the answers on their way from the phone ----------------------------------------------------------------------

/// The answers out of what the phone sealed to this request's one-time key, under the forms' own label.
pub fn open(one_time: &[u8; 32], device_key: &[u8; 32], id: &str, epk: &str, sealed: &str) -> Option<Zeroizing<String>> {
    let epk: [u8; 32] = B64.decode(epk).ok()?.try_into().ok()?;
    let padded = Zeroizing::new(wire::open_form(one_time, &epk, device_key, id, &B64.decode(sealed).ok()?)?);
    let n = usize::from(u16::from_be_bytes([*padded.first()?, *padded.get(1)?]));
    let text = std::str::from_utf8(padded.get(2..2 + n)?).ok()?;
    (n <= MAX_ANSWERS).then(|| Zeroizing::new(text.to_string()))
}

#[cfg(test)]
#[path = "form_tests.rs"]
mod tests;
