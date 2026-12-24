use std::collections::VecDeque;

const MAX_KEPT: usize = 16;

/// The things told last, by the ids the agent gives them: a late piece can still change one. The
/// one told of the longest ago goes first.
#[derive(Debug)]
pub(super) struct Recent<Id, T>(VecDeque<(Id, T)>);

impl<Id, T> Default for Recent<Id, T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<Id: PartialEq, T: Default> Recent<Id, T> {
    /// Changes the one of this id, or a new one.
    pub(super) fn change(&mut self, id: Id, change: impl FnOnce(&mut T)) {
        let index = self.0.iter().position(|(known, _)| *known == id);
        let known = index.and_then(|index| self.0.remove(index));
        let mut value = known.map(|(_, value)| value).unwrap_or_default();
        change(&mut value);
        if self.0.len() >= MAX_KEPT {
            self.0.pop_front();
        }
        self.0.push_back((id, value));
    }
}
