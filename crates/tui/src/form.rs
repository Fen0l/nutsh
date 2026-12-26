//! The generic form: an action's `Field`s as a labelled column. It collects strings only;
//! `core::actions::build_body` validates, substitutes, and types them.
//!
//! The reference picker lives here too, because it is the form's: it opens over one field, it
//! writes one field, and it closes back onto the form. `crate::picker::Picker` is a different
//! thing with the same shape - the child *kinds* of a row, not the *rows* of a kind.

use std::collections::HashMap;

use nutsh_catalog::{Field, FieldType, Kind};
use nutsh_core::store::Failure;
use serde_json::Value;

use crate::confirm::Change;
use crate::key::Key;
use crate::palette::window;
use crate::text::{Edit, Input};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Moved,
    Edited,
    Submit,
    Cancelled,
    /// `enter` on a `Reference`: the app opens a picker over the referenced kind.
    Pick(&'static str),
    Ignored,
}

pub struct Form {
    pub title: String,
    /// Visible fields only; `hidden` ones never appear and are filled from their `value`.
    pub fields: Vec<&'static Field>,
    values: Vec<Input>,
    pub selected: usize,
    pub error: Option<String>,
    /// `loading…` while a reference picker's list subscription is in flight.
    pub loading: bool,
    /// Why the reference picker's list came back with nothing, when it failed rather than
    /// being empty. `loading` alone cannot tell the two apart, and "no rows" for an
    /// unreachable kind is a lie the user acts on.
    pub listing_error: Option<Failure>,
    /// The kinds this form has already asked for a one-shot list of. `enter`, `esc`, `enter`
    /// on the same reference would otherwise start a second walk over the same pages while
    /// the first is still running.
    listed: Vec<&'static str>,
    /// The reference picker over the selected field's kind, while it is open.
    pub picker: Option<RefPicker>,
}

impl Form {
    /// A blank form: every field starts at its seed. What a `POST` that makes something new
    /// opens with, where a skeleton is the shape of the thing to fill in.
    pub fn open(title: &str, fields: &'static [Field]) -> Form {
        Form::over(title, fields, None)
    }

    /// The same form, over an entity that already exists: `current` is what it has, from
    /// `nutsh_core::actions::current_values`.
    ///
    /// A current value wins over the field's own seed, because that is the whole point: an
    /// update edits what is there. A field the entity has **no** value for is where the two
    /// cases part. A blank form offers the shape - a JSON skeleton, an enum's first option -
    /// because there is nothing it could overwrite. An edit offers nothing, because
    /// `build_body` sends whatever a field holds and `Client::update` merges that over a fresh
    /// `GET`: a field left empty keeps what the Prism Central has, and a field holding a
    /// skeleton nobody typed replaces it. Sixty of the seventy-one `PUT` and `PATCH` forms are
    /// over kinds the scheduler narrows, so most of their fields are outside the `$select` and
    /// have no current value to offer.
    ///
    /// A curated `value` is the exception, and stands in both: it is this program's own
    /// instruction about what that field must carry, not a guess at what the entity has.
    pub fn over(
        title: &str,
        fields: &'static [Field],
        current: Option<&HashMap<&str, String>>,
    ) -> Form {
        let editing = current.is_some();
        let current = current.cloned().unwrap_or_default();
        let visible: Vec<&'static Field> = fields.iter().filter(|f| !f.hidden).collect();
        let values = visible
            .iter()
            .map(|f| match (current.get(f.name), &f.ty, f.value) {
                // What the entity reports and a curated list leaves out is a state, not a
                // choice: the field opens empty, so an untouched submit cannot send it back.
                // Only a curated list: a generated one is the schema's own, known by the `$`
                // placeholders every generated list carries, and a value it does not have is
                // one a newer Prism Central reports. That opens as what the row has, as
                // every other value does, and an untouched submit keeps it.
                (Some(now), FieldType::Enum(vs), _)
                    if !vs.contains(&now.as_str()) && !vs.iter().any(|v| v.starts_with('$')) =>
                {
                    Input::default()
                }
                (Some(now), _, _) => Input::from(now.as_str()),
                (_, _, Some(v)) if !v.starts_with('$') => Input::from(v),
                // Nothing invented over an existing entity: see above.
                _ if editing => Input::default(),
                // A seed the user edits; a substitution is expanded at submit, not shown raw.
                (_, FieldType::Json(seed), None) => Input::from(*seed),
                (_, FieldType::Enum(vs), _) => {
                    Input::from(offered(vs).first().copied().unwrap_or(""))
                }
                _ => Input::default(),
            })
            .collect();
        Form {
            title: title.to_string(),
            fields: visible,
            values,
            selected: 0,
            error: None,
            loading: false,
            listing_error: None,
            listed: Vec::new(),
            picker: None,
        }
    }

    /// Whether a one-shot list for `kind` has already been started from this form. Recorded on
    /// the first ask, so a second `enter` on the same reference reopens the box over whatever
    /// the store has rather than walking the pages again.
    pub(crate) fn first_listing_of(&mut self, kind: &'static str) -> bool {
        if self.listed.contains(&kind) {
            return false;
        }
        self.listed.push(kind);
        true
    }

