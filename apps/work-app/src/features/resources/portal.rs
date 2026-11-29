//! Online catalog discovery and an explicit bridge to node-owned native installation.
use crate::shared::components::Modal;
use dioxus::prelude::*;
use work_client::WorkspaceClient;
use work_core::api::{
    NativeCatalog, NativeKind, NativeScope, NodeApi, PortalCatalog, PortalInstall, PortalPackage,
    PortalQuery,
};

fn safe_repository(value: &str) -> bool {
    let Some(slug) = value.strip_prefix("https://github.com/") else {
        return false;
    };
    let parts: Vec<_> = slug.split('/').collect();
    parts.len() == 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && *p != "."
                && *p != ".."
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        })
}
fn localized<'a>(lang: &str, zh: &'a str, en: &'a str, fallback: &'a str) -> &'a str {
    let text = if lang == "en" { en } else { zh };
    if text.trim().is_empty() {
        fallback
    } else {
        text
    }
}
fn installed(catalog: &NativeCatalog, package: &PortalPackage, scope: NativeScope) -> bool {
    catalog.resources.iter().any(|r| {
        r.kind == NativeKind::Extension
            && r.scope == scope
            && r.name == package.name
            && r.facts["version"] == package.version
            && r.facts["installed"] == true
    })
}

