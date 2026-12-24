use tokio::time::Instant;

use crate::harness::{
    HarnessKind, HarnessRequest, Line, Outgoing, Received, Requested, acp, claude, codex,
};

/// The daemon's side of the protocol one process speaks, for as long as the process runs. Each
/// method adds the lines to write to `out`, in order.
#[derive(Debug)]
pub(crate) enum Wire {
    Claude(claude::wire::Wire),
    Codex(Box<codex::wire::Wire>),
    Acp(Box<acp::Wire>),
}

impl Wire {
    pub(crate) fn kind(&self) -> HarnessKind {
        match self {
            Self::Claude(_) => HarnessKind::Claude,
            Self::Codex(_) => HarnessKind::Codex,
            Self::Acp(_) => HarnessKind::Acp,
        }
    }

    /// What a line the process wrote is.
    pub(crate) fn receive(&mut self, line: &str, out: &mut Vec<Outgoing>) -> Received {
        match self {
            Self::Claude(_) => claude::wire::receive(line, out),
            Self::Codex(wire) => wire.receive(line, out),
            Self::Acp(wire) => wire.receive(line, out),
        }
    }

    /// The process wrote a line too long to read, which begins with `start`.
    pub(crate) fn skipped(&mut self, start: &str, out: &mut Vec<Outgoing>) -> Received {
        match self {
            Self::Codex(wire) => wire.skipped(start, out),
            Self::Claude(_) | Self::Acp(_) => Received::Ignored,
        }
    }

    /// When the wire goes on without an answer it waits for, with [`Self::expire`].
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Codex(wire) => wire.deadline(),
            Self::Claude(_) | Self::Acp(_) => None,
        }
    }

    pub(crate) fn expire(&mut self, out: &mut Vec<Outgoing>) -> Received {
        match self {
            Self::Codex(wire) => wire.expire(out),
            Self::Claude(_) | Self::Acp(_) => Received::Ignored,
        }
    }

    pub(crate) fn request(
        &mut self,
        request: HarnessRequest,
        out: &mut Vec<Outgoing>,
    ) -> Requested {
        match self {
            Self::Claude(wire) => wire.request(request, out),
            Self::Codex(wire) => wire.request(request, out),
            Self::Acp(wire) => wire.request(request, out),
        }
    }

    /// Writes a line, or keeps it until the process can take it.
    pub(crate) fn write(&mut self, line: Line, out: &mut Vec<Outgoing>) {
        match (self, line) {
            (Self::Claude(_), Line::Claude(line)) => out.push(claude::wire::outgoing(&line)),
            (Self::Codex(wire), Line::Codex(line)) => wire.write(line, out),
            (Self::Acp(wire), Line::Acp(line)) => wire.write(line, out),
            (Self::Claude(_) | Self::Codex(_) | Self::Acp(_), _) => {
                tracing::warn!("dropped a line for another harness");
            }
        }
    }
}
