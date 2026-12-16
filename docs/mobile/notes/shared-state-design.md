# Shared state: what only the desktop has goes out of `cockpit_app`

Status: the long-term design, which the maintainer asked for ("the cleanest design long term"). Steps 1 to 6 and 10 are built and on `main` (`7d4d15e`); 8 and 9 are on the branch `feat/local-daemon`, not merged; the others are not built (see "Steps, and where they stand").

Measured on `feat/shared-state` at `f53ea4c`, which holds `origin/main` at `dea8d31` and no longer depends on `cockpit_daemon`. Local `main` at `c7f8431` merged since changes nothing below: its commits touch `cockpit_client`, `cockpit_daemon`, scripts and docs.
Counts come from a text search of the code above each file's `mod tests`, comments left out. A field with a common name (`update`, `start`, `server`) is counted only after the usual variable names, so its count may miss a few.
"Estimate" marks what was not measured.
Paths: `app/` is `crates/cockpit_app/src/`, `desktop/` is `crates/cockpit_desktop/src/`. "tests" counts uses in test code.

## What changed from the first proposal

- The criterion is the end state, not the number of call sites. A is still the shape, for other reasons (see "A or B").
- `Dialog::Platform` is gone. The window's single modal is a rule of the desktop's presentation, and the desktop enforces it where its two kinds of dialog meet (see "Dialogs").
- The service restart leaves `daemon_update` in this work, as an update machine of the desktop's own, built from shared pieces. No generic state machine (see "Two updates").
- Machine 0 is not only optional: the shared crate stops knowing that a machine 0 exists. `MachineId::THIS`, `THIS_COMPUTER` and the local kinds of `DaemonPlace` go to the desktop.
- The desktop's config file (`config`) and the desktop-only preferences (`voice`, `updates`) leave too. `MachineConfig` stays shared.
- `cockpit_link` is kept, with a smaller `Shell`, and takes the notifier as well as the ledger's caller.
- The window's layout (`UiState`'s docks, panes, menus and dialog slot, the keymap) stays shared for now, and the design says what happens to it.
- The Android check runs in CI.

## What the desktop alone has

Four kinds. They need different answers, so one mechanism for all of them would be wrong.

### 1. Not in the state at all

| what | lines (code + tests), tests | users |
| --- | --- | --- |
| `state/voice.rs` | 603 + 885, 28 | none in `app/`. `desktop/voice_engine.rs:188,202,390`, `voice_desk.rs:70`, `bridge.rs:797,929`, and 4 uses in `ui/` |

`VoiceState` is a signal of its own in `desktop/voice_desk.rs:47`. No field of `AppState` or `MachineState` holds it.
The first report on this branch, and the architecture text it added, said otherwise. That was wrong, and the text is corrected.

### 2. The app's own update

| what | uses in app / desktop and `ui/` / demo / tests | where |
| --- | --- | --- |
| `AppState.app_update` | 26 / 8 / 2 / 31 | `app/state/app_update.rs:479…`, `desktop/ui/app_update.rs:49…`, `desktop/self_update.rs:184` |
| `state/app_update.rs` (889 + 821 lines, 35 tests) | 1 / 62 / 17 / 6 | the 1 is the field's type, `app/state/app_state.rs:18` |
| `Dialog::AppUpdate` | 3 / 2 / 0 / 2 | `app/state/app_update.rs:617,653`, `app/state/agent_map.rs:495`, `desktop/ui/dialogs.rs:171`, `desktop/ui/accounts.rs:1079` |
| `Prefs.updates` | 6 / 3 / 0 / 5 | all 6 in `app_update.rs` |

Nothing in `app/` outside `app_update.rs` reads the field. `APP_VERSION` and `app_commit` sit in this file only because the move put them there.

### 3. This computer's daemon

