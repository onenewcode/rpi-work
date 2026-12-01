//! Presets for the node's provider editor and native subscription authorization.
use std::time::Duration;

use gpui::{Context, Div, FontWeight, Task, Window, div, prelude::*, px};
use work_client::WorkspaceClient;
use work_core::api::{
    ProviderApi, ProviderCatalog, ProviderDefinition, ProviderExtensionInstall,
    ProviderExtensionStatus, StoredCredential, SubscriptionCancel, SubscriptionChallenge,
    SubscriptionExchange, SubscriptionProvider, SubscriptionStart,
};

use super::{CredentialChange, Notice, Shell};

const BUILTIN_KEYS: [(&str, &str); 2] = [("openai", "OpenAI"), ("anthropic", "Anthropic")];
const API_TEMPLATES: [(&str, &str, &str); 5] = [
    ("deepseek", "DeepSeek", "https://api.deepseek.com/v1"),
    ("openrouter", "OpenRouter", "https://openrouter.ai/api/v1"),
    ("moonshot", "Kimi", "https://api.moonshot.cn/v1"),
    (
        "siliconflow",
        "硅基流动 / SiliconFlow",
        "https://api.siliconflow.cn/v1",
    ),
    ("groq", "Groq", "https://api.groq.com/openai/v1"),
];
const SUBSCRIPTIONS: [SubscriptionProvider; 2] = [
    SubscriptionProvider::OpenaiCodex,
    SubscriptionProvider::Antigravity,
];

fn subscription_name(provider: SubscriptionProvider) -> &'static str {
    match provider {
        SubscriptionProvider::OpenaiCodex => "ChatGPT / Codex",
        SubscriptionProvider::Antigravity => "Google Antigravity",
    }
}

pub(super) fn provider_name(id: &str) -> &str {
    BUILTIN_KEYS
        .iter()
        .find_map(|(key, name)| (*key == id).then_some(*name))
        .or_else(|| {
            API_TEMPLATES
                .iter()
                .find_map(|(key, name, _)| (*key == id).then_some(*name))
        })
        .or_else(|| {
            SUBSCRIPTIONS
                .into_iter()
                .find(|provider| provider.id() == id)
                .map(subscription_name)
        })
        .unwrap_or(id)
}

struct Authorization {
    challenge: SubscriptionChallenge,
    client: WorkspaceClient,
    runtime: tokio::runtime::Handle,
}

impl Drop for Authorization {
    fn drop(&mut self) {
        let client = self.client.clone();
        let request = SubscriptionCancel {
            flow_id: self.challenge.flow_id.clone(),
        };
        self.runtime.spawn(async move {
            let _ = work_viewmodel::config_requests::bounded(
                "取消订阅登录",
                client.provider_subscription_cancel(request),
            )
            .await;
        });
    }
}

#[derive(Default)]
pub(super) enum ExtensionInstall {
    #[default]
    Idle,
    Installing {
        _task: Task<()>,
    },
    Complete(ProviderExtensionStatus),
    Failed,
}

pub(super) struct Dialog {
    provider: SubscriptionProvider,
    state: LoginState,
}

enum LoginState {
    Checking { _task: Task<()> },
    Install,
    CheckFailed,
    Starting { _task: Task<()> },
    Authorize(Box<Authorization>),
    Unavailable,
}

impl Dialog {
    pub(super) fn accepting_callback(&self) -> bool {
        matches!(self.state, LoginState::Authorize(_))
    }
}

fn install_subscription(panel: &super::Panel) -> Option<SubscriptionProvider> {
    let dialog = panel.subscription.as_ref()?;
    matches!(dialog.state, LoginState::Install).then_some(dialog.provider)
}

