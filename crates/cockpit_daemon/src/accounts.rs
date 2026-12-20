//! The Claude accounts agents run with: their list in `settings.json`, the environment each
//! one's `claude` gets, how a user signs in to one, and whether one is signed in. The daemon
//! never reads, stores or passes a credential: it chooses the folder, which variables `claude`
//! keeps, and asks `claude` what kind of login it finds.

mod account_list;
mod auth_status;
mod claude_env;
mod login_check;
mod route;
mod sign_in;

pub(crate) use account_list::AccountList;
pub use claude_env::{API_KEY_ENV, AUTH_TOKEN_ENV, ENVIRONMENT_CREDENTIALS_ENV};
pub(crate) use claude_env::{ClaudeEnv, environment_credentials};
pub(crate) use login_check::{CheckedLogin, KnownLogin, check_logins};
pub use route::ROUTE_ENV;
pub(crate) use route::route;
pub(crate) use sign_in::{SignInShell, account_state, sign_in_command};
