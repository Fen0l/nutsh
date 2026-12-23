//! The action menu and the run: refusal, confirmation, and the wire.

use super::*;

/// What an action on the collection is built against in place of a row: an entity that holds
/// nothing, so that nothing can be read off it into a path or a body.
pub(super) fn collection_stand_in(kind: &'static Kind) -> nutsh_prism::Entity {
    nutsh_prism::Entity::new(kind, Value::Object(Default::default()), None)
}

impl App {
    /// The rows an action applies to: the marks in table order, or the row under the cursor.
    ///
    /// In the order the *view* shows, filter included, so an action runs on rows that are on
    /// the frame. A mark made before the term was narrowed is therefore left out - and the
    /// confirm dialog names every row it is about to send to, so what was left out is read
    /// before anything is sent rather than discovered afterwards.
    pub(super) fn subjects(&self) -> Vec<(String, String)> {
        let Some(live) = self.live.as_ref() else {
            return Vec::new();
        };
        let Some(cursor) = self.cursor_table() else {
            return Vec::new();
        };
        let table = live.merged(cursor.key);
        let ordered = crate::table::order(
            &table,
            &cursor.columns,
            live.store.names(),
            self.now,
            cursor.sort,
            cursor.filter,
        );
        let wanted: Vec<&str> = match cursor.marks.filter(|m| !m.is_empty()) {
            None => ordered.get(cursor.selected).copied().into_iter().collect(),
            Some(marks) => ordered
                .into_iter()
                .filter(|id| marks.contains(*id))
                .collect(),
        };
        wanted
            .into_iter()
            .filter_map(|id| {
                // The merged row id, not `e.ext_id`: it says which context the row is from.
                table.rows.get(id).map(|e| (id.to_string(), e.name.clone()))
            })
            .collect()
    }

    /// Every action that runs on the row under the cursor, in the order every surface lists
    /// them, each greyed by the one reason string.
    ///
    /// **The one list.** The `a` menu, the `⏎` picker's actions group and the detail pane's
    /// actions section all draw it, so the three can never drift apart - and the permission
    /// logic is written once, here.
    ///
    /// The two surfaces that say they are showing what can be done to *this row* take
    /// [`App::entity_action_rows`] instead; this one is the whole set, collection-level
    /// `create` included, because the menu is where creating a thing has to stay reachable.
    pub(super) fn action_rows(&self) -> Vec<menu::Row> {
        let Some(cursor) = self.cursor_table() else {
            return Vec::new();
        };
        // Once, not once per action: `subjects` orders the whole table, and the list asks the
        // same question of every action the kind has.
        let subjects = self.subjects();
        let located = self.located(cursor.key, &subjects);
        let mut rows: Vec<menu::Row> = cursor
            .key
            .kind
            .action_target()
            .actions
            .iter()
            .filter(|a| !a.hidden)
            .map(|action| menu::Row {
                action,
                // What `start` will ask: an action on the collection is judged on the table,
                // not on whichever rows happen to be under the cursor or marked.
                reason: self
                    .judge_located(
                        action,
                        cursor.key,
                        if action.acts_on_a_row() {
                            &located
                        } else {
                            &[]
                        },
                    )
                    .err(),
            })
            .collect();
        menu::sort(&mut rows);
        rows
    }

    /// The part of [`App::action_rows`] that acts on the row under the cursor.
    ///
    /// The `⏎` picker and the detail pane both say, in so many words, that they are showing
    /// what can be done to one entity, so a collection-level operation there would be a lie
    /// about that entity: `create` makes a *new* VM and does nothing to `web-01`. The filter is
    /// the catalog's own [`Action::acts_on_a_row`], so a curated workflow that POSTs to another
    /// kind's collection naming this row - `Create recovery point` - stays where it belongs.
    pub(super) fn entity_action_rows(&self) -> Vec<menu::Row> {
        let mut rows = self.action_rows();
        rows.retain(|row| row.action.acts_on_a_row());
        rows
    }

    /// `a`: every action of the row kind's `action_target`, greyed by the one reason string.
    pub(super) fn open_menu(&mut self) {
        // Before the rows are built, not after: the menu is the discoverable path, and it
        // greys nothing on this account's roles until the four list calls have landed. Started
        // here, they are in flight while the menu is being read, so the reasons are right by
        // the time `enter` is pressed.
        self.start_can_i();
        let Some(kind) = self.cursor_table().map(|c| c.key.kind) else {
            return;
        };
        let subjects = self.subjects();
        let rows = self.action_rows();
        if rows.is_empty() {
            self.status = Some("no actions for this kind".into());
            return;
        }
        let subject = match subjects.as_slice() {
            [(_, name)] => name.clone(),
            // The same wording `start` refuses with, rather than `0 Virtual Machines`: an
            // empty table has no subject, and saying so is what tells the reader why `enter`
            // will do nothing.
            [] => "no row selected".into(),
            many => format!("{} {}", many.len(), kind.display),
        };
        self.menu = Some(Menu::open(subject, rows));
        self.mode = Mode::Menu;
    }