impl Shell {
    pub(super) fn provider_quick_setup(
        &self,
        catalog: &ProviderCatalog,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                self.text(self.tr("快速配置", "Quick Setup"), 15.0, palette.text)
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.text("API Key", 13.0, palette.muted))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(BUILTIN_KEYS.map(|(id, name)| {
                        self.provider_button(id, name).on_click(cx.listener(
                            move |shell, _, window, cx| shell.open_quick_key(id, window, cx),
                        ))
                    }))
                    .children(
                        API_TEMPLATES
                            .into_iter()
                            .filter(|(id, _, _)| {
                                !catalog.providers.iter().any(|entry| {
                                    entry.id == *id
                                        && entry.configured
                                        && entry.definition.is_none()
                                })
                            })
                            .map(|(id, name, base)| {
                                self.provider_button(id, name).on_click(cx.listener(
                                    move |shell, _, window, cx| {
                                        shell.open_provider_template(
                                            ProviderDefinition {
                                                id: id.into(),
                                                name: name.into(),
                                                api: ProviderApi::OpenaiCompletions,
                                                base_url: base.into(),
                                                models: Vec::new(),
                                            },
                                            window,
                                            cx,
                                        );
                                    },
                                ))
                            }),
                    ),
            )
            .child(self.text(
                self.tr("订阅登录", "Subscription Sign-In"),
                13.0,
                palette.muted,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .children(SUBSCRIPTIONS.map(|provider| {
                        let connected = catalog.providers.iter().any(|entry| {
                            entry.id == provider.id()
                                && entry.stored_credential == StoredCredential::OAuth
                        });
                        self.provider_button(provider.id(), subscription_name(provider))
                            .when(connected, |button| {
                                button.child(crate::icons::icon("check", 14.0, palette.success))
                            })
                            .on_click(cx.listener(move |shell, _, window, cx| {
                                shell.begin_subscription(provider, window, cx)
                            }))
                    })),
            )
            .child(self.provider_extension_install_view(None, cx))
    }

    fn provider_extension_install_view(
        &self,
        subscription: Option<SubscriptionProvider>,
        cx: &mut Context<Self>,
    ) -> Div {
        let palette = self.palette;
        let body = div().flex().flex_col().items_start().gap_2();
        match &self.provider_settings.extension_install {
            ExtensionInstall::Installing { .. } => body.child(self.text(
                self.tr("正在为当前节点安装 rpi-providers…", "Installing rpi-providers on the current node…"),
                13.0, palette.muted,
            )),
            ExtensionInstall::Complete(status) => {
                let label = match status {
                    ProviderExtensionStatus::Installed { version } => format!(
                        "{} v{version}", self.tr("当前节点已安装 rpi-providers", "Installed on this node: rpi-providers"),
                    ),
                    ProviderExtensionStatus::AlreadyInstalled => self.tr(
                        "当前节点已安装 rpi-providers。", "rpi-providers is already installed on this node.",
                    ).into(),
                };
                body.child(self.text(label, 13.0, palette.success))
            }
            state => body
                .child(self.text(
                    self.tr(
                        "订阅登录需要 rpi-providers。安装将使用官网发布包，作用于当前节点全局。",
                        "Subscription sign-in requires rpi-providers. Install the official release globally on the current node.",
                    ),
                    13.0, palette.muted,
                ))
                .when(matches!(state, ExtensionInstall::Failed), |body| {
                    body.child(self.text(self.tr(
                        "无法确认安装。请检查节点的网络和 rpi 版本，再重试。",
                        "Installation could not be confirmed. Check the node’s network and rpi version before retrying.",
                    ), 13.0, palette.danger))
                })
                .child(self.provider_button(
                    "install-provider-extension",
                    if matches!(state, ExtensionInstall::Failed) {
                        self.tr("重试安装 rpi-providers", "Retry rpi-providers Installation")
                    } else {
                        self.tr("安装 rpi-providers", "Install rpi-providers")
                    },
                ).on_click(cx.listener(move |shell, _, window, cx| {
                    if subscription.is_some() {
                        shell.focus_provider_modal(window, cx);
                    }
                    shell.install_provider_extension(subscription, cx);
                }))),
        }
    }

    fn install_provider_extension(
        &mut self,
        subscription: Option<SubscriptionProvider>,
        cx: &mut Context<Self>,
    ) {
        let panel = &mut self.provider_settings;
        if subscription.is_some() && install_subscription(panel) != subscription {
            return;
        }
        let state = &mut panel.extension_install;
        if !matches!(state, ExtensionInstall::Idle | ExtensionInstall::Failed) {
            return;
        }
        let Some(node) = self.node.as_ref() else {
            return;
        };
        let client = node.resource_client();
        let task = node.provider_request_runtime().spawn(async move {
            tokio::time::timeout(
                Duration::from_secs(240),
                client.provider_extension_install(ProviderExtensionInstall { trusted: true }),
            )
            .await
            .ok()?
            .ok()
        });
        *state = ExtensionInstall::Installing {
            _task: cx.spawn(async move |this, cx| {
                let status = task.await.ok().flatten();
                let _ = this.update(cx, |shell, cx| {
                    let installed = status.is_some();
                    shell.provider_settings.extension_install =
                        status.map_or(ExtensionInstall::Failed, ExtensionInstall::Complete);
                    // Closing the dialog clears the sign-in intent while the installation finishes.
                    if let Some(provider) = subscription.filter(|&provider| {
                        installed
                            && install_subscription(&shell.provider_settings) == Some(provider)
                    }) {
                        shell.start_subscription(provider, cx);
                    }
                    cx.notify();
                });
            }),
        };
        cx.notify();
    }

    fn open_quick_key(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &self.provider_settings;
        if panel.editing() || panel.writable_catalog().is_none() {
            return;
        }
        self.begin_credential_edit(id, CredentialChange::SetKey, window, cx);
    }

    fn begin_subscription(
        &mut self,
        provider: SubscriptionProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = &self.provider_settings;
        if panel.editing()
            || matches!(panel.extension_install, ExtensionInstall::Installing { .. })
            || panel.writable_catalog().is_none()
            || self.node.is_none()
        {
            return;
        }
        self.provider_settings.notice = None;
        self.check_subscription_extension(provider, cx);
        self.search.clear();
        self.focus_provider_modal(window, cx);
    }

    fn check_subscription_extension(
        &mut self,
        provider: SubscriptionProvider,
        cx: &mut Context<Self>,
    ) {
        let Some(node) = &self.node else { return };
        let client = node.resource_client();
        let check = node.provider_request_runtime().spawn(async move {
            work_viewmodel::config_requests::bounded(
                "检查 rpi-providers 安装状态",
                client.provider_extension_installed(),
            )
            .await
        });
        let task = cx.spawn(async move |this, cx| {
            let status = check.await.ok().and_then(Result::ok);
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.provider_settings;
                let Some(dialog) = panel.subscription.as_mut().filter(|dialog| {
                    dialog.provider == provider
                        && matches!(dialog.state, LoginState::Checking { .. })
                }) else {
                    return;
                };
                match status {
                    Some(Some(true)) => shell.start_subscription(provider, cx),
                    Some(_) => {
                        if matches!(panel.extension_install, ExtensionInstall::Complete(_)) {
                            panel.extension_install = ExtensionInstall::Idle;
                        }
                        dialog.state = LoginState::Install;
                    }
                    None => dialog.state = LoginState::CheckFailed,
                }
                cx.notify();
            });
        });
        self.provider_settings.subscription = Some(Dialog {
            provider,
            state: LoginState::Checking { _task: task },
        });
        cx.notify();
    }

    fn start_subscription(&mut self, provider: SubscriptionProvider, cx: &mut Context<Self>) {
        let panel = &mut self.provider_settings;
        let (Some(catalog), Some(node)) = (panel.writable_catalog(), self.node.as_ref()) else {
            if let Some(dialog) = panel.subscription.as_mut() {
                dialog.state = LoginState::Unavailable;
            }
            return;
        };
        let request = SubscriptionStart {
            provider,
            expected_revision: catalog.revision.clone(),
        };
        let client = node.resource_client();
        let runtime = node.provider_request_runtime().handle().clone();
        let request_runtime = runtime.clone();
        let start = runtime.spawn(async move {
            let challenge = tokio::time::timeout(
                Duration::from_secs(25),
                client.provider_subscription_start(request),
            )
            .await
            .ok()?
            .ok()?;
            Some(Authorization {
                challenge,
                client,
                runtime: request_runtime,
            })
        });
        let task = cx.spawn(async move |this, cx| {
            let state = start
                .await
                .ok()
                .flatten()
                .filter(|auth| provider.accepts_authorization_url(&auth.challenge.url))
                .map_or(LoginState::Unavailable, |auth| {
                    LoginState::Authorize(Box::new(auth))
                });
            let _ = this.update(cx, |shell, cx| {
                if let Some(dialog) =
                    shell
                        .provider_settings
                        .subscription
                        .as_mut()
                        .filter(|dialog| {
                            dialog.provider == provider
                                && matches!(dialog.state, LoginState::Starting { .. })
                        })
                {
                    dialog.state = state;
                    cx.notify();
                }
            });
        });
        panel.subscription = Some(Dialog {
            provider,
            state: LoginState::Starting { _task: task },
        });
    }

    pub(super) fn submit_subscription(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &mut self.provider_settings;
        if !panel.entering_subscription_callback()
            || !self.search.buffer.is_committed()
            || self.search.buffer.text.trim().is_empty()
        {
            return;
        }
        let callback = std::mem::take(&mut self.search.buffer.text);
        self.search.clear();
        let Some(Dialog {
            provider,
            state: LoginState::Authorize(auth),
        }) = panel.subscription.take()
        else {
            return;
        };
        let runtime = auth.runtime.clone();
        let exchange = runtime.spawn({
            let client = auth.client.clone();
            async move {
                let request = SubscriptionExchange {
                    flow_id: auth.challenge.flow_id.clone(),
                    callback,
                };
                let receipt = tokio::time::timeout(
                    Duration::from_secs(50),
                    client.provider_subscription_exchange(request),
                )
                .await;
                drop(auth);
                let receipt = receipt.ok()?.ok()?;
                let catalog = work_viewmodel::config_requests::bounded(
                    "回读订阅凭据状态",
                    client.provider_catalog(),
                )
                .await
                .ok()?;
                Some((receipt, catalog)).filter(|(receipt, catalog)| {
                    catalog.revision == receipt.catalog.revision
                        && catalog.providers.iter().any(|entry| {
                            entry.id == provider.id()
                                && entry.stored_credential == StoredCredential::OAuth
                        })
                })
            }
        });
        panel.leave();
        panel.writing = true;
        panel.pending = Some(cx.spawn(async move |this, cx| {
            let result = exchange.await.ok().flatten();
            let _ = this.update(cx, |shell, cx| {
                let panel = &mut shell.provider_settings;
                panel.pending = None;
                panel.writing = false;
                panel.needs_refresh = result.is_none();
                panel.notice = Some(match result {
                    Some((receipt, catalog)) => {
                        panel.catalog = Some(Ok(catalog));
                        Notice::Saved {
                            requires_restart: receipt.requires_restart,
                        }
                    }
                    None => Notice::SubscriptionUnconfirmed,
                });
                cx.notify();
            });
        }));
        self.focus_settings_title(window);
        cx.notify();
    }

    pub(super) fn subscription_form(&self, dialog: &Dialog, cx: &mut Context<Self>) -> Div {
        let palette = self.palette;
        let form = div().flex().flex_col().gap_3().child(
            self.text(subscription_name(dialog.provider), 16.0, palette.text)
                .font_weight(FontWeight::SEMIBOLD),
        );
        let provider = dialog.provider;
        let form = match &dialog.state {
            LoginState::Checking { .. } => form.child(self.text(
                self.tr("正在检查 rpi-providers 安装状态…", "Checking whether rpi-providers is installed…"),
                13.0,
                palette.muted,
            )),
            LoginState::Install => form.child(self.provider_extension_install_view(Some(provider), cx)),
            LoginState::CheckFailed => form.child(self.text(
                self.tr("无法检查当前节点的 rpi-providers 安装状态。", "Could not check whether rpi-providers is installed on this node."),
                13.0,
                palette.danger,
            )),
            LoginState::Starting { .. } => form.child(self.text(
                self.tr("正在向节点请求授权…", "Requesting authorization from the node…"),
                13.0,
                palette.muted,
            )),
            LoginState::Unavailable => form
                .child(self.text(
                    self.tr(
                        "节点未能开始授权。",
                        "The node could not start authorization.",
                    ),
                    13.0,
                    palette.muted,
                ))
                .when(dialog.provider == SubscriptionProvider::Antigravity, |form| {
                    form.child(self.text(
                        self.tr("Antigravity 还需要在节点上配置 Google OAuth 客户端。", "Antigravity also requires a Google OAuth client configured on the node."),
                        13.0,
                        palette.muted,
                    ))
                }),
            LoginState::Authorize(auth) => {
                let url = auth.challenge.url.clone();
                let replacing = self.provider_settings.writable_catalog().is_some_and(|catalog| {
                    catalog.providers.iter().any(|entry| {
                        entry.id == dialog.provider.id() && entry.stored_credential != StoredCredential::None
                    })
                });
                form.child(self.text(
                    self.tr(
                        "在浏览器完成授权，然后粘贴回调地址或授权码。如果 localhost 页面无法打开，请复制浏览器地址栏中的完整地址。",
                        "Authorize in your browser, then paste the callback URL or code. If the localhost page cannot load, copy the full URL from the address bar.",
                    ),
                    13.0,
                    palette.text,
                ))
                .when(replacing, |form| {
                    form.child(self.text(
                        self.tr("完成登录会替换节点上此供应商的已保存凭据。", "Finishing sign-in replaces the saved credentials for this provider on the node."),
                        13.0,
                        palette.muted,
                    ))
                })
                .child(div().child(
                    self.provider_button("open-subscription-authorization", self.tr("打开授权页面", "Open Authorization Page"))
                        .on_click(cx.listener(move |shell, _, window, cx| {
                            cx.open_url(&url);
                            shell.search.focus.focus(window);
                        })),
                ))
                .child(div().flex().items_center().h(px(44.0)).px_2().rounded(px(8.0))
                    .border_1().border_color(palette.strong_line).child(self.search_input_element(cx)))
            }
        };
        form.child(
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap_2()
                .child(
                    self.provider_button("cancel-subscription", self.tr("取消", "Cancel"))
                        .on_click(cx.listener(|shell, _, window, cx| {
                            shell.cancel_provider_edit(window, cx)
                        })),
                )
                .when(
                    matches!(
                        dialog.state,
                        LoginState::CheckFailed | LoginState::Unavailable
                    ),
                    |actions| {
                        actions.child(
                            self.provider_button(
                                "retry-subscription",
                                self.tr("重试登录", "Retry Sign-In"),
                            )
                            .on_click(cx.listener(
                                move |shell, _, window, cx| {
                                    shell.focus_provider_modal(window, cx);
                                    shell.check_subscription_extension(provider, cx);
                                },
                            )),
                        )
                    },
                )
                .when(dialog.accepting_callback(), |actions| {
                    actions.child(
                        self.provider_button(
                            "submit-subscription",
                            self.tr("完成登录", "Finish Sign-In"),
                        )
                        .on_click(
                            cx.listener(|shell, _, window, cx| {
                                shell.submit_subscription(window, cx)
                            }),
                        ),
                    )
                }),
        )
    }
}