| what | uses in app / desktop and `ui/` / demo / tests | where |
| --- | --- | --- |
| `Machines.this` | 8 / 16 / 21 / 104 | `app/state/no_daemon.rs` (5), `accounts.rs:77`, `app_state.rs:730`, `folder_field.rs:44`; `desktop/connection.rs:442,1365…` |
| `MachineId::THIS` | 41 in app / 39 in desktop, demo included / tests 380 | below |
| `Machines.configured` | 7 / 3 / 1 / 9 | `app/state/settings.rs:67…`, `no_daemon.rs:138…`, `desktop/connection.rs:1357,1407`, `main.rs:97` |
| `Machines.service_offered` | 3 / 1 / 1 / 5 | `app/state/settings.rs:84,94`, `no_daemon.rs:157`, `desktop/ui/no_daemon.rs:57` |
| `ConnectionState::NoDaemon` | 8 / 4 / 0 / 1 (matches) | `app/state/machine_status.rs:178`, `machines.rs:268`, `no_daemon.rs`; `desktop/connection.rs:442`, `ui/app.rs:150`, `ui/daemon_update.rs:107`, `ui/no_daemon.rs:49` |
| `Dialog::NoDaemon` | 2 / 4 / 0 / 2 | `app/state/agent_map.rs:492`, `daemon_update.rs:314` |
| `state/no_daemon.rs` (188 + 295 lines, 11 tests) | 3 / 11 / 3 / 11 | `app/state/settings.rs:94`, `machine_status.rs:9`, `update_offer.rs:13` |
| `settings.rs`: `StartDaemon`, `LocalStart`, `local_start`, `change_later`, `choose_start`, `save_start` | lines 25 to 143 | `desktop/ui/settings.rs:55…`, `connection.rs:158,603` |
| `config::DaemonConfig` | used by the rows above, `config.rs`, `MachineChange::LocalDaemon` (`app/state/machines.rs:296`) and the desktop | |
| `MachineState.job_holders`, `checking_jobs`, `connections` | 15 / 2 / 0 / 9 | `app/state/daemon_update.rs`, `update_offer.rs:234`, `machine_status.rs:200`; `desktop/service_update.rs:53` |
| `UpdatePlan::Service`, `ServicePlan` | 28 in all / tests 12 | `daemon_update.rs:92,302…`, `desktop/service_update.rs`, `connection.rs:819,1442` |

`MachineId::THIS` is the deepest one. A phone has no machine 0, and today's `Machines` cannot say so: `this` is a plain `MachineState`.
Of the 41 uses in `app/`, 27 are `to: MachineId::THIS`, a placeholder on a request whose agent already names its machine.
The fallbacks that assume a machine 0 are few: `accounts.rs:77`, `app_state.rs:723,730`, `folder_field.rs:40,44`, `actions.rs:2758,2967,3049`.

`daemon_update.rs` mixes both kinds of update: 27 of its 69 top-level items, 686 of its 1237 code lines, name something of the service restart, and 30 of its 99 tests do. Those 686 lines are whole items that mention it, not lines that are only about it.

### 4. A server's daemon, over SSH: shared, not desktop

| what | lines (code + tests), tests |
| --- | --- |
| `update_offer.rs` (`version_gap`, `app_build`) | 276 + 329, 16 |
| `daemon_update.rs`, its server half | within 1238 + 2056, 99 |
| `update_plan.rs`, `daemon_probe.rs` | 215 + 89, 3 and 252 + 148, 9 |
| `daemon_start.rs` (`start`, `boot_offer`) | 146 + 201, 7 |
| `server_setup.rs` (`Machines.setup`) | 453 + 455, 14 |

These stay. A phone needs `version_gap` in its first version, to say which side is older ([protocol-versions.md](protocol-versions.md)).
The rest is what it needs the day it updates, starts or installs a daemon over SSH: the scripts run on the server, and the state only follows their output.
Nothing in them needs the desktop, except `CarriedDaemons`, whose two paths a phone leaves empty, and the service half above.

### Looked at, and not in these kinds

- `UiState` (46 fields) is the window's: docks, tabs, panes, menus at pixel positions, the sidebar's keys. A phone uses some and ignores others. See open question 1.
- `page_copy`, the `perf` measures, `keymap` and `shortcuts`: a phone can leave them at their defaults. They assume no desktop service.
- `window_focused` and `focus_returns` mean "the app is in front", which a phone has too. Only the names are the window's.
- `machines::on_this_computer` answers false for any machine over SSH, so a phone needs no change (`mcp_sign_in.rs:219`, `tab_menu.rs:217`).

## Connection and notifications

`desktop/connection.rs` has 1781 code lines and 451 of tests. Its parts:

