//! Claude Code's lines on its stdin and stdout: what each line it writes is, the daemon's control
//! requests with their let Some(id) = response.request_id().map(|id| RequestId::new(id.as_str().to_owned())) elses, and a line as the raw log keeps it.

use claude_protocol::{
    ControlRequestId, ControlResponse, IncomingRequest, InputLine, OutputLine, ParseError,
};

use crate::harness::claude::control_request;
use crate::harness::{HarnessRequest, Line, Message, Received, RequestId, RequestLine};

const CONTROL_ID_PREFIX: &str = "cockpit-";
/// What a control request the daemon cannot handle gets as an answer.
const UNHANDLED_REQUEST: &str = "Yetack does not handle this request";

pub(crate) fn read_line(line: &str) -> Received {
    let parsed: OutputLine = match line.parse() {
        Ok(parsed) => parsed,
        Err(error) => {
            let refusal = match &error {
                ParseError::MalformedLine {
                    request_id: Some(id),
                    ..
                } => Some(refusal(id.clone())),
                _ => None,
            };
            return Received::Unreadable {
                error: error.to_string(),
                refusal,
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
            Received::Unhandled {
                refusal: refusal(request.request_id),
            }
        }
        line => Received::Message(Message::Claude(Box::new(line))),
    }
}

/// The daemon's request number `number`, with the id its answer comes back under.
pub(crate) fn request_line(number: u64, request: HarnessRequest) -> RequestLine {
    let id = format!("{CONTROL_ID_PREFIX}{number}");
    let line =
        InputLine::control_request(ControlRequestId::new(id.clone()), control_request(request));
    RequestLine {
        id: RequestId::new(id),
        line: Line::Claude(line),
    }
}

pub(crate) fn encode(line: &InputLine) -> Result<String, String> {
    line.to_line().map_err(|error| error.to_string())
}

/// The line as the raw log keeps it, `None` when it keeps the line itself.
pub(crate) fn redacted(line: &InputLine) -> Option<Result<String, String>> {
    line.redacted()
        .map(|redacted| redacted.to_line().map_err(|error| error.to_string()))
}

/// Answers a control request the daemon cannot handle, so Claude Code does not wait forever.
fn refusal(id: ControlRequestId) -> RequestLine {
    let request = RequestId::new(id.as_str().to_owned());
    let line = InputLine::control_error(id, UNHANDLED_REQUEST.to_owned());
    RequestLine {
        id: request,
        line: Line::Claude(line),
    }
}
