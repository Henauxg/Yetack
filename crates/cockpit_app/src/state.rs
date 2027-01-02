//! The app's state, and the pure functions that change it: daemon events, responses, clicks and
//! keys. None of them needs a window, so they are tested on their own.

pub mod actions;
pub mod agent_activity;
pub mod agent_badge;
pub mod agent_map;
pub mod agent_map_rows;
pub mod agent_options;
pub mod agent_schedules;
mod app_state;
mod apply;
pub mod background_tasks;
pub mod blocks_view;
pub mod call_stage;
pub mod cards;
pub mod chat_images;
pub mod chat_reveal;
pub mod chat_rows;
pub mod claude_code_version;
pub mod claude_command;
pub mod claude_defaults;
pub mod code_sign_in;
pub mod codex_mcp_login;
pub mod composer;
pub mod daemon_probe;
pub mod daemon_start;
pub mod daemon_update;
mod details_updates;
pub mod dictated_text;
pub mod disconnect;
pub mod docks;
mod drafts;
mod export;
pub mod field_palette;
pub mod file_content;
pub mod file_edits;
pub mod file_list;
pub mod file_lookup;
pub mod file_names;
pub mod file_quotes;
pub mod file_reread;
pub mod file_tree;
pub mod find;
#[cfg(any(test, feature = "test-support"))]
pub mod fixtures;
pub mod folder_field;
pub mod git;
pub mod grouping;
pub mod harnesses;
pub mod list_search;
pub mod machine_load;
pub mod machine_picker;
pub mod machine_sources;
pub mod machine_status;
pub mod machine_terminals;
pub mod machines;
pub mod mcp_auth_check;
pub mod mcp_reconnect;
pub mod mcp_servers;
pub mod mcp_sign_in;
pub mod mcp_sign_in_box;
pub mod mcp_sign_in_page;
pub mod menu_keys;
pub mod message_origin;
pub mod model_menu;
pub mod model_servers;
pub mod move_page;
pub mod move_progress;
pub mod new_agent_form;
pub mod note_ages;
pub mod notes;
pub mod notification_ledger;
pub mod notification_levels;
pub mod open_file;
pub mod page_copy;
pub mod pages;
pub mod past_sessions;
pub mod product;
pub mod profile_cards;
pub mod profile_copy;
pub mod profile_usage;
pub mod profiles;
pub mod project_cards;
pub mod project_menu;
pub mod projects;
pub mod prompt_box;
pub mod quotes;
pub mod reload;
pub mod relocate;
pub mod reopen_files;
mod requests;
pub mod resume;
pub mod saved_drafts;
pub mod saved_files;
pub mod send_later;
pub mod sending;
pub mod sent_messages;
pub mod server_setup;
pub mod settings;
mod shortcuts;
pub mod sidebar_keys;
pub mod sign_in_card;
pub mod source_stop;
pub mod speech_hints;
pub mod stop_session;
pub mod subagent_menu;
pub mod tab_groups;
pub mod tab_menu;
pub mod task_list;
pub mod task_runs;
pub mod tasks;
pub mod terminal_folder;
pub mod terminal_menu;
pub mod terminal_tab_menu;
pub mod terminals;
pub mod title_emoji;
pub mod to_handle;
pub mod tool_shape;
mod transcript;
pub mod transfer;
pub mod turn_end;
mod ui_state;
pub mod unread;
pub mod update_offer;
pub mod update_plan;
pub mod usage_words;
mod utf16_offset;
pub mod waiting_messages;
pub mod work_runs;

pub use app_state::{
    AgentEntry, AppState, BlockingCall, CARD_EXIT, ConnectionState, FileFreshness, FileRead,
    FileUpdate, IgnoredSearchRun, LastError, Loadable, MachineState, MessageHold, NotFound, Reread,
    SentAnswer, StatusChip, StatusChips, TurnStart,
};
pub use apply::{
    Alert, AlertKind, apply_update, error_chain, next_finish_due, release_finishes, stop_for_user,
};
pub use drafts::{Draft, Drafts, QuestionDraft};
pub use requests::{
    Outgoing, Purpose, apply_response, follow_up, keep_first_answers, needed_requests,
};
pub use shortcuts::{
    ANSWER_KEYS, KeyPress, PAGE_RELOAD_KEY, answer_letters, dismiss_typed_palette,
    escape_under_cover, handle_key,
};
pub use transcript::{HistoryState, PageStarts, Revision, WaitingKind, awaiting_approval};
pub use ui_state::{
    Block, BranchCard, ChatReveal, Dialog, FileSearch, FileView, FolderList, FormMenu, GitShown,
    ImageView, MachineEdit, MachineMenu, MachinesView, McpTab, McpView, MenuSide, NewAgentForm,
    NewAgentTab, NoteKind, OpenFileView, PaletteOrigin, Popover, RefusedChord, RelocateAction,
    RelocateForm, RelocateMenu, RevealPlace, SelectionRule, SettingsTab, SettingsView, Shown,
    ShownServers, SourceMenu, TabMenuOrigin, TerminalFolderForm, TerminalsShown, TitleEdit,
    TitlePlace, ToolFilter, Travel, ViewMode, WindowSpot, is_markdown,
};
pub use utf16_offset::Utf16Offset;

#[cfg(any(test, feature = "test-support"))]
pub use fixtures::{connected_update, state_with, summary};
