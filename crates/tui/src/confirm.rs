//! The confirm dialog. A `TypeName` confirm over marks cannot ask for seven names, so it asks
//! for one deliberate phrase instead.

use nutsh_catalog::ConfirmKind;

use crate::key::Key;

/// What a key did, for the app to act on. `Event`, not `Action`, for the reason
/// [`crate::menu::Event`] is: `nutsh_catalog::Action` is what is being confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Run,
    Cancelled,
    Typed,
    Mismatch,
    Ignored,
}

/// One line of what an edit sends, kept in its parts so the box can cut a long value and still
/// leave the word that says whether the field changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// A field the edit sets, and what the row has there when it has anything.
    Set {
        label: String,
        new: String,
        now: Option<String>,
    },
    /// A field sent as the row already has it.
    Kept { label: String, value: String },
    /// A line that is not one field: how many are sent as they are.
    Note(String),
}

impl std::fmt::Display for Change {
    /// The line whole, as it is drawn where there is room for it.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Change::Set {
                label,
                new,
                now: Some(now),
            } => write!(f, "{label}: {new} (now {now})"),
            Change::Set {
                label,
                new,
                now: None,
            } => write!(f, "{label}: {new}"),
            Change::Kept { label, value } => write!(f, "{label}: {value} (unchanged)"),
            Change::Note(text) => f.write_str(text),
        }
    }
}

pub struct Confirm {
    pub prompt: String,
    /// How much of the end of `prompt` is the question itself - `? [y/N]`, `. Type the name to
    /// confirm:` - in bytes, with the Prism Central before it when the prompt names one. A box
    /// too narrow for a yes/no or a phrase prompt cuts the subject and keeps this: a single
    /// row's prompt is the only line that says where the request goes. A prompt that asks for
    /// the row's own name keeps the name, which has to be read to be typed.
    pub asks: usize,
    /// The first five names, for a bulk confirm; empty for one row, whose name the prompt
    /// already carries.
    pub names: Vec<String>,
    pub more: usize,
    /// The Prism Central of every affected row, in row order, when the rows are on more than
    /// one; empty otherwise. The box counts the rows it could not list from here, so the
    /// count is per Prism Central and is right however few rows it had room for.
    pub sites: Vec<String>,
    /// What an edit would change, one line a field, or what it sends again when it changes
    /// nothing: the app fills it in from the form, and it is empty for an action that carries
    /// no form.
    pub changes: Vec<Change>,
    /// What the pacing of the action costs, when it is worth a line: see [`pacing_note`].
    pub pacing: Option<String>,
    /// `None` for a yes/no confirm; the literal to match for a type-name one.
    pub expect: Option<String>,
    pub input: String,
}

/// The affected rows a bulk confirm lists by name before it says how many more there are.
const LISTED: usize = 5;

impl Confirm {
    /// `label` is the action's title, `names` every affected row in table order.
    pub fn open(
        kind: ConfirmKind,
        label: &str,
        display: &str,
        names: &[String],
        site: Option<&str>,
    ) -> Confirm {
        let one = names.len() == 1;
        let subject = if one {
            names[0].clone()
        } else {
            format!("{} {display}", names.len())
        };
        let expect = match kind {
            ConfirmKind::TypeName if one => Some(names[0].clone()),
            ConfirmKind::TypeName => Some(format!("DELETE {}", names.len())),
            _ => None,
        };
        let asks = match (&expect, one) {
            (None, _) => "? [y/N]".to_string(),
            (Some(_), true) => ". Type the name to confirm:".to_string(),
            (Some(what), false) => format!(". Type {what} to confirm:"),
        };
        // Named when several contexts are joined: which Prism Central this goes to is the
        // one fact a merged table can leave ambiguous.
        let asks = match site {
            Some(site) => format!(" on {site}{asks}"),
            None => asks,
        };
        let prompt = format!("{label} {subject}{asks}");
        Confirm {
            // One name is in the prompt already; listing it under itself says it twice.
            names: if one {
                Vec::new()
            } else {
                names.iter().take(LISTED).cloned().collect()
            },
            more: names.len().saturating_sub(LISTED),
            sites: Vec::new(),
            changes: Vec::new(),
            pacing: None,
            asks: asks.len(),
            prompt,
            expect,
            input: String::new(),
        }
    }