#[component]
pub(super) fn PortalCatalogPanel(
    kind: String,
    project: String,
    shared_client: Signal<Option<WorkspaceClient>>,
    connection_epoch: Signal<u64>,
    session_generation: Signal<u64>,
    online: bool,
    oninstalled: EventHandler<()>,
    onbrowse: EventHandler<NativeScope>,
) -> Element {
    let mut filters = use_signal(PortalQuery::default);
    let mut search = use_signal(String::new);
    let mut category = use_signal(String::new);
    let mut revision = use_signal(|| 0u64);
    let mut ticket = use_signal(|| 0u64);
    let mut catalog = use_signal(|| None::<PortalCatalog>);
    let mut loading = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut selected = use_signal(|| None::<PortalPackage>);
    use_effect(use_reactive!(|online, kind| {
        let mut query = filters.read().clone();
        query.kind.clone_from(&kind);
        let _ = revision.read();
        let client = shared_client.read().clone();
        let epoch = *connection_epoch.read();
        let generation = *session_generation.read();
        let next = ticket.peek().wrapping_add(1);
        ticket.set(next);
        catalog.set(None);
        error.set(String::new());
        if !online {
            loading.set(false);
            error.set("执行节点离线，无法查询在线目录。".into());
            return;
        }
        let Some(client) = client else {
            loading.set(false);
            return;
        };
        loading.set(true);
        spawn(async move {
            let result = NodeApi::portal_packages(&client, query).await;
            if *ticket.peek() != next
                || *connection_epoch.peek() != epoch
                || *session_generation.peek() != generation
            {
                return;
            }
            loading.set(false);
            match result {
                Ok(value) => catalog.set(Some(value)),
                Err(message) => error.set(format!("在线目录暂不可用：{message}")),
            }
        });
    }));
    let total = catalog.read().as_ref().map(|c| c.meta.total);
    let count = catalog.read().as_ref().map_or(0, |c| c.items.len());
    let language = filters.read().lang.clone();
    let page = filters.read().page;
    rsx! {
        section { class: "portal-catalog", aria_label: "在线目录",
            div { class: "portal-catalog-heading",
                div { strong { "在线目录 · rpi-portal" }
                    span { if loading() { "正在加载…" } else if let Some(total) = total { "共 {total} 项 · 本页 {count} 项" } else { "数量未核实" } }
                }
                button { class: "button quiet", r#type: "button", disabled: loading() || !online, onclick: move |_| revision += 1, "刷新" }
            }
            form { class: "portal-filters", onsubmit: move |event| {
                    event.prevent_default();
                    let mut next = filters.peek().clone(); next.q = search(); next.category = category(); next.page = 1;
                    filters.set(next); revision += 1;
                },
                input { r#type: "search", value: "{search}", aria_label: "搜索在线目录", placeholder: "搜索名称、描述或作者", oninput: move |e| search.set(e.value()) }
                input { r#type: "text", value: "{category}", aria_label: "在线目录分类", placeholder: "分类，如 workflow", oninput: move |e| category.set(e.value()) }
                select { aria_label: "在线目录排序", value: "{filters.read().sort}", onchange: move |e| { filters.write().sort = e.value(); filters.write().page = 1; },
                    option { value: "name", "按名称" } option { value: "recent", "最近更新" }
                    // Portal's legacy 'downloads' sort is currently backed by stars, not downloads.
                    option { value: "downloads", "热度（portal 排序）" }
                }
                select { aria_label: "在线目录语言", value: "{language}", onchange: move |e| { filters.write().lang = e.value(); },
                    option { value: "zh", "中文" } option { value: "en", "English" }
                }
                button { class: "button", r#type: "submit", disabled: loading() || !online, "筛选" }
            }
            if !error().is_empty() { p { class: "portal-catalog-note", role: "alert", "{error}" } }
            else if loading() { p { class: "portal-catalog-note", role: "status", "正在通过执行节点查询在线目录…" } }
            else if count == 0 { p { class: "portal-catalog-note", "在线目录没有匹配的资源。" } }
            if let Some(value) = catalog.read().as_ref() {
                div { class: "portal-catalog-grid",
                    for package in &value.items {
                        PortalCard { key: "{package.name}-{package.version}", package: package.clone(), language: language.clone(),
                            can_install: online && !project.is_empty(), oninstall: move |p| selected.set(Some(p)) }
                    }
                }
            }
            div { class: "portal-pagination",
                button { class: "button quiet", disabled: loading() || page <= 1 || !online,
                    onclick: move |_| filters.write().page = page.saturating_sub(1).max(1), "上一页" }
                span { "第 {page} 页" }
                button { class: "button quiet", disabled: loading() || !online || total.is_none_or(|total| u64::from(page) * u64::from(filters.read().per_page) >= total),
                    onclick: move |_| filters.write().page = page.saturating_add(1), "下一页" }
            }
            if let Some(package) = selected() {
                PortalInstallDialog { key: "{package.name}-{package.version}", package, project,
                    shared_client, connection_epoch, session_generation, online,
                    oninstalled, onbrowse, onclose: move |()| selected.set(None) }
            }
        }
    }
}

#[component]
fn PortalCard(
    package: PortalPackage,
    language: String,
    can_install: bool,
    oninstall: EventHandler<PortalPackage>,
) -> Element {
    let name = localized(&language, &package.name_zh, &package.name_en, &package.name);
    let description = localized(
        &language,
        &package.description_zh,
        &package.description_en,
        &package.description,
    );
    let supported = package.kind == "extension"
        && package.build_mode == "prebuilt"
        && safe_repository(&package.repository);
    let install = package.clone();
    rsx! {
        article { class: "portal-catalog-card",
            div { class: "portal-card-heading", strong { "{name}" } span { "{package.kind} · v{package.version}" } }
            p { "{description}" }
            div { class: "portal-card-actions",
                div {
                    if supported {
                        button { class: "button", r#type: "button", disabled: !can_install, title: "下载精确版本并由当前节点安装，不自动加载到会话",
                            onclick: move |_| oninstall.call(install.clone()), "安装到节点" }
                    } else { span { class: "portal-card-meta", "此资源暂不支持在线安装" } }
                    if safe_repository(&package.repository) {
                        a { class: "button quiet", href: "{package.repository}", target: "_blank", rel: "noopener noreferrer", "仓库" }
                    }
                }
                span { class: "portal-card-meta", "{package.author}" }
            }
        }
    }
}

#[component]
fn PortalInstallDialog(
    package: PortalPackage,
    project: String,
    shared_client: Signal<Option<WorkspaceClient>>,
    connection_epoch: Signal<u64>,
    session_generation: Signal<u64>,
    online: bool,
    oninstalled: EventHandler<()>,
    onbrowse: EventHandler<NativeScope>,
    onclose: EventHandler<()>,
) -> Element {
    let mut scope = use_signal(|| NativeScope::Project);
    let mut trusted = use_signal(|| false);
    let mut busy = use_signal(|| false);
    let mut complete = use_signal(|| false);
    let mut error = use_signal(String::new);
    let package_submit = package.clone();
    let submit = move |_| {
        if *busy.peek() || !*trusted.peek() || !online || project.is_empty() {
            return;
        }
        let Some(client) = shared_client.peek().clone() else {
            return;
        };
        let project = project.clone();
        let package = package_submit.clone();
        let scope = *scope.peek();
        let epoch = *connection_epoch.peek();
        let generation = *session_generation.peek();
        busy.set(true);
        error.set(String::new());
        spawn(async move {
            let result = async {
                let receipt = NodeApi::portal_install(&client, &project, PortalInstall {
                    name: package.name.clone(), version: package.version.clone(), repository: package.repository.clone(), scope, kind: None, trusted: true,
                }).await.map_err(|e| e.to_string())?;
                if !receipt.native.success {
                    return Err(format!("原生安装未完成。资源可能正在使用，请在高级管理中显式释放空闲会话后重试。{}", receipt.native.diagnostics));
                }
                let readback = NodeApi::native_catalog(&client, &project).await.map_err(|e| e.to_string())?;
                if !installed(&readback, &package, scope) {
                    return Err("收到安装回执，但尚未在目标范围确认所选版本。请先查看已安装目录，不要重复提交。".into());
                }
                Ok::<_, String>(())
            }.await;
            if *connection_epoch.peek() != epoch || *session_generation.peek() != generation {
                return;
            }
            busy.set(false);
            trusted.set(false);
            match result {
                Ok(()) => {
                    complete.set(true);
                    oninstalled.call(());
                }
                Err(message) => error.set(message),
            }
        });
    };
    rsx! {
        Modal { id: "portal-install", title: "安装在线扩展", class: "resource-flow-dialog", trap_focus: true, onclose,
            div { class: "resource-flow-body",
                div { class: "resource-flow-box", h3 { "{package.name} · v{package.version}" } p { "{package.repository}" } }
                p { class: "resource-flow-note", "执行节点使用自身 rpi 的预编译安装协议校验平台、SDK ABI 与 SHA-256，再交给原生资源管理器安装。不会编译源码。" }
                fieldset { class: "resource-install-choices", disabled: busy() || complete(),
                    legend { "安装范围" }
                    for (value, label) in [(NativeScope::Project, "当前工作项目"), (NativeScope::Global, "此节点全局")] {
                        label { class: "resource-install-choice",
                            input { r#type: "radio", name: "portal-install-scope", checked: scope() == value,
                                onchange: move |_| { scope.set(value); trusted.set(false); } }
                            span { "{label}" }
                        }
                    }
                }
                if !complete() {
                    label { class: "resource-flow-trust",
                        input { r#type: "checkbox", checked: trusted(), disabled: busy() || !online, onchange: move |e| trusted.set(e.checked()) }
                        span { "我信任以上仓库和版本，授权在所选范围安装原生可执行代码。" }
                    }
                }
                p { class: "resource-flow-note", "安装不等于会话已加载。完成后到「已安装」选择扩展并开始工作，或在会话资源中明确应用。" }
                if busy() { p { role: "status", "正在下载、校验并安装。关闭后操作可能继续，请先回读目录，不要重复提交。" } }
                if !error().is_empty() { p { role: "alert", class: "resource-error", "{error}" } }
                if complete() { p { role: "status", "所选版本已在目标范围安装并回读确认；实际加载状态需在会话中核实。" } }
                div { class: "resource-flow-actions",
                    button { class: "button", onclick: move |_| onclose.call(()), "关闭" }
                    if complete() || !error().is_empty() {
                        button { class: "button", disabled: busy(), onclick: move |_| onbrowse.call(scope()), "查看已安装" }
                    }
                    if !complete() {
                        button { class: "button primary", disabled: busy() || !online || !trusted(), onclick: submit, "确认下载并安装" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repository_links_and_localization_do_not_trust_arbitrary_urls() {
        assert!(safe_repository("https://github.com/pi-rust/rpi-extension"));
        for value in [
            "javascript:alert(1)",
            "https://github.com.evil.invalid/o/r",
            "https://github.com/o/r/extra",
            "https://github.com/o/..",
        ] {
            assert!(!safe_repository(value));
        }
        assert_eq!(localized("en", "中文", "English", "fallback"), "English");
        assert_eq!(localized("en", "中文", "", "fallback"), "fallback");
    }
}