    /// Whether `action` may run on `rows` of the table `key`: the confirm it must pass first,
    /// or the one string the menu, a direct key and the journal all render for why it cannot.
    ///
    /// Asked of the rows the action would be sent to and of nothing else. The marks are those
    /// rows when there are any, and the cursor is then somewhere else entirely, possibly on a
    /// row of another context; and by the time a form is submitted or a confirm answered, the
    /// cursor is wherever the table has since put it.
    pub(super) fn judge(
        &self,
        action: &'static Action,
        key: &TableKey,
        rows: &[(String, String)],
    ) -> Result<nutsh_catalog::ConfirmKind, String> {
        self.judge_located(action, key, &self.located(key, rows))
    }

    /// Whose each of `rows` is, and the row itself, for [`App::judge_located`]: split out for
    /// the caller asking about every action of one kind, which would otherwise look the same
    /// rows up once per action.
    fn located<'a>(
        &'a self,
        key: &'a TableKey,
        rows: &'a [(String, String)],
    ) -> Vec<(Option<&'a str>, Option<&'a nutsh_prism::Entity>)> {
        let Some(live) = self.live.as_ref() else {
            return Vec::new();
        };
        rows.iter().map(|(id, _)| live.locate(key, id)).collect()
    }

    /// [`App::judge`] over rows already located.
    ///
    /// Every row is judged by its own context's session - its read-only flag, its name in the
    /// guardrails - and with its own document, and the strictest answer is the action's: one
    /// refusal refuses all of it, and otherwise the strongest confirm any row asks for is the
    /// one shown. The count is the whole bulk's, whichever contexts it spans.
    ///
    /// A joined context's roles are not resolved: nothing is greyed on another account's
    /// answer, and the Prism Central refuses for itself.
    fn judge_located(
        &self,
        action: &'static Action,
        key: &TableKey,
        located: &[(Option<&str>, Option<&nutsh_prism::Entity>)],
    ) -> Result<nutsh_catalog::ConfirmKind, String> {
        let live = self.live.as_ref().ok_or("not connected")?;
        let unknown = nutsh_core::can_i::CanIndex::unknown("not resolved for a joined context");
        let own = live.can_i.get();
        let count = located.len().max(1);
        let one = |site: Option<&str>, entity: Option<&nutsh_prism::Entity>| {
            // A row of a context that has been dropped has no session to be judged by, and
            // the session's own must not answer for it.
            let session = live
                .session_of(site)
                .ok_or_else(|| format!("{} is no longer joined", site.unwrap_or_default()))?;
            nutsh_core::actions::judge(
                Policy {
                    session,
                    guardrails: &self.guardrails,
                    can_i: if site.is_some() { &unknown } else { &own },
                },
                key.kind,
                action,
                &key.parents,
                entity,
                count,
            )
        };
        let Some((first, _)) = located.first() else {
            // No row at all: the question is about the action on this table, and the menu
            // still greys by it.
            return one(key.context.as_deref(), None);
        };
        // Said only when it is not obvious: rows of one context are refused in that context's
        // own words, and a bulk across several has to say which of them refused.
        let mixed = located.iter().any(|(site, _)| site != first);
        let mut strength = nutsh_catalog::ConfirmKind::None;
        for (site, entity) in located {
            match one(*site, *entity) {
                Ok(asked) => strength = strength.max(asked),
                Err(reason) if mixed => {
                    let context = site.map_or_else(|| live.primary_name(), str::to_string);
                    return Err(format!("{context}: {reason}"));
                }
                Err(reason) => return Err(reason),
            }
        }
        Ok(strength)
    }

    /// The row under the cursor, in whichever view has it: the top table, or the focused pane
    /// of the open page.
    pub(super) fn selected_entity(&self) -> Option<&nutsh_prism::Entity> {
        let live = self.live.as_ref()?;
        let cursor = self.cursor_table()?;
        let id = self.selected_ext_id()?;
        live.find_row(cursor.key, &id).map(|(_, e)| e)
    }

    /// Which context the pending action's rows are on, when there are peers and the rows are
    /// all on one: what the confirm names.
    fn pending_site(&self) -> Option<String> {
        let live = self.live.as_ref()?;
        if live.peers.is_empty() {
            return None;
        }
        let pending = self.pending.as_ref()?;
        let mut sites: Vec<String> = pending
            .rows
            .iter()
            .map(|(id, _)| {
                live.site_of(&pending.key, id)
                    .map_or_else(|| live.primary_name(), str::to_string)
            })
            .collect();
        sites.dedup();
        match sites.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// The menu's `enter`, and every curated key.
    pub(super) fn start(&mut self, action: &'static Action) {
        // Resolution is lazy: it starts the first time the menu, a curated key or `:can-i`
        // needs it, reporting `Unknown` until it lands.
        self.start_can_i();
        let Some(key) = self.cursor_table().map(|c| c.key.clone()) else {
            return;
        };
        // An action on the collection has no subject: `create` makes a new row and touches
        // none of the ones on screen, so it runs on an empty table as on a full one, and the
        // row under the cursor is neither judged nor named for it.
        let subjects = if action.acts_on_a_row() {
            self.subjects()
        } else {
            Vec::new()
        };
        if let Err(reason) = self.judge(action, &key, &subjects) {
            // Every path that could mutate writes a journal entry, including the ones that
            // never reach the network: `:journal` answers "why did nothing happen" too.
            self.journal_refusal(action, &key, &subjects, &reason);
            self.status = Some(reason);
            return;
        }
        if subjects.is_empty() && action.acts_on_a_row() {
            // An empty table, or a cursor on nothing: `reason` is asked with a count of one and
            // usually has nothing to say about it, so the key would otherwise do and say
            // nothing at all.
            self.status = Some("no row selected".into());
            return;
        }
        // A curated constant body is the whole meaning of the action. `acknowledge` and
        // `resolve` POST to the same `manage-alert` endpoint and are told apart by nothing but
        // this, and both carry the generated form over that endpoint's one enum field: opening
        // it would let `A` send `RESOLVE` on the first `enter`, with no confirm to catch it.
        let body = match action.body.map(serde_json::from_str).transpose() {
            Ok(body) => body,
            Err(e) => {
                self.status = Some(format!("{}: malformed curated body: {e}", action.title()));
                return;
            }
        };
        let asks = body.is_none() && action.takes_body && !action.form.is_empty();
        // Before `subjects` is moved into the plan, and from the rows the body will be sent
        // to: a prefill is one row's values and nobody else's.
        let prefill = if asks {
            self.prefill(action, &key, &subjects)
        } else {
            None
        };
        self.pending = Some(Pending {
            action,
            key,
            rows: subjects,
            body,
            entered: None,
        });
        // A body first, a confirm after: what the user is confirming has to be what will be
        // sent.
        if asks {
            self.form = Some(Form::over(action.title(), action.form, prefill.as_ref()));
            self.mode = Mode::Fields;
            return;
        }
        self.confirm_or_run();
    }

    /// What an update form starts from: the row's current values, by field name.
    ///
    /// `PUT` and `PATCH` only. Those two replace or amend the entity at the path, so a field
    /// left blank is a field cleared, and starting from the current document is what makes the
    /// form an edit rather than a replacement. A `POST` to `$actions/clone` makes something
    /// new, and seeding it with the source's name would offer a duplicate as the default.
    ///
    /// One row only, and that row is the action's one subject rather than the cursor's: with a
    /// single mark the two are different rows, and the form would open on one VM's values and
    /// be written to another. A bulk action sends one body to every marked row, and any one
    /// row's values are nobody's but its own - prefilling there would quietly copy one row
    /// over the rest. It is still an edit, though, and that is the distinction the empty map
    /// carries: marked rows exist, so nothing may be invented over them either.
    ///
    /// `None` is "this is not an edit", which is a different thing from an edit that found no
    /// values: [`Form::over`] invents nothing over an existing entity and seeds a blank form
    /// as it always did, and this is what tells the two apart. Possibly-empty `Some` is the
    /// honest answer for a `PUT` whose row the store cannot produce.
    pub(super) fn prefill(
        &self,
        action: &'static Action,
        key: &TableKey,
        rows: &[(String, String)],
    ) -> Option<std::collections::HashMap<&'static str, String>> {
        if !matches!(action.method, Method::Put | Method::Patch) {
            return None;
        }
        // Empty rather than `None`, and the difference is a VM's disks. `None` says "not an
        // edit", which puts `Form::over` back on the JSON skeletons and the first enum option
        // - over entities that already exist, on a `PUT` that merges what it is handed. One
        // `[{}]` for `disks` sent to every marked row is the same loss the single-row path was
        // fixed for.
        let [(id, _)] = rows else {
            return Some(std::collections::HashMap::new());
        };
        Some(
            self.live
                .as_ref()
                .and_then(|live| live.find_row(key, id))
                .map(|(_, e)| nutsh_core::actions::current_values(action.form, e))
                .unwrap_or_default(),
        )
    }

    /// Resolve can-i in the background, once. Connect already probes twenty namespaces; four
    /// more list calls on every start would delay the first frame to buy an answer that never
    /// hides anything.
    pub(super) fn start_can_i(&mut self) {
        let Some(live) = self.live.as_ref() else {
            return;
        };
        // `claim` hands out the generation this resolution belongs to; `set` drops a result
        // whose generation an `invalidate` has since retired, so a 403 that lands while the
        // four lists are still in flight is never overwritten by the answer it disproved.
        let Some(generation) = live.can_i.claim() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            live.can_i.set(
                generation,
                nutsh_core::can_i::CanIndex::unknown("no async runtime"),
            );
            return;
        };
        let cell = live.can_i.clone();
        let client = live.session.client.clone();
        let username = live.session.username.clone();
        runtime.spawn(async move {
            cell.set(
                generation,
                nutsh_core::can_i::resolve(&client, &username).await,
            );
        });
    }

    /// The step after the body is settled: refuse, ask, or send.
    ///
    /// Judged again, not carried from `start`: a form can sit open while the background can-i
    /// resolution lands, and a refusal that arrives in between must not be able to become a
    /// send. And judged against the pending action's own table and rows, never the view: the
    /// refusal and the strength of the confirm are one answer about the rows that will be
    /// sent, so a rule for one context can neither be skipped on that context's rows nor
    /// applied to another's.
    pub(super) fn confirm_or_run(&mut self) {
        let Some(pending) = self.pending.as_ref() else {
            return;
        };
        let action = pending.action;
        match self.judge(action, &pending.key, &pending.rows) {
            Err(reason) => {
                if let Some(p) = self.pending.take() {
                    self.journal_refusal(action, &p.key, &p.rows, &reason);
                }
                self.status = Some(reason);
                self.confirm = None;
                self.menu = None;
                self.mode = self.acting_from();
            }
            Ok(nutsh_catalog::ConfirmKind::None) => self.run_pending(),
            Ok(strength) => {
                // An action on the collection is confirmed against the collection's name.
                let names: Vec<String> = if pending.rows.is_empty() {
                    vec![pending.key.kind.display.to_string()]
                } else {
                    pending.rows.iter().map(|(_, n)| n.clone()).collect()
                };
                let site = self.pending_site();
                self.confirm = Some(Confirm::open(
                    strength,
                    action.title(),
                    pending.key.kind.display,
                    &names,
                    site.as_deref(),
                ));
                self.mode = Mode::Confirm;
            }
        }
    }

    /// One request per subject, each with its own journal entry and task watch; a failure does
    /// not stop the rest.
    ///
    /// Sequential in one spawned task rather than one task per row: ten marked rows firing ten
    /// simultaneous DELETEs is a different thing from a bulk delete, the bucket paces the rate
    /// but does not order them, and the `Acted` messages - the journal's settle order and the
    /// status line - would arrive in whatever order the responses did.
    pub(super) fn run_pending(&mut self) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        self.confirm = None;
        self.menu = None;
        self.mode = self.acting_from();
        // The last thing before the wire, and the only check every path to it passes: a
        // confirm can sit open as long as a form can, and what a context refuses by the time
        // it is answered is not sent there. All of it or none, as everywhere else.
        if let Err(reason) = self.judge(pending.action, &pending.key, &pending.rows) {
            self.journal_refusal(pending.action, &pending.key, &pending.rows, &reason);
            self.status = Some(reason);
            return;
        }
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            self.status = Some("no async runtime: cannot act from here".into());
            return;
        };
        // Everything `self` owns and the loop needs, taken before `live` is borrowed mutably.
        let tx = self.poll_tx.clone();
        let now = self.now;
        let key = pending.key.clone();
        let Some(live) = self.live.as_mut() else {
            return;
        };
        let kind = key.kind;
        let parents = key.parents.clone();
        let primary = live.primary_name();
        // Planned and journalled here, on the UI thread, so the journal holds the rows in table
        // order whatever the network does with them. Each row goes to the client of the
        // context it was listed from, and to no other: a context with no session left is a
        // failure, never the session's own client.
        let mut work: Vec<(
            std::sync::Arc<nutsh_prism::Client>,
            nutsh_core::actions::Plan,
            JournalId,
        )> = Vec::new();
        let mut failures: Vec<String> = Vec::new();
        // What each request is for: the rows, each with the context it was listed from, or
        // for an action on the collection the table itself, in the context the table is in.
        let on_collection = !pending.action.acts_on_a_row();
        let targets: Vec<(Option<String>, nutsh_prism::Entity)> = if on_collection {
            vec![(
                key.context.as_deref().map(str::to_string),
                collection_stand_in(kind),
            )]
        } else {
            pending
                .rows
                .iter()
                .filter_map(|(ext_id, _)| {
                    let (site, entity) = live.locate(&key, ext_id);
                    Some((site.map(str::to_string), entity?.clone()))
                })
                .collect()
        };
        for (site, entity) in targets {
            let site = site.as_deref();
            let context = site.map_or_else(|| primary.clone(), str::to_string);
            let Some(client) = live.session_of(site).map(|s| s.client.clone()) else {
                failures.push(format!("{context} is no longer joined"));
                continue;
            };
            // Built here, per row, rather than once at submit: `$ext_id` and `$now+30d` are
            // substituted against the row the request is for, so ten marked VMs snapshot
            // themselves rather than the one the cursor happened to be on. A curated constant
            // body has nothing to substitute and is sent to every row as it is.
            let body = match pending.entered.as_ref() {
                Some(entered) => match nutsh_core::actions::build_body(
                    pending.action.form,
                    entered,
                    &entity,
                    now,
                ) {
                    Ok(body) => Some(body),
                    Err(e) => {
                        failures.push(e);
                        continue;
                    }
                },
                None => pending.body.clone(),
            };
            // What a new row will be called, where the body says: the one name there is for
            // the status line and the journal to use.
            let named = body
                .as_ref()
                .filter(|_| on_collection)
                .and_then(|b| b.get("name"))
                .and_then(Value::as_str)
                .map(str::to_string);
            let mut plan =
                match nutsh_core::actions::plan(kind, &entity, pending.action, &parents, body) {
                    Ok(p) => p,
                    Err(e) => {
                        failures.push(e);
                        continue;
                    }
                };
            if on_collection {
                plan.name = named.unwrap_or_else(|| kind.display.to_string());
            }
            let journal = live.journal.record(
                Attempt {
                    context: &context,
                    kind,
                    ext_id: &plan.ext_id,
                    name: &plan.name,
                    action: pending.action.name,
                },
                now,
                JournalOutcome::Started,
            );
            work.push((client, plan, journal));
        }
        let started = work.len();
        if started > 0 {
            // The marks are what this action was gathered for, and they are spent: leaving them
            // set would let the next keypress re-run the same bulk on the same rows. Kept when
            // nothing could be planned, so a refusal leaves the selection to try something else
            // with.
            // An action on the collection never used them, and leaves them as they were.
            if !on_collection && let Some(view) = live.table_mut() {
                view.marks.clear();
            }
            runtime.spawn(async move {
                for (client, plan, journal) in work {
                    let result = nutsh_core::actions::execute(&client, &plan).await;
                    let _ = tx
                        .send(Msg::Acted {
                            journal,
                            plan: plan.to_ref(),
                            result: Ok(result),
                        })
                        .await;
                }
            });
        }
        if let Some(first) = failures.first() {
            self.status = Some(first.clone());
        } else if started > 1 {
            self.status = Some(format!("{started} actions started"));
        }
    }

    pub(super) fn handle_menu(&mut self, key: Key) {
        let Some(menu) = self.menu.as_mut() else {
            return;
        };
        match menu.key(key) {
            menu::Event::Filtered | menu::Event::Moved | menu::Event::Ignored => {}
            menu::Event::Cancelled => {
                self.menu = None;
                self.mode = self.acting_from();
            }
            // A greyed row is not refused here: `start` composes the same reason the row is
            // showing, so the menu and a direct key can never disagree about why.
            menu::Event::Chose(action) => self.start(action),
        }
    }

    pub(super) fn handle_confirm(&mut self, key: Key) {
        let Some(confirm) = self.confirm.as_mut() else {
            return;
        };
        match confirm.key(key) {
            confirm::Event::Typed | confirm::Event::Ignored => {}
            confirm::Event::Mismatch => self.status = Some("names do not match".into()),
            confirm::Event::Cancelled => {
                self.confirm = None;
                self.menu = None;
                self.pending = None;
                self.mode = self.acting_from();
            }
            confirm::Event::Run => self.run_pending(),
        }
    }
}
