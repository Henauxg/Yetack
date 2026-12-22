//! Claude Code's lines on its stdin and stdout: what each line it writes is, the daemon's control
//! requests with the ids their answers come back under, and a line as the raw log keeps it.

use claude_protocol::{
    ControlRequestId, ControlResponse, IncomingRequest, InputLine, OutputLine, ParseError,
};

use crate::harness::claude::control_request;
use crate::harness::{
    HarnessRequest, Message, Outgoing, Received, RequestId, Requested, UNHANDLED_REQUEST,
};

const CONTROL_ID_PREFIX: &str = "cockpit-";
const NOT_FOR_CLAUDE_CODE: &str = "Claude Code has no such option";

pub(crate) fn receive(line: &str, out: &mut Vec<Outgoing>) -> Received {
    let parsed: OutputLine = match line.parse() {
        Ok(parsed) => parsed,
        Err(error) => {
            if let ParseError::MalformedLine {
                request_id: Some(id),
                ..
            } = &error
            {
                out.push(refusal(id.clone()));
            }
            return Received::Unreadable {
                error: error.to_string(),
            };
        }
    };
    match parsed {
        // Claude Code also echoes the answers the daemon sends to its own requests: those carry
        // ids the daemon did not pick, and none at all for some.
        OutputLine::ControlResponse(response) => {
            let Some(id) = response
                .request_id()
                .map(|id| RequestId::new(id.as_str().to_owned()))
            else {
                return Received::Ignored;
            };
            let result = match response {
                ControlResponse::Success(success) => Ok(success.response),
                ControlResponse::Error(error) => Err(error.error),
                ControlResponse::Unknown(body) => Err(body.to_string()),
            };
            Received::Answer { id, result }
        }
        OutputLine::ControlRequest(request)
            if matches!(request.request, IncomingRequest::Other(_)) =>
        {
            let what = request.request_id.as_str().to_owned();
            out.push(refusal(request.request_id));
            Received::Refused { what }
        }
        line => Received::Message(Message::Claude(Box::new(line))),
    }
}

/// The daemon's side of Claude Code's control protocol: it numbers its requests to one process.
#[derive(Debug, Default)]
pub(crate) struct Wire {
    requests: u64,
}

impl Wire {
    pub(crate) fn request(
        &mut self,
        request: HarnessRequest,
        out: &mut Vec<Outgoing>,
    ) -> Requested {
        let Some(request) = control_request(request) else {
            return Requested::Answered(Err(NOT_FOR_CLAUDE_CODE.to_owned()));
        };
        self.requests = self.requests.saturating_add(1);
        let id = format!("{CONTROL_ID_PREFIX}{}", self.requests);
        let line = InputLine::control_request(ControlRequestId::new(id.clone()), request);
        out.push(outgoing(&line));
        Requested::Waits(RequestId::new(id))
    }
}

pub(crate) fn outgoing(line: &InputLine) -> Outgoing {
    let text = |line: &InputLine| line.to_line().map_err(|error| error.to_string());
    Outgoing {
        text: text(line),
        redacted: line.redacted().as_ref().map(text),
    }
}

/// Answers a control request the daemon cannot handle, so Claude Code does not wait forever.
fn refusal(id: ControlRequestId) -> Outgoing {
    outgoing(&InputLine::control_error(id, UNHANDLED_REQUEST.to_owned()))
}
