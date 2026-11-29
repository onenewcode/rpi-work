//! Local Git operations for registered projects.

use work_node_api::api::{ProjectGit, ProjectGitAction};

use super::{LocalError, LocalWorkspace, WorkspaceError};
use repository::Repository;

mod command;
mod draft;
mod index;
mod repository;
#[cfg(test)]
mod tests;

impl LocalWorkspace {
    pub async fn project_git(&self, project_id: &str) -> Result<ProjectGit, WorkspaceError> {
        let root = self.project_root(project_id)?;
        Repository::open(&root).await?.state().await
    }

    pub async fn project_git_action(
        &self,
        project_id: &str,
        action: ProjectGitAction,
    ) -> Result<ProjectGit, WorkspaceError> {
        let root = self.project_root(project_id)?;
        let repo = Repository::open(&root).await?;
        repo.apply(action).await?;
        repo.state().await
    }
}

fn git_error(message: impl Into<String>) -> WorkspaceError {
    LocalError::InvalidInput(message.into()).into()
}
