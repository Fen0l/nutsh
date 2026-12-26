//! What the confirm box draws in the rows and cells it has.
//!
//! Apart from `draw_confirm` so that it can be tested without a frame: `Paragraph` drops what
//! does not fit in silence, and what falls off the end of a confirm is the field a name is
//! typed into.

use super::*;
use crate::confirm::{Change, Confirm};

/// One row of the box, by what it is: the caller gives each its colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Part {
    Prompt(String),
    Change(String),
    /// An affected row of a bulk action, a count of what is not listed, or the pacing.
    Aside(String),
    /// What has been typed towards the phrase a type-name confirm wants.
    Input(String),
}

/// The change lines a confirm lists before it counts the rest: a prompt is not where a form of
/// twenty fields is read back.
const CHANGES_LISTED: usize = 8;

/// The rows the box would fill given all the room it wants.
pub(super) fn wanted(c: &Confirm) -> usize {
    1 + c.changes.len().min(CHANGES_LISTED)
        + usize::from(c.changes.len() > CHANGES_LISTED)
        + c.names.len()
        + usize::from(c.more > 0)
        + usize::from(c.pacing.is_some())
        + usize::from(c.expect.is_some())
}

/// The box's rows, top to bottom, in `rows` rows of `room` cells.
///
/// Drawn in reading order - the question, what the edit sends, the rows it is sent to, what
/// has been typed - and given room in the order they can least be done without: the question,
/// the typed phrase, the affected rows, the pacing, and the change lines last. A list that
/// does not fit ends in a count of what was left out, so a short terminal shows fewer lines
/// and never a list that only looks whole.
pub(super) fn parts(c: &Confirm, rows: usize, room: usize) -> Vec<Part> {
    let mut left = rows;
    let mut take = |want: usize| {
        let got = want.min(left);
        left -= got;
        got
    };
    let prompt = take(1) == 1;
    let input = take(usize::from(c.expect.is_some())) == 1;
    let (names, more_names) = listed(c.names.len(), c.more, &mut take);
    let pacing = take(usize::from(c.pacing.is_some())) == 1;
    let capped = c.changes.len().min(CHANGES_LISTED);
    let (changes, more_changes) = listed(capped, c.changes.len() - capped, &mut take);

    let inset = room.saturating_sub(2);
    let mut out = Vec::new();
    if prompt {
        out.push(Part::Prompt(prompt_in(c, room)));
    }
    out.extend(
        c.changes
            .iter()
            .take(changes)
            .map(|change| Part::Change(change_in(change, inset))),
    );
    match more_changes {
        0 => {}
        n if changes == 0 => out.push(Part::Aside(cut(&format!("… {n} changes"), inset))),
        n => out.push(Part::Aside(format!("… and {n} more"))),
    }
    out.extend(
        c.names
            .iter()
            .take(names)
            .map(|name| Part::Aside(cut(name, inset))),
    );
    if more_names > 0 {
        // Cut with a mark: a count that ran out of cells must not read as the whole of it.
        out.push(Part::Aside(elide_right(
            &uncounted(c, names, more_names),
            inset,
        )));
    }
    if let Some(note) = c.pacing.as_ref().filter(|_| pacing) {
        out.push(Part::Aside(elide_right(note, inset)));
    }
    if input {
        // One cell for the cursor block the caller draws after it.
        out.push(Part::Input(cut(&c.input, inset.saturating_sub(1))));
    }
    out
}

/// The line that stands for the rows the box did not list: how many, and when they are on
/// several Prism Centrals, how many on each, in the order the rows come.
fn uncounted(c: &Confirm, listed: usize, more: usize) -> String {
    let mut tally: Vec<(&str, usize)> = Vec::new();
    for site in c.sites.iter().skip(listed) {
        match tally.iter_mut().find(|(seen, _)| *seen == site.as_str()) {
            Some((_, n)) => *n += 1,
            None => tally.push((site, 1)),
        }
    }
    if tally.is_empty() {
        return format!("… and {more} more");
    }
    let each: Vec<String> = tally
        .iter()
        .map(|(site, n)| format!("{n} on {site}"))
        .collect();
    format!("… and {more} more: {}", each.join(", "))
}