    /// The prompt as `(what is asked about, the question)`.
    pub fn prompt_parts(&self) -> (&str, &str) {
        self.prompt
            .split_at(self.prompt.len().saturating_sub(self.asks))
    }

    /// Every change as the line it is drawn as where there is room.
    pub fn change_lines(&self) -> Vec<String> {
        self.changes.iter().map(Change::to_string).collect()
    }

    pub fn key(&mut self, key: Key) -> Event {
        match (&self.expect, key) {
            (None, Key::Char('y') | Key::Char('Y')) => Event::Run,
            (None, _) => Event::Cancelled,
            (Some(_), Key::Esc) => Event::Cancelled,
            (Some(want), Key::Enter) => {
                if &self.input == want {
                    Event::Run
                } else {
                    Event::Mismatch
                }
            }
            (Some(_), Key::Char(c)) => {
                self.input.push(c);
                Event::Typed
            }
            (Some(_), Key::Backspace) => {
                self.input.pop();
                Event::Typed
            }
            _ => Event::Ignored,
        }
    }
}

/// A tier this slow or slower is said in the confirm: the wait it causes is long enough to be
/// taken for a request that went nowhere.
const SLOW_WINDOW_SECS: u32 = 30;

/// What an action's tier costs, when the tier is slow enough to be worth a line.
///
/// A request past the tier is not refused, it waits for its turn inside the client, and a wait
/// of a minute with nothing on screen reads as a request that was lost. So a confirm over such
/// an action says the tier, and over several rows it says how long the last of them waits. "At
/// least", because the tier here is the catalog's and a Prism Central may advertise a tighter
/// one.
pub fn pacing_note(rate: nutsh_catalog::RateLimit, rows: usize) -> Option<String> {
    pacing_note_across(rate, rows, rows)
}

