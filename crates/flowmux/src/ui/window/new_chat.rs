// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;
use crate::ui::chat_pane::{fill, picker, take_id, OrchestratorPickers, Picker};
use crate::ui::chat_runtime::{self, Catalog, Event, Provider, Settings};
use std::time::Instant;
use tokio::sync::watch;

type CatalogUpdate = Option<Result<Rc<Catalog>, String>>;

#[derive(Default)]
struct CatalogSlot {
    last: Option<(Instant, Rc<Catalog>)>,
    probed: Option<Instant>,
    active: std::rc::Weak<watch::Sender<CatalogUpdate>>,
}

/// Skills, models and access modes can depend on the project. Keep the last
/// directory warm; an open dialog retains its own directory across window switches.
pub(super) struct DirectoryCatalogs {
    cwd: PathBuf,
    agents: [RefCell<CatalogSlot>; Provider::ALL.len()],
}

impl DirectoryCatalogs {
    fn probe(
        self: &Rc<Self>,
        runtime: &tokio::runtime::Handle,
        provider: Provider,
    ) -> watch::Receiver<CatalogUpdate> {
        let mut slot = self.agents[provider as usize].borrow_mut();
        if let Some(active) = slot.active.upgrade().filter(|active| !active.is_closed()) {
            return active.subscribe();
        }
        let (updates, receiver) = watch::channel(None);
        let updates = Rc::new(updates);
        slot.active = Rc::downgrade(&updates);
        let directory = self.clone();
        let handle = runtime.clone();
        let cwd = self.cwd.clone();
        let opening =
            runtime.spawn_blocking(move || chat_runtime::catalog_events(&handle, provider, cwd));
        glib::spawn_future_local(async move {
            let Ok(events) = opening.await else {
                directory.agents[provider as usize].borrow_mut().last = None;
                return;
            };
            loop {
                let event = tokio::select! {
                    biased;
                    () = updates.closed() => return,
                    event = events.recv() => event,
                };
                let result = match event {
                    Ok(Event::Ready(catalog)) => Ok(Rc::new(catalog)),
                    event @ (Err(_) | Ok(Event::Offline(_) | Event::Notice(_))) => {
                        Err(setup_error(event.ok()))
                    }
                    Ok(_) => continue,
                };
                let now = Instant::now();
                {
                    let mut slot = directory.agents[provider as usize].borrow_mut();
                    slot.probed = Some(now);
                    slot.last = result.as_ref().ok().map(|catalog| (now, catalog.clone()));
                }
                updates.send_replace(Some(result));
                return;
            }
        });
        receiver
    }
}

impl WindowController {
    fn catalogs_for(&self, cwd: &std::path::Path) -> Rc<DirectoryCatalogs> {
        let mut cached = self.chat_catalogs.borrow_mut();
        if let Some(directory) = cached.as_ref().filter(|directory| directory.cwd == cwd) {
            return directory.clone();
        }
        let directory = Rc::new(DirectoryCatalogs {
            cwd: cwd.into(),
            agents: Default::default(),
        });
        *cached = Some(directory.clone());
        directory
    }

    async fn warm_chat_catalogs(
        &self,
        runtime: &tokio::runtime::Handle,
        directory: Option<&Rc<DirectoryCatalogs>>,
        selected: Option<Provider>,
        since: Instant,
    ) {
        for provider in Provider::ALL {
            if let Some(directory) = directory {
                if !self
                    .chat_catalogs
                    .borrow()
                    .as_ref()
                    .is_some_and(|current| Rc::ptr_eq(current, directory))
                {
                    return;
                }
            }
            if Some(provider) == selected
                || !self.chat_availability.supports(runtime, provider).await
            {
                continue;
            }
            if let Some(directory) = directory {
                if directory.agents[provider as usize]
                    .borrow()
                    .probed
                    .is_none_or(|at| at < since)
                {
                    let mut updates = directory.probe(runtime, provider);
                    let _ = updates.wait_for(Option::is_some).await;
                }
            }
        }
    }