/// How many of `items` lines are listed and how many are counted instead, given `more` already
/// counted, taking the rows from `take`. `(listed, counted)`; a count takes a row of its own,
/// and with no row at all there is neither.
fn listed(items: usize, more: usize, take: &mut impl FnMut(usize) -> usize) -> (usize, usize) {
    let want = items + usize::from(more > 0);
    let got = take(want);
    if got == want {
        return (items, more);
    }
    match got {
        0 => (0, 0),
        got => (got - 1, more + items - (got - 1)),
    }
}

/// The prompt in `room` cells. Too long for them, it keeps the half the box is answered with.
///
/// That is the question where the question says it all: `[y/N]`, or the phrase a bulk confirm
/// wants typed, and the name before it is what gets shortened. Where the answer is the row's
/// own name it is the other half: a name with its end cut off cannot be typed, and `Type the
/// name to confirm:` can be guessed from its first words.
fn prompt_in(c: &Confirm, room: usize) -> String {
    if c.prompt.width() <= room {
        return c.prompt.clone();
    }
    let (about, asks) = c.prompt_parts();
    // One row is asked for by its own name and lists none under the prompt; a bulk lists
    // its rows and is asked for a phrase.
    let typed_from_the_name = c.expect.is_some() && c.names.is_empty();
    match room.checked_sub(asks.width()) {
        Some(cells) if cells > 1 && !typed_from_the_name => {
            format!("{}{asks}", elide_right(about, cells))
        }
        _ => elide_right(&c.prompt, room),
    }
}

/// One change in `room` cells. A value too long for them is cut where it stands, with a mark,
/// and the words after it stay: `(now …)` and `(unchanged)` are what tell a changed field from
/// an untouched one, and a line that lost them tells neither.
fn change_in(change: &Change, room: usize) -> String {
    let whole = change.to_string();
    if whole.width() <= room {
        return whole;
    }
    // `": "`, and what closes the line after the values.
    let framed = |fixed: usize| room.checked_sub(fixed + 2).filter(|cells| *cells >= 4);
    match change {
        Change::Note(text) => elide_right(text, room),
        Change::Kept { label, value } => {
            const TAIL: &str = " (unchanged)";
            let Some(cells) = framed(TAIL.len()) else {
                return elide_right(&whole, room);
            };
            let (label_cells, value_cells) = split(label, cells);
            format!(
                "{}: {}{TAIL}",
                elide_right(label, label_cells),
                elide_right(value, value_cells)
            )
        }
        Change::Set {
            label,
            new,
            now: None,
        } => {
            let Some(cells) = framed(0) else {
                return elide_right(&whole, room);
            };
            let (label_cells, value_cells) = split(label, cells);
            format!(
                "{}: {}",
                elide_right(label, label_cells),
                elide_right(new, value_cells)
            )
        }
        Change::Set {
            label,
            new,
            now: Some(now),
        } => {
            // ` (now ` and `)`.
            let Some(cells) = framed(7).filter(|cells| *cells >= 6) else {
                return elide_right(&whole, room);
            };
            let (label_cells, values) = split(label, cells);
            // The new value keeps what it needs up to half; the old one takes what is left.
            let new_floor = new.width().min(values - values / 2);
            let now_cells = now.width().min(values - new_floor);
            let new_cells = values - now_cells;
            format!(
                "{}: {} (now {})",
                elide_right(label, label_cells),
                elide_right(new, new_cells),
                elide_right(now, now_cells)
            )
        }
    }
}

