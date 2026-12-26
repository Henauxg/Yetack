//! The sample agent whose program speaks the Agent Client Protocol: opencode, with options as such
//! a program lists them. The models are made up.

use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use cockpit_protocol::{
    AcpProgram, AgentDetails, AgentOption, AgentOptionCategory, AgentOptionChoice, AgentOptionId,
    AgentOptionValue, AgentStatus, AgentSummary, AllowOnce, AlwaysChoice, AlwaysChoiceId,
    AnswerState, Approval, ChangedFile, ClaudeCommandLine, ContextUsage, CostUsd, CredentialSource,
    FolderVariable, HarnessKind, HarnessVersion, ItemBody, ItemId, ModelServerId, ModelServerLogin,
    PendingId, PermissionMode, Profile, ProfileId, ToolCall, ToolCallStatus, ToolKind,
    TranscriptItem,
};

use super::{SampleAgent, SummaryParts, call, date_messages, in_folder, item, summary, text, user};
use crate::state::product::Product;

/// The agent that runs in opencode and waits for an approval.
pub const ACP_AGENT: u32 = 12;
const RATES_FOLDER: &str = "/home/dev/projects/exchange-rates";
const RATES_FILE: &str = "src/rates.ts";
const TEST: &str = "bun test rates";

/// The profile the agent runs with.
pub fn acp_profile(id: ProfileId) -> Profile {
    let setup = Product::Opencode.acp_setup();
    let program = setup.and_then(|setup| {
        let command = ClaudeCommandLine::parse(setup.command).ok().flatten()?;
        let variables = setup.folder_variables.iter();
        Some(AcpProgram {
            command,
            folder_variables: variables
                .filter_map(|name| FolderVariable::try_from((*name).to_owned()).ok())
                .collect(),
        })
    });
    Profile {
        id,
        name: "Local models".to_owned(),
        folder: PathBuf::from("/home/dev/.yetack-local-models"),
        credentials: CredentialSource::SignIn,
        harness: HarnessKind::Acp,
        program,
        model_server: Some(ModelServerId::new(super::model_servers::CODER_LARGE)),
        model_server_login: ModelServerLogin::Placeholder,
    }
}

pub fn acp_agents(now: SystemTime) -> Vec<SampleAgent> {
    let mut agent = acp_agent(now);
    date_messages(&mut agent.items, now);
    vec![agent]
}

fn acp_agent(now: SystemTime) -> SampleAgent {
    let summary = AgentSummary {
        harness: HarnessKind::Acp,
        harness_version: Some(HarnessVersion::new("2.6.0".to_owned())),
        model: Some("local/coder-large".to_owned()),
        mode: PermissionMode::Default,
        cache_expires_at: None,
        cost: CostUsd::new(0.0),
        ..summary(
            SummaryParts {
                id: ACP_AGENT,
                title: "Cache the exchange rates",
                folder: RATES_FOLDER,
                status: AgentStatus::NeedsYou,
                activity: Some("Waits for approval: bun test rates"),
                pending: 1,
                since: Duration::from_secs(95),
            },
            now,
        )
    };
    let path = in_folder(RATES_FOLDER, RATES_FILE);
    let read = ToolCall {
        kind: Some(ToolKind::FileRead { path: path.clone() }),
        input: serde_json::json!({ "filePath": path }),
        ..call(
            "Read",
            RATES_FILE,
            ToolCallStatus::Done,
            Some(
                "export async function rate(from: string, to: string) {\n  const answer = await fetch(`/rates/${from}/${to}`);\n  return (await answer.json()).rate;\n}\n",
            ),
        )
    };
    let run = ToolCall {
        kind: Some(ToolKind::Command),
        input: serde_json::json!({ "command": TEST }),
        ..call("Shell", TEST, ToolCallStatus::Running, None)
    };
    let bodies = [
        user("Every page asks for the same rates again. Keep each one for an hour."),
        text("I look at how the rates are fetched."),
        ItemBody::ToolCall(read),
        super::file_edit(
            RATES_FOLDER,
            RATES_FILE,
            "export async function rate(from: string, to: string) {\n",
            "const HOUR = 60 * 60 * 1000;\nconst kept = new Map<string, { rate: number; until: number }>();\n\nexport async function rate(from: string, to: string) {\n",
        ),
        text("The rates now stay for an hour. I run their tests."),
        ItemBody::ToolCall(run),
    ];
    let mut items: Vec<TranscriptItem> = (1..)
        .zip(bodies)
        .map(|(id, body)| item(id, None, body))
        .collect();
    let test = items.last().map(|call| call.id);
    items.push(item(7, None, approval(test)));
    SampleAgent {
        summary,
        items,
        details: AgentDetails {
            changed_files: vec![ChangedFile {
                path: in_folder(RATES_FOLDER, RATES_FILE),
                lines_added: 3,
                lines_removed: 0,
            }],
            context: Some(ContextUsage {
                tokens: 21_000,
                max_tokens: 128_000,
                percent: 16,
                categories: Vec::new(),
            }),
            options: options(),
            ..AgentDetails::default()
        },
    }
}

fn approval(tool_call: Option<ItemId>) -> ItemBody {
    ItemBody::Approval(Approval {
        pending: PendingId::new("demo-acp-approval".to_owned()),
        tool: "Shell".to_owned(),
        summary: TEST.to_owned(),
        input: serde_json::json!({ "command": TEST }),
        edit: None,
        reason: None,
        answer: AnswerState::Waiting,
        tool_call,
        always: vec![AlwaysChoice {
            id: AlwaysChoiceId::new("always".to_owned()),
            name: "Always allow".to_owned(),
        }],
        allow_once: AllowOnce::Offered,
    })
}

/// The options of the agent, in the order its program lists them.
fn options() -> Vec<AgentOption> {
    let choice = |value: &str, name: &str, group: Option<&str>| AgentOptionChoice {
        value: value.to_owned(),
        name: name.to_owned(),
        description: None,
        group: group.map(str::to_owned),
    };
    let mode = |value: &str, name: &str, description: &str| AgentOptionChoice {
        description: Some(description.to_owned()),
        ..choice(value, name, None)
    };
    let option = |id: &str, name: &str, category, current: &str, choices| AgentOption {
        id: AgentOptionId::new(id.to_owned()),
        name: name.to_owned(),
        description: None,
        category,
        current: AgentOptionValue::Choice(current.to_owned()),
        choices,
    };
    let (local, team) = (Some("This computer"), Some("Team server"));
    vec![
        option(
            "mode",
            "Mode",
            AgentOptionCategory::Mode,
            "build",
            vec![
                mode("build", "Build", "Changes files and runs commands"),
                mode("plan", "Plan", "Reads the project and proposes"),
            ],
        ),
        option(
            "model",
            "Model",
            AgentOptionCategory::Model,
            "local/coder-large",
            vec![
                choice("local/coder-large", "Coder Large", local),
                choice("local/coder-small", "Coder Small", local),
                choice("team/reasoner", "Reasoner", team),
            ],
        ),
        option(
            "effort",
            "Effort",
            AgentOptionCategory::ThoughtLevel,
            "high",
            vec![choice("low", "Low", None), choice("high", "High", None)],
        ),
    ]
}