    pub(crate) fn preload_chat_agents(&self) {
        let controller = self.clone();
        glib::spawn_future_local(async move {
            let Some(runtime) = &controller.tokio_handle else {
                return;
            };
            let pane = controller
                .focused_pane
                .get()
                .filter(|pane| !controller.pane_registry.borrow().is_ssh_pane(*pane));
            let cwd = match pane {
                Some(pane) => controller.chat_setup_directory(pane).await,
                None => None,
            }
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from));
            let directory = cwd.as_deref().map(|cwd| controller.catalogs_for(cwd));
            controller
                .warm_chat_catalogs(runtime, directory.as_ref(), None, Instant::now())
                .await;
        });
    }

    async fn chat_setup_directory(&self, pane: PaneId) -> Option<PathBuf> {
        let is_browser = {
            let registry = self.pane_registry.borrow();
            registry.active_browser(pane).is_some()
                || registry
                    .active_deferred_surface(pane)
                    .is_some_and(|surface| matches!(surface.kind, SurfaceKind::Browser { .. }))
        };
        if is_browser {
            let workspace = self.pane_registry.borrow().workspace_of_pane(pane)?;
            self.store
                .get_workspace(workspace)
                .await
                .and_then(|workspace| workspace.local_root().map(PathBuf::from))
        } else {
            self.file_browser_root_for_pane(pane).await
        }
    }

    /// Add Chat for a new tab in `pane`.
    pub(super) async fn show_new_chat_dialog(&self, pane: PaneId) {
        self.show_chat_setup_dialog(ChatDestination::Pane(pane))
            .await;
    }

    /// New Chat for a new workspace that holds only the chat.
    pub(super) async fn show_new_chat_workspace_dialog(&self) {
        self.show_chat_setup_dialog(ChatDestination::NewWorkspace)
            .await;
    }

    async fn show_chat_setup_dialog(&self, destination: ChatDestination) {
        let (window, source) = match destination {
            ChatDestination::Pane(pane) => {
                let Some(workspace) = self.pane_registry.borrow().workspace_of_pane(pane) else {
                    return;
                };
                if self.pane_registry.borrow().is_ssh_pane(pane)
                    || !self.pane_in_visible_workspace(pane)
                {
                    return;
                }
                (self.workspace_window(workspace), Some((pane, workspace)))
            }
            ChatDestination::NewWorkspace => (self.window.clone(), None),
        };
        if window.visible_dialog().is_some() {
            return;
        }
        let cwd = match destination {
            ChatDestination::Pane(pane) => self.chat_setup_directory(pane).await,
            // Like a new workspace, start where the user was working.
            ChatDestination::NewWorkspace => {
                let focused = self.focused_pane.get().filter(|pane| {
                    !self.pane_registry.borrow().is_ssh_pane(*pane)
                        && self.pane_in_visible_workspace(*pane)
                });
                match focused {
                    Some(pane) => self.chat_setup_directory(pane).await,
                    None => None,
                }
                .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            }
        };
        let Some(runtime) = &self.tokio_handle else {
            self.clipboard_toast
                .show_with_message("Chat runtime unavailable.");
            return;
        };
        let heading = match destination {
            ChatDestination::Pane(_) => "Add Chat",
            ChatDestination::NewWorkspace => "New Chat",
        };
        let dialog = adw::Dialog::new();
        dialog.set_title(heading);
        dialog.set_follows_content_size(true);
        let fields = gtk::Box::new(gtk::Orientation::Vertical, 8);
        fields.set_margin_start(16);
        fields.set_margin_end(16);
        fields.set_margin_top(16);
        fields.set_margin_bottom(16);
        let title = gtk::Label::new(Some(heading));
        title.add_css_class("title-2");
        fields.append(&title);
        let status = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(32)
            .build();
        let loading = gtk::Spinner::builder()
            .spinning(true)
            .valign(gtk::Align::Center)
            .build();
        loading
            .bind_property("spinning", &loading, "visible")
            .sync_create()
            .build();
        let feedback = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        status
            .bind_property("visible", &feedback, "visible")
            .sync_create()
            .build();
        feedback.set_halign(gtk::Align::Center);
        feedback.append(&loading);
        feedback.append(&status);
        fields.append(&feedback);
        let path = gtk::Entry::new();
        crate::ui::popover_pos::keep_text_menu_clicks(&path);
        path.set_width_chars(1);
        path.set_widget_name("flowmux-chat-directory");
        path.set_placeholder_text(Some("Working directory"));
        path.update_property(&[gtk::accessible::Property::Label("Working directory")]);
        if let Some(cwd) = &cwd {
            path.set_text(&cwd.to_string_lossy());
        }
        fields.append(&path);
        let options = gtk::Box::new(gtk::Orientation::Vertical, 8);
        fields.append(&options);
        let retry = gtk::Button::with_label("Retry loading settings");
        retry.set_visible(false);
        fields.append(&retry);
        let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        actions.set_homogeneous(true);
        let cancel = gtk::Button::with_label("Cancel");
        let start = gtk::Button::with_label("Start Chat");
        start.add_css_class("suggested-action");
        start.set_sensitive(false);
        actions.append(&cancel);
        actions.append(&start);
        fields.append(&actions);
        dialog.set_child(Some(
            &gtk::ScrolledWindow::builder()
                .child(&fields)
                .max_content_width(440)
                .max_content_height(530)
                .propagate_natural_width(true)
                .propagate_natural_height(true)
                .build(),
        ));
        let (answered, answers) = async_channel::bounded(1);
        let on_close = answered.clone();
        dialog.connect_closed(move |_| {
            let _ = on_close.try_send(false);
        });
        let weak = dialog.downgrade();
        cancel.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                dialog.close();
            }
        });
        let weak = dialog.downgrade();
        start.connect_clicked(move |_| {
            if let Some(dialog) = weak.upgrade() {
                let _ = answered.try_send(true);
                dialog.close();
            }
        });
        let (changed, changes) = async_channel::bounded(1);
        let changed = {
            let start = start.downgrade();
            move || {
                if let Some(start) = start.upgrade() {
                    start.set_sensitive(false);
                }
                let _ = changed.try_send(());
            }
        };
        path.connect_changed({
            let changed = changed.clone();
            move |_| changed()
        });
        retry.connect_clicked({
            let changed = changed.clone();
            move |_| changed()
        });

        let _native_browser_suspend =
            crate::ui::browser_pane::suspend_native_browser_views_for_window(window.upcast_ref());
        // Present before probing: each agent CLI's `--help` can take seconds.
        status.set_label("Finding chat agents…");
        dialog.present(Some(&window));
        let opened = Instant::now();
        let response = answers.recv();
        tokio::pin!(response);
        let mut providers = Provider::ALL.into_iter();
        let first = loop {
            let Some(provider) = providers.next() else {
                dialog.close();
                show_error_dialog(
                    &window,
                    "No chat agents available",
                    "Install or update a supported agent CLI on this machine to start a chat.",
                )
                .await;
                return;
            };
            tokio::select! {
                biased;
                _ = &mut response => return,
                available = self.chat_availability.supports(runtime, provider) => if available { break provider },
            }
        };
        if let Some((pane, workspace)) = source {
            if !self.pane_in_visible_workspace(pane)
                || self.pane_registry.borrow().workspace_of_pane(pane) != Some(workspace)
            {
                dialog.close();
                return;
            }
        }
        let names = gtk::StringList::new(&[first.name()]);
        let agent = gtk::DropDown::new(Some(names.clone()), None::<gtk::Expression>);
        crate::ui::popover_pos::configure_dropdown(&agent);
        agent.update_property(&[gtk::accessible::Property::Label("AI agent")]);
        fields.insert_child_after(&agent, Some(&feedback));
        agent.connect_selected_notify(move |_| changed());

        let remaining_names = async {
            for provider in providers {
                if self.chat_availability.supports(runtime, provider).await {
                    names.append(provider.name());
                }
            }
        };
        let setup = async {
            let mut previous_path = path.text();
            let chosen = 'reload: loop {
                clear_options(&options);
                start.set_sensitive(false);
                loading.start();
                status.set_visible(true);
                retry.set_visible(false);
                let text = path.text();
                if previous_path != text {
                    previous_path = text.clone();
                    status.set_label("Checking working directory…");
                    tokio::select! {
                        biased;
                        _ = &mut response => return,
                        _ = changes.recv() => continue,
                        _ = glib::timeout_future(std::time::Duration::from_millis(300)) => {},
                    }
                }
                let initial = cwd.clone();
                let checking =
                    gtk::gio::spawn_blocking(move || chat_directory(&text, initial.as_deref()));
                let directory = tokio::select! {
                    biased;
                    _ = &mut response => return,
                    _ = changes.recv() => continue,
                    result = checking => result.ok().flatten(),
                };
                let Some(directory) = directory else {
                    loading.stop();
                    status.set_label("Choose an existing working directory.");
                    tokio::select! {
                        _ = changes.recv() => continue,
                        _ = &mut response => return,
                    }
                };
                let Some(provider) = names
                    .string(agent.selected())
                    .and_then(|name| Provider::parse(&name))
                else {
                    return;
                };
                status.set_label("Loading agent settings…");
                let catalogs = self.catalogs_for(&directory);
                let mut updates = catalogs.probe(runtime, provider);
                let mut fields = catalogs.agents[provider as usize]
                    .borrow()
                    .last
                    .clone()
                    .map(|(_, catalog)| {
                        ChatSetupOptions::new(&start, &status, &options, catalog, None)
                    });
                loading.set_spinning(fields.is_none());
                let warm =
                    self.warm_chat_catalogs(runtime, Some(&catalogs), Some(provider), opened);
                tokio::pin!(warm);
                let mut refreshed = updates.borrow().is_some();
                let mut warmed = false;
                loop {
                    tokio::select! {
                        biased;
                        _ = changes.recv() => continue 'reload,
                        answer = &mut response => {
                            let choice = if answer == Ok(true) {
                                fields.map(|fields| {
                                    (
                                        provider,
                                        directory,
                                        (*fields.catalog).clone(),
                                        fields.settings(),
                                    )
                                })
                            } else {
                                None
                            };
                            break 'reload choice;
                        }
                        update = updates.changed(), if !refreshed => {
                            loading.stop();
                            refreshed = true;
                            let update = update.ok().and_then(|_| updates.borrow_and_update().clone());
                            match update {
                                Some(Ok(catalog)) => {
                                    if fields.as_ref().is_none_or(|old| !old.same_choices(&catalog)) {
                                        clear_options(&options);
                                        fields = Some(ChatSetupOptions::new(&start, &status, &options, catalog, fields.as_deref()));
                                    }
                                }
                                error => {
                                    if fields.is_none() {
                                        clear_options(&options);
                                        start.set_sensitive(false);
                                        status.set_label(&error.and_then(Result::err).unwrap_or_else(|| setup_error(None)));
                                        status.set_visible(true);
                                    }
                                    retry.set_visible(true);
                                }
                            }
                        }
                        () = &mut warm, if !warmed && refreshed => warmed = true,
                    }
                }
            };
            if let Some((provider, directory, catalog, settings)) = chosen {
                let agent = provider.name().to_string();
                let chat = match destination {
                    ChatDestination::Pane(pane) if self.pane_in_visible_workspace(pane) => {
                        self.add_chat_surface(pane, agent, directory, None).await
                    }
                    ChatDestination::Pane(_) => None,
                    ChatDestination::NewWorkspace => {
                        self.add_chat_workspace(agent, directory).await
                    }
                };
                if let Some(chat) = chat {
                    chat.connect_started(catalog, settings);
                }
            }
        };
        tokio::pin!(setup);
        tokio::select! {
            biased;
            () = &mut setup => {},
            () = remaining_names => setup.await,
        }
    }

    pub(super) async fn add_chat_surface(
        &self,
        pane: PaneId,
        agent: String,
        cwd: PathBuf,
        history: Option<SurfaceId>,
    ) -> Option<crate::ui::chat_pane::ChatPane> {
        if history.is_none() && !chat_directory_exists(&cwd).await {
            self.clipboard_toast
                .show_with_message("The chat working directory no longer exists.");
            return None;
        }
        let previous = self.pane_registry.borrow().active_surface(pane);
        let Some((workspace, surface)) = self
            .store
            .add_chat_surface_to_pane(pane, agent, cwd, history)
            .await
        else {
            self.clipboard_toast
                .show_with_message("The chat pane is no longer available.");
            return None;
        };
        if let Err(error) = self
            .attach_or_rerender_surface(workspace, pane, surface, previous)
            .await
        {
            self.store.close_surface(pane, surface).await;
            self.clipboard_toast.show_with_message(&error);
            return None;
        }
        self.pane_registry.borrow().chats.get(&surface).cloned()
    }

    /// Open a chat as the only tab of a new workspace in `cwd`.
    pub(super) async fn add_chat_workspace(
        &self,
        agent: String,
        cwd: PathBuf,
    ) -> Option<crate::ui::chat_pane::ChatPane> {
        if !chat_directory_exists(&cwd).await {
            self.clipboard_toast
                .show_with_message("The chat working directory no longer exists.");
            return None;
        }
        let (workspace, pane, surface) = self.store.create_chat_workspace(agent, cwd).await;
        let ws = self.store.get_workspace(workspace).await?;
        self.render_workspace(&ws);
        self.activate_workspace_at(workspace, Some((pane, Some(surface))))
            .await;
        self.pane_registry.borrow().chats.get(&surface).cloned()
    }
}

