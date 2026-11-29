//! Client facade for local project Git actions.

use crate::{
    ClientError, GitCommitDraft, ProjectGit, ProjectGitAction, WorkspaceClient, unsupported,
};

impl WorkspaceClient {
    pub async fn project_git(&self, project_id: &str) -> Result<ProjectGit, ClientError> {
        let _ = project_id;
        match self {
            Self::Remote(_) => {
                std::future::ready(Err(unsupported("project_git", "http-sse"))).await
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.project_git(project_id).await,
        }
    }

    pub async fn project_git_action(
        &self,
        project_id: &str,
        action: ProjectGitAction,
    ) -> Result<ProjectGit, ClientError> {
        let _ = (project_id, &action);
        match self {
            Self::Remote(_) => {
                std::future::ready(Err(unsupported("project_git_action", "http-sse"))).await
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.project_git_action(project_id, action).await,
        }
    }

    pub async fn project_git_draft(
        &self,
        project_id: &str,
        model: Option<(String, String)>,
    ) -> Result<GitCommitDraft, ClientError> {
        let _ = (project_id, &model);
        match self {
            Self::Remote(_) => {
                std::future::ready(Err(unsupported("project_git_draft", "http-sse"))).await
            }
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.project_git_draft(project_id, model).await,
        }
    }
}
