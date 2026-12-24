//! The demo's agents that stop, close and come back.

use std::collections::BTreeMap;

use cockpit_app::machine::MachineId;
use cockpit_app::sample::{SampleAgent, relocation};
use cockpit_app::state::{AgentEntry, AppState};
use cockpit_client::RequestError;
use cockpit_protocol::{AgentId, AgentStatus, Request, ResponseBody};

use crate::demo_move;

/// What `machine`'s daemon answers. What it changes shows in `state`, as after its events. A session
/// whose agent `samples` holds comes back as a new agent.
pub fn answer(
    samples: &mut BTreeMap<AgentId, SampleAgent>,
    state: &mut AppState,
    machine: MachineId,
    request: &Request,
) -> Option<Result<ResponseBody, RequestError>> {
    match request {
        Request::AgentStop(params) => {
            let summary = &mut state.agents.get_mut(&params.agent)?.summary;
            summary.status = AgentStatus::Exited;
            summary.activity = None;
            summary.pending_count = 0;
            Some(Ok(ResponseBody::Done))
        }
        Request::AgentClose(_) => Some(Ok(ResponseBody::Done)),
        Request::SessionsResume(params) => {
            let (closed, sample) = samples
                .iter()
                .find(|(_, sample)| sample.summary.session.as_ref() == Some(&params.session))?;
            let (closed, mut summary) = (*closed, sample.summary.clone());
            summary.id = relocation::next_agent(state, machine);
            summary.status = AgentStatus::Idle;
            summary.activity = None;
            summary.pending_count = 0;
            let agent = summary.id;
            state.agents.insert(agent, AgentEntry::new(summary));
            demo_move::copy_sample(samples, state, closed, agent);
            Some(Ok(ResponseBody::AgentStarted { agent }))
        }
        _ => None,
    }
}