/// `cells` between a label and what follows it: the label keeps what it needs up to half.
fn split(label: &str, cells: usize) -> (usize, usize) {
    let label_cells = label.width().min(cells / 2);
    (label_cells, cells - label_cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nutsh_catalog::ConfirmKind;

    fn names(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("vm-{i:03}")).collect()
    }

    fn set(label: &str, new: &str, now: Option<&str>) -> Change {
        Change::Set {
            label: label.into(),
            new: new.into(),
            now: now.map(str::to_string),
        }
    }

    /// A type-name confirm over one row with `n` changed fields.
    fn typed(n: usize) -> Confirm {
        let mut c = Confirm::open(ConfirmKind::TypeName, "Update", "VMs", &names(1), None);
        c.changes = (0..n)
            .map(|i| set(&format!("F{i}"), "new", Some("old")))
            .collect();
        c.input = "vm".into();
        c
    }

    fn text(parts: &[Part]) -> Vec<String> {
        parts
            .iter()
            .map(|p| match p {
                Part::Prompt(s) => s.clone(),
                Part::Change(s) => format!("~ {s}"),
                Part::Aside(s) => format!("  {s}"),
                Part::Input(s) => format!("> {s}"),
            })
            .collect()
    }

    /// The typed phrase and the question are in the box at every height that has two rows,
    /// which is every height they were in it before a confirm listed anything: the change
    /// lines get what is left and end in a count.
    #[test]
    fn the_change_lines_get_the_rows_that_are_left() {
        let c = typed(4);
        assert_eq!(wanted(&c), 6);
        assert_eq!(
            text(&parts(&c, 6, 60)),
            [
                "Update vm-000. Type the name to confirm:",
                "~ F0: new (now old)",
                "~ F1: new (now old)",
                "~ F2: new (now old)",
                "~ F3: new (now old)",
                "> vm",
            ]
        );
        assert_eq!(
            text(&parts(&c, 5, 60)),
            [
                "Update vm-000. Type the name to confirm:",
                "~ F0: new (now old)",
                "~ F1: new (now old)",
                "  … and 2 more",
                "> vm",
            ]
        );
        assert_eq!(
            text(&parts(&c, 3, 60)),
            [
                "Update vm-000. Type the name to confirm:",
                "  … 4 changes",
                "> vm",
            ]
        );
        assert_eq!(
            text(&parts(&c, 2, 60)),
            ["Update vm-000. Type the name to confirm:", "> vm"]
        );
        assert_eq!(
            text(&parts(&c, 1, 60)),
            ["Update vm-000. Type the name to confirm:"]
        );
        assert!(parts(&c, 0, 60).is_empty());
    }

    /// More changes than a prompt is the place for are counted even where there is room, and
    /// the box asks for no more rows than it will fill.
    #[test]
    fn the_changes_are_capped_whatever_the_height() {
        let c = typed(21);
        assert_eq!(wanted(&c), 1 + CHANGES_LISTED + 1 + 1);
        let drawn = text(&parts(&c, 40, 60));
        assert_eq!(drawn.len(), wanted(&c));
        assert_eq!(drawn[CHANGES_LISTED], "~ F7: new (now old)");
        assert_eq!(drawn[CHANGES_LISTED + 1], "  … and 13 more");
        assert_eq!(drawn.last().unwrap(), "> vm");
        // And in fewer rows the two counts are one.
        assert_eq!(
            text(&parts(&c, 4, 60))[1..],
            ["~ F0: new (now old)", "  … and 20 more", "> vm"]
        );
    }

    /// A bulk action's rows come before the change lines too, and are counted the same way
    /// when even they do not fit.
    #[test]
    fn the_affected_rows_come_before_the_changes() {
        let mut c = Confirm::open(ConfirmKind::Yes, "Update", "VMs", &names(7), None);
        c.changes = vec![set("Name", "x", None), set("Owner", "y", None)];
        c.pacing = Some("paced at 1 per 60 s: 7 rows take at least 6 min".into());
        assert_eq!(wanted(&c), 1 + 2 + 5 + 1 + 1);
        assert_eq!(
            text(&parts(&c, 10, 60)),
            [
                "Update 7 VMs? [y/N]",
                "~ Name: x",
                "~ Owner: y",
                "  vm-000",
                "  vm-001",
                "  vm-002",
                "  vm-003",
                "  vm-004",
                "  … and 2 more",
                "  paced at 1 per 60 s: 7 rows take at least 6 min",
            ]
        );
        assert_eq!(
            text(&parts(&c, 8, 60)),
            [
                "Update 7 VMs? [y/N]",
                "  vm-000",
                "  vm-001",
                "  vm-002",
                "  vm-003",
                "  vm-004",
                "  … and 2 more",
                "  paced at 1 per 60 s: 7 rows take at least 6 min",
            ]
        );
        assert_eq!(
            text(&parts(&c, 4, 60)),
            [
                "Update 7 VMs? [y/N]",
                "  vm-000",
                "  vm-001",
                "  … and 5 more",
            ]
        );
    }

    /// A prompt longer than the box keeps what it is answered with: the question for a yes or
    /// no and for a bulk phrase, and the name whole where the name is what has to be typed.
    #[test]
    fn a_long_prompt_keeps_how_it_is_answered() {
        let long = vec!["a-cluster-with-a-name-that-goes-on-and-on-and-on".to_string()];
        let yes = Confirm::open(
            ConfirmKind::Yes,
            "Change profile of",
            "Profiles",
            &long,
            None,
        );
        assert_eq!(
            text(&parts(&yes, 1, 40)),
            ["Change profile of a-cluster-with…? [y/N]"]
        );
        let bulk = Confirm::open(ConfirmKind::TypeName, "Delete", "Profiles", &names(7), None);
        let drawn = text(&parts(&bulk, 1, 38));
        assert_eq!(drawn, ["Delete 7 P…. Type DELETE 7 to confirm:"]);
        assert_eq!(drawn[0].width(), 38);

        let typed = Confirm::open(ConfirmKind::TypeName, "Delete", "Profiles", &long, None);
        assert_eq!(
            text(&parts(&typed, 1, 66)),
            ["Delete a-cluster-with-a-name-that-goes-on-and-on-and-on. Type the…"],
            "every character of what has to be typed"
        );
        // No room for both halves: cut as any line is.
        assert_eq!(text(&parts(&yes, 1, 6)), ["Chang…"]);

        // Where the request goes is part of what is kept: for one row no other line says it.
        let joined = Confirm::open(
            ConfirmKind::Yes,
            "Change profile of",
            "Profiles",
            &long,
            Some("dr"),
        );
        assert_eq!(
            text(&parts(&joined, 1, 46)),
            ["Change profile of a-cluster-with… on dr? [y/N]"]
        );
    }

    /// Rows on several Prism Centrals that the box has no room to list are counted per Prism
    /// Central, and the count is of the rows not listed, however few were.
    #[test]
    fn the_rows_not_listed_are_counted_per_prism_central() {
        let mut bulk = Confirm::open(ConfirmKind::Yes, "Power off", "VMs", &names(14), None);
        bulk.sites = (0..14)
            .map(|i| if i < 9 { "lab" } else { "dr" }.to_string())
            .collect();
        assert_eq!(bulk.names.len(), 5);
        assert_eq!(bulk.more, 9);
        let all = text(&parts(&bulk, 7, 60));
        assert_eq!(
            all.last().unwrap().trim(),
            "… and 9 more: 4 on lab, 5 on dr"
        );
        let short = text(&parts(&bulk, 4, 60));
        assert_eq!(short.len(), 4);
        assert_eq!(
            short.last().unwrap().trim(),
            "… and 12 more: 7 on lab, 5 on dr"
        );
        // On one Prism Central the count stands alone.
        bulk.sites.clear();
        assert_eq!(
            text(&parts(&bulk, 4, 60)).last().unwrap().trim(),
            "… and 12 more"
        );
    }

    /// A value too long for the line is cut where it stands and the line still says whether
    /// the field changed: a changed document and an untouched one begin with the same sixty
    /// characters.
    #[test]
    fn a_cut_line_still_says_whether_the_field_changed() {
        let long = "x".repeat(200);
        let kept = Change::Kept {
            label: "Nodes".into(),
            value: long.clone(),
        };
        let line = change_in(&kept, 40);
        assert_eq!(line.width(), 40);
        assert!(line.starts_with("Nodes: xxxx"), "{line}");
        assert!(line.ends_with("x… (unchanged)"), "{line}");

        let changed = set("Nodes", &long, Some(&long));
        let line = change_in(&changed, 40);
        assert_eq!(line.width(), 40);
        assert!(line.starts_with("Nodes: xxxx"), "{line}");
        assert!(line.contains("x… (now xxx"), "{line}");
        assert!(line.ends_with("x…)"), "{line}");

        // A short old value leaves its room to the new one, and the other way round.
        assert_eq!(
            change_in(&set("Description", &long, Some("old")), 40),
            format!("Description: {}… (now old)", "x".repeat(16))
        );
        assert_eq!(
            change_in(&set("Description", "new", Some(&long)), 40),
            format!("Description: new (now {}…)", "x".repeat(16))
        );
        let added = change_in(&set("Nodes › nodeList[0].name", &long, None), 40);
        assert_eq!(added.width(), 40);
        assert!(added.starts_with("Nodes › nodeList[0…: xxx"), "{added}");
        assert!(added.ends_with('…'), "{added}");

        // What fits is not touched, and a line with no room for its parts is cut as text.
        assert_eq!(change_in(&set("A", "b", Some("c")), 40), "A: b (now c)");
        assert_eq!(change_in(&changed, 12), "Nodes: xxxx…");
        assert_eq!(
            change_in(&Change::Note("nothing changed: 4 fields".into()), 12),
            "nothing cha…"
        );
    }
}