| part | lines | a phone wants it |
| --- | --- | --- |
| `Cockpit`: `change` and its helpers | 120 to 435 | the core of it: `change`, `update`, `with_drafts` |
| `route`, `Servers`, `Task`, `run_remote`, `refuse_requests`, `serve`, `send`, `send_all` | about 700 (estimate) | yes, as it is |
| `run`, `plan_for_this`, `show_no_daemon`, `next_choice` | 1344 to 1512 | no: machine 0 |
| updates, setup, daemon start (`run_update` to `cancel_update`) | 802 to 1075 | later, over SSH; `service_update` never |
| the demo | 1175 to 1317 | no |
| `focus_window` | 1774 | no |

What ties the wanted part to the desktop: `Signal` (35 `Signal<AppState>` in the crate), Dioxus's `spawn` and coroutine, the `Notifier`, `DesktopContext` in `focus_window`, and the machine-0 branches of `route`.
`Signal`, `spawn` and `use_coroutine` are not desktop: a scratch crate with `dioxus` of the fork and the `lib` feature alone checks for `aarch64-linux-android`, and its tree has no wry, tao, webkit or gtk (measured).

`desktop/notifications.rs` (220 + 203 lines) is already two things: `Ledger`, pure over `AppState`, and `Notifier` with `present`, which call notify-rust. The ledger moves as it is.

`Transport::Ssh` in `cockpit_client` runs the `ssh` program, which Android lacks. That is a separate task.

## The long-term design

### Crates

```text
cockpit_protocol ◄── cockpit_client ◄── cockpit_app ◄── cockpit_link ◄── cockpit_desktop
                                                                    ◄── (cockpit_mobile)
```

- `cockpit_app`: what any app knows of the daemons, their machines and their agents, and the view models any app's screens use. No Dioxus, no IO beyond reading and writing a preferences file it is given. It knows of no desktop feature: no machine 0, no local daemon, no background service, no self-update, no dictation, no config file.
- `cockpit_link`: keeps the state in step with the daemons. A task per machine, the router between them, the session loop, the notifications' bookkeeping. It holds the state in a Dioxus `Signal` and runs on Dioxus's executor, as both apps do.
- `cockpit_desktop`: the window, and everything only the desktop does: this computer's daemon (in the app, the background service, a socket), its restart, the app's own update, dictation, the config file, the system's notifications, the file manager, the ssh program.

### A or B, on cleanliness alone

A wins, for three reasons that have nothing to do with the number of call sites.

- **Ownership.** In A each value has one owner that understands it: the shared crate owns the shared state, the desktop its own. In B the shared state carries `P::App` and `P::Machine`, values it can neither read nor keep consistent, and every invariant over them is in another crate.
- **Direction.** In A, a rule that spans both is a desktop function over both values, called by the desktop. In B, a shared function that must react to the platform's part (a connection that ends the service's restart, a dialog that closes) calls back into the platform through trait methods: the shared crate's logic then depends on code it cannot see.
- **What it solves.** The hard parts are machine 0 and the two kinds of update. B leaves both as they are. A forces them out, which is the point.

B would be cleaner only if many shared rules needed the platform's data. The table above finds none outside the four kinds, which leave whole.

### The desktop's state

```rust
// desktop/desktop_state.rs
pub struct DesktopState {
    pub prefs: DesktopPrefs,          // voice and updates, in the same prefs.json
    pub dialog: Option<DesktopDialog>,
    pub local: LocalDaemon,           // machine 0: the config's daemon, the screen, the restart
    pub app_update: AppUpdate,
}
pub enum DesktopDialog { AppUpdate, NoDaemon }

// desktop/connection.rs
pub struct Cockpit {
    pub state: Signal<AppState>,
    pub desktop: Signal<DesktopState>,
    pub drafts: Signal<Drafts>,
    pub load: Signal<ShownLoad>,
    // …
}
```

One signal for all of the desktop's own state, beside the shared one. `Cockpit::change` stays as it is. `change_desktop(|state, desktop| …)` writes both in one closure, so no render sees one written and not the other, as `change_with_drafts` does today.

`DesktopPrefs` flattens the shared `Prefs` (`#[serde(flatten)]`), so `prefs.json` keeps its names and its readers. The saver writes both.

### Dialogs

The shared state holds no dialog of the desktop, and no notion of "a platform's dialog".

- **One modal at a time is the desktop's rule.** A phone stacks screens and sheets instead. So the rule lives where the desktop's two kinds of dialog meet, in the desktop:
  - opening a desktop dialog closes the shared one (`ui.dialog = None`), as opening any dialog does today;
  - a shared dialog that opens closes the desktop's (`Cockpit::change`), so it does not come back; should both be open for a moment, as from a write that bypasses `Cockpit`, the window draws the shared one.
