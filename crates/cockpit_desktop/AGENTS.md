# cockpit_desktop

The desktop app: components in `src/ui/`, and the style sheet in `src/style/`, one file per area of the window, which `src/style.rs` joins in order. The shared state and logic are in the `cockpit_app` crate, which the mobile app (`cockpit_mobile`) shares. It knows of no desktop feature: what only the desktop has (this computer's daemon, the app's own update, dictation, the config file) goes in this crate, in the desktop's own state (`src/desktop_state.rs`) beside the shared state. Logic any app's screens use, with no Dioxus, goes in `cockpit_app`.
These rules add to the root [AGENTS.md](../../AGENTS.md).

## Interaction and motion

Nothing on screen jumps.
Every control answers the pointer and the keys, and every change of size, place or presence animates.
Check each new or changed element against these rules before you call the work done.

### Feedback

- Hover changes a control's color, background or border, over the style sheet's hover duration.
- Press scales a control to the style sheet's press scale (a button, a chip) or darkens it to the pressed color (a row).
- Keyboard focus shows a ring in the style sheet's focus color. A row in a scrolling list draws it inside (`outline-offset: -2px`), since the list would cut a ring drawn outside.
- A list the keys move through has one highlight, which the pointer moves too: no CSS hover of its own there (see "One highlight in a list" in docs/architecture.md).

### Size, place and presence

- What appears or grows takes the entry duration with the ease-out curve. What leaves or shrinks takes the exit duration with the ease-in curve.
- What an element pushes aside moves with it, with the same duration and easing, so both arrive together.
  For example, the MCP card widens from 272 to 380 px for a server's detail, and in the same 140 ms the chat's right padding, the composer and the jump button move left by as much.
- Put the transition on the property that changes (`width`, `padding-right`, `right`), in both states: the state an element enters sets the timing of the way in.
- Dioxus removes an element at once. An element that closes goes through `ui/presence.rs` (`Presence` or `use_presence`), which keeps it on screen, inert and marked by a class as leaving, for its exit animation.
- A switch to another agent draws that agent's layout at once. The root has a class of its own in the frame that shows the other agent, and that class's rule turns the layout transitions off: a new layout transition adds its element to that rule.
  An element of one agent that opens with an animation, such as the chat's find, uses `use_agent_presence` (`ui/presence.rs`) instead: a class of its own turns the animation off while the element stays open. The root's class lasts one frame, and an animation starts as it goes.

### Tokens

- Write no duration or easing in a rule: take a token from `src/style/motion.css`, or add one there.
- The reduced-motion block sets the tokens to 0, so a rule that uses them follows it. A looping animation needs its own line in that block, as the spinner's duration and the skeleton's `animation: none` have.
- Animate `transform` and `opacity` where they can do the job. A layout property (`width`, `padding`) lays out the chat again on every frame of its animation.

### Checking it on screen

A 140 ms animation is over before a screenshot is taken.
To see one, build with the entry and exit durations of `src/style/motion.css` set to 1500ms, capture a frame halfway, then put the values back before you commit.
An exit still lasts the 120 ms that `ui/presence.rs` sets, whatever the tokens say.

## Text the app does not write

A name from outside the app can be any length: an agent's title, a device, a machine, an account, a branch, a path, a model, a tool.

- It never sets the width of its control: the control has a width or a maximum, and the flex child that holds the text gets `min-width: 0`.
- It is cut on one line with "…" (`overflow: hidden; text-overflow: ellipsis; white-space: nowrap` on a block element, never on an `inline-flex` one), or it wraps with `overflow-wrap: anywhere`.
- When it is cut, the element's `title` gives it whole.
- Check it in the demo with a long name that has no space.
