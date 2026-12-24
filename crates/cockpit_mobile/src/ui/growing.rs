//! Draws a long list a part at a time: a phone takes a second to draw thousands of rows, and the
//! screen would stand still meanwhile.

use std::time::Duration;

use dioxus::prelude::*;

/// The pause between two parts, in which the page draws and takes taps.
const PAUSE: Duration = Duration::from_millis(16);

/// How many of `total` items to draw now: `first` at once, then `step` more after each pause. A list
/// that got shorter grows again from its end.
pub fn use_growing(total: usize, first: usize, step: usize) -> usize {
    let mut drawn = use_hook(|| CopyValue::new(first));
    let mut waiting = use_hook(|| CopyValue::new(false));
    let mut ticks = use_signal(|| 0_u32);
    // Read on every render, so that the end of a pause renders the component again.
    ticks();
    let now = drawn().min(total.max(first));
    drawn.set(now);
    if now < total && !waiting() {
        waiting.set(true);
        spawn(async move {
            tokio::time::sleep(PAUSE).await;
            waiting.set(false);
            let grown = drawn().saturating_add(step);
            drawn.set(grown);
            ticks += 1;
        });
    }
    now.min(total)
}

#[cfg(test)]
pub mod testing {
    use dioxus::dioxus_core::ComponentFunction;
    use dioxus::prelude::*;

    /// How many changes of the page the first drawing of a component makes.
    pub fn first_edits<P: Clone + 'static, M: 'static>(
        component: impl ComponentFunction<P, M>,
        props: P,
    ) -> usize {
        let mut dom = VirtualDom::new_with_props(component, props);
        dom.rebuild_to_vec().edits.len()
    }
}