- **The keys.** The shared key handler (`handle_key`) treats "a dialog is open" as a gate. It takes that fact as part of the key's input (`KeyPress::covered`, set by the desktop while its own dialog shows), not from its state. Esc with a desktop dialog closes what the shared overlays close first (the comment field, a palette, a menu), then the desktop's dialog.
- **Should the shared state hold dialogs at all?** Not in the end. A dialog's *content* (`NewAgentForm`, `MachinesView`, `SettingsView`, the map) is a view model with rules, and stays shared. *That it is open, and over what*, is presentation. When the phone's screens exist, `ui.dialog` and `ui.popover` move to the desktop's window state with the rest of the layout (below), and the shared state keeps the forms, keyed by what they edit. The mechanism of this work (a desktop slot, the rule at the meeting point, the gate as input) is the end state's mechanism, applied to two dialogs first. Nothing here adds a reader of `ui.dialog`.

### Machine 0

The shared crate stops knowing that a machine 0 exists.

- `Machines` is one map, `BTreeMap<MachineId, MachineState>`, in the config's order. `get`, `get_mut`, `all` and `first` stay; `this` goes.
- The 27 `to: MachineId::THIS` on requests about an agent become `Outgoing::about(agent, …)`, which takes the agent's machine. The others name their machine.
- A default where no agent is selected (the load card, the new agent dialog, the accounts dialog) is the first machine. On the desktop that is machine 0, so nothing changes there.
- `MachineId::THIS` and `THIS_COMPUTER` ("Local") move to the desktop. A rule that meant "this computer" by machine 0 says "the first machine" (see "What building 1 to 6 found"). The shared `DaemonLabel` keeps two places, `Ssh` and `Here`, and the words for each: the desktop builds a `Here` label with its own words ("the background service on this machine"), the phone builds only `Ssh` ones.
- A phone's servers start at 1, as on the desktop, so an agent's id means the same in both (decided in the first proposal, open question 6).

### This computer's daemon

`LocalDaemon` in the desktop holds what `Machines` and `MachineState` held for machine 0 alone: the config's `[daemon]` (`configured`), `service_offered`, the "No daemon answers" screen, the Local section's choice and its error, and the restart of the background service.

- `ConnectionState::NoDaemon` leaves the shared enum. While the screen shows, machine 0's shared connection is `Disconnected` with no retry planned (`retry_at: None`), since nothing tries again until the user chooses.
- **A machine's line.** `machine_status::status(known)` stays shared. The desktop asks `local::status(&desktop, &state, machine)` first, which answers for machine 0 while its screen shows or its service restarts, and falls back to the shared one. `strip_lines` takes the status function as a parameter. The Machines dialog's rows do the same for their version cell.
- `config` (the file, `DaemonConfig`, `Environment`, `save_daemon`, `save_machines`) moves to the desktop. `MachineConfig`, a server's entry, stays shared, in a module of its own: the phone keeps servers too, with more fields (port, user, host key) when it does.

### Two updates

A server's update and the restart of this computer's background service share their life (an offer, a confirmation, a wait for idle agents, steps, a reconnect, a failure) and differ in everything they run. The first proposal kept them in one machine; a generic machine over an `UpdateKind` trait was the other candidate. Both are worse than two machines over shared pieces:

- One machine keeps the desktop's kind in the shared crate.
- A generic machine needs the shared functions to reach the update wherever it lives: in `MachineState` for a server, in the desktop's state for the service. Each function then takes its slot and its facts apart, or the trait reaches into the platform's state, which is B again, in the small.

So:

- `daemon_update` (shared) is the server's update only. `UpdatePlan` is `ServerPlan`; the service's steps, failures and job checks leave it.
- `service_restart` (desktop) is the background service's, in `LocalDaemon`: `Waiting`, `Running`, `Reconnecting`, `Failed`, with its own failures (`NotStopped`, `NotStarted`, `OtherBuildAnswers`, `HoldsJobs`), its job check and its count of connections.
- The rules both follow are written once, in shared pure functions over plain facts: whether an update is wanted for a gap (`update_offer::wanted`), whether a wait may start (`update_offer::idle`), the busy agents, the confirmation's list, the progress of a list of steps (`LineProgress::new`), the sidebar's update line from a phase. Each machine calls them. No rule exists twice.
- The update screens (`ui/daemon_update.rs`) draw either from shared view data (steps, output, failure texts), so one set of components draws both.

