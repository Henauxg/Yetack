//! The profiles agents run with: their list in `settings.json`, the environment each
//! one's `claude` gets, how a user signs in to one, and whether one is signed in. The daemon
//! never reads, stores or passes a credential: it chooses the folder, which variables `claude`
//! keeps, and asks `claude` what kind of login it finds.

mod auth_status;
mod claude_env;
mod login_check;
mod profile_list;
mod route;
mod sign_in;

pub(crate) use auth_status::AuthStatus;
pub use claude_env::{API_KEY_ENV, AUTH_TOKEN_ENV, ENVIRONMENT_CREDENTIALS_ENV};
pub(crate) use claude_env::{
    ClaudeEnv, FromEnvironment, OAUTH_TOKEN_ENV, credentials_of, environment_credentials,
    keeps_login,
};
pub(crate) use login_check::{CheckedLogin, KnownLogin, Programs, ResolvedPrograms, check_logins};
pub(crate) use profile_list::ProfileList;
pub use route::ROUTE_ENV;
pub(crate) use route::route;
pub(crate) use sign_in::{SignInShell, profile_state, sign_in_command};