/// Where Start Chat puts the chat.
#[derive(Clone, Copy)]
enum ChatDestination {
    /// A new tab in this local pane.
    Pane(PaneId),
    /// The only tab of a new workspace in the chat's working directory.
    NewWorkspace,
}

struct ChatSetupOptions {
    start: gtk::Button,
    catalog: Rc<Catalog>,
    model: Picker,
    orchestrator: OrchestratorPickers,
    effort: Picker,
    effort_label: gtk::Label,
    access: Picker,
    access_detail: gtk::Label,
    confirm: gtk::CheckButton,
}

impl ChatSetupOptions {
    fn new(
        start: &gtk::Button,
        status: &gtk::Label,
        fields: &gtk::Box,
        catalog: Rc<Catalog>,
        previous: Option<&Self>,
    ) -> Rc<Self> {
        let model = picker("Model");
        let effort = picker("Reasoning effort");
        let access = picker("Access");
        let prior = previous.map(Self::settings).unwrap_or_default();
        fill(
            &access,
            &catalog.access,
            "Agent default",
            prior.access.as_deref(),
        );
        let model_label = chat_field(fields, &model.widget, "Model");
        let orchestrator = OrchestratorPickers::new(fields);
        let models = orchestrator.setup(
            &catalog,
            prior.model.as_deref(),
            prior.orchestrator.as_deref(),
        );
        fill(&model, &models, "Agent default", prior.model.as_deref());
        let effort_label = chat_field(fields, &effort.widget, "Reasoning effort");
        let access_label = chat_field(fields, &access.widget, "Access");
        model_label.set_visible(!catalog.models.choices.is_empty());
        model.widget.set_visible(model_label.get_visible());
        access_label.set_visible(!catalog.access.choices.is_empty());
        access.widget.set_visible(access_label.get_visible());
        let access_detail = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(30)
            .build();
        access_detail.add_css_class("dim-label");
        fields.append(&access_detail);
        let confirm = gtk::CheckButton::new();
        let caption = gtk::Label::builder()
            .label("Allow this access for this chat")
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(28)
            .build();
        confirm.set_child(Some(&caption));
        confirm.update_property(&[gtk::accessible::Property::Label(
            "Allow this access for this chat",
        )]);
        fields.append(&confirm);
        let has_effort = !catalog
            .efforts_for(take_id(&model).as_deref())
            .choices
            .is_empty();
        status.set_label("This agent uses its configured defaults.");
        status
            .set_visible(!(model_label.get_visible() || access_label.get_visible() || has_effort));
        let this = Rc::new(Self {
            start: start.clone(),
            catalog,
            model,
            orchestrator,
            effort,
            effort_label,
            access,
            access_detail,
            confirm,
        });
        let weak = Rc::downgrade(&this);
        this.model.widget.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.update_effort();
            }
        });
        let weak = Rc::downgrade(&this);
        this.effort.widget.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.update_start();
            }
        });
        let weak = Rc::downgrade(&this);
        this.access.widget.connect_selected_notify(move |_| {
            if let Some(this) = weak.upgrade() {
                this.update_access();
            }
        });
        let weak = Rc::downgrade(&this);
        this.confirm.connect_toggled(move |_| {
            if let Some(this) = weak.upgrade() {
                this.update_start();
            }
        });
        this.update_effort();
        this.update_access();
        if prior.model == take_id(&this.model) {
            if let Some(index) = this
                .catalog
                .efforts_for(prior.model.as_deref())
                .choices
                .iter()
                .position(|choice| Some(&choice.id) == prior.effort.as_ref())
            {
                this.effort.widget.set_selected(index as u32);
            }
        }
        if prior.confirmed_access && previous.and_then(Self::access_choice) == this.access_choice()
        {
            this.confirm.set_active(true);
        }
        this
    }

    fn same_choices(&self, catalog: &Catalog) -> bool {
        self.catalog.models == catalog.models
            && self.catalog.orchestrator == catalog.orchestrator
            && self.catalog.access == catalog.access
            && self.catalog.efforts == catalog.efforts
            && self.catalog.model_efforts == catalog.model_efforts
    }

    fn update_effort(&self) {
        let model = take_id(&self.model);
        self.orchestrator.show_for(model.as_deref());
        let menu = self.catalog.efforts_for(model.as_deref());
        let required = !menu.choices.is_empty();
        fill(&self.effort, menu, "Agent default", None);
        if required {
            let labels = self
                .effort
                .widget
                .model()
                .and_downcast::<gtk::StringList>()
                .unwrap();
            let index = labels.n_items();
            labels.append("Choose reasoning effort");
            self.effort.widget.set_selected(index);
        }
        self.effort.widget.set_visible(required);
        self.effort_label.set_visible(required);
        self.update_start();
    }

    fn access_choice(&self) -> Option<&chat_runtime::Choice> {
        let id = take_id(&self.access)?;
        self.catalog
            .access
            .choices
            .iter()
            .find(|choice| choice.id == id)
    }

    fn update_access(&self) {
        let choice = self.access_choice();
        let description = choice.map_or("", |choice| choice.description.as_str());
        self.access_detail.set_label(description);
        self.access_detail.set_visible(!description.is_empty());
        self.confirm.set_active(false);
        self.confirm
            .set_visible(choice.is_some_and(chat_runtime::starts_with_elevated_access));
        self.update_start();
    }

    fn update_start(&self) {
        self.start.set_sensitive(
            (!self.effort.widget.get_visible() || take_id(&self.effort).is_some())
                && (!self.confirm.get_visible() || self.confirm.is_active()),
        );
    }

    fn settings(&self) -> Settings {
        Settings {
            model: self.orchestrator.model(take_id(&self.model)),
            orchestrator: self.orchestrator.selected(),
            effort: take_id(&self.effort),
            access: take_id(&self.access),
            confirmed_access: self.confirm.get_visible() && self.confirm.is_active(),
            ..Settings::default()
        }
    }
}