### `cockpit_link`

What `connection.rs` does for every machine, without the desktop's machine 0:

- the router, the servers' tasks (`run_remote`), the session loop (`serve`), `send`, `send_all`, `refuse_requests`;
- the notifier: the ledger (in `cockpit_app`, pure over `AppState`) and the notifications on screen, one per agent;
- the terminal feed (`terminal_feed.rs`), which the phone's terminal needs too.

The desktop keeps machine 0's task (`run`: reach, the screen, the choices), the update runners, which use the ssh program, the demo, and the config file.

```rust
pub trait Shell: Clone + 'static {
    /// Shows `alert` until `close` fires. A click sends its agent to `opened`.
    fn show_notification(&self, alert: Alert, close: oneshot::Receiver<()>, opened: mpsc::UnboundedSender<AgentId>);
    /// The user clicked a notification: the app comes to the front.
    fn bring_to_front(&self);
    /// `machine`'s update was applied to the state. The platform follows it in its own state,
    /// and starts what it runs itself: a server's waiting update, the service's restart.
    fn applied(&self, machine: MachineId, update: &Applied);
}
```

The shell sits at the IO edge, so no shared state function calls back into the platform. Messages the link does not know (a choice on the screen, an update to run, the config to save) never reach it: the desktop's router handles them and hands the link only `Send`, `Retry` and `Notifications`.

The link depends on Dioxus's `lib` (signals and the executor), not on `desktop`. A trait over the state's cell would make it framework-free, but both apps are Dioxus, and the trait would have one implementation.

### What stays shared for now, and where it goes

The window's layout stays in `UiState` until the phone's screens exist, as the maintainer chose. What I expect then:

| part | now | then |
| --- | --- | --- |
| `ui.dialog`, `ui.popover`, menu positions (`x`, `y`) | shared | the desktop's window state, with this work's mechanism |
| docks, file views, panes, tab order and pins (`docks`, `saved_files`, `file_tree`'s pane, `terminals`' places) | shared | the desktop's; the phone gets its own navigation |
| the keymap, `shortcuts`, `menu_keys`, `sidebar_keys`, `Command::Talk` | shared | the desktop's, with `prefs.keys` |
| `SettingsTab`, the Voice tab among them | shared | the desktop's: tabs are presentation |
| the tab menu's "Show in Explorer" and its label | shared | the desktop's tab menu |
| `prefs`' layout parts (`file_view`, `sidebar`, `files_pane`, `terminal`, `blocks`) | shared | the desktop's prefs, as `voice` and `updates` now |
| forms, finds, drafts, notes, unread, the selection | shared | shared |

Rules this work keeps so that move stays easy: no desktop-only value goes into `UiState`; no model function gains a read of the layout; the desktop's dialogs never enter `Dialog`.

## Steps, and where they stand