    pub fn key(&mut self, key: Key) -> Event {
        let Some(field) = self.fields.get(self.selected).copied() else {
            // Every field hidden: there is nothing to edit and nowhere to move, but the form
            // is still what fills the body from those fields' `value`s, so the two keys that
            // do not name a field have to go on working.
            return match key {
                Key::Enter => Event::Submit,
                Key::Esc => Event::Cancelled,
                _ => Event::Ignored,
            };
        };
        // The picker's two keys, taken before the rest because both depend on whether the
        // field is already filled. `enter` lists only while it is empty - a reference that has
        // been chosen has to be submittable, or a form whose one field is a reference could
        // never be sent at all - and `space` is what reopens the list to change it.
        if let FieldType::Reference(Some(kind)) = field.ty {
            match key {
                Key::Enter if self.values[self.selected].is_empty() => return Event::Pick(kind),
                Key::Char(' ') => return Event::Pick(kind),
                _ => {}
            }
        }
        match key {
            Key::Esc => Event::Cancelled,
            Key::Enter => Event::Submit,
            Key::Tab | Key::Down => {
                self.selected = (self.selected + 1).min(self.fields.len().saturating_sub(1));
                Event::Moved
            }
            Key::BackTab | Key::Up => {
                self.selected = self.selected.saturating_sub(1);
                Event::Moved
            }
            // `←`/`→` cycle an enum. Every other field type falls past this to the cursor.
            Key::Left | Key::Right if matches!(field.ty, FieldType::Enum(_)) => {
                let FieldType::Enum(all) = field.ty else {
                    return Event::Ignored;
                };
                let values = offered(all);
                if values.is_empty() {
                    return Event::Ignored;
                }
                let current = values
                    .iter()
                    .position(|v| *v == self.values[self.selected].as_str());
                // An empty field is before the first option and after the last, so the first
                // `→` lands on the first rather than skipping it.
                let next = match (current, key == Key::Right) {
                    (Some(at), true) => (at + 1) % values.len(),
                    (Some(at), false) => (at + values.len() - 1) % values.len(),
                    (None, true) => 0,
                    (None, false) => values.len() - 1,
                };
                self.values[self.selected] = Input::from(values[next]);
                self.error = None;
                Event::Edited
            }
            Key::Char(' ') if field.ty == FieldType::Bool => {
                let on = self.values[self.selected].as_str() == "true";
                self.values[self.selected] = Input::from((!on).to_string());
                self.error = None;
                Event::Edited
            }
            // A checkbox and an enum are not typed into, moved through, or deleted from. Both are
            // drawn from their value as a whole word and `build_body` reads them the same way, so
            // one stray letter is a box that silently unticks (`"true"` plus an `x` is not
            // `"true"`) or an enum variant Prism Central has never heard of. One arm now rather
            // than two, because there are eight editing keys to refuse rather than two.
            _ if matches!(field.ty, FieldType::Bool | FieldType::Enum(_)) => Event::Ignored,
            // An integer refuses a letter on input rather than at submit, where the message
            // would arrive after everything else was typed.
            Key::Char(c) if field.ty == FieldType::Integer && !c.is_ascii_digit() => Event::Ignored,
            key => match self.values[self.selected].key(key) {
                Some(Edit::Changed) => {
                    self.error = None;
                    Event::Edited
                }
                Some(Edit::Moved) => Event::Moved,
                Some(Edit::Ignored) | None => Event::Ignored,
            },
        }
    }

    pub fn value(&self, name: &str) -> &str {
        self.fields
            .iter()
            .position(|f| f.name == name)
            .map_or("", |i| self.values[i].as_str())
    }

    /// Where the block goes on the selected field. An `Enum` and a `Bool` are drawn as whole
    /// words and take no cursor, so `ui` asks only for the fields that are typed into.
    pub fn cursor(&self) -> usize {
        self.values.get(self.selected).map_or(0, Input::cursor)
    }

    /// What `build_body` collects. Only visible fields are here; the hidden ones are filled
    /// from their `value`, which is the point of `hidden`.
    pub fn entered(&self) -> HashMap<&'static str, String> {
        self.fields
            .iter()
            .zip(&self.values)
            .map(|(f, v)| (f.name, v.as_str().to_string()))
            .collect()
    }

    /// The chosen row of a reference picker.
    pub fn set_selected_value(&mut self, value: String) {
        if let Some(slot) = self.values.get_mut(self.selected) {
            *slot = Input::from(value);
        }
        self.loading = false;
    }
}

/// The variants a form offers. `$UNKNOWN` and `$REDACTED` are what a v4 enum answers *with* -
/// the generator carries them because the schema does - and never something to send;
/// `build_body` passes an entered string through verbatim, so they are dropped here rather
/// than left for the user to cycle onto. An enum of nothing else keeps them: an empty cycle
/// would be worse than a wrong one.
fn offered(values: &'static [&'static str]) -> Vec<&'static str> {
    let kept: Vec<&'static str> = values
        .iter()
        .copied()
        .filter(|v| !v.starts_with('$'))
        .collect();
    if kept.is_empty() {
        values.to_vec()
    } else {
        kept
    }
}

/// Whether what a field holds is kept off the screen once the form has closed.
///
/// By the last segment of the body path, which is the property's own name in the schema: the
/// catalog has no type for a secret, and `password`, `clientSecret`, `privateKeyPassphrase`
/// and `credentialDetails` are how the specs spell one. The form itself draws what is typed;
/// the confirm is a second place, and it stays up while somebody is asked to look.
/// `tests::every_secret_in_the_catalog_is_one_this_knows` is what a new spelling fails.
pub fn is_secret(f: &Field) -> bool {
    if !matches!(f.ty, FieldType::Text | FieldType::Json(_)) {
        return false;
    }
    secret_key(f.name.rsplit('.').next().unwrap_or(f.name))
}