fn clear_options(options: &gtk::Box) {
    while let Some(child) = options.first_child() {
        options.remove(&child);
    }
}

fn setup_error(event: Option<Event>) -> String {
    match event {
        Some(Event::Offline(error) | Event::Notice(error)) => error,
        _ => "The agent connection ended during setup.".into(),
    }
}

fn chat_field(fields: &gtk::Box, widget: &gtk::DropDown, title: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(title).xalign(0.0).build();
    fields.append(&label);
    fields.append(widget);
    label
}

pub(super) async fn chat_directory_exists(path: &std::path::Path) -> bool {
    let path = path.to_path_buf();
    gtk::gio::spawn_blocking(move || path.is_dir())
        .await
        .unwrap_or(false)
}

fn chat_directory(text: &str, initial: Option<&std::path::Path>) -> Option<PathBuf> {
    if let Some(initial) = initial.filter(|initial| initial.to_string_lossy() == text) {
        return initial.is_dir().then(|| initial.to_path_buf());
    }
    let path = std::path::Path::new(text);
    let home = text
        .strip_prefix('~')
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
        .zip(std::env::var_os("HOME"));
    let path = if let Some((rest, home)) = home {
        PathBuf::from(home).join(rest.trim_start_matches('/'))
    } else if path.is_absolute() {
        path.to_path_buf()
    } else if !text.is_empty() {
        initial?.join(path)
    } else {
        return None;
    };
    path.canonicalize().ok().filter(|path| path.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_directory_resolves_paths_from_the_source_pane() {
        let root = tempfile::tempdir().unwrap();
        let subdir = root.path().join("한글 folder");
        std::fs::create_dir(&subdir).unwrap();
        assert_eq!(
            chat_directory("한글 folder", Some(root.path())),
            Some(subdir.canonicalize().unwrap())
        );
        assert_eq!(chat_directory("missing", Some(root.path())), None);
        assert_eq!(chat_directory("", Some(root.path())), None);
        // A leading tilde is the home folder, not a folder of that name in the pane's.
        let home = std::env::var_os("HOME").map(PathBuf::from);
        assert_eq!(
            chat_directory("~", Some(root.path())),
            home.and_then(|home| home.canonicalize().ok())
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[gtk::test]
    async fn workspace_menu_chat_opens_a_workspace_with_only_the_chat() {
        let root = tempfile::tempdir().unwrap();
        let cwd = root.path().canonicalize().unwrap();
        let (controller, workspace, pane) = super::super::tests::build_single_workspace_controller(
            "com.flowmux.App.UiTest.NewChatWorkspace",
        )
        .await;
        // Agents' New Agent keeps adding to the focused pane.
        let (bridge, rx) = Bridge::new();
        crate::keybindings::install_actions(&controller, bridge);
        WidgetExt::activate_action(&controller.window, "win.new-agent", None).unwrap();
        assert!(matches!(
            rx.recv().await.unwrap(),
            GtkCommand::NewAgent {
                new_workspace: false
            }
        ));

        let chat = controller
            .add_chat_workspace("Codex".into(), cwd.clone())
            .await
            .expect("the chat opens in its new workspace");
        let workspaces = controller.store.list_workspaces().await;
        assert_eq!(workspaces.len(), 2);
        let created = *workspaces.iter().find(|id| **id != workspace).unwrap();
        assert_eq!(controller.visible_workspace(), Some(created));
        let model = controller.store.get_workspace(created).await.unwrap();
        assert_eq!(model.local_root(), Some(cwd.as_path()));
        let mut leaves = Vec::new();
        model.surfaces[0]
            .root_pane
            .for_each_leaf(|leaf| leaves.push(leaf));
        let [chat_pane] = leaves[..] else {
            panic!("a chat workspace has one pane: {leaves:?}")
        };
        let Some(PaneContent::Tabs { surfaces, active }) =
            model.surfaces[0].root_pane.find_leaf_content(chat_pane)
        else {
            panic!("the chat pane is tabbed")
        };
        assert_eq!(surfaces.len(), 1, "no starter terminal tab");
        assert!(matches!(
            &surfaces[0].kind,
            SurfaceKind::Chat { agent, cwd: path, .. } if agent == "Codex" && *path == cwd
        ));
        {
            let registry = controller.pane_registry.borrow();
            assert_eq!(registry.workspace_of_pane(chat_pane), Some(created));
            assert_eq!(registry.pane_for_surface(active), Some(chat_pane));
            assert!(registry.chats.contains_key(&active));
            assert!(registry.active_terminal(chat_pane).is_none());
        }
        assert!(!chat.runs());
        // The pane that had focus keeps only its own tab.
        assert_eq!(controller.store.tab_count_in_pane(pane).await, Some(1));

        // A directory removed while the dialog was open creates nothing.
        let missing = cwd.join("removed");
        assert!(controller
            .add_chat_workspace("Codex".into(), missing)
            .await
            .is_none());
        assert_eq!(controller.store.list_workspaces().await.len(), 2);
        controller.window.destroy();
    }

    #[test]
    fn failed_background_probe_sets_probed_timestamp_without_caching_catalog() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("nonexistent-directory");
        let opened = Instant::now();
        // GTK tests run the default context on another thread; a future of this thread there
        // would be polled by theirs. The probe's task goes to a context of this test.
        let context = gtk::glib::MainContext::new();
        context
            .with_thread_default(|| {
                context.block_on(async {
                    let catalogs = Rc::new(DirectoryCatalogs {
                        cwd: missing,
                        agents: Default::default(),
                    });
                    let mut updates = catalogs.probe(rt.handle(), Provider::Gemini);
                    let result = updates.wait_for(Option::is_some).await.unwrap().clone();
                    assert!(result.unwrap().is_err());
                    let slot = catalogs.agents[Provider::Gemini as usize].borrow();
                    assert!(slot.last.is_none());
                    assert!(slot.probed.is_some_and(|at| at >= opened));
                })
            })
            .unwrap();
    }
}
