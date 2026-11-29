//! Optional local Git panel in the project inspector.

use gpui::{Context, Window};
use work_client::{ClientError, WorkspaceClient};
use work_core::api::{GitCommitDraft, ProjectGit, ProjectGitAction};

use super::{Shell, editor::SearchInput, feature_entries::Entry, project_files::Tab};
#[path = "git_plugin/panel.rs"]
mod panel;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    Branch,
    Commit,
}

pub(crate) enum Request {
    Refresh,
    Mutate(ProjectGitAction),
    Draft(Option<(String, String)>),
}

pub(crate) enum Response {
    State(ProjectGit),
    Draft {
        draft: GitCommitDraft,
        state: ProjectGit,
    },
}

impl Request {
    pub(crate) async fn run(
        self,
        client: &WorkspaceClient,
        project: &str,
    ) -> Result<Response, ClientError> {
        match self {
            Self::Refresh => client.project_git(project).await.map(Response::State),
            Self::Mutate(action) => client
                .project_git_action(project, action)
                .await
                .map(Response::State),
            Self::Draft(model) => {
                let draft = client.project_git_draft(project, model).await?;
                let state = client.project_git(project).await?;
                Ok(Response::Draft { draft, state })
            }
        }
    }
}

pub(super) struct Plugin {
    project: Option<String>,
    state: Option<ProjectGit>,
    pub(super) form: Option<Form>,
    pub(super) input: SearchInput,
    busy: bool,
    error: Option<String>,
    notice: Option<&'static str>,
    draft_tree: Option<String>,
}

impl Plugin {
    pub fn new(cx: &Context<Shell>) -> Self {
        Self {
            project: None,
            state: None,
            form: None,
            input: SearchInput::new(cx),
            busy: false,
            error: None,
            notice: None,
            draft_tree: None,
        }
    }

    fn close_form(&mut self) {
        self.form = None;
        self.input.clear();
        self.draft_tree = None;
    }

    fn set_project(&mut self, project: Option<String>) {
        if self.project != project {
            self.project = project;
            self.state = None;
            self.error = None;
            self.notice = None;
            self.close_form();
        }
    }

    fn can_commit(&self) -> bool {
        self.state
            .as_ref()
            .is_some_and(|state| state.staged > 0 && state.index_tree.is_some())
    }
}

impl Shell {
    pub(super) fn git_plugin_available(&self) -> bool {
        self.preferences.entries.shows(Entry::Git)
            && self.node.as_ref().is_some_and(crate::data::Node::is_local)
            && self.project.is_some()
    }

    pub(super) fn update_git_plugin(&mut self, cx: &mut Context<Self>) {
        let project = if self.git_plugin_available() {
            self.project
                .and_then(|index| self.snapshot.projects.get(index))
                .map(|project| project.id.clone())
        } else {
            None
        };
        self.git_plugin.set_project(project);
        if self.files.tab == Tab::Git {
            if self.git_plugin_available() {
                self.request_git(Request::Refresh, cx);
            } else {
                self.files.tab = Tab::Changes;
            }
        }
    }

    fn request_git(&mut self, request: Request, cx: &mut Context<Self>) {
        let Some((node, project)) = self.node.as_ref().zip(self.git_plugin.project.clone()) else {
            return;
        };
        if self.git_plugin.busy || !self.git_plugin_available() {
            return;
        }
        let result_notice = match &request {
            Request::Mutate(ProjectGitAction::Pull) => Some(self.tr("拉取完成", "Pull completed")),
            Request::Mutate(ProjectGitAction::Branch { .. }) => {
                Some(self.tr("已创建并切换分支", "Branch created and checked out"))
            }
            Request::Mutate(ProjectGitAction::Commit { .. }) => {
                Some(self.tr("已提交暂存改动", "Staged changes committed"))
            }
            Request::Refresh | Request::Draft(_) => None,
        };
        let editor_revision = self.git_plugin.input.buffer.revision;
        let read = node.project_git(project.clone(), request);
        self.git_plugin.busy = true;
        self.git_plugin.error = None;
        self.git_plugin.notice = None;
        cx.spawn(async move |this, cx| {
            let result = read
                .await
                .map_err(|_| "Git operation interrupted".to_owned())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = this.update(cx, |shell, cx| {
                shell.git_plugin.busy = false;
                if shell.git_plugin.project.as_ref() != Some(&project)
                    || !shell.git_plugin_available()
                {
                    if shell.files.tab == Tab::Git {
                        shell.update_git_plugin(cx);
                    }
                    cx.notify();
                    return;
                }
                let plugin = &mut shell.git_plugin;
                match result {
                    Ok(Response::State(state)) => {
                        if result_notice.is_some() {
                            plugin.close_form();
                        }
                        plugin.state = Some(state);
                        plugin.notice = result_notice;
                    }
                    Ok(Response::Draft { draft, state }) => {
                        plugin.state = Some(state);
                        if plugin.form == Some(Form::Commit)
                            && plugin.input.buffer.revision == editor_revision
                        {
                            plugin.input.buffer.select_all();
                            plugin.input.buffer.replace(None, &draft.message);
                            plugin.draft_tree = Some(draft.index_tree);
                        }
                    }
                    Err(error) => plugin.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn edit_git_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        if self.git_plugin.form != Some(form) {
            self.git_plugin.close_form();
            self.git_plugin.form = Some(form);
        }
        self.git_plugin.input.focus.focus(window);
        cx.notify();
    }

    pub(super) fn cancel_git_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.files.tab != Tab::Git
            || !self.git_plugin_available()
            || self.git_plugin.form.is_none()
            || self.git_plugin.busy
        {
            return false;
        }
        self.git_plugin.close_form();
        self.inspector_focus.focus(window);
        cx.notify();
        true
    }

    pub(super) fn submit_git_form(&mut self, cx: &mut Context<Self>) {
        let plugin = &self.git_plugin;
        if plugin.busy || !plugin.input.buffer.can_send() {
            return;
        }
        let text = plugin.input.buffer.text.trim().to_owned();
        let action = match plugin.form {
            Some(Form::Branch) => ProjectGitAction::Branch { name: text },
            Some(Form::Commit) if plugin.can_commit() => {
                let Some(tree) = plugin
                    .state
                    .as_ref()
                    .and_then(|state| state.index_tree.clone())
                else {
                    return;
                };
                if let Some(draft) = plugin.draft_tree.as_ref()
                    && draft != &tree
                {
                    self.git_plugin.error = Some(self.tr("暂存改动已变化，请重新生成提交说明或关闭后手动输入。", "Staged changes changed. Regenerate the message or reopen the editor to enter it manually.").into());
                    cx.notify();
                    return;
                }
                ProjectGitAction::Commit {
                    message: text,
                    index_tree: tree,
                }
            }
            _ => return,
        };
        self.request_git(Request::Mutate(action), cx);
    }

    fn draft_git_commit(&mut self, cx: &mut Context<Self>) {
        if !self.git_plugin.can_commit()
            || self.git_plugin.form != Some(Form::Commit)
            || !self.git_plugin.input.buffer.is_committed()
        {
            return;
        }
        let model = self.composer_config.observed.as_ref().and_then(|observed| {
            observed
                .runtime
                .provider
                .clone()
                .zip(observed.runtime.model_id.clone())
        });
        self.request_git(Request::Draft(model), cx);
    }
}