/// Whether a key names a secret, wherever it sits in a document: by the names the cache, the
/// recorder and the generator share, so a name that is a secret to them is one here, and by
/// the spellings that list does not have, which the request schemas use for a shared key or
/// an SNMP secret. The guest customization object is one whole: its payload is base64, which
/// no walk can judge field by field. It judges the name; [`hidden`] is what judges a value
/// under it.
fn secret_key(key: &str) -> bool {
    const ALSO: &[&str] = &[
        "presharedkey",
        "storageaccountkey",
        "productkey",
        "authkey",
        "privkey",
        "communitystring",
    ];
    let low = key.to_ascii_lowercase();
    nutsh_catalog::secret::is_secret_name(key)
        || key == nutsh_catalog::secret::OPAQUE_KEY
        || ALSO.iter().any(|end| low.ends_with(end))
}

/// What stands where a secret would be.
const NOT_SHOWN: &str = "(not shown)";

/// Whether a value under a key that names a secret is kept off the screen. A flag, a number
/// and an absence describe a secret and cannot carry one, and a confirm that hides
/// `isPasswordRemoteLoginEnabled` hides which way it is about to be switched.
fn hidden(secret: bool, value: &Value) -> bool {
    secret && !matches!(value, Value::Bool(_) | Value::Number(_) | Value::Null)
}

/// Whether an object is a pair whose `name` or `key` names a secret, which makes its `value`
/// one: `{"name": "password", "value": …}` has no secret key of its own.
fn names_a_secret(pair: &serde_json::Map<String, Value>) -> bool {
    ["name", "key"]
        .iter()
        .any(|k| pair.get(*k).and_then(Value::as_str).is_some_and(secret_key))
}

/// Whether the value under `key` in `pair` is a secret by where it sits.
fn secret_at(pair: bool, key: &str) -> bool {
    secret_key(key) || (pair && key == "value")
}

/// What an edit's form would send, a line a field, for the confirm to show.
///
/// `entered` is what the form holds and `current` what the row has, both by field name. A field
/// that holds something else than the row has is a change, shown with what it replaces; one the
/// row has no value for is shown alone. A field left empty is sent as an absence and is no
/// line at all.
///
/// A document is compared as what it says, because that is what is sent: `build_body` parses
/// it, so spacing is not a change. A change inside one is a line for each place that differs,
/// named by its path, and the document is never printed: the head of a long one is the same
/// whether it changed or not.
///
/// A form submitted as it opened changes nothing and is sent all the same, so the confirm
/// would be a question about nothing. It says so: the one field with its value where the form
/// has one field, a count where it has several, because a list of values nobody touched is
/// read as a list of changes.
pub fn changes(
    fields: &[Field],
    entered: &HashMap<&'static str, String>,
    current: &HashMap<&'static str, String>,
) -> Vec<Change> {
    let mut changed = Vec::new();
    let mut kept = Vec::new();
    for f in fields.iter().filter(|f| !f.hidden) {
        let Some(new) = entered.get(f.name).filter(|v| !v.is_empty()) else {
            continue;
        };
        let label = nutsh_core::actions::label_of(f).to_string();
        let now = current.get(f.name);
        if is_secret(f) {
            // Never beside what it replaces: the old value is a secret as well.
            if now.is_some_and(|now| same(f, now, new)) {
                kept.push(Change::Kept {
                    label,
                    value: NOT_SHOWN.to_string(),
                });
            } else {
                changed.push(Change::Set {
                    label,
                    new: NOT_SHOWN.to_string(),
                    now: None,
                });
            }
            continue;
        }
        match now {
            Some(now) if same(f, now, new) => kept.push(Change::Kept {
                label,
                value: whole(new),
            }),
            Some(now) => match documents(f, new, now) {
                Some((new, now)) => differences(&label, false, &new, &now, &mut changed),
                None => changed.push(Change::Set {
                    label,
                    new: whole(new),
                    now: Some(whole(now)),
                }),
            },
            None => changed.push(Change::Set {
                label,
                new: whole(new),
                now: None,
            }),
        }
    }
    if !changed.is_empty() {
        return changed;
    }
    match kept.len() {
        0 | 1 => kept,
        n => vec![Change::Note(format!(
            "nothing changed: {n} fields are sent as they are"
        ))],
    }
}

/// A field's value as the line shows it where it is shown whole: itself, unless it is a
/// document with a secret somewhere inside it, which a line that prints the document would
/// print too. Then it is the document with each secret replaced, so that the rest of what is
/// about to be sent can still be read.
fn whole(text: &str) -> String {
    let Ok(mut document) = serde_json::from_str::<Value>(text) else {
        return text.to_string();
    };
    if redact(false, &mut document) {
        document.to_string()
    } else {
        text.to_string()
    }
}

/// Replaces every secret in `value`, and says whether there was one.
fn redact(secret: bool, value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let pair = names_a_secret(map);
            let mut any = false;
            for (key, inner) in map.iter_mut() {
                any |= redact(secret || secret_at(pair, key), inner);
            }
            any
        }
        Value::Array(items) => {
            let mut any = false;
            for item in items {
                any |= redact(secret, item);
            }
            any
        }
        text @ Value::String(_) if secret => {
            *text = Value::String(NOT_SHOWN.to_string());
            true
        }
        _ => false,
    }
}