Each is one commit that keeps the workspace tests, clippy as CI runs it (with and without the desktop's default features), and `cargo check -p cockpit_app --target aarch64-linux-android` green.

| # | step | state |
| --- | --- | --- |
| 1 | CI: the Android check in the Linux job | done, `7c2a713` |
| 2 | `state/voice.rs` to the desktop (`voice_state.rs`), a pure move | done, `9d31030` |
| 3 | `DesktopState`, desktop preferences: `voice` leaves `Prefs`; `prefs_file.rs` writes both parts at the file's top level | done, `d294df7` |
| 4 | The app's update to the desktop, with `DesktopDialog`, the modal rule and the key gate (`KeyPress::covered`, `escape_under_cover`); `updates` leaves `Prefs` | done, `e32f4af` |
| 5 | Requests about an agent name its machine (`to: MachineId::of(agent)`, `Outgoing::action(agent, …)`) | done, `dcaa1bd` |
| — | merge of `main` (rebased, with the new terminal and window work) | done, `583035e` |
| 6 | `Machines` as one map; `AppState::new` has no machine; the desktop's `local` adds machine 0; fallbacks take the first machine | done, `15e36c2` |
| 10 | The notification ledger beside the state | done, `94cc27c` |
| 8 | `LocalDaemon` in the desktop: the screen, the Local section, `configured`, `service_offered`; machine 0's line | done, `4c7f3d90` |
| 7 | `config` to the desktop, `MachineConfig` shared (after 8: the screen's tests parse the config) | done, `758921ac` |
| 8b | `MachineId::THIS`, `THIS_COMPUTER` and the local `DaemonPlace`s to the desktop | done, `3a4e6c38` |
| 9 | The service restart out of `daemon_update`, into the desktop's `service_restart` | deferred by the maintainer |
| 11 | `cockpit_link` | done, `5d7cb6f4` (desktop), `385a7249` (phone) |
| 12 | The architecture's account of the whole | done, `4d9c48de` |

After them, the reviews: `982804b` (Ctrl+O opened "Open file" over the desktop's dialog: the one behaviour change the move had made, now gated as before, with a test), `6e76cff` (the one-dialog rule also after writes that bypass `Cockpit::change`), `0736fd0` (the Rust standard: imports, names, docs), `6ff779e` (the placement rule in the docs).

The architecture review's findings are all done (2026-12-16): no made-up machine `d511fc8f`, the selection rule `dd1fc580`, one follow-up after a change `71cd024a`, the chat's row model in `cockpit_app` `534ef7c7`, the phone's `open_url` `b36ecbab`, the shared samples `dd2089c3` and `f4d416fb`, what each app shows `4ee41517`, the MCP sign-in loop in `cockpit_link` `f5023203`.

The architecture review of `cockpit_app` and `cockpit_desktop` adds work this design did not list, for before the phone's screens: the chat's row model is in the desktop's components (`ui/work_runs.rs`, `ui/tool_rows.rs`, parts of `ui/transcript.rs`) and its copy in the shared crate already counts differently; `fix_selection` picks and reads an agent by itself, a desktop rule; what follows a write is written five times in `connection.rs`; `needed_requests` decides what to fetch from the desktop's layout; `cockpit_link`'s `Shell` lacks a transport per server, `open_url`, and the MCP sign-in loop; the demo's sample is wanted by the mobile testing plan but lives in the desktop.

Steps 1 to 6 and 10 changed no behaviour. Two things changed in their mechanism, with the same result: the desktop's dialog and a shared one replace each other at `Cockpit::change` and `Cockpit::change_desktop`, and the shared key handler takes the desktop's dialog as part of the key.

### What building 1 to 6 found

- `serde(flatten)` cannot read a map keyed by numbers (the per-agent files of `file_view`), so `PrefsFile` writes with `flatten` and reads each part from the whole text. A test pins the file's names.
- "A dialog shows" is read in four places of the desktop (the keys' mode, the chat's keys, dictation's field and its focus): each counts the desktop's own dialog too.
- Esc closes, in this order: the comment field, an overlay that closes alone, then everything with the dialog. `UiState::close_overlays` splits in `close_one_step` and `close_all`, so the desktop's dialog closes at the same step as a shared one.
- Three rules meant "this computer" by machine 0: the rows and the project heads do not name it, and its tag needs to differ from no one. With machine 0 gone from the shared state they say "the first machine", which on the desktop is machine 0. A rule by place ("not over SSH") would read better, but would name machine 0 when the config reaches it over SSH, which the app does not do today.
- `apply` and the desktop meet the upstream "terminal on another machine" work without change: a terminal's request carries no agent and goes to the terminal's machine (`Outgoing::machine`).

### What 8 needs that the table above did not show

- `ConnectionState::NoDaemon` holds the screen. It leaves, and machine 0's connection while the screen shows becomes `Disconnected { retry_at: None }` ("the app does not try again by itself"): `retry_at` becomes an `Option`, and the row's countdown shows only with one.
- The machine's line and the Machines dialog's row speak of the screen (`StatusAction::ChooseDaemon`, "No daemon yet.") and of the daemon in the app (`RowNote::StopsWithApp`, the place's words). The desktop answers for machine 0 first (`local::status`, `local::row`), and `strip_lines` takes the status function. `StatusAction` then needs a variant the desktop can add: an action of the platform's (`StatusAction::Platform(u8)`) is the shape I would avoid; a desktop enum around the shared one (`LineAction { Shared(StatusAction), ChooseDaemon }`) is the clean one, at the price of the sidebar's and the Machines dialog's code taking the desktop's type.
- `MachineChange::LocalDaemon(DaemonConfig)` is the desktop's: it becomes a variant of the desktop's `ToDaemon`, and `MachineChange` keeps the servers.
- `daemon_update::connected` closes `Dialog::NoDaemon` for machine 0: that close moves to the desktop's connection task, after `apply_update`.

### What building 8 found (measured again on `d56abd4`)

`origin/main` moved 19 commits past `a119a49` before this step. What they changed for it:

- **`MachineState.connections` became shared.** The Claude command per daemon (`claude_command.rs`, `machines.rs`) counts connections to send a command at the right one. The design moved the count to the service's restart; it stays in `MachineState`, and the restart (step 9) reads it there.
- **Machine sources set `Disconnected` themselves.** `Servers::apply_list` marks a machine its source lists as stopped `Disconnected { retry_at: now }`. With `retry_at` an `Option`, that is `Some(now)`, which keeps today's behaviour: the window's banner "The app retries on its own" shows for such a machine, and nothing retries it. `None` would say the truth and hide the banner, a change for the user: a decision for the maintainer (below).
- **Machine sources have their own setup and start** (`SourceInstall`, `StartSourceMachine`, `SourceReady`). None of them touches machine 0, so step 8 leaves them alone. They are `MachineChange`s of the shared crate's; `LocalDaemon` left it for `ToDaemon::SaveStart`.
- Counts: `connection.rs` is 3056 lines (1781 + 451 then), `demo.rs` 6825. `daemon_update.rs` is 1238 + 2037 lines, 101 tests.

How it is built:

- `LocalDaemon` (`desktop/local.rs`) in `DesktopState.local`: `configured`, `service_offered`, `screen: Option<NoDaemon>`, and the Local section's `start_error`. `no_daemon.rs` and the Local section (`local_start.rs`, out of `settings.rs`) moved to the desktop, with their tests.
- `ConnectionState::NoDaemon` left. `show` sets machine 0 to `Disconnected { retry_at: None }`; `local::reached` clears the screen as the app connects, and `local::connected` closes the question's dialog once the daemon answers (from `serve`, after `apply_update`).
- The window's banner "Not connected to the daemon. The app retries on its own" shows only with a retry planned (`machine_line::lost_connection`), so the screen's dialog beside servers shows no banner, as before.
- `Dialog::NoDaemon` became `DesktopDialog::NoDaemon`. The update cards inside it closed it with `state.ui.close_dialog()`, which no longer reaches it: they call `Cockpit::close_dialog`, which closes either.
- `StatusAction::ChooseDaemon` became the desktop's `LineAction { Shared(StatusAction), ChooseDaemon }`. `MachineStatus`, `StatusLine`, `StripLine` and `MachineRow` take the action as a type parameter (default `StatusAction`); `strip_lines` and `rows` take the status function; `machine_status::with_update` puts an update's line before what the desktop says. `machine_line.rs` answers for machine 0.
- `RowNote::StopsWithApp` became `RowNote::Fixed(&str)`, which the desktop sets for machine 0 in the app.
- `update_offer::protocol_gap` takes whether the app can update an older daemon there (`OlderDaemon`), which the desktop answers from the place (`local::older_daemon`); `SERVICE_OFFERED` left the shared crate.
- The start error goes with its section: the desktop clears it when the General tab leaves the screen (`follow_shared_dialog`, beside the one-dialog rule), and on a click on a tab, as `show_tab` did.

Found on `origin/main`, not changed: with Local alone, its update screens fill the window, and the confirmation before an update (busy agents, or agents the app cannot see) opens as a dialog the window does not draw, since the full-window screen has no dialog layer. "Update Local" then seems to do nothing. Shown by `--demo --demo-machines alone --demo-update local-confirm-unseen`.

## Open questions

None blocks the steps. These are worth a look once they are built:

1. **`Disconnected { retry_at: None }` for machine 0's screen.** It replaces `NoDaemon` in the shared enum. A phone never sets it. The alternative, a shared variant "waits for the user", names something only the desktop does.
2. **`cockpit_link` on Dioxus.** Kept, as said above. If the phone ever leaves Dioxus, the trait over the state's cell is the change to make then.
3. **A source machine listed as stopped** (new with machine sources): its connection is `Disconnected { retry_at: Some(now) }`, so the banner says the app retries, which it does not. Recommended: `retry_at: None`, which drops that banner and the row's countdown for such a machine; the source's own line already says "Stopped" with Start. Not done, since it changes what the user sees.
