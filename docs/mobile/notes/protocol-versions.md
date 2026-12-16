# Protocol versions: a new app talks to an older daemon

Status: direction agreed (see Decided), nothing is built.

## Why

Today an app and a daemon speak only the same `PROTOCOL_VERSION`, now 14: the daemon refuses any other (`cockpit_daemon/src/server/connection.rs`, `hello`).
The desktop app lives with it because it updates daemons itself.
A phone app updates on its own schedule and, in v1, cannot update a daemon, so a strict match would refuse it after every release on one side or the other.

Of the 13 bumps so far, two removed about 30 lines of the protocol's source each and the others 1 to 4 (one of which is the version itself).
So most look like additions, but this counts lines: nobody has checked each bump's messages.
An addition is readable by a new app only if a new field has a default: a new *required* field also stops a new app from reading an older daemon.

## What we want

- A new app works with an older daemon, down to a minimum it chooses.
- An old app does not have to work with a newer daemon: it updates. The daemon refuses an app older than a minimum it chooses.
- No list of capabilities: the daemon's protocol version already says what it can do (below).

## Proposal

### 1. Two numbers

- `PROTOCOL_VERSION` keeps its meaning: it changes whenever a message changes, as today.
- `MIN_DAEMON_PROTOCOL`, in the app: the oldest daemon it speaks. `MIN_APP_PROTOCOL`, in the daemon: the oldest app it accepts.
- A change that only adds bumps `PROTOCOL_VERSION` alone. A change that breaks raises the minimums too.

"Only adds" means: a new optional field with a default, a new request, a new event or enum variant that the older side never sees.
Renaming or removing a field or a variant, or changing a field's meaning, breaks.

### 2. The handshake

- `Hello` gains `min_protocol: Option<u16>` (absent from an older app). `protocol_version` stays the app's own.
- The daemon answers:
  - app's version below `MIN_APP_PROTOCOL`: `Refused`, as today, so the app says "update the app".
  - app's version ≥ the daemon's, and `min_protocol` ≤ the daemon's: `Welcome` with the daemon's `protocol_version`. The app now speaks that version.
  - app older than the daemon but ≥ `MIN_APP_PROTOCOL`: see the choice below.
- A daemon built before this change (14 and older) refuses any other version, and its `Refused` reason already says "the daemon speaks protocol N" (`ConnectError::daemon_protocol` reads it).
  If N ≥ `MIN_DAEMON_PROTOCOL`, the app connects again with `Hello { protocol_version: N }`. This costs one extra connection; the app remembers N per machine and tries it first next time.
  So the new app works with daemons already installed, with no change on the server.

### 3. The app adapts to the daemon's version

- Each machine's state keeps the version from `Welcome`.
- The app sends a request, or shows a control, that came in version V only when the daemon's version ≥ V: one function, `fn supports(daemon: u16, feature: Feature) -> bool`, with each feature's version written once.
- A daemon ignores a field it does not know (no `deny_unknown_fields`), so the app must not count on a new field of an existing request below its version.
- The desktop's update offer changes: an older daemon within range works and is offered an update; only one below the minimum is refused (`GapKind::OlderProtocol` today).

### 4. Older app, newer daemon: a choice

- **Strict (recommended for now):** `MIN_APP_PROTOCOL` = `PROTOCOL_VERSION`: the daemon refuses any older app. Simple, and no catch-all in the enums. The phone app must then update with each daemon update. Desktop, phone and daemon come out of one release, so that is one update per release.
- **Tolerant (later, if the strict rule annoys):** the daemon accepts older apps down to its minimum. The app's enums then need an `Unknown` catch-all (`#[serde(other)]`), so it skips events and variants it does not know. That is the only case where the catch-all is needed.

### 5. Why no capabilities

The version alone tells the app what an older daemon can do, so capabilities would repeat it.
They would only help for a feature that depends on the daemon's machine or settings rather than its version, such as the load average missing on Windows. The protocol already sends those as optional fields.

### 6. Tests

- `cockpit_protocol/tests/` keeps hand-written fixtures of the oldest supported daemon's messages (`Welcome`, a snapshot, a few events and responses), and a test that the current app decodes them.
- When `MIN_DAEMON_PROTOCOL` rises, the fixtures move up with it.
- The e2e tests check the three handshake answers, and the reconnect with N after an old daemon's refusal.

## When

The range only pays off once there is a phone app or the desktop wants to stop forcing updates.
While the protocol changes daily, the minimums can simply equal the current version: the code and the handshake are in place, and the range opens on the first release that ships the phone app.

## Decided

- Strict for older apps, for now (section 4).
- The range opens with the first release that ships the phone app.
- No capabilities.

## Open questions

- How far back `MIN_DAEMON_PROTOCOL` goes at first: 14 would cover every daemon installed today.