/// Both sides of a `Json` field as documents, when both are.
fn documents(f: &Field, new: &str, now: &str) -> Option<(Value, Value)> {
    if !matches!(f.ty, FieldType::Json(_)) {
        return None;
    }
    Some((
        serde_json::from_str(new).ok()?,
        serde_json::from_str(now).ok()?,
    ))
}

/// Whether the field holds what the row has: as a document where it is one, as text otherwise.
fn same(f: &Field, now: &str, new: &str) -> bool {
    now == new || documents(f, new, now).is_some_and(|(new, now)| new == now)
}

/// One [`Change`] for each place two documents differ, the path to it after the field's label.
///
/// Objects are walked key by key and arrays of one length item by item; anything else that
/// differs is one line, so an array that grew is a line and not one for every item after the
/// insertion. `secret` is whether the key this value sits under names one.
fn differences(at: &str, secret: bool, new: &Value, now: &Value, out: &mut Vec<Change>) {
    match (new, now) {
        (Value::Object(new), Value::Object(now)) => {
            let pair = names_a_secret(new) || names_a_secret(now);
            for (key, value) in new {
                let at = under(at, key);
                let secret = secret || secret_at(pair, key);
                match now.get(key) {
                    Some(old) => differences(&at, secret, value, old, out),
                    None => out.push(Change::Set {
                        label: at,
                        new: briefly(secret, value),
                        now: None,
                    }),
                }
            }
            for (key, old) in now.iter().filter(|(key, _)| !new.contains_key(*key)) {
                out.push(Change::Set {
                    label: under(at, key),
                    new: "(removed)".to_string(),
                    now: Some(briefly(secret || secret_at(pair, key), old)),
                });
            }
        }
        (Value::Array(new), Value::Array(now)) if new.len() == now.len() => {
            for (n, (value, old)) in new.iter().zip(now).enumerate() {
                differences(&format!("{at}[{n}]"), secret, value, old, out);
            }
        }
        _ if new == now => {}
        _ => out.push(Change::Set {
            label: at.to_string(),
            new: briefly(secret, new),
            now: Some(briefly(secret, now)),
        }),
    }
}

/// `at` one key deeper: `Nodes › nodeList`, then `Nodes › nodeList[0].name`.
fn under(at: &str, key: &str) -> String {
    if at.contains(" › ") {
        format!("{at}.{key}")
    } else {
        format!("{at} › {key}")
    }
}

/// A value inside a document in a few cells: a scalar as the document writes it, quotes and
/// all, so that `"3"` and `3` are not one line; a container as its size; and nothing of a
/// text or a container that sits under a key that names a secret.
fn briefly(secret: bool, value: &Value) -> String {
    if hidden(secret, value) {
        return NOT_SHOWN.to_string();
    }
    match value {
        Value::Object(map) => format!("{{{} keys}}", map.len()),
        Value::Array(items) => format!("[{} items]", items.len()),
        scalar => scalar.to_string(),
    }
}

/// One row of the kind a `Reference` field names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub ext_id: String,
    pub name: String,
}

/// What a key did in the reference picker, for the app to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picked {
    Filtered,
    Moved,
    /// The extId of the chosen row: what the field is written with.
    Chose(String),
    Cancelled,
    Ignored,
}

/// The rows of the kind a `Reference` field names. It opens on whatever the store already
/// holds and is refilled as a list lands, so a kind nothing has listed yet shows an empty box
/// that fills in rather than a form that appears to have swallowed the key.
pub struct RefPicker {
    /// The kind being listed: also the table the app refills the rows from.
    pub kind: &'static Kind,
    /// The field it was opened over, for the box's title.
    pub label: &'static str,
    rows: Vec<Choice>,
    pub input: String,
    pub selected: usize,
    /// The rows the input matches; what the box shows and `selected` indexes.
    pub entries: Vec<Choice>,
}

impl RefPicker {
    pub fn open(kind: &'static Kind, label: &'static str, rows: Vec<Choice>) -> RefPicker {
        let mut picker = RefPicker {
            kind,
            label,
            rows,
            input: String::new(),
            selected: 0,
            entries: Vec::new(),
        };
        picker.refresh();
        picker
    }

    /// The rows a later list cycle brought, keeping the filter and framing the selection.
    pub fn set_rows(&mut self, rows: Vec<Choice>) {
        self.rows = rows;
        self.refresh();
    }

    pub fn key(&mut self, key: Key) -> Picked {
        match key {
            Key::Esc => Picked::Cancelled,
            Key::Char(c) => {
                self.input.push(c);
                self.selected = 0;
                self.refresh();
                Picked::Filtered
            }
            Key::Backspace => {
                self.input.pop();
                self.selected = 0;
                self.refresh();
                Picked::Filtered
            }
            Key::Down | Key::Tab => {
                self.selected = (self.selected + 1).min(self.entries.len().saturating_sub(1));
                Picked::Moved
            }
            Key::Up | Key::BackTab => {
                self.selected = self.selected.saturating_sub(1);
                Picked::Moved
            }
            Key::Enter => match self.entries.get(self.selected) {
                Some(choice) => Picked::Chose(choice.ext_id.clone()),
                None => Picked::Ignored,
            },
            _ => Picked::Ignored,
        }
    }

    /// Typing narrows rather than filters away: an empty input shows every row.
    fn refresh(&mut self) {
        let needle = self.input.to_ascii_lowercase();
        self.entries = self
            .rows
            .iter()
            .filter(|c| {
                needle.is_empty()
                    || c.name.to_ascii_lowercase().contains(&needle)
                    || c.ext_id.to_ascii_lowercase().contains(&needle)
            })
            .cloned()
            .collect();
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }

