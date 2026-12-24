use cockpit_protocol::PermissionMode;
use codex_protocol::{ApprovalPolicy, ApprovalsReviewer, SandboxMode, ThreadOptions};

/// The mode of an agent whose user chose none: it asks nothing, as `auto` for Claude Code.
pub(crate) const DEFAULT_MODE: PermissionMode = PermissionMode::Auto;

/// What a permission mode sets in Codex, which has a setting for each question: when it asks, who
/// answers, and what its commands may touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Permissions {
    pub(crate) approval_policy: ApprovalPolicy,
    pub(crate) approvals_reviewer: ApprovalsReviewer,
    pub(crate) sandbox: SandboxMode,
}

impl Permissions {
    /// `None` for a mode Codex has no match for.
    pub(crate) fn of(mode: PermissionMode) -> Option<Self> {
        let (approval_policy, approvals_reviewer, sandbox) = match mode {
            PermissionMode::Default => (
                ApprovalPolicy::Untrusted,
                ApprovalsReviewer::User,
                SandboxMode::WorkspaceWrite,
            ),
            PermissionMode::AcceptEdits => (
                ApprovalPolicy::OnRequest,
                ApprovalsReviewer::User,
                SandboxMode::WorkspaceWrite,
            ),
            PermissionMode::Auto => (
                ApprovalPolicy::OnRequest,
                ApprovalsReviewer::AutoReview,
                SandboxMode::WorkspaceWrite,
            ),
            PermissionMode::BypassPermissions => (
                ApprovalPolicy::Never,
                ApprovalsReviewer::User,
                SandboxMode::DangerFullAccess,
            ),
            PermissionMode::Plan | PermissionMode::DontAsk => return None,
        };
        Some(Self {
            approval_policy,
            approvals_reviewer,
            sandbox,
        })
    }

    pub(crate) fn set_in(self, options: &mut ThreadOptions) {
        options.approval_policy = Some(self.approval_policy);
        options.approvals_reviewer = Some(self.approvals_reviewer);
        options.sandbox = Some(self.sandbox);
    }
}

#[cfg(test)]
mod tests {
    use strum::VariantArray;

    use super::*;

    /// Only the mode that says so gives Codex the whole machine.
    #[test]
    fn full_access_comes_with_one_mode_alone() {
        let full: Vec<PermissionMode> = PermissionMode::VARIANTS
            .iter()
            .copied()
            .filter(|&mode| {
                Permissions::of(mode).is_some_and(|permissions| {
                    permissions.sandbox == SandboxMode::DangerFullAccess
                        || permissions.approval_policy == ApprovalPolicy::Never
                })
            })
            .collect();

        assert_eq!(full, [PermissionMode::BypassPermissions]);
        assert!(Permissions::of(DEFAULT_MODE).is_some());
        assert_eq!(Permissions::of(PermissionMode::Plan), None);
    }
}
