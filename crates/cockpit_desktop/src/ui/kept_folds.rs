//! What a click decided for each fold of the chat, by agent and fold. A row the chat draws again
//! keeps it: a row moves into a run of work when the next work row comes, and Dioxus mounts it
//! afresh there. Before a click, a group that an older page makes of an opened row is open too.

use std::collections::BTreeMap;

use cockpit_app::state::work_runs::{NamedFolds, OpenedGroups};
use cockpit_protocol::AgentId;
use dioxus::prelude::*;

use crate::ui::find_folds::FoldKey;

/// What decides the folds, which the app provides to the chat and to the agent map: a call opened in
/// one shows open in the other.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct KeptFolds {
    /// The decisions of the clicks.
    decided: Signal<BTreeMap<(AgentId, FoldKey), bool>>,
    /// Whether each group opens because of the row it was made of: see [`OpenedGroups`].
    opened_groups: CopyValue<OpenedGroups<(AgentId, FoldKey)>>,
}

impl KeptFolds {
    /// Opens `fold`, as a click on it would.
    pub(super) fn open(mut self, agent: AgentId, fold: FoldKey) {
        self.decided.write().insert((agent, fold), true);
    }

    /// Forgets whether `groups` open, since the chat draws the row that names them on its own.
    pub(super) fn forget_groups(mut self, agent: AgentId, groups: &[FoldKey]) {
        let mut opened = self.opened_groups.write();
        opened.forget(groups.iter().map(|group| (agent, *group)));
    }
}

/// Provides the kept folds to the components under the caller: the chat's rows, the agent map,
/// and the links that take the chat to a row, which open the fold that holds it.
pub(super) fn use_kept_folds() {
    let decided = use_signal(BTreeMap::new);
    use_context_provider(|| KeptFolds {
        decided,
        opened_groups: CopyValue::new(OpenedGroups::default()),
    });
}

/// A fold's decision: open or closed after a click, `None` before one.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct KeptFold {
    folds: Option<KeptFolds>,
    /// The decision of a click since the fold was drawn. Without a provider, the fold's only one.
    clicked: Signal<Option<bool>>,
    key: (AgentId, FoldKey),
    decided: Option<bool>,
}

impl KeptFold {
    pub(super) fn decided(self) -> Option<bool> {
        self.decided
    }

    /// Whether this fold of a group shows its rows until a click decides, because of the row it was
    /// made of: see [`OpenedGroups`]. `extended`: see `work_runs::is_extended`.
    pub(super) fn opens_by_row(self, extended: bool) -> bool {
        let (agent, fold) = self.key;
        let (Some(mut folds), FoldKey::Explored(name) | FoldKey::Run(name)) = (self.folds, fold)
        else {
            return false;
        };
        let named = NamedFolds {
            reads: (agent, FoldKey::Explored(name)),
            row: (agent, FoldKey::Item(name)),
        };
        let decided = folds.decided.peek();
        let mut groups = folds.opened_groups.write();
        groups.opens(self.key, extended, named, |fold| {
            decided.get(&fold).copied()
        })
    }

    /// Whether a click decided since the fold was drawn: only then does its body animate as it
    /// opens. A fold drawn again shows the decision it keeps at once.
    pub(super) fn clicked(self) -> bool {
        self.clicked.read().is_some()
    }

    /// `base`, with `instant` when the fold shows the decision it keeps, which turns the body's
    /// opening animation off.
    pub(super) fn body_class(self, base: &str) -> String {
        if self.clicked() {
            base.to_owned()
        } else {
            format!("{base} instant")
        }
    }

    pub(super) fn set(self, open: bool) {
        if let Some(mut folds) = self.folds {
            folds.decided.write().insert(self.key, open);
        }
        let mut clicked = self.clicked;
        clicked.set(Some(open));
    }
}

/// `fold`'s decision in `agent`'s chat. A memo, so that a click on another fold does not draw
/// this row again.
pub(super) fn use_kept_fold(agent: AgentId, fold: FoldKey) -> KeptFold {
    let folds = try_use_context::<KeptFolds>();
    let clicked = use_signal(|| None::<bool>);
    let key = (agent, fold);
    let decided = use_memo(use_reactive((&key,), move |(key,)| match folds {
        Some(folds) => folds.decided.read().get(&key).copied(),
        None => clicked(),
    }))();
    KeptFold {
        folds,
        clicked,
        key,
        decided,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use cockpit_protocol::ItemId;
    use dioxus::dioxus_core::NoOpMutations;

    use super::*;

    thread_local! {
        static SHOWN: RefCell<Option<Signal<bool>>> = const { RefCell::new(None) };
        static FOLD: RefCell<Option<KeptFold>> = const { RefCell::new(None) };
        static DRAWN: Cell<Option<(Option<bool>, bool)>> = const { Cell::new(None) };
    }

    /// The app's kept folds, and a fold the test draws and takes away.
    #[component]
    fn Folds() -> Element {
        use_kept_folds();
        let shown = use_signal(|| true);
        SHOWN.with(|slot| slot.replace(Some(shown)));
        rsx! {
            if shown() {
                Fold {}
            }
        }
    }

    #[component]
    fn Fold() -> Element {
        let fold = use_kept_fold(AgentId::new(1), FoldKey::Item(ItemId::new(7)));
        FOLD.with(|slot| slot.replace(Some(fold)));
        DRAWN.with(|drawn| drawn.set(Some((fold.decided(), fold.clicked()))));
        rsx! {}
    }

    /// A row that moves into a run of work is drawn again: its fold stays open, and shows open at
    /// once instead of unfolding again.
    #[test]
    fn a_fold_drawn_again_keeps_its_decision_without_its_click() {
        let mut dom = VirtualDom::new(Folds);
        dom.rebuild_in_place();
        let mut shown = SHOWN
            .with(|slot| *slot.borrow())
            .expect("the root provides its switch");
        let fold = FOLD.with(|slot| *slot.borrow()).expect("the fold is drawn");
        let drawn = || DRAWN.with(Cell::get);

        dom.in_runtime(|| fold.set(true));
        dom.render_immediate(&mut NoOpMutations);
        let clicked = drawn();
        dom.in_runtime(|| shown.set(false));
        dom.render_immediate(&mut NoOpMutations);
        dom.in_runtime(|| shown.set(true));
        dom.render_immediate(&mut NoOpMutations);

        assert_eq!(clicked, Some((Some(true), true)));
        assert_eq!(drawn(), Some((Some(true), false)));
    }
}
