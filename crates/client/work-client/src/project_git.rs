//! Client facade for local project Git actions.

use crate::{
    ClientError, GitCommitDraft, ProjectGit, ProjectGitAction, WorkClient, WorkspaceClient,
    unsupported,
};
use reqwest::Url;

impl WorkspaceClient {
    pub async fn project_git(&self, project_id: &str) -> Result<ProjectGit, ClientError> {
        match self {
            Self::Remote(client) if client.is_local_control() => {
                client.get_url(client.local_git_url(project_id, &[])?).await
            }
            Self::Remote(_) => Err(unsupported("project_git", "http-sse")),
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.project_git(project_id).await,
        }
    }

    pub async fn project_git_action(
        &self,
        project_id: &str,
        action: ProjectGitAction,
    ) -> Result<ProjectGit, ClientError> {
        match self {
            Self::Remote(client) if client.is_local_control() => {
                client
                    .post_url(
                        client.local_git_url(project_id, &["action"])?,
                        serde_json::to_value(action)?,
                    )
                    .await
            }
            Self::Remote(_) => Err(unsupported("project_git_action", "http-sse")),
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.project_git_action(project_id, action).await,
        }
    }

    pub async fn project_git_draft(
        &self,
        project_id: &str,
        model: Option<(String, String)>,
    ) -> Result<GitCommitDraft, ClientError> {
        match self {
            Self::Remote(client) if client.is_local_control() => {
                client
                    .post_url(
                        client.local_git_url(project_id, &["draft"])?,
                        serde_json::json!({"model": model}),
                    )
                    .await
            }
            Self::Remote(_) => Err(unsupported("project_git_draft", "http-sse")),
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => client.project_git_draft(project_id, model).await,
        }
    }
}

impl WorkClient {
    fn local_git_url(&self, project_id: &str, suffix: &[&str]) -> Result<Url, ClientError> {
        let mut url = self.url("api/v1/local/projects")?;
        url.path_segments_mut()
            .map_err(|()| ClientError::ProtocolMismatch("Invalid HTTP API URL".into()))?
            .extend([project_id, "git"])
            .extend(suffix);
        Ok(url)
    }
}