    /// The `rows` entries to draw and the index the first of them has, framing the selection.
    pub fn window(&self, rows: usize) -> (usize, &[Choice]) {
        window(&self.entries, self.selected, rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind() -> &'static Kind {
        nutsh_catalog::kind("clustermgmt.config.Cluster").expect("the catalog has clusters")
    }

    fn choices() -> Vec<Choice> {
        ["alpha", "beta", "gamma"]
            .into_iter()
            .enumerate()
            .map(|(i, name)| Choice {
                ext_id: format!("id-{i}"),
                name: name.to_string(),
            })
            .collect()
    }

    /// Seven text fields and one the form never shows.
    static EDIT: &[Field] = &[
        text("name", "Name", false),
        text("description", "", false),
        text("c", "C", false),
        text("d", "D", false),
        text("e", "E", false),
        text("f", "F", false),
        text("g", "G", false),
        text("owner", "Owner", true),
    ];

    const fn text(name: &'static str, label: &'static str, hidden: bool) -> Field {
        Field {
            name,
            label,
            ty: FieldType::Text,
            required: false,
            value: None,
            hidden,
        }
    }

    fn values(pairs: &[(&'static str, &str)]) -> HashMap<&'static str, String> {
        pairs.iter().map(|(k, v)| (*k, (*v).to_string())).collect()
    }

    fn lines(changes: &[Change]) -> Vec<String> {
        changes.iter().map(Change::to_string).collect()
    }

    /// A confirm over an edit says what the edit sends: the fields that differ from the row,
    /// each beside what it replaces, and nothing about the ones left as they were.
    #[test]
    fn a_change_is_shown_beside_what_it_replaces() {
        let current = values(&[("name", "web"), ("description", "old"), ("owner", "a")]);
        let entered = values(&[
            ("name", "web"),
            ("description", "new"),
            ("c", "added"),
            ("d", ""),
            ("owner", "b"),
        ]);
        assert_eq!(
            lines(&changes(EDIT, &entered, &current)),
            ["description: new (now old)", "C: added"],
            "the label, or the body path where there is none; an unchanged field, an empty \
             one and a hidden one are no line"
        );
    }

    /// A form submitted as it opened is still sent, so the confirm says that it changes
    /// nothing: an empty box would be a question about nothing. One field is shown with the
    /// value it sends again. Several are a count, because a list of values nobody touched,
    /// under a question about a change, reads as the list of changes.
    #[test]
    fn a_form_sent_as_it_opened_says_so() {
        let one = values(&[("name", "web")]);
        assert_eq!(
            changes(EDIT, &one.clone(), &one),
            [Change::Kept {
                label: "Name".into(),
                value: "web".into()
            }]
        );
        assert_eq!(
            lines(&changes(EDIT, &one.clone(), &one)),
            ["Name: web (unchanged)"]
        );
        let seven = values(&[
            ("name", "1"),
            ("description", "2"),
            ("c", "3"),
            ("d", "4"),
            ("e", "5"),
            ("f", "6"),
            ("g", "7"),
        ]);
        assert_eq!(
            lines(&changes(EDIT, &seven.clone(), &seven)),
            ["nothing changed: 7 fields are sent as they are"]
        );
    }

    /// Several marked rows are sent one body and were prefilled with nothing, so every field
    /// the form holds is a change to each of them, and there is nothing to set it beside.
    #[test]
    fn over_several_rows_every_filled_field_is_a_change() {
        let entered = values(&[("name", "web"), ("c", ""), ("e", "x")]);
        assert_eq!(
            lines(&changes(EDIT, &entered, &HashMap::new())),
            ["Name: web", "E: x"]
        );
        assert!(changes(EDIT, &HashMap::new(), &HashMap::new()).is_empty());
    }

    /// A document, a password, a document with a password inside it, and a document of
    /// credentials.
    static DOCUMENTS: &[Field] = &[
        json("nodes", "Nodes"),
        text("password", "Password", false),
        json("config", "Config"),
        json("credentialDetails", "Credential details"),
    ];

    const fn json(name: &'static str, label: &'static str) -> Field {
        Field {
            name,
            label,
            ty: FieldType::Json("{}"),
            required: false,
            value: None,
            hidden: false,
        }
    }

    /// What is sent is the document, not its spacing or the order of its keys, so neither is a
    /// change; and a change inside one is a line for the place it is at, never the document,
    /// whose first sixty characters are the same either way.
    #[test]
    fn a_document_is_compared_as_what_it_says() {
        let now = r#"{"numberOfNodes":3,"nodeList":[{"name":"a","rack":{"u":1}},{"name":"b"}],"tags":["x"]}"#;
        let current = values(&[("nodes", now)]);
        let spaced = r#"{ "nodeList": [{"name":"a","rack":{"u":1}}, {"name":"b"}], "tags": ["x"], "numberOfNodes": 3 } "#;
        assert_eq!(
            lines(&changes(DOCUMENTS, &values(&[("nodes", spaced)]), &current)),
            [format!("Nodes: {spaced} (unchanged)")],
            "one field, sent as the row has it"
        );
        let edited = r#"{"numberOfNodes":4,"nodeList":[{"name":"a","rack":{"u":2}},{"name":"b","new":true}],"tags":["x","y"],"extra":{"k":1}}"#;
        assert_eq!(
            lines(&changes(DOCUMENTS, &values(&[("nodes", edited)]), &current)),
            [
                "Nodes › numberOfNodes: 4 (now 3)",
                "Nodes › nodeList[0].rack.u: 2 (now 1)",
                "Nodes › nodeList[1].new: true",
                "Nodes › tags: [2 items] (now [1 items])",
                "Nodes › extra: {1 keys}",
            ]
        );
        let removed =
            r#"{"numberOfNodes":"3","nodeList":[{"name":"a","rack":{"u":1}},{"name":"b"}]}"#;
        assert_eq!(
            lines(&changes(
                DOCUMENTS,
                &values(&[("nodes", removed)]),
                &current
            )),
            [
                "Nodes › numberOfNodes: \"3\" (now 3)",
                "Nodes › tags: (removed) (now [1 items])",
            ],
            "a number become a string is a change, and the line tells the two apart"
        );
        // Not a document on one side: the two are text, and are shown as text.
        assert_eq!(
            lines(&changes(
                DOCUMENTS,
                &values(&[("nodes", "{")]),
                &values(&[("nodes", "{}")])
            )),
            ["Nodes: { (now {})"]
        );
    }

    /// A secret is typed into a form that shows it, and that is the one place: the confirm
    /// stays up while somebody is asked to read it, and says only that the field is set.
    #[test]
    fn a_secret_is_said_to_be_set_and_never_shown() {
        let current = values(&[
            ("password", "old-one"),
            ("config", r#"{"user":"a","bind":{"password":"old-two"}}"#),
            ("credentialDetails", r#"{"key":"old-three"}"#),
        ]);
        let entered = values(&[
            ("password", "new-one"),
            (
                "config",
                r#"{"user":"b","bind":{"password":"new-two"},"clientSecret":"new-four"}"#,
            ),
            ("credentialDetails", r#"{"key":"new-three"}"#),
        ]);
        let shown = lines(&changes(DOCUMENTS, &entered, &current));
        assert_eq!(
            shown,
            [
                "Password: (not shown)",
                "Config › user: \"b\" (now \"a\")",
                "Config › bind.password: (not shown) (now (not shown))",
                "Config › clientSecret: (not shown)",
                "Credential details: (not shown)",
            ]
        );
        let all = shown.join("\n");
        for secret in ["old-", "new-"] {
            assert!(!all.contains(secret), "{all}");
        }
        // Sent as it opened: said to be unchanged, and still not shown.
        let only = values(&[("password", "old-one")]);
        assert_eq!(
            lines(&changes(DOCUMENTS, &only.clone(), &only)),
            ["Password: (not shown) (unchanged)"]
        );
        // A document shown whole - typed into a field the row had nothing for, or sent as it
        // opened - is shown with the secret inside it replaced, and the rest as it is sent.
        let nested = values(&[(
            "config",
            r#"{"servers":[{"bind":{"password":"new-two"},"port":389}]}"#,
        )]);
        let redacted = r#"{"servers":[{"bind":{"password":"(not shown)"},"port":389}]}"#;
        assert_eq!(
            lines(&changes(DOCUMENTS, &nested, &HashMap::new())),
            [format!("Config: {redacted}")]
        );
        assert_eq!(
            lines(&changes(DOCUMENTS, &nested.clone(), &nested)),
            [format!("Config: {redacted} (unchanged)")]
        );
        // A secret is one by the rule the cache and the recorder use, wherever in its name
        // the word is, and by the spellings that rule does not know.
        let before = values(&[(
            "config",
            r#"{"ntp":{"encryptionKey":"old-five"},"s3":{"secretAccessKey":"old-six"},"vpn":{"preSharedKey":"old-seven"},"snmp":{"authKey":"old-eight","communityString":"old-nine"}}"#,
        )]);
        let after = values(&[(
            "config",
            r#"{"ntp":{"encryptionKey":"new-five"},"s3":{"secretAccessKey":"new-six"},"vpn":{"preSharedKey":"new-seven"},"snmp":{"authKey":"new-eight","communityString":"new-nine"}}"#,
        )]);
        let shown = lines(&changes(DOCUMENTS, &after, &before));
        assert_eq!(shown.len(), 5, "{shown:?}");
        for line in &shown {
            assert!(line.ends_with(": (not shown) (now (not shown))"), "{line}");
        }
        // A reference field can hold the reference's whole object, and that object a secret.
        static REFERENCE: &[Field] = &[Field {
            name: "templateVersionSpec",
            label: "Template version spec",
            ty: FieldType::Reference(None),
            required: false,
            value: None,
            hidden: false,
        }];
        let before = values(&[(
            "templateVersionSpec",
            r#"{"createdBy":{"username":"u","password":"old-ten"}}"#,
        )]);
        let after = values(&[(
            "templateVersionSpec",
            r#"{"createdBy":{"username":"u","password":"new-ten"}}"#,
        )]);
        let shown = lines(&changes(REFERENCE, &after, &before));
        let hidden = r#"{"createdBy":{"username":"u","password":"(not shown)"}}"#;
        assert_eq!(
            shown,
            [format!("Template version spec: {hidden} (now {hidden})")]
        );
        // What a guest is customized with is a payload nothing here can read into.
        let guest = values(&[(
            "config",
            r#"{"guestCustomization":{"config":{"metadata":"b2xkLXR3ZWx2ZQ=="}},"numSockets":2}"#,
        )]);
        assert_eq!(
            lines(&changes(DOCUMENTS, &guest, &HashMap::new())),
            [
                r#"Config: {"guestCustomization":{"config":{"metadata":"(not shown)"}},"numSockets":2}"#
            ]
        );
        // A pair whose name is a secret's has no secret key of its own: its value is the one.
        let before = values(&[("config", r#"[{"name":"password","value":"old-eleven"}]"#)]);
        let after = values(&[("config", r#"[{"name":"password","value":"new-eleven"}]"#)]);
        assert_eq!(
            lines(&changes(DOCUMENTS, &after, &before)),
            ["Config[0] › value: (not shown) (now (not shown))"]
        );
        let alone = lines(&changes(DOCUMENTS, &after, &HashMap::new()));
        assert_eq!(
            alone,
            [r#"Config: [{"name":"password","value":"(not shown)"}]"#]
        );
        let open = values(&[("config", r#"{"servers":[{"port":389}]}"#)]);
        assert_eq!(
            lines(&changes(DOCUMENTS, &open, &HashMap::new())),
            [r#"Config: {"servers":[{"port":389}]}"#],
            "and one with none is what was typed"
        );
    }

    /// A flag or a number under a name that holds the word describes a secret and is not
    /// one. Hidden, the confirm would not say which way a setting is about to be switched.
    #[test]
    fn a_flag_that_names_a_secret_is_shown() {
        let before = values(&[(
            "config",
            r#"{"isPasswordRemoteLoginEnabled":true,"encryptionKeyId":1}"#,
        )]);
        let after = values(&[(
            "config",
            r#"{"isPasswordRemoteLoginEnabled":false,"encryptionKeyId":2}"#,
        )]);
        let mut shown = lines(&changes(DOCUMENTS, &after, &before));
        shown.sort();
        assert_eq!(
            shown,
            [
                "Config › encryptionKeyId: 2 (now 1)",
                "Config › isPasswordRemoteLoginEnabled: false (now true)",
            ]
        );
        // Typed into a field the row had nothing for, it is the document as it was typed.
        assert_eq!(
            lines(&changes(DOCUMENTS, &after, &HashMap::new())),
            [r#"Config: {"isPasswordRemoteLoginEnabled":false,"encryptionKeyId":2}"#]
        );
    }

    /// Every form field in the catalog whose name looks like a secret is one [`is_secret`]
    /// keeps off the confirm, or is listed here as not being one. A spec update that adds
    /// another spelling fails this rather than printing it.
    #[test]
    fn every_secret_in_the_catalog_is_one_this_knows() {
        // An issuer's name and the id of a token, not the things themselves.
        const NOT_SECRET: &[&str] = &["credentialIssuer", "claimTokenExtId"];
        const LOOKS_LIKE_ONE: &[&str] = &[
            "password",
            "secret",
            "passphrase",
            "credential",
            "privatekey",
            "token",
        ];
        let mut secrets = std::collections::BTreeSet::new();
        for kind in nutsh_catalog::KINDS {
            for field in kind.actions.iter().flat_map(|a| a.form) {
                let last = field.name.rsplit('.').next().unwrap_or(field.name);
                if is_secret(field) {
                    secrets.insert(last);
                    continue;
                }
                let typed = matches!(field.ty, FieldType::Text | FieldType::Json(_));
                let low = last.to_ascii_lowercase();
                assert!(
                    !typed
                        || NOT_SECRET.contains(&last)
                        || !LOOKS_LIKE_ONE.iter().any(|word| low.contains(word)),
                    "{} {}: {} would be shown in a confirm",
                    kind.id,
                    field.name,
                    last
                );
            }
        }
        assert_eq!(
            secrets.into_iter().collect::<Vec<_>>(),
            [
                "accessInformation",
                "certificate",
                "certificateBundle",
                "certificateChain",
                "certificateInfo",
                "clientSecret",
                "credential",
                "credentialDetails",
                "guestCustomization",
                "newPassword",
                "password",
                "privateKey",
                "privateKeyPassphrase",
                "targetSecret",
            ]
        );
    }

    /// An edit opens a choice on what the row has, a `$` placeholder included: it is in the
    /// field's own list, the row was read with it, and a required field that opened empty
    /// over it could only be sent by picking a value nobody knows to be right. So does a
    /// value a generated list does not have, which a Prism Central newer than the list can
    /// report: left alone, it is what the row keeps. What a curated list leaves out is the
    /// other case - a list made narrower than the schema on purpose - and that opens empty so
    /// it cannot be sent back.
    #[test]
    fn a_choice_opens_on_what_the_row_has_unless_a_curated_list_lacks_it() {
        static FIELDS: &[Field] = &[
            Field {
                name: "generated",
                label: "Generated",
                ty: FieldType::Enum(&["LOCAL", "LDAP", "$UNKNOWN", "$REDACTED"]),
                required: true,
                value: None,
                hidden: false,
            },
            Field {
                name: "narrowed",
                label: "Narrowed",
                ty: FieldType::Enum(&["STANDARD", "STRICT"]),
                required: true,
                value: None,
                hidden: false,
            },
            Field {
                name: "newer",
                label: "Newer",
                ty: FieldType::Enum(&["VLAN", "OVERLAY", "$UNKNOWN", "$REDACTED"]),
                required: true,
                value: None,
                hidden: false,
            },
        ];
        let current = values(&[
            ("generated", "$UNKNOWN"),
            ("narrowed", "NOT_SET"),
            ("newer", "VLAN_V2"),
        ]);
        let current: HashMap<&str, String> = current.into_iter().collect();
        let mut form = Form::over("Edit", FIELDS, Some(&current));
        assert_eq!(form.value("generated"), "$UNKNOWN");
        assert_eq!(form.value("narrowed"), "");
        assert_eq!(form.value("newer"), "VLAN_V2");
        // The placeholder is left by a key and never come back to.
        for want in ["LOCAL", "LDAP", "LOCAL"] {
            form.key(Key::Right);
            assert_eq!(form.value("generated"), want);
        }
        form.key(Key::Down);
        form.key(Key::Right);
        assert_eq!(
            form.value("narrowed"),
            "STANDARD",
            "the first, not the second"
        );
    }

    /// A `Reference` field asks for a picker instead of submitting, so `enter` on it can never
    /// send a body with the field still empty.
    #[test]
    fn enter_on_a_reference_asks_for_a_picker() {
        static FIELDS: &[Field] = &[
            Field {
                name: "cluster",
                label: "Cluster",
                ty: FieldType::Reference(Some("clustermgmt.config.Cluster")),
                required: true,
                value: None,
                hidden: false,
            },
            Field {
                name: "name",
                label: "Name",
                ty: FieldType::Text,
                required: false,
                value: None,
                hidden: false,
            },
        ];
        let mut form = Form::open("Migrate", FIELDS);
        assert_eq!(
            form.key(Key::Enter),
            Event::Pick("clustermgmt.config.Cluster")
        );
        assert_eq!(form.key(Key::Tab), Event::Moved);
        assert_eq!(
            form.key(Key::Enter),
            Event::Submit,
            "an ordinary field sends"
        );
    }

    /// The picker writes the chosen row's extId into the field it was opened over, not the
    /// name the row is listed by: the body carries the reference.
    #[test]
    fn the_picker_narrows_and_writes_the_ext_id() {
        static FIELDS: &[Field] = &[Field {
            name: "cluster",
            label: "Cluster",
            ty: FieldType::Reference(Some("clustermgmt.config.Cluster")),
            required: true,
            value: None,
            hidden: false,
        }];
        let mut form = Form::open("Migrate", FIELDS);
        let mut picker = RefPicker::open(kind(), "Cluster", choices());
        assert_eq!(picker.entries.len(), 3);
        assert_eq!(picker.key(Key::Char('m')), Picked::Filtered);
        assert_eq!(picker.entries.len(), 1, "gamma alone");
        assert_eq!(picker.key(Key::Enter), Picked::Chose("id-2".into()));
        form.set_selected_value("id-2".into());
        assert_eq!(form.value("cluster"), "id-2");
        assert!(!form.loading);
    }

    /// A filter nothing matches leaves nothing selected, and `enter` on it does nothing rather
    /// than indexing off the end - the same contract the menu and the kind picker keep.
    #[test]
    fn an_empty_result_ignores_enter() {
        let mut picker = RefPicker::open(kind(), "Cluster", choices());
        for c in "zzz".chars() {
            picker.key(Key::Char(c));
        }
        assert!(picker.entries.is_empty());
        assert_eq!(picker.key(Key::Enter), Picked::Ignored);
        assert_eq!(picker.key(Key::Down), Picked::Moved);
        assert_eq!(picker.selected, 0);
    }

    /// A picker opened before the list landed refills from the cycle that follows, keeping the
    /// filter that was typed while it was empty.
    #[test]
    fn rows_that_land_later_refill_the_picker() {
        let mut picker = RefPicker::open(kind(), "Cluster", Vec::new());
        assert_eq!(picker.key(Key::Char('a')), Picked::Filtered);
        assert!(picker.entries.is_empty());
        picker.set_rows(choices());
        assert_eq!(
            picker
                .entries
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "beta", "gamma"],
            "every name holds an 'a'"
        );
    }

    /// A one-shot list is asked for once per kind per form: `enter`, `esc`, `enter` on the
    /// same reference must not put a second page walk in flight beside the first.
    #[test]
    fn a_kind_is_listed_once_per_form() {
        static FIELDS: &[Field] = &[Field {
            name: "cluster",
            label: "Cluster",
            ty: FieldType::Reference(Some("clustermgmt.config.Cluster")),
            required: true,
            value: None,
            hidden: false,
        }];
        let mut form = Form::open("Migrate", FIELDS);
        assert!(form.first_listing_of("clustermgmt.config.Cluster"));
        assert!(!form.first_listing_of("clustermgmt.config.Cluster"));
        assert!(
            form.first_listing_of("clustermgmt.config.Host"),
            "another kind is its own"
        );
    }

    /// A form whose fields are every one of them hidden has nothing to edit, but it is still
    /// what fills the body: `enter` submits it rather than indexing an empty column.
    #[test]
    fn a_form_with_only_hidden_fields_still_submits() {
        static FIELDS: &[Field] = &[Field {
            name: "vmExtId",
            label: "",
            ty: FieldType::Text,
            required: true,
            value: Some("$ext_id"),
            hidden: true,
        }];
        let mut form = Form::open("Snapshot", FIELDS);
        assert!(form.fields.is_empty());
        assert_eq!(form.key(Key::Char('x')), Event::Ignored);
        assert_eq!(form.key(Key::Enter), Event::Submit);
        assert_eq!(form.key(Key::Esc), Event::Cancelled);
        assert_eq!(form.entered().len(), 0, "a hidden field is not collected");
    }
}