/// [`pacing_note`] for `rows` on several Prism Centrals. Each paces its own requests, so the
/// wait is counted over `busiest`, the most rows any one of them gets: that one alone is a
/// floor under how long all of them take, in whatever order they are sent.
pub fn pacing_note_across(
    rate: nutsh_catalog::RateLimit,
    busiest: usize,
    rows: usize,
) -> Option<String> {
    if rate.per_secs < SLOW_WINDOW_SECS {
        return None;
    }
    let count = usize::try_from(rate.count.max(1)).unwrap_or(usize::MAX);
    let tier = format!("paced at {} per {} s", rate.count.max(1), rate.per_secs);
    let tier = if busiest < rows {
        format!("{tier} on each Prism Central")
    } else {
        tier
    };
    if busiest <= count {
        return Some(format!("{tier}: anything past that waits its turn"));
    }
    let windows = busiest.div_ceil(count) - 1;
    let secs = u64::try_from(windows)
        .unwrap_or(u64::MAX)
        .saturating_mul(u64::from(rate.per_secs));
    let wait = if secs >= 60 && secs % 60 == 0 {
        format!("{} min", secs / 60)
    } else {
        format!("{secs} s")
    };
    Some(format!("{tier}: {rows} rows take at least {wait}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tier of one a minute is said, and over several rows so is what it adds up to; the
    /// ordinary tiers of some a second are not worth a line.
    #[test]
    fn a_slow_tier_is_said_and_a_fast_one_is_not() {
        use nutsh_catalog::RateLimit;
        let minute = |count| RateLimit {
            count,
            per_secs: 60,
        };
        assert_eq!(
            pacing_note(minute(1), 1).as_deref(),
            Some("paced at 1 per 60 s: anything past that waits its turn")
        );
        assert_eq!(
            pacing_note_across(minute(1), 3, 6).as_deref(),
            Some("paced at 1 per 60 s on each Prism Central: 6 rows take at least 2 min"),
            "three and three: the busiest one is the floor, and the line says the tier is each's"
        );
        assert_eq!(
            pacing_note(minute(1), 2).as_deref(),
            Some("paced at 1 per 60 s: 2 rows take at least 1 min")
        );
        assert_eq!(
            pacing_note(minute(2), 5).as_deref(),
            Some("paced at 2 per 60 s: 5 rows take at least 2 min"),
            "two, two and one: the last waits two windows"
        );
        assert_eq!(
            pacing_note(
                RateLimit {
                    count: 1,
                    per_secs: 45
                },
                3
            )
            .as_deref(),
            Some("paced at 1 per 45 s: 3 rows take at least 90 s")
        );
        assert_eq!(pacing_note(RateLimit::DEFAULT, 40), None);
        assert_eq!(
            pacing_note(
                RateLimit {
                    count: 1,
                    per_secs: 1
                },
                40
            ),
            None
        );
    }

    /// The prompt comes apart where the question starts, whatever the confirm asks for.
    #[test]
    fn the_prompt_parts_at_the_question() {
        let yes = Confirm::open(ConfirmKind::Yes, "Power off", "VMs", &names(1), None);
        assert_eq!(yes.prompt_parts(), ("Power off vm-000", "? [y/N]"));
        let typed = Confirm::open(ConfirmKind::TypeName, "Delete", "VMs", &names(1), None);
        assert_eq!(
            typed.prompt_parts(),
            ("Delete vm-000", ". Type the name to confirm:")
        );
        let bulk = Confirm::open(ConfirmKind::TypeName, "Delete", "VMs", &names(7), None);
        assert_eq!(
            bulk.prompt_parts(),
            ("Delete 7 VMs", ". Type DELETE 7 to confirm:")
        );
    }

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("vm-{i:03}")).collect()
    }

    /// A yes/no confirm runs on `y` and cancels on everything else, so a hand on the wrong key
    /// never powers a machine off.
    #[test]
    fn a_yes_confirm_runs_only_on_y() {
        let mut c = Confirm::open(
            ConfirmKind::Yes,
            "Power off",
            "Virtual Machines",
            &names(1),
            None,
        );
        assert_eq!(c.prompt, "Power off vm-000? [y/N]");
        assert!(c.names.is_empty(), "one name is in the prompt already");
        assert_eq!(c.key(Key::Char('Y')), Event::Run);
        assert_eq!(c.key(Key::Char('n')), Event::Cancelled);
        assert_eq!(c.key(Key::Enter), Event::Cancelled);
    }

    #[test]
    fn one_row_types_its_name_and_a_mismatch_does_not_run() {
        let mut c = Confirm::open(
            ConfirmKind::TypeName,
            "Delete",
            "Virtual Machines",
            &names(1),
            None,
        );
        assert_eq!(c.prompt, "Delete vm-000. Type the name to confirm:");
        for ch in "vm-00X".chars() {
            assert_eq!(c.key(Key::Char(ch)), Event::Typed);
        }
        assert_eq!(c.key(Key::Enter), Event::Mismatch);
        assert_eq!(c.key(Key::Backspace), Event::Typed);
        assert_eq!(c.key(Key::Char('0')), Event::Typed);
        assert_eq!(c.key(Key::Enter), Event::Run);
    }

    /// Seven names is not a prompt anyone reads, so a bulk confirm asks for one phrase and
    /// lists five of the rows it would touch.
    #[test]
    fn a_bulk_confirm_asks_for_a_phrase_and_lists_five() {
        let mut c = Confirm::open(
            ConfirmKind::TypeName,
            "Delete",
            "Virtual Machines",
            &names(7),
            None,
        );
        assert_eq!(
            c.prompt,
            "Delete 7 Virtual Machines. Type DELETE 7 to confirm:"
        );
        assert_eq!(c.names.len(), 5);
        assert_eq!(c.more, 2);
        for ch in "DELETE 7".chars() {
            c.key(Key::Char(ch));
        }
        assert_eq!(c.key(Key::Enter), Event::Run);
        assert_eq!(c.key(Key::Esc), Event::Cancelled);
    }
}
