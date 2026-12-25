// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use cosmic::app::cosmic::Cosmic;
use cosmic::app::{Core, Task, Template, WindowType, context_drawer};
use cosmic::cosmic_config::ConfigSet;
use cosmic::iced::core::SmolStr;
use cosmic::iced::core::widget::operation;
use cosmic::iced::futures::{self, SinkExt};
use cosmic::iced::keyboard::key::{Named, Physical};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers};
use cosmic::iced::platform_specific::shell::{self as iced_winit, SurfaceIdWrapper};
use cosmic::iced::widget::scrollable;
use cosmic::iced::widget::scrollable::AbsoluteOffset;
use cosmic::iced::{self, Alignment, Event, Length, Subscription, event, mouse, stream, window};
use cosmic::widget::menu::key_bind::Modifier;
use cosmic::widget::menu::{Action as MenuAction, KeyBind};
use cosmic::widget::{self, Operation, segmented_button};
use cosmic::{Application, ApplicationExt, Element, cosmic_config, cosmic_theme, executor, theme};
use mime_guess::{Mime, mime};
use notify_debouncer_full::notify::{self, RecommendedWatcher};
use notify_debouncer_full::{DebouncedEvent, Debouncer, RecommendedCache, new_debouncer};
use recently_used_xbel::update_recently_used;
use rustc_hash::{FxHashMap, FxHashSet};
use std::any::TypeId;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::{self, Instant};
use std::{fmt, fs};

use crate::app::{
    Action, ContextPage, Message as AppMessage, PreviewItem, PreviewKind, REPLACE_BUTTON_ID,
    wmde_drive_tooltip, wmde_scan_drives,
};
use crate::config::{
    Config, DialogConfig, State, TIME_CONFIG_ID, ThumbCfg, TimeConfig, TypeToSearch,
};
use crate::item::{Item, ItemMetadata, folder_icon_symbolic};
use crate::key_bind::key_binds;
use crate::localize::LANGUAGE_SORTER;
use crate::location::{Location, SearchLocation};
use crate::mounter::{
    MOUNTERS, MounterAuth, MounterItem, MounterItems, MounterKey, MounterMessage,
};
use crate::tab::{self, HeadingOptions, Tab};
use crate::zoom::{zoom_in_view, zoom_out_view, zoom_to_default};
use crate::{fl, home_dir, menu, mime_icon};
use cosmic::wmde_sidebar as sidebar;

/// WMDE: the window a file or a folder is chosen in.
const DIALOG_WINDOW: WindowType = WindowType::Template(Template::FilePicker);

#[derive(Clone, Debug)]
pub struct DialogMessage(cosmic::Action<Message>);

#[derive(Clone, Debug)]
pub enum DialogResult {
    Cancel,
    Open(Vec<PathBuf>),
}

#[derive(Clone, Debug)]
pub enum DialogKind {
    OpenFile,
    OpenFolder,
    OpenMultipleFiles,
    OpenMultipleFolders,
    SaveFile { filename: String },
}

impl DialogKind {
    pub fn title(&self) -> String {
        match self {
            // WMDE: one "Open" title for files, as in Windows, whether or not several can be
            // picked. The upstream keys stay untouched so Weblate merges stay clean.
            Self::OpenFile | Self::OpenMultipleFiles => fl!("wmde-open-title"),
            Self::OpenFolder => fl!("open-folder"),
            Self::OpenMultipleFolders => fl!("open-multiple-folders"),
            Self::SaveFile { .. } => fl!("save-file"),
        }
    }

    pub fn accept_label(&self) -> String {
        match self {
            Self::SaveFile { .. } => fl!("save"),
            _ => fl!("open"),
        }
    }

    pub const fn is_dir(&self) -> bool {
        matches!(self, Self::OpenFolder | Self::OpenMultipleFolders)
    }

    pub const fn multiple(&self) -> bool {
        matches!(self, Self::OpenMultipleFiles | Self::OpenMultipleFolders)
    }

    pub const fn save(&self) -> bool {
        matches!(self, Self::SaveFile { .. })
    }
}

#[derive(Clone, Debug)]
pub struct DialogChoiceOption {
    pub id: String,
    pub label: String,
}

impl AsRef<str> for DialogChoiceOption {
    fn as_ref(&self) -> &str {
        &self.label
    }
}

#[derive(Clone, Debug)]
pub enum DialogChoice {
    CheckBox {
        id: String,
        label: String,
        value: bool,
    },
    ComboBox {
        id: String,
        label: String,
        options: Vec<DialogChoiceOption>,
        selected: Option<usize>,
    },
}

#[derive(Clone, Debug)]
pub enum DialogFilterPattern {
    Glob(String),
    Mime(String),
}

#[derive(Clone, Debug)]
pub struct DialogFilter {
    pub label: String,
    pub patterns: Vec<DialogFilterPattern>,
}

impl AsRef<str> for DialogFilter {
    fn as_ref(&self) -> &str {
        &self.label
    }
}

#[derive(Clone, Debug)]
pub struct DialogLabelSpan {
    pub text: String,
    pub underline: bool,
}

#[derive(Clone, Debug)]
pub struct DialogLabel {
    pub spans: Vec<DialogLabelSpan>,
    pub key_bind_opt: Option<KeyBind>,
}

impl<T: AsRef<str>> From<T> for DialogLabel {
    fn from(text: T) -> Self {
        let mut spans = Vec::<DialogLabelSpan>::new();
        let mut key_bind_opt = None;
        let mut next_underline = false;
        for c in text.as_ref().chars() {
            let underline = next_underline;
            next_underline = false;

            if c == '_' && !underline {
                next_underline = true;
                continue;
            }

            if underline && key_bind_opt.is_none() {
                key_bind_opt = Some(KeyBind {
                    modifiers: vec![Modifier::Alt],
                    key: Key::Character(c.to_lowercase().to_string().into()),
                });
            }

            if let Some(span) = spans.last_mut()
                && underline == span.underline
            {
                span.text.push(c);
                continue;
            }

            spans.push(DialogLabelSpan {
                text: String::from(c),
                underline,
            });
        }

        Self {
            spans,
            key_bind_opt,
        }
    }
}

impl<'a, M: Clone + 'static> From<&'a DialogLabel> for Element<'a, M> {
    fn from(label: &'a DialogLabel) -> Self {
        let mut iced_spans: Vec<cosmic::iced::core::text::Span<'_, ()>> =
            Vec::with_capacity(label.spans.len());
        for span in &label.spans {
            iced_spans.push(cosmic::iced::widget::span(&span.text).underline(span.underline));
        }
        cosmic::iced::widget::rich_text(iced_spans).into()
    }
}

pub struct DialogSettings {
    app_id: String,
    kind: DialogKind,
    path_opt: Option<PathBuf>,
    parent: Option<window::Id>,
    foreign_parent: Option<String>,
}

impl DialogSettings {
    pub fn new() -> Self {
        Default::default()
    }

    pub fn app_id(mut self, app_id: String) -> Self {
        self.app_id = app_id;
        self
    }

    pub fn kind(mut self, kind: DialogKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn path(mut self, path: PathBuf) -> Self {
        self.path_opt = Some(path);
        self
    }

    /// WMDE: the window that opens the dialog, open in the same process. The dialog window
    /// becomes its modal child, and the compositor centres it on that window. With `None` the
    /// compositor places it as any new window.
    pub fn parent(mut self, parent: Option<window::Id>) -> Self {
        self.parent = parent;
        self
    }

    /// WMDE: the window of another program that opens the dialog, as a portal request's
    /// `parent_window` names it (`wayland:<handle>` from xdg-foreign). The dialog window
    /// becomes its modal child, as with [`Self::parent`], which wins when both are given. An
    /// `x11:` window or an empty string leaves the placement to the compositor.
    pub fn foreign_parent(mut self, parent_window: Option<String>) -> Self {
        self.foreign_parent = parent_window;
        self
    }
}

impl Default for DialogSettings {
    fn default() -> Self {
        Self {
            app_id: App::APP_ID.to_string(),
            kind: DialogKind::OpenFile,
            path_opt: None,
            parent: None,
            foreign_parent: None,
        }
    }
}

pub struct Dialog<M> {
    cosmic: Cosmic<App>,
    mapper: fn(DialogMessage) -> M,
    on_result: Box<dyn Fn(DialogResult) -> M>,
    // WMDE: the title the program was last told, see `share_title`.
    shared_title: String,
}

impl<M: Send + 'static> Dialog<M> {
    pub fn new(
        dialog_settings: DialogSettings,
        mapper: fn(DialogMessage) -> M,
        on_result: impl Fn(DialogResult) -> M + 'static,
    ) -> (Self, Task<M>) {
        //TODO: only do this once somehow?
        crate::localize::localize();

        let (config_handler, config) = Config::load();
        let (state_handler, state) = State::load();

        let mut settings = DIALOG_WINDOW.settings(&dialog_settings.app_id);

        #[cfg(target_os = "linux")]
        {
            // The modal hint goes out only with a parent that resolves.
            settings.platform_specific.modal =
                dialog_settings.parent.is_some() || dialog_settings.foreign_parent.is_some();
            settings.platform_specific.parent = dialog_settings.parent;
            settings.platform_specific.foreign_parent = dialog_settings.foreign_parent;
        }

        let (window_id, window_command) = window::open(settings);

        let mut core = Core::default();
        core.set_main_window_id(Some(window_id));
        let flags = Flags {
            kind: dialog_settings.kind,
            path_opt: dialog_settings.path_opt.as_ref().and_then(|path| {
                match fs::canonicalize(path) {
                    Ok(ok) => Some(ok),
                    Err(err) => {
                        log::warn!("failed to canonicalize {}: {}", path.display(), err);
                        None
                    }
                }
            }),
            window_id,
            config_handler,
            config,
            state_handler,
            state,
        };

        let (cosmic, cosmic_command) = Cosmic::<App>::init((core, flags));
        (
            Self {
                cosmic,
                mapper,
                on_result: Box::new(on_result),
                shared_title: String::new(),
            },
            Task::batch([
                window_command.map(move |_id| {
                    cosmic::action::app(mapper(DialogMessage(cosmic::action::app(
                        Message::WindowOpened,
                    ))))
                }),
                cosmic_command
                    .map(DialogMessage)
                    .map(move |message| cosmic::action::app(mapper(message))),
            ]),
        )
    }

    pub fn set_title(&mut self, title: impl Into<String>) -> Task<M> {
        let mapper = self.mapper;
        self.cosmic.app.title = title.into();
        let command = self
            .cosmic
            .app
            .update_title()
            .map(DialogMessage)
            .map(move |message| cosmic::action::app(mapper(message)));
        Task::batch([command, self.share_title()])
    }

    /// WMDE: tells the program the title of the dialog's window when it has changed.
    ///
    /// The runtime asks the `Core` of the program for the title of every window, and the dialog
    /// has a `Core` of its own. `new` does not send the title: `set_title` right after it would
    /// race with the default one.
    fn share_title(&mut self) -> Task<M> {
        let title = &self.cosmic.app.title;
        if *title == self.shared_title {
            return Task::none();
        }
        self.shared_title.clone_from(title);
        Task::done(cosmic::Action::Cosmic(cosmic::app::Action::WindowTitle(
            self.cosmic.app.flags.window_id,
            title.clone(),
        )))
    }

    pub fn set_accept_label(&mut self, accept_label: impl AsRef<str>) {
        self.cosmic.app.accept_label = DialogLabel::from(accept_label);
    }

    pub fn choices(&self) -> &[DialogChoice] {
        &self.cosmic.app.choices
    }

    pub fn set_choices(&mut self, choices: impl Into<Vec<DialogChoice>>) {
        self.cosmic.app.choices = choices.into();
    }

    pub fn filters(&self) -> (&[DialogFilter], Option<usize>) {
        (&self.cosmic.app.filters, self.cosmic.app.filter_selected)
    }

    pub fn set_filters(
        &mut self,
        filters: impl Into<Vec<DialogFilter>>,
        filter_selected: Option<usize>,
    ) -> Task<M> {
        let mapper = self.mapper;
        self.cosmic.app.filters = filters.into();
        self.cosmic.app.filter_selected = filter_selected;
        self.cosmic
            .app
            .rescan_tab(None)
            .map(DialogMessage)
            .map(move |message| cosmic::action::app(mapper(message)))
    }

    pub fn subscription(&self) -> Subscription<M> {
        self.cosmic
            .subscription()
            .map(DialogMessage)
            .with(self.mapper)
            .map(|(mapper, message)| mapper(message))
    }

    pub fn update(&mut self, message: DialogMessage) -> Task<M> {
        let mapper = self.mapper;
        let command = self
            .cosmic
            .update(message.0)
            .map(DialogMessage)
            .map(move |message| cosmic::action::app(mapper(message)));
        let command = Task::batch([command, self.share_title()]);
        if let Some(result) = self.cosmic.app.result_opt.take() {
            #[cfg(feature = "wayland")]
            if !self.cosmic.surface_views.is_empty() {
                log::debug!("waiting for surfaces to close...");
                let mut tasks = Vec::new();
                for id in self.cosmic.surface_views.iter() {
                    match id.1.1 {
                        SurfaceIdWrapper::Window(id) => {
                            tasks.push(window::close::<M>(id).discard());
                        }
                        SurfaceIdWrapper::LayerSurface(id) => {
                            tasks.push(iced_winit::wayland::commands::layer_surface::destroy_layer_surface::<M>(id).discard());
                        }
                        SurfaceIdWrapper::Popup(id) => {
                            tasks.push(
                                iced_winit::wayland::commands::popup::destroy_popup::<M>(id)
                                    .discard(),
                            );
                        }
                        SurfaceIdWrapper::Subsurface(id) => {
                            tasks.push(
                                iced_winit::wayland::commands::subsurface::destroy_subsurface::<M>(
                                    id,
                                )
                                .discard(),
                            );
                        }
                        _ => {}
                    }
                }
                let on_result_message = (self.on_result)(result);

                tasks.push(Task::future(async move {
                    cosmic::action::app(on_result_message)
                }));
                tasks.push(command);
                return Task::batch(tasks);
            }
            let on_result_message = (self.on_result)(result);

            Task::batch([
                command,
                Task::future(async move { cosmic::action::app(on_result_message) }),
            ])
        } else {
            command
        }
    }

    pub fn view(&self, window_id: window::Id) -> Element<'_, M> {
        self.cosmic
            .view(window_id)
            .map(DialogMessage)
            .map(self.mapper)
    }

    pub const fn window_id(&self) -> window::Id {
        self.cosmic.app.flags.window_id
    }

    #[cfg(feature = "wayland")]
    pub fn contains_surface(&self, id: &window::Id) -> bool {
        self.cosmic.surface_views.contains_key(id)
    }
}

#[derive(Clone, Debug)]
enum DialogPage {
    NewFolder { parent: PathBuf, name: String },
    Replace { filename: String },
    // WMDE: the name typed in the open dialog leads nowhere.
    WmdeNotFound { name: String },
    // WMDE: a volume picked in the sidebar asks for a password (an encrypted stick).
    WmdeMountAuth(MounterAuth, tokio::sync::mpsc::Sender<MounterAuth>),
    // WMDE: a volume picked in the sidebar could not be mounted.
    WmdeMountError { error: String },
}

#[derive(Clone, Debug)]
struct Flags {
    kind: DialogKind,
    path_opt: Option<PathBuf>,
    window_id: window::Id,
    #[allow(dead_code)]
    config_handler: Option<cosmic_config::Config>,
    config: Config,
    state_handler: Option<cosmic_config::Config>,
    state: State,
}

/// Messages that are used specifically by our [`App`].
#[derive(Clone, Debug)]
enum Message {
    None,
    Cancel,
    Choice(usize, usize),
    CloseRequested(window::Id),
    Config(Config),
    DialogCancel,
    DialogComplete,
    DialogUpdate(DialogPage),
    Escape,
    Filename(String),
    Filter(usize),
    Key(Modifiers, Key, Physical, Option<SmolStr>),
    ModifiersChanged(Modifiers),
    MounterItems(MounterKey, MounterItems),
    Mouse(window::Id, mouse::Button),
    NewFolder,
    NotifyEvents(Vec<DebouncedEvent>),
    NotifyWatcher(WatcherWrapper),
    Open,
    Preview,
    Save(bool),
    ScrollTab(i16),
    SearchActivate,
    SearchClear,
    SearchInput(String),
    Surface(cosmic::surface::Action<Message>),
    /// WMDE: the window of the dialog is there and can be given the keyboard.
    WindowOpened,
    #[allow(clippy::enum_variant_names)]
    TabMessage(tab::Message),
    TabRescan(Location, Option<Box<Item>>, Vec<Item>, Option<Vec<PathBuf>>),
    TabView(tab::View),
    TimeConfigChange(TimeConfig),
    ToggleFoldersFirst,
    ToggleShowHidden,
    // WMDE: unmount the drive whose FUSE path this is, from the sidebar's eject button.
    WmdeEject(PathBuf),
    // WMDE: mount an unmounted volume picked in the sidebar; its result and its password
    // request come back from the mounter.
    WmdeMount(MounterKey, MounterItem),
    WmdeMountAuth(MounterAuth, tokio::sync::mpsc::Sender<MounterAuth>),
    WmdeMountResult(MounterItem, Result<bool, String>),
    ZoomDefault,
    ZoomIn,
    ZoomOut,
}

impl From<AppMessage> for Message {
    fn from(app_message: AppMessage) -> Self {
        match app_message {
            AppMessage::None => Self::None,
            AppMessage::Preview(_entity_opt) => Self::Preview,
            AppMessage::SearchActivate => Self::SearchActivate,
            AppMessage::ScrollTab(scroll_speed) => Self::ScrollTab(scroll_speed),
            AppMessage::TabMessage(_entity_opt, tab_message) => Self::TabMessage(tab_message),
            AppMessage::TabView(_entity_opt, view) => Self::TabView(view),
            AppMessage::ToggleFoldersFirst => Self::ToggleFoldersFirst,
            AppMessage::ToggleShowHidden => Self::ToggleShowHidden,
            AppMessage::ZoomDefault(_entity_opt) => Self::ZoomDefault,
            AppMessage::ZoomIn(_entity_opt) => Self::ZoomIn,
            AppMessage::ZoomOut(_entity_opt) => Self::ZoomOut,
            AppMessage::NewItem(_entity_opt, true) => Self::NewFolder,
            AppMessage::Surface(action) => Self::Surface(action.map(Self::from)),
            unsupported => {
                log::warn!("{unsupported:?} not supported in dialog mode");
                Self::None
            }
        }
    }
}

pub struct MounterData(MounterKey, MounterItem);

struct WatcherWrapper {
    watcher_opt: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
}

impl Clone for WatcherWrapper {
    fn clone(&self) -> Self {
        Self { watcher_opt: None }
    }
}

impl fmt::Debug for WatcherWrapper {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WatcherWrapper").finish()
    }
}

impl PartialEq for WatcherWrapper {
    fn eq(&self, _other: &Self) -> bool {
        false
    }
}

/// The [`App`] stores application-specific state.
struct App {
    core: Core,
    flags: Flags,
    title: String,
    accept_label: DialogLabel,
    choices: Vec<DialogChoice>,
    context_page: ContextPage,
    dialog_pages: VecDeque<DialogPage>,
    dialog_text_input: widget::Id,
    filters: Vec<DialogFilter>,
    filter_selected: Option<usize>,
    filename_id: widget::Id,
    // WMDE: the name was typed into since the folder was opened. The end of a scan does not
    // select it then: the next letter would replace what is typed.
    filename_typed: bool,
    // WMDE: the name or path in the file name box of the open dialog. The kind has nowhere to
    // keep it: DialogKind::OpenFile carries no data, and changing it breaks the portal API.
    wmde_open_name: String,
    modifiers: Modifiers,
    mounter_items: FxHashMap<MounterKey, MounterItems>,
    nav_model: segmented_button::SingleSelectModel,
    // WMDE: cached disk usage (total bytes, free bytes) per drive path, exactly as the main
    // window does it - refreshed on mount changes, never stat-ed from a render.
    wmde_disk_usage: HashMap<PathBuf, (u64, u64)>,
    wmde_local_disks: Vec<crate::local_disks::LocalDisk>,
    result_opt: Option<DialogResult>,
    search_id: widget::Id,
    tab: Tab,
    key_binds: HashMap<KeyBind, Action>,
    watcher_opt: Option<(
        Debouncer<RecommendedWatcher, RecommendedCache>,
        FxHashSet<PathBuf>,
    )>,
    auto_scroll_speed: Option<i16>,
    type_select_prefix: String,
    type_select_last_key: Option<Instant>,
}

/// WMDE: the OK button of the "file not found" message, focused so Enter closes the message
/// instead of submitting the file name box underneath again.
static WMDE_NOT_FOUND_BUTTON_ID: std::sync::LazyLock<widget::Id> =
    std::sync::LazyLock::new(|| widget::Id::new("wmde-not-found-button"));

/// WMDE: where the name typed in the open dialog points. `~` and `~/...` are under `home`, an
/// absolute path stands as is, anything else is relative to the folder on show (`dir`, none
/// for a location that is not a folder).
fn wmde_resolve_open_name(name: &str, home: &Path, dir: Option<&Path>) -> Option<PathBuf> {
    if name == "~" {
        return Some(home.to_path_buf());
    }
    if let Some(rest) = name.strip_prefix("~/") {
        return Some(home.join(rest));
    }
    let path = Path::new(name);
    if path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        dir.map(|dir| dir.join(path))
    }
}

impl App {
    /// WMDE: the dialog picks files, not folders, and does not save.
    const fn wmde_opens_files(&self) -> bool {
        !self.flags.kind.save() && !self.flags.kind.is_dir()
    }

    /// WMDE: indices of the selected items, to notice a change of the selection.
    fn wmde_selection(&self) -> Vec<usize> {
        self.tab.items_opt().map_or_else(Vec::new, |items| {
            items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.state.selected)
                .map(|(i, _)| i)
                .collect()
        })
    }

    /// WMDE: the file name box follows the selection, as in Windows: the clicked file, else
    /// the first selected file; empty when only folders are selected, so Open enters a lone
    /// selected folder again. A click into free space that selects nothing keeps the box.
    fn wmde_sync_open_name(&mut self, clicked: Option<usize>) {
        let Some(items) = self.tab.items_opt() else {
            return;
        };
        if !items.iter().any(|item| item.state.selected) {
            return;
        }
        let is_file = |item: &&Item| item.state.selected && !item.metadata.is_dir();
        self.wmde_open_name = clicked
            .and_then(|i| items.get(i))
            .filter(is_file)
            .or_else(|| items.iter().find(is_file))
            .map(|item| item.name.clone())
            .unwrap_or_default();
    }

    /// WMDE: open what the file name box names, when it names something other than the
    /// selection. A folder is entered, a file is returned, anything else gets a message.
    /// `None` leaves the box to the selection, which is how several files are opened.
    fn wmde_open_typed(&mut self) -> Option<Task<Message>> {
        if !self.wmde_opens_files() {
            return None;
        }
        // A message is already up: Open (Enter in the box) must not stack another one.
        if !self.dialog_pages.is_empty() {
            return Some(Task::none());
        }
        let name = self.wmde_open_name.trim().to_string();
        if name.is_empty() {
            return None;
        }
        // Compared untrimmed: a name taken from the list may start or end with a space. A
        // folder is left to the path below, which also clears the box.
        let selected_by_name = self.tab.items_opt().is_some_and(|items| {
            items.iter().any(|item| {
                item.state.selected && item.name == self.wmde_open_name && !item.metadata.is_dir()
            })
        });
        if selected_by_name {
            return None;
        }

        let dir = self.tab.location.path_opt().map(PathBuf::as_path);
        let path = wmde_resolve_open_name(&name, &home_dir(), dir);
        match path {
            Some(path) if path.is_dir() => {
                let location = Location::Path(fs::canonicalize(&path).unwrap_or(path));
                self.wmde_open_name.clear();
                Some(self.update(Message::TabMessage(tab::Message::Location(location))))
            }
            Some(path) if path.exists() => {
                // `..` resolved the way the kernel did for exists(), so recents and the caller
                // get the real folder; the file keeps its own name, as when picked in the list.
                let path = match (path.parent().map(fs::canonicalize), path.file_name()) {
                    (Some(Ok(dir)), Some(file_name)) => dir.join(file_name),
                    _ => path,
                };
                if self.flags.config.show_recents {
                    let _ = update_recently_used(
                        &path,
                        Self::APP_ID.to_string(),
                        "wmde-files".to_string(),
                        None,
                    );
                }
                self.result_opt = Some(DialogResult::Open(vec![path]));
                Some(window::close(self.flags.window_id))
            }
            _ => {
                self.dialog_pages
                    .push_back(DialogPage::WmdeNotFound { name });
                Some(widget::button::focus(WMDE_NOT_FOUND_BUTTON_ID.clone()))
            }
        }
    }

    /// WMDE: the password a volume asks for when it is mounted from the sidebar, the same
    /// fields the file manager asks for: user name and domain when wanted, and the password.
    fn wmde_mount_auth_view<'a>(
        &'a self,
        auth: &'a MounterAuth,
        auth_tx: &'a tokio::sync::mpsc::Sender<MounterAuth>,
    ) -> widget::Dialog<'a, Message> {
        let cosmic_theme::Spacing { space_s, .. } = theme::spacing();
        let update = move |auth: MounterAuth| {
            Message::DialogUpdate(DialogPage::WmdeMountAuth(auth, auth_tx.clone()))
        };
        let mut controls = widget::column::with_capacity(3).spacing(space_s);
        let mut focus_id = Some(self.dialog_text_input.clone());
        if let Some(username) = &auth.username_opt {
            let mut input = widget::text_input(fl!("username"), username)
                .on_input(move |value| {
                    update(MounterAuth {
                        username_opt: Some(value),
                        ..auth.clone()
                    })
                })
                .on_submit(|_| Message::DialogComplete);
            if let Some(id) = focus_id.take() {
                input = input.id(id);
            }
            controls = controls.push(input);
        }
        if let Some(domain) = &auth.domain_opt {
            let mut input = widget::text_input(fl!("domain"), domain)
                .on_input(move |value| {
                    update(MounterAuth {
                        domain_opt: Some(value),
                        ..auth.clone()
                    })
                })
                .on_submit(|_| Message::DialogComplete);
            if let Some(id) = focus_id.take() {
                input = input.id(id);
            }
            controls = controls.push(input);
        }
        if let Some(password) = &auth.password_opt {
            let mut input = widget::secure_input(fl!("password"), password, None, true)
                .on_input(move |value| {
                    update(MounterAuth {
                        password_opt: Some(value),
                        ..auth.clone()
                    })
                })
                .on_submit(|_| Message::DialogComplete);
            if let Some(id) = focus_id.take() {
                input = input.id(id);
            }
            controls = controls.push(input);
        }
        let mut parts = auth.message.splitn(2, '\n');
        let title = parts.next().unwrap_or_default();
        let body = parts.next().unwrap_or_default();
        widget::dialog()
            .title(title)
            .body(body)
            .control(controls)
            .primary_action(
                widget::button::suggested(fl!("connect")).on_press(Message::DialogComplete),
            )
            .secondary_action(
                widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
            )
    }

    fn button_view(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing {
            space_xxxs,
            space_xxs,
            space_xs,
            space_s,
            space_l,
            ..
        } = theme::spacing();
        let is_condensed = self.core().is_condensed();

        let mut col = widget::column::with_capacity(2).spacing(space_xxs);
        if let DialogKind::SaveFile { filename } = &self.flags.kind {
            col = col.push(
                widget::text_input("", filename)
                    .id(self.filename_id.clone())
                    .double_click_select_delimiter('.')
                    .on_input(Message::Filename)
                    .on_submit(|_| Message::Save(false)),
            );
        } else if self.wmde_opens_files() {
            // WMDE: a file name box in the open dialog too, as in Windows: it takes a name in
            // the current folder, a relative or an absolute path, or one starting with ~.
            col = col.push(
                widget::text_input("", &self.wmde_open_name)
                    .id(self.filename_id.clone())
                    .double_click_select_delimiter('.')
                    .on_input(Message::Filename)
                    .on_submit(|_| Message::Open),
            );
        }

        let mut row = widget::row::with_capacity(
            usize::from(!self.filters.is_empty())
                + self.choices.len() * 2
                + if is_condensed { 0 } else { 3 },
        )
        .align_y(Alignment::Center)
        .spacing(space_xxs);
        if !self.filters.is_empty() {
            row = row.push(widget::dropdown(
                &self.filters,
                self.filter_selected,
                Message::Filter,
            ));
        }
        for (choice_i, choice) in self.choices.iter().enumerate() {
            match choice {
                DialogChoice::CheckBox { label, value, .. } => {
                    row = row.push(
                        widget::checkbox(*value)
                            .label(label)
                            .on_toggle(move |checked| {
                                Message::Choice(choice_i, usize::from(checked))
                            }),
                    );
                }
                DialogChoice::ComboBox {
                    label,
                    options,
                    selected,
                    ..
                } => {
                    row = row.push(widget::text::heading(label));
                    row = row.push(widget::dropdown(options, *selected, move |option_i| {
                        Message::Choice(choice_i, option_i)
                    }));
                }
            }
        }

        if is_condensed {
            col = col.push(row);
            row = widget::row::with_capacity(3)
                .align_y(Alignment::Center)
                .spacing(space_xxs);
        }
        row = row.push(widget::space::horizontal());
        row = row.push(widget::button::standard(fl!("cancel")).on_press(Message::Cancel));

        let mut has_selected = false;
        if let Some(items) = self.tab.items_opt() {
            for item in items {
                if item.state.selected {
                    has_selected = true;
                    break;
                }
            }
        }
        row = row.push(
            //TODO: easier way to create buttons with rich text
            widget::button::custom(
                widget::row::with_children([Element::from(&self.accept_label)])
                    .padding([0, space_s])
                    .width(Length::Shrink)
                    .height(space_l)
                    .spacing(space_xxxs)
                    .align_y(Alignment::Center)
            )
            .padding(0)
            .on_press_maybe(if self.flags.kind.save() {
                if let DialogKind::SaveFile { filename } = &self.flags.kind {
                    (!filename.is_empty()).then_some(Message::Save(false))
                } else {
                    None
                }
            } else if has_selected
                || self.flags.kind.is_dir()
                || (self.wmde_opens_files() && !self.wmde_open_name.trim().is_empty())
            {
                Some(Message::Open)
            } else {
                None
            })
            .class(widget::button::ButtonClass::Suggested)
            /*TODO: a11y feature: .label(&self.accept_label.text)*/
        );

        col = col.push(row);

        widget::layer_container(col)
            .layer(cosmic_theme::Layer::Primary)
            .padding([8, space_xs])
            .into()
    }

    fn preview<'a>(&'a self, kind: &'a PreviewKind) -> Element<'a, tab::Message> {
        let military_time = self.tab.config.military_time;
        let mut children = Vec::with_capacity(1);
        match kind {
            PreviewKind::Custom(PreviewItem(item)) => {
                children.push(item.preview_view(None, military_time));
            }
            PreviewKind::Location(location) => {
                if let Some(items) = self.tab.items_opt() {
                    for item in items {
                        if item.location_opt.as_ref() == Some(location) {
                            children.push(item.preview_view(None, military_time));
                            // Only show one property view to avoid issues like hangs when generating
                            // preview images on thousands of files
                            break;
                        }
                    }
                }
            }
            PreviewKind::Selected => {
                if let Some(items) = self.tab.items_opt() {
                    let preview_opt = {
                        let mut selected = items.iter().filter(|item| item.state.selected);

                        match (selected.next(), selected.next()) {
                            // At least two selected items
                            (Some(_), Some(_)) => Some(self.tab.multi_preview_view(None)),
                            // Exactly one selected item
                            (Some(item), None) => Some(item.preview_view(None, military_time)),
                            // No selected items
                            _ => None,
                        }
                    };

                    if let Some(preview) = preview_opt {
                        children.push(preview);
                    }

                    if children.is_empty()
                        && let Some(item) = &self.tab.parent_item_opt
                    {
                        children.push(item.preview_view(None, military_time));
                    }
                }
            }
        }
        widget::column::with_children(children).into()
    }

    fn rescan_tab(&self, selection_paths: Option<Vec<PathBuf>>) -> Task<Message> {
        let location = self.tab.location.clone();
        let icon_sizes = self.tab.config.icon_sizes;
        let mounter_items = self.mounter_items.clone();
        Task::future(async move {
            let location2 = location.clone();
            match tokio::task::spawn_blocking(move || location2.scan(icon_sizes)).await {
                Ok((parent_item_opt, mut items)) => {
                    #[cfg(feature = "gvfs")]
                    {
                        let mounter_paths: Box<[_]> = mounter_items
                            .values()
                            .flatten()
                            .filter_map(MounterItem::path)
                            .collect();
                        if !mounter_paths.is_empty() {
                            for item in &mut items {
                                item.is_mount_point =
                                    item.path_opt().is_some_and(|p| mounter_paths.contains(p));
                            }
                        }
                    }
                    cosmic::action::app(Message::TabRescan(
                        location,
                        parent_item_opt,
                        items,
                        selection_paths,
                    ))
                }
                Err(err) => {
                    log::warn!("failed to rescan: {err}");
                    cosmic::action::none()
                }
            }
        })
    }

    fn search_get(&self) -> Option<&str> {
        match &self.tab.location {
            Location::Search(_, term, ..) => Some(term),
            _ => None,
        }
    }

    fn search_set(&mut self, term_opt: Option<String>) -> Task<Message> {
        let location_opt = match term_opt {
            Some(term) => {
                let search_location = if let Some(path) = self.tab.location.path_opt() {
                    Some(SearchLocation::Path(path.clone()))
                } else if self.tab.location.is_recents() {
                    Some(SearchLocation::Recents)
                } else if self.tab.location.is_trash() {
                    Some(SearchLocation::Trash)
                } else {
                    None
                };

                search_location.map(|search_location| {
                    (
                        Location::Search(
                            search_location,
                            term,
                            self.tab.config.show_hidden,
                            Instant::now(),
                        ),
                        true,
                    )
                })
            }
            None => match &self.tab.location {
                Location::Search(search_location, ..) => match search_location {
                    SearchLocation::Path(path) => Some((Location::Path(path.clone()), false)),
                    SearchLocation::Recents => Some((Location::Recents, false)),
                    SearchLocation::Trash => Some((Location::Trash, false)),
                },
                _ => None,
            },
        };
        if let Some((location, focus_search)) = location_opt {
            self.tab.change_location(&location, None);
            return Task::batch([
                self.update_title(),
                self.update_watcher(),
                self.rescan_tab(None),
                if focus_search {
                    widget::text_input::focus(self.search_id.clone())
                } else {
                    Task::none()
                },
            ]);
        }
        Task::none()
    }

    fn update_config(&mut self) -> Task<Message> {
        self.core.window.show_context = self.flags.config.dialog.show_details;
        let config = self.flags.config.dialog_tab();
        self.tab.config.view = config.view;
        self.update_nav_model();
        self.update(Message::TabMessage(tab::Message::Config(config)))
    }

    fn with_dialog_config<F: Fn(&mut DialogConfig)>(&mut self, f: F) -> Task<Message> {
        let mut dialog = self.flags.config.dialog;
        f(&mut dialog);
        if dialog == self.flags.config.dialog {
            Task::none()
        } else {
            if let Some(config_handler) = &self.flags.config_handler {
                match self.flags.config.set_dialog(config_handler, dialog) {
                    Ok(_) => {}
                    Err(err) => {
                        log::warn!("failed to save config \"dialog\": {err}");
                    }
                }
            } else {
                self.flags.config.dialog = dialog;
                log::warn!("failed to save config \"dialog\": no config handler",);
            }
            self.update_config()
        }
    }

    fn activate_nav_model_location(&mut self, location: &Location) {
        let nav_bar_id = self.nav_model.iter().find(|&id| {
            self.nav_model
                .data::<Location>(id)
                .is_some_and(|l| l == location)
        });

        if let Some(id) = nav_bar_id {
            self.nav_model.activate(id);
        } else {
            let active = self.nav_model.active();
            segmented_button::Selectable::deactivate(&mut self.nav_model, active);
        }
    }

    // WMDE: recompute the fixed local disks and cached per-drive disk usage. Called on startup
    // and on mount changes, NOT on every render.
    fn wmde_refresh_disk_usage(&mut self) {
        (self.wmde_local_disks, self.wmde_disk_usage) = wmde_scan_drives(&self.mounter_items);
    }

    // WMDE: the same grouped sidebar the main window draws (see src/sidebar.rs). Two rows the
    // main window has are deliberately absent here: Trash, because a file chooser has no
    // business picking out of it, and "Browse network", because network:/// is a dead end in
    // the dialog - it never handles tab::Command::AddNetworkDrive or NetworkDriveOpen, so the
    // view's buttons would do nothing. Already-mounted shares are listed and work.
    fn wmde_sidebar(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing { space_xxxs, .. } = theme::spacing();
        let location = &self.tab.location;
        let mut col = widget::column::with_capacity(self.flags.config.favorites.len() + 8)
            .spacing(space_xxxs)
            .padding(sidebar::column_padding());

        let entry = |icon_handle, name, target: Location| {
            let selected = *location == target;
            sidebar::entry(
                icon_handle,
                name,
                selected,
                Message::TabMessage(tab::Message::Location(target)),
                None,
            )
        };

        for favorite in &self.flags.config.favorites {
            if let Some(path) = favorite.path_opt() {
                // 1.7 moved this naming into Favorite::display_name, which also honours the
                // custom sidebar labels it added; the dialog sidebar reads them the same way
                // the main window does.
                let Some(name) = favorite.display_name() else {
                    continue;
                };
                let ic = if path.is_dir() {
                    crate::item::folder_icon(&path, 16)
                } else {
                    sidebar::named("text-x-generic")
                };
                col = col.push(entry(ic, name, Location::Path(path)));
            }
        }
        if self.flags.config.show_recents {
            col = col.push(entry(
                sidebar::named("document-open-recent"),
                fl!("recents"),
                Location::Recents,
            ));
        }

        // --- Devices / Network ---
        // (icon, name, nav_location, fuse_path, ejectable), split by locality as in the main
        // window. Only the root filesystem is not ejectable.
        let mut drives = vec![(
            sidebar::named("drive-harddisk"),
            fl!("filesystem"),
            Location::Path(PathBuf::from("/")),
            PathBuf::from("/"),
            false,
        )];
        for disk in &self.wmde_local_disks {
            drives.push((
                sidebar::named("drive-harddisk"),
                disk.name.clone(),
                Location::Path(disk.mount_point.clone()),
                disk.mount_point.clone(),
                false,
            ));
        }
        let mut shares = Vec::new();
        // WMDE: unmounted volumes are listed as in the main window; a click mounts them.
        let mut unmounted = Vec::new();
        for (key, items) in self.mounter_items.iter() {
            for item in items.iter() {
                if !item.is_mounted() && !item.is_remote() {
                    unmounted.push((*key, item.clone()));
                }
                if item.is_mounted()
                    && let Some(path) = item.path()
                {
                    let remote = item.is_remote();
                    let ic = item.icon(false).unwrap_or_else(|| {
                        sidebar::named(if remote {
                            "folder-remote"
                        } else {
                            "drive-harddisk"
                        })
                    });
                    // The dialog navigates mounts by their FUSE path: it has none of the
                    // machinery the main window uses to browse an smb:// URI.
                    let e = (ic, item.name(), Location::Path(path.clone()), path, true);
                    if remote {
                        shares.push(e);
                    } else {
                        drives.push(e);
                    }
                }
            }
        }

        let drive_row = |ic, name, target: Location, path: PathBuf, ejectable: bool| {
            let usage = self.wmde_disk_usage.get(&path).copied();
            let tooltip_path = path.clone();
            let row = sidebar::drive(
                ic,
                name,
                *location == target,
                usage.map(|(total, avail)| {
                    if total > 0 {
                        total.saturating_sub(avail) as f32 / total as f32
                    } else {
                        0.0
                    }
                }),
                Message::TabMessage(tab::Message::Location(target)),
                None,
                ejectable.then(|| (Message::WmdeEject(path), fl!("eject"))),
            );
            if ejectable {
                row
            } else {
                wmde_drive_tooltip(row, &tooltip_path, usage)
            }
        };

        col = col.push(sidebar::header(fl!("devices")));
        for (ic, name, target, path, ejectable) in drives {
            col = col.push(drive_row(ic, name, target, path, ejectable));
        }
        for (key, item) in unmounted {
            let ic = item
                .icon(false)
                .unwrap_or_else(|| sidebar::named("drive-harddisk"));
            col = col.push(sidebar::drive(
                ic,
                item.name(),
                false,
                None,
                Message::WmdeMount(key, item),
                None,
                None,
            ));
        }
        if !shares.is_empty() {
            col = col.push(sidebar::header(fl!("networks")));
            for (ic, name, target, path, ejectable) in shares {
                col = col.push(drive_row(ic, name, target, path, ejectable));
            }
        }

        widget::scrollable(col)
            .height(Length::Fill)
            .width(Length::Fixed(sidebar::WIDTH))
            .into()
    }

    fn update_nav_model(&mut self) {
        let mut nav_model = segmented_button::ModelBuilder::default();

        if self.flags.config.show_recents {
            nav_model = nav_model.insert(|b| {
                b.text(fl!("recents"))
                    .icon(widget::icon::from_name("document-open-recent-symbolic"))
                    .data(Location::Recents)
            });
        }

        for favorite in &self.flags.config.favorites {
            if let Some(path) = favorite.path_opt() {
                let Some(name) = favorite.display_name() else {
                    continue;
                };
                nav_model = nav_model.insert(move |b| {
                    b.text(name.clone())
                        .icon(
                            widget::icon::icon(if path.is_dir() {
                                folder_icon_symbolic(&path, 16)
                            } else {
                                widget::icon::from_name("text-x-generic-symbolic")
                                    .size(16)
                                    .handle()
                            })
                            .size(16),
                        )
                        .data(Location::Path(path.clone()))
                });
            }
        }

        // Collect all mounter items
        let mut nav_items = Vec::new();
        for (key, items) in &self.mounter_items {
            nav_items.extend(items.iter().map(|item| (*key, item)));
        }
        // Sort by name lexically
        nav_items.sort_unstable_by(|a, b| LANGUAGE_SORTER.compare(&a.1.name(), &b.1.name()));
        // Add items to nav model
        for (i, (key, item)) in nav_items.into_iter().enumerate() {
            nav_model = nav_model.insert(|mut b| {
                b = b.text(item.name()).data(MounterData(key, item.clone()));
                if let Some(path) = item.path() {
                    b = b.data(Location::Path(path));
                }
                if let Some(icon) = item.icon(true) {
                    b = b.icon(widget::icon::icon(icon).size(16));
                }
                if item.is_mounted() {
                    b = b.closable();
                }
                if i == 0 {
                    b = b.divider_above();
                }
                b
            });
        }

        self.nav_model = nav_model.build();

        self.activate_nav_model_location(&self.tab.location.clone());
    }

    /// Gives the keyboard to the search, when there is one, or to the name of the file.
    ///
    /// WMDE: asked for both when the window opens and when a scan ends, as either can come
    /// first. Focus that comes before the window is lost, and letters typed with nothing in
    /// focus start a search.
    fn focus_input(&self) -> Task<Message> {
        if self.search_get().is_some() {
            return widget::text_input::focus(self.search_id.clone());
        }
        if let DialogKind::SaveFile { filename } = &self.flags.kind
            && !self.filename_typed
        {
            return Task::batch([
                widget::text_input::focus(self.filename_id.clone()),
                widget::text_input::select_until_last(self.filename_id.clone(), filename, '.'),
            ]);
        }
        widget::text_input::focus(self.filename_id.clone())
    }

    fn update_title(&mut self) -> Task<Message> {
        self.set_header_title(self.title.clone());
        self.set_window_title(self.title.clone(), self.flags.window_id)
    }

    fn update_watcher(&mut self) -> Task<Message> {
        if let Some((mut watcher, old_paths)) = self.watcher_opt.take() {
            let mut new_paths = FxHashSet::default();
            if let Some(path) = &self.tab.location.path_opt() {
                new_paths.insert((*path).clone());
            }

            // Unwatch paths no longer used
            for path in &old_paths {
                if !new_paths.contains(path) {
                    match watcher.unwatch(path) {
                        Ok(()) => {
                            log::debug!("unwatching {}", path.display());
                        }
                        Err(err) => {
                            log::debug!("failed to unwatch {}: {}", path.display(), err);
                        }
                    }
                }
            }

            // Watch new paths
            for path in &new_paths {
                if !old_paths.contains(path) {
                    //TODO: should this be recursive?
                    match watcher.watch(path, notify::RecursiveMode::NonRecursive) {
                        Ok(()) => {
                            log::debug!("watching {}", path.display());
                        }
                        Err(err) => {
                            log::debug!("failed to watch {}: {}", path.display(), err);
                        }
                    }
                }
            }

            self.watcher_opt = Some((watcher, new_paths));
        }

        //TODO: should any of this run in a command?
        Task::none()
    }
}

/// Implement [`Application`] to integrate with WMDE.
impl Application for App {
    /// Default async executor to use with the app.
    type Executor = executor::Default;

    /// Argument received
    type Flags = Flags;

    /// Message type specific to our [`App`].
    type Message = Message;

    /// The unique application ID to supply to the window manager.
    const APP_ID: &'static str = crate::app::DIALOG_APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    /// Creates the application, and optionally emits command on initialize.
    fn init(mut core: Core, flags: Self::Flags) -> (Self, Task<Message>) {
        core.window.context_is_overlay = false;
        // WMDE: the main window of this `Core` is the one `Dialog::new` opened. Its close
        // button goes through `on_app_exit`, which answers the request with a cancel.
        core.window.window_type = DIALOG_WINDOW;

        let title = flags.kind.title();
        let accept_label = flags.kind.accept_label();

        // WMDE: without a path the dialog opens the home folder. The working directory of a
        // GUI process means nothing to the user, and under `su` it is a folder they cannot read.
        let location = Location::Path(match &flags.path_opt {
            Some(path) => path.clone(),
            None => home_dir(),
        });

        // WMDE: the tab's context menus parent their popups to this window. Without it they
        // fall back to window::Id::RESERVED, the main window id, and the dialog opens its own
        // window through window::open, which never gets that id.
        let mut tab = Tab::new(
            location,
            flags.config.dialog_tab(),
            ThumbCfg::default(),
            None,
            widget::Id::unique(),
            Some(flags.window_id),
        );
        tab.mode = tab::Mode::Dialog(flags.kind.clone());
        (tab.sort_name, tab.sort_direction) = flags.state.dialog_sort_name;

        let key_binds = key_binds(
            &tab.mode,
            &crate::shortcuts::shortcuts_config(flags.config.shortcuts_custom.clone()),
        );

        let mut mounter_items = FxHashMap::default();
        for (&key, mounter) in MOUNTERS.iter() {
            if let Some(items) = mounter.items(tab.config.icon_sizes) {
                mounter_items.insert(key, items);
            }
        }

        let mut app = Self {
            core,
            flags,
            title,
            accept_label: DialogLabel::from(accept_label),
            choices: Vec::new(),
            context_page: ContextPage::Preview(None, PreviewKind::Selected),
            dialog_pages: VecDeque::new(),
            dialog_text_input: widget::Id::new("Dialog Text Input"),
            filters: Vec::new(),
            filter_selected: None,
            filename_id: widget::Id::new("Dialog Filename"),
            filename_typed: false,
            wmde_open_name: String::new(),
            modifiers: Modifiers::empty(),
            mounter_items,
            nav_model: segmented_button::ModelBuilder::default().build(),
            wmde_disk_usage: HashMap::default(),
            wmde_local_disks: Vec::new(),
            result_opt: None,
            search_id: widget::Id::new("Dialog File Search"),
            tab,
            key_binds,
            watcher_opt: None,
            auto_scroll_speed: None,
            type_select_prefix: String::new(),
            type_select_last_key: None,
        };

        let commands = Task::batch([
            app.update_config(),
            app.update_title(),
            app.update_watcher(),
            app.rescan_tab(None),
        ]);

        app.wmde_refresh_disk_usage();

        (app, commands)
    }

    fn context_drawer(&self) -> Option<context_drawer::ContextDrawer<'_, Message>> {
        if !self.core.window.show_context {
            return None;
        }

        match &self.context_page {
            ContextPage::Preview(_, kind) => {
                let actions = self
                    .tab
                    .items_opt()
                    .and_then(|items| {
                        items
                            .iter()
                            .find(|item| item.state.selected)
                            .map(|item| item.preview_actions().map(Message::TabMessage))
                    })
                    .unwrap_or_else(|| widget::space::horizontal().into());
                Some(
                    context_drawer::context_drawer(
                        self.preview(kind).map(Message::TabMessage),
                        Message::Preview,
                    )
                    .actions(actions),
                )
            }
            _ => None,
        }
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        let cosmic_theme::Spacing { space_xxs, .. } = theme::spacing();

        let dialog_page = self.dialog_pages.front()?;

        let dialog = match dialog_page {
            DialogPage::NewFolder { parent, name } => {
                let mut dialog = widget::dialog().title(fl!("create-new-folder"));

                let complete_maybe = if name.is_empty() {
                    None
                } else if name == "." || name == ".." {
                    dialog = dialog.tertiary_action(widget::text::body(fl!(
                        "name-invalid",
                        filename = name.as_str()
                    )));
                    None
                } else if name.contains('/') {
                    dialog = dialog.tertiary_action(widget::text::body(fl!("name-no-slashes")));
                    None
                } else {
                    let path = parent.join(name);
                    if path.exists() {
                        if path.is_dir() {
                            dialog = dialog
                                .tertiary_action(widget::text::body(fl!("folder-already-exists")));
                        } else {
                            dialog = dialog
                                .tertiary_action(widget::text::body(fl!("file-already-exists")));
                        }
                        None
                    } else {
                        if name.starts_with('.') {
                            dialog = dialog.tertiary_action(widget::text::body(fl!("name-hidden")));
                        }
                        Some(Message::DialogComplete)
                    }
                };

                dialog
                    .primary_action(
                        widget::button::suggested(fl!("save"))
                            .on_press_maybe(complete_maybe.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .control(
                        widget::column::with_children([
                            widget::text::body(fl!("folder-name")).into(),
                            widget::text_input("", name.as_str())
                                .id(self.dialog_text_input.clone())
                                .on_input(move |name| {
                                    Message::DialogUpdate(DialogPage::NewFolder {
                                        parent: parent.clone(),
                                        name,
                                    })
                                })
                                .on_submit_maybe(complete_maybe.map(|maybe| move |_| maybe.clone()))
                                .into(),
                        ])
                        .spacing(space_xxs),
                    )
            }
            DialogPage::Replace { filename } => widget::dialog()
                .title(fl!("replace-title", filename = filename.as_str()))
                .icon(widget::icon::from_name("dialog-question").size(64))
                .body(fl!("replace-warning"))
                .primary_action(
                    widget::button::suggested(fl!("replace"))
                        .on_press(Message::DialogComplete)
                        .id(REPLACE_BUTTON_ID.clone()),
                )
                .secondary_action(
                    widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                ),
            DialogPage::WmdeNotFound { name } => {
                return Some(
                    widget::alert(name.as_str(), Message::DialogCancel)
                        .icon(widget::icon::from_name("dialog-warning").size(64))
                        .body(fl!("wmde-file-not-found"))
                        .id(WMDE_NOT_FOUND_BUTTON_ID.clone())
                        .into(),
                );
            }
            DialogPage::WmdeMountError { error } => {
                return Some(
                    widget::alert(fl!("mount-error"), Message::DialogCancel)
                        .icon(widget::icon::from_name("dialog-error").size(64))
                        .body(error.as_str())
                        .into(),
                );
            }
            DialogPage::WmdeMountAuth(auth, auth_tx) => self.wmde_mount_auth_view(auth, auth_tx),
        };

        Some(dialog.into())
    }

    fn footer(&self) -> Option<Element<'_, Message>> {
        Some(self.button_view())
    }

    // WMDE: the title bar holds only the title and the close button, so the search, new
    // folder and view menu live on the strip under it, pushed to its right end; the nav bar
    // toggle keeps the left.
    fn header_strip(&self) -> Vec<Element<'_, Message>> {
        let mut elements = Vec::with_capacity(4);
        elements.push(widget::space::horizontal().width(Length::Fill).into());

        if let Some(term) = self.search_get() {
            if self.core.is_condensed() {
                elements.push(
                    //TODO: selected state is not appearing different
                    // WMDE: until it does, the hint is the only thing telling the user that
                    // this magnifier clears the search instead of starting one. Top of the
                    // window, so the hint opens downwards.
                    widget::tooltip(
                        widget::button::icon(widget::icon::from_name("system-search-symbolic"))
                            .on_press(Message::SearchClear)
                            .padding(8)
                            .selected(true),
                        widget::text::body(fl!("clear-search")),
                        widget::tooltip::Position::Bottom,
                    )
                    .into(),
                );
            } else {
                elements.push(
                    widget::text_input::search_input("", term)
                        .width(Length::Fixed(240.0))
                        .id(self.search_id.clone())
                        .on_clear(Message::SearchClear)
                        .on_input(Message::SearchInput)
                        .into(),
                );
            }
        } else {
            elements.push(
                widget::tooltip(
                    widget::button::icon(widget::icon::from_name("system-search-symbolic"))
                        .on_press(Message::SearchActivate)
                        .padding(8),
                    widget::text::body(fl!("search")),
                    widget::tooltip::Position::Bottom,
                )
                .into(),
            );
        }

        if self.flags.kind.save() {
            elements.push(
                widget::tooltip(
                    widget::button::icon(widget::icon::from_name("folder-new-symbolic"))
                        .on_press(Message::NewFolder)
                        .padding(8),
                    widget::text::body(fl!("new-folder")),
                    widget::tooltip::Position::Bottom,
                )
                .into(),
            );
        }

        let show_details = match self.context_page {
            ContextPage::Preview(..) => self.core.window.show_context,
            _ => false,
        };
        elements
            .push(menu::dialog_menu(&self.tab, &self.key_binds, show_details).map(Message::from));

        elements
    }

    fn nav_bar(&self) -> Option<Element<'_, cosmic::Action<Self::Message>>> {
        if !self.core().nav_bar_active() {
            return None;
        }

        // WMDE: the grouped sidebar replaces the upstream segmented-button nav bar. The
        // nav_model is still built and kept in sync - the framework's own nav handling and
        // keyboard focus still go through it.
        Some(self.wmde_sidebar().map(cosmic::action::app))
    }

    fn nav_model(&self) -> Option<&segmented_button::SingleSelectModel> {
        Some(&self.nav_model)
    }

    fn on_app_exit(&mut self) -> Option<Message> {
        self.result_opt = Some(DialogResult::Cancel);
        None
    }

    fn on_nav_select(&mut self, entity: segmented_button::Entity) -> Task<Message> {
        self.nav_model.activate(entity);
        if let Some(location) = self.nav_model.data::<Location>(entity) {
            let message = Message::TabMessage(tab::Message::Location(location.clone()));
            return self.update(message);
        }

        if let Some(data) = self.nav_model.data::<MounterData>(entity)
            && let Some(mounter) = MOUNTERS.get(&data.0)
        {
            return mounter
                .mount(data.1.clone())
                .map(|()| cosmic::action::none());
        }
        Task::none()
    }

    fn on_escape(&mut self) -> Task<Message> {
        // WMDE: Esc, and closing the window of a page, dismisses the topmost page - a new
        // folder, replace or "not found" - and leaves the dialog under it open.
        if self.dialog_pages.pop_front().is_some() {
            return Task::none();
        }

        if self.tab.edit_location.is_some() {
            // Close location editing if enabled
            self.tab.edit_location = None;
            return Task::none();
        }

        if self.search_get().is_some() {
            // Close search if open
            return self.search_set(None);
        }

        let had_focused_button = self.tab.select_focus_id().is_some();
        if self.tab.select_none() {
            if had_focused_button {
                // Unfocus if there was a focused button
                return widget::button::focus(widget::Id::unique());
            }
            return Task::none();
        }

        // Close the dialog if the focused widget is the dialog's main text input instead of
        // unfocussing the widget.
        if let operation::Outcome::Some(focused) = operation::focusable::find_focused().finish()
            && self.dialog_text_input == focused
        {
            return self.update(Message::Cancel);
        }

        self.update(Message::Cancel)
    }

    /// Handle application events here.
    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::None => {}
            Message::Cancel => {
                self.result_opt = Some(DialogResult::Cancel);
                return window::close(self.flags.window_id);
            }
            // WMDE: Alt+F4 or the panel's close on the dialog window. Its type leaves closing to
            // the application (`exit_on_close_request: false`), so without this nothing closed
            // it in the portal or the editors. The listener hears every window of the host
            // process, hence the id check.
            Message::CloseRequested(window_id) => {
                if window_id == self.flags.window_id {
                    return self.update(Message::Cancel);
                }
            }
            Message::Choice(choice_i, option_i) => {
                if let Some(choice) = self.choices.get_mut(choice_i) {
                    match choice {
                        DialogChoice::CheckBox { value, .. } => *value = option_i > 0,
                        DialogChoice::ComboBox {
                            options, selected, ..
                        } => {
                            if option_i < options.len() {
                                *selected = Some(option_i);
                            } else {
                                *selected = None;
                            }
                        }
                    }
                }
            }
            Message::Config(config) => {
                if config != self.flags.config {
                    log::info!("update config");
                    // Don't overwrite military time
                    let military_time = self.flags.config.tab.military_time;
                    self.flags.config = config;
                    self.flags.config.tab.military_time = military_time;
                    return self.update_config();
                }
            }
            Message::DialogCancel => {
                self.dialog_pages.pop_front();
            }
            Message::DialogComplete => {
                if let Some(dialog_page) = self.dialog_pages.pop_front() {
                    match dialog_page {
                        DialogPage::NewFolder { parent, name } => {
                            let path = parent.join(name);
                            match fs::create_dir(&path) {
                                Ok(()) => {
                                    // cd to directory
                                    let message = Message::TabMessage(tab::Message::Location(
                                        Location::Path(path),
                                    ));
                                    return self.update(message);
                                }
                                Err(err) => {
                                    log::warn!("failed to create {}: {}", path.display(), err);
                                }
                            }
                        }
                        DialogPage::Replace { .. } => {
                            return self.update(Message::Save(true));
                        }
                        DialogPage::WmdeNotFound { .. } | DialogPage::WmdeMountError { .. } => {}
                        DialogPage::WmdeMountAuth(auth, auth_tx) => {
                            return Task::future(async move {
                                // The mount gave up waiting if the receiver is gone.
                                _ = auth_tx.send(auth).await;
                                cosmic::action::none()
                            });
                        }
                    }
                }
            }
            Message::DialogUpdate(dialog_page) => {
                if !self.dialog_pages.is_empty() {
                    self.dialog_pages[0] = dialog_page;
                }
            }
            Message::Escape => return self.on_escape(),
            Message::Filename(new_filename) => {
                self.filename_typed = true;
                // Select based on filename
                self.tab.select_name(&new_filename);

                if let DialogKind::SaveFile { filename } = &mut self.flags.kind {
                    *filename = new_filename;
                } else if self.wmde_opens_files() {
                    self.wmde_open_name = new_filename;
                }
            }
            Message::Filter(filter_i) => {
                if filter_i < self.filters.len() {
                    self.filter_selected = Some(filter_i);
                } else {
                    self.filter_selected = None;
                }
                return self.rescan_tab(None);
            }
            Message::Key(modifiers, key, physical_key, text) => {
                for (key_bind, action) in &self.key_binds {
                    if key_bind.matches(modifiers, &key, Some(&physical_key)) {
                        return self.update(Message::from(action.message()));
                    }
                }

                // Check key binds from accept label
                if let Some(key_bind) = &self.accept_label.key_bind_opt
                    && key_bind.matches(modifiers, &key, Some(&physical_key))
                {
                    return self.update(if self.flags.kind.save() {
                        Message::Save(false)
                    } else {
                        Message::Open
                    });
                }

                // Uncaptured keys with only shift modifiers go to the search or location box
                if !modifiers.logo()
                    && !modifiers.control()
                    && !modifiers.alt()
                    && matches!(key, Key::Character(_))
                    && let Some(text) = text
                {
                    match self.flags.config.type_to_search {
                        TypeToSearch::Recursive => {
                            let mut term = self.search_get().unwrap_or_default().to_string();
                            term.push_str(&text);
                            return self.search_set(Some(term));
                        }
                        TypeToSearch::EnterPath => {
                            let location = (self.tab.edit_location)
                                .as_ref()
                                .map_or_else(|| &self.tab.location, |x| &x.location);
                            // Try to add text to end of location
                            if let Some(path) = location.path_opt() {
                                let mut path_string = path.to_string_lossy().to_string();
                                path_string.push_str(&text);
                                self.tab.edit_location =
                                    Some(location.with_path(PathBuf::from(path_string)).into());
                            }
                        }
                        TypeToSearch::SelectByPrefix => {
                            // Reset buffer if timeout elapsed
                            if let Some(last_key) = self.type_select_last_key
                                && last_key.elapsed() >= tab::TYPE_SELECT_TIMEOUT
                            {
                                self.type_select_prefix.clear();
                            }

                            // Accumulate character and select
                            self.type_select_prefix.push_str(&text.to_lowercase());
                            self.type_select_last_key = Some(Instant::now());

                            self.tab.select_by_prefix(&self.type_select_prefix);
                            if self.wmde_opens_files() {
                                self.wmde_sync_open_name(None);
                            }
                            if let Some(offset) = self.tab.select_focus_scroll() {
                                return scrollable::scroll_to(
                                    self.tab.scrollable_id.clone(),
                                    AbsoluteOffset {
                                        x: Some(offset.x),
                                        y: Some(offset.y),
                                    },
                                );
                            }
                        }
                    }
                }
            }
            Message::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers;
            }
            Message::MounterItems(mounter_key, mounter_items) => {
                // Check for unmounted folders
                let mut unmounted = Vec::new();
                if let Some(old_items) = self.mounter_items.get(&mounter_key) {
                    for old_item in old_items {
                        if let Some(old_path) = old_item.path()
                            && old_item.is_mounted()
                        {
                            let mut still_mounted = false;
                            for item in &mounter_items {
                                if let Some(path) = item.path()
                                    && path == old_path
                                    && item.is_mounted()
                                {
                                    still_mounted = true;
                                    break;
                                }
                            }
                            if !still_mounted {
                                unmounted.push(Location::Path(old_path));
                            }
                        }
                    }
                }

                // Go back to home in any tabs that were unmounted
                let mut commands = Vec::new();
                {
                    let home_location = Location::Path(home_dir());
                    if unmounted.contains(&self.tab.location) {
                        self.tab.change_location(&home_location, None);
                        commands.push(self.update_watcher());
                        commands.push(self.rescan_tab(None));
                    }
                }

                // Insert new items
                self.mounter_items.insert(mounter_key, mounter_items);

                // Update nav bar
                //TODO: this could change favorites IDs while they are in use
                self.update_nav_model();
                self.wmde_refresh_disk_usage();

                return Task::batch(commands);
            }
            Message::Mouse(window_id, _button) => {
                // Close context menu when clicking outside.
                if self.core.main_window_id() == Some(window_id) {
                    return Task::none();
                }
            }
            Message::NewFolder => {
                if let Some(path) = self.tab.location.path_opt() {
                    self.dialog_pages.push_back(DialogPage::NewFolder {
                        parent: path.clone(),
                        name: String::new(),
                    });
                    return widget::text_input::focus(self.dialog_text_input.clone());
                }
            }
            Message::NotifyEvents(events) => {
                log::debug!("{events:?}");

                if let Some(path) = self.tab.location.path_opt() {
                    let mut contains_change = false;
                    for event in &events {
                        for event_path in &event.paths {
                            if event_path.starts_with(path) {
                                if let notify::EventKind::Modify(
                                    notify::event::ModifyKind::Metadata(_)
                                    | notify::event::ModifyKind::Data(_),
                                ) = event.kind
                                {
                                    // If metadata or data changed, find the matching item and reload it
                                    //TODO: this could be further optimized by looking at what exactly changed
                                    if let Some(items) = &mut self.tab.items_opt {
                                        for item in items.iter_mut() {
                                            if item.path_opt() == Some(event_path) {
                                                //TODO: reload more, like mime types?
                                                match fs::metadata(event_path) {
                                                    Ok(new_metadata) => {
                                                        if let ItemMetadata::Path {
                                                            metadata, ..
                                                        } = &mut item.metadata
                                                        {
                                                            *metadata = new_metadata;
                                                        }
                                                    }
                                                    Err(err) => {
                                                        log::warn!(
                                                            "failed to reload metadata for {}: {}",
                                                            path.display(),
                                                            err
                                                        );
                                                    }
                                                }
                                                //TODO item.thumbnail_opt =
                                            }
                                        }
                                    }
                                } else {
                                    // Any other events reload the whole tab
                                    contains_change = true;
                                    break;
                                }
                            }
                        }
                    }
                    if contains_change {
                        return self.rescan_tab(None);
                    }
                }
            }
            Message::NotifyWatcher(mut watcher_wrapper) => match watcher_wrapper.watcher_opt.take()
            {
                Some(watcher) => {
                    self.watcher_opt = Some((watcher, FxHashSet::default()));
                    return self.update_watcher();
                }
                None => {
                    log::warn!("message did not contain notify watcher");
                }
            },
            Message::Open => {
                if let Some(task) = self.wmde_open_typed() {
                    return task;
                }

                let mut paths = Vec::new();
                if let Some(items) = self.tab.items_opt() {
                    for item in items {
                        if item.state.selected
                            && let Some(path) = item.path_opt()
                        {
                            paths.push(path.clone());
                        }
                    }
                }

                // WMDE: a single-choice dialog never answers with several paths, however
                // they came to be selected.
                if !self.flags.kind.multiple() && paths.len() > 1 {
                    return Task::none();
                }

                // Ensure selection is allowed
                //TODO: improve tab logic so this doesn't block the open button so often
                for path in &paths {
                    let path_is_dir = path.is_dir();
                    if path_is_dir != self.flags.kind.is_dir() {
                        if path_is_dir && paths.len() == 1 {
                            // If the only selected item is a directory and we are selecting files, cd to it
                            let message = Message::TabMessage(tab::Message::Location(
                                Location::Path(path.clone()),
                            ));
                            return self.update(message);
                        }

                        // Otherwise, this is not a legal selection
                        return Task::none();
                    }
                }

                // If there are proper matching items, return them
                if !paths.is_empty() {
                    // WMDE: recents are written for what is returned, not for a selection
                    // the checks above turned down.
                    if self.flags.config.show_recents {
                        for path in &paths {
                            let _ = update_recently_used(
                                path,
                                Self::APP_ID.to_string(),
                                "wmde-files".to_string(),
                                None,
                            );
                        }
                    }
                    self.result_opt = Some(DialogResult::Open(paths));
                    return window::close(self.flags.window_id);
                }

                // If we are in directory mode, return the current directory
                if self.flags.kind.is_dir()
                    && let Location::Path(tab_path) = &self.tab.location
                {
                    self.result_opt = Some(DialogResult::Open(vec![tab_path.clone()]));
                    return window::close(self.flags.window_id);
                }
            }
            Message::Preview => {
                self.context_page = ContextPage::Preview(None, PreviewKind::Selected);
                return self.with_dialog_config(|config| {
                    config.show_details = !config.show_details;
                });
            }
            Message::Save(replace) => {
                if let DialogKind::SaveFile { filename } = &self.flags.kind
                    && !filename.is_empty()
                    && let Some(tab_path) = self.tab.location.path_opt()
                {
                    let path = tab_path.join(filename);
                    if path.is_dir() {
                        // cd to directory
                        let message =
                            Message::TabMessage(tab::Message::Location(Location::Path(path)));
                        return self.update(message);
                    } else if !replace && path.exists() {
                        self.dialog_pages.push_back(DialogPage::Replace {
                            filename: filename.clone(),
                        });
                        return widget::button::focus(REPLACE_BUTTON_ID.clone());
                    }
                    self.result_opt = Some(DialogResult::Open(vec![path]));
                    return window::close(self.flags.window_id);
                }
            }
            Message::ScrollTab(scroll_speed) => {
                return self.update(Message::TabMessage(tab::Message::ScrollTab(
                    f32::from(scroll_speed) / 10.0,
                )));
            }
            Message::SearchActivate => {
                let mut tasks = vec![];

                if self.search_get().is_none() {
                    tasks.push(self.search_set(Some(String::new())));
                } else {
                    tasks.push(widget::text_input::focus(self.search_id.clone()));
                }

                return Task::batch(tasks);
            }
            Message::SearchClear => {
                return self.search_set(None);
            }
            Message::SearchInput(input) => {
                return self.search_set(Some(input));
            }
            Message::TabMessage(tab_message) => {
                let click_i_opt = match tab_message {
                    tab::Message::Click(click_i_opt) => click_i_opt,
                    _ => None,
                };

                let wmde_selection_before = self.wmde_opens_files().then(|| self.wmde_selection());
                let tab_commands = self.tab.update(tab_message, self.modifiers);

                // Update filename box when anything is selected
                if let DialogKind::SaveFile { filename } = &mut self.flags.kind
                    && let Some(click_i) = click_i_opt
                    && let Some(items) = self.tab.items_opt()
                    && let Some(item) = items.get(click_i)
                    && item.state.selected
                    && !item.metadata.is_dir()
                {
                    filename.clone_from(&item.name);
                }
                // WMDE: the open dialog's box follows the selection - on a click, and on any
                // other change: arrows, the rubber band, Ctrl+A, and a ctrl-click, which drops
                // an item on release rather than on press.
                if let Some(before) = wmde_selection_before
                    && (click_i_opt.is_some() || self.wmde_selection() != before)
                {
                    self.wmde_sync_open_name(click_i_opt);
                }

                let mut commands = Vec::new();
                for tab_command in tab_commands {
                    match tab_command {
                        tab::Command::Action(action) => {
                            commands.push(self.update(Message::from(action.message())));
                        }
                        tab::Command::ChangeLocation(_tab_title, _tab_path, selection_paths) => {
                            self.filename_typed = false;
                            commands.push(Task::batch([
                                self.update_watcher(),
                                self.rescan_tab(selection_paths),
                            ]));
                        }
                        tab::Command::Surface(action) => {
                            let action = action.map(Message::TabMessage);
                            commands.push(self.update(Message::Surface(action)));
                        }
                        tab::Command::Iced(iced_command) => {
                            commands.push(iced_command.0.map(|tab_message| {
                                cosmic::action::app(Message::TabMessage(tab_message))
                            }));
                        }
                        tab::Command::OpenFile(_item_path) => {
                            if self.flags.kind.save() {
                                commands.push(self.update(Message::Save(false)));
                            } else {
                                commands.push(self.update(Message::Open));
                            }
                        }
                        tab::Command::Preview(kind) => {
                            self.context_page = ContextPage::Preview(None, kind);
                            commands.push(self.with_dialog_config(|config| {
                                config.show_details = true;
                            }));
                        }
                        tab::Command::WindowDrag => {
                            commands.push(window::drag(self.flags.window_id));
                        }
                        tab::Command::WindowToggleMaximize => {
                            commands.push(window::toggle_maximize(self.flags.window_id));
                        }
                        tab::Command::AutoScroll(scroll_speed) => {
                            // converting an f32 to an i16 here by multiplying by 10 and casting to i16
                            // further resolution isn't necessary
                            if let Some(scroll_speed_float) = scroll_speed {
                                self.auto_scroll_speed = Some((scroll_speed_float * 10.0) as i16);
                            } else {
                                self.auto_scroll_speed = None;
                            }
                        }
                        tab::Command::SetSort(_, heading_options, direction) => {
                            self.flags.state.dialog_sort_name = (heading_options, direction);
                            if let Some(state_handler) = self.flags.state_handler.as_ref()
                                && let Err(err) = state_handler.set::<&(HeadingOptions, bool)>(
                                    "dialog_sort_name",
                                    &self.flags.state.dialog_sort_name,
                                )
                            {
                                log::warn!("Failed to save dialog sort name: {err:?}");
                            }
                        }
                        unsupported => {
                            log::warn!("{unsupported:?} not supported in dialog mode");
                        }
                    }
                }
                return Task::batch(commands);
            }
            Message::TabRescan(location, parent_item_opt, mut items, selection_paths) => {
                if location == self.tab.location {
                    // Filter
                    if let Some(filter_i) = self.filter_selected
                        && let Some(filter) = self.filters.get(filter_i)
                    {
                        let mut parsed_globs = Vec::new();
                        let mut mimes = Vec::new();
                        for pattern in &filter.patterns {
                            match pattern {
                                DialogFilterPattern::Glob(value) => {
                                    match glob::Pattern::new(value) {
                                        Ok(glob) => parsed_globs.push(glob),
                                        Err(err) => {
                                            log::warn!("failed to parse glob {value:?}: {err}");
                                        }
                                    }
                                }
                                DialogFilterPattern::Mime(value) => match value.parse::<Mime>() {
                                    Ok(parsed) => mimes.push(parsed),
                                    Err(err) => {
                                        log::warn!("failed to parse mime {value:?}: {err}");
                                    }
                                },
                            }
                        }

                        items.retain(|item| {
                            // Directories are always shown
                            item.metadata.is_dir()
                                // Check for mime type match (first because it is faster)
                                    || mimes.iter().any(|filter_mime| {
                                        if filter_mime.subtype() == mime::STAR {
                                            filter_mime.type_() == item.mime.type_()
                                        } else {
                                            *filter_mime == item.mime
                                                || mime_icon::is_mime_subclass_of(&item.mime, filter_mime)
                                        }
                                    })
                                // Check for glob match (last because it is slower)
                                    || parsed_globs.iter().any(|glob| glob.matches(&item.name))
                        });
                    }

                    // Select based on filename
                    if let DialogKind::SaveFile { filename } = &self.flags.kind {
                        for item in &mut items {
                            item.state.selected = &item.name == filename;
                        }
                    }

                    self.tab.parent_item_opt = parent_item_opt;
                    self.tab.set_items(items);

                    if let Some(mut selection_paths) = selection_paths {
                        if !self.flags.kind.multiple() {
                            selection_paths.truncate(1);
                        }
                        self.tab.select_paths(selection_paths);
                    }

                    // Reset focus on location change
                    return self.focus_input();
                }
            }
            Message::TabView(view) => {
                return self.with_dialog_config(|config| {
                    config.view = view;
                });
            }
            Message::TimeConfigChange(time_config) => {
                self.flags.config.tab.military_time = time_config.military_time;
                return self.update_config();
            }
            Message::WmdeMount(key, item) => {
                if let Some(mounter) = MOUNTERS.get(&key) {
                    return mounter.mount(item).map(|()| cosmic::action::none());
                }
            }
            Message::WmdeMountAuth(auth, auth_tx) => {
                self.dialog_pages
                    .push_back(DialogPage::WmdeMountAuth(auth, auth_tx));
                return widget::text_input::focus(self.dialog_text_input.clone());
            }
            Message::WmdeMountResult(item, res) => match res {
                Ok(true) => {
                    if let Some(path) = item.path() {
                        return self.update(Message::TabMessage(tab::Message::Location(
                            Location::Path(path),
                        )));
                    }
                }
                // A cancelled password: nothing to say.
                Ok(false) => {}
                Err(error) => {
                    log::warn!("failed to mount {item:?}: {error}");
                    self.dialog_pages
                        .push_back(DialogPage::WmdeMountError { error });
                }
            },
            Message::WmdeEject(path) => {
                #[cfg(feature = "gvfs")]
                {
                    for (k, mounter_items) in &self.mounter_items {
                        if let Some(mounter) = MOUNTERS.get(k)
                            && let Some(item) = mounter_items
                                .iter()
                                .find(|&item| item.path().is_some_and(|p| p == path))
                        {
                            return mounter
                                .unmount(item.clone())
                                .map(|()| cosmic::action::none());
                        }
                    }
                }
            }
            Message::ToggleFoldersFirst => {
                return self.with_dialog_config(|config| {
                    config.folders_first = !config.folders_first;
                });
            }
            Message::ToggleShowHidden => {
                return self.with_dialog_config(|config| {
                    config.show_hidden = !config.show_hidden;
                });
            }
            Message::WindowOpened => {
                return self.focus_input();
            }
            Message::ZoomDefault => {
                return self.with_dialog_config(|config| {
                    zoom_to_default(config.view, &mut config.icon_sizes);
                });
            }
            Message::ZoomIn => {
                return self.with_dialog_config(|config| {
                    zoom_in_view(config.view, &mut config.icon_sizes);
                });
            }
            Message::ZoomOut => {
                return self.with_dialog_config(|config| {
                    zoom_out_view(config.view, &mut config.icon_sizes);
                });
            }
            Message::Surface(action) => {
                return cosmic::task::message(cosmic::Action::Surface(action));
            }
        }

        Task::none()
    }

    /// Creates a view after each update.
    fn view(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing { space_xxs, .. } = theme::spacing();

        let mut col = widget::column::with_capacity(2);

        if self.core.is_condensed()
            && let Some(term) = self.search_get()
        {
            col = col.push(
                widget::container(
                    widget::text_input::search_input("", term)
                        .width(Length::Fill)
                        .id(self.search_id.clone())
                        .on_clear(Message::SearchClear)
                        .on_input(Message::SearchInput),
                )
                .padding(space_xxs),
            );
        }

        col = col.push(
            self.tab
                .view(&self.key_binds, &self.modifiers, false, &[])
                .map(Message::TabMessage),
        );

        col.into()
    }

    fn subscription(&self) -> Subscription<Message> {
        struct WatcherSubscription;
        struct TimeSubscription;
        let mut subscriptions = vec![
            event::listen_with(|event, status, window_id| match event {
                Event::Mouse(mouse::Event::ButtonPressed(button)) => match status {
                    event::Status::Ignored => Some(Message::Mouse(window_id, button)),
                    event::Status::Captured => None,
                },
                Event::Keyboard(KeyEvent::KeyPressed {
                    key,
                    physical_key,
                    modifiers,
                    text,
                    ..
                }) => match status {
                    event::Status::Ignored => {
                        Some(Message::Key(modifiers, key, physical_key, text))
                    }
                    event::Status::Captured => {
                        if key == Key::Named(Named::Escape) {
                            Some(Message::Escape)
                        } else {
                            None
                        }
                    }
                },
                Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => {
                    Some(Message::ModifiersChanged(modifiers))
                }
                Event::Window(window::Event::CloseRequested) => {
                    Some(Message::CloseRequested(window_id))
                }
                _ => None,
            }),
            Config::subscription().map(|update| {
                if !update.errors.is_empty() {
                    log::info!(
                        "errors loading config {:?}: {:?}",
                        update.keys,
                        update.errors
                    );
                }
                Message::Config(update.config)
            }),
            cosmic_config::config_subscription::<_, TimeConfig>(
                TypeId::of::<TimeSubscription>(),
                TIME_CONFIG_ID.into(),
                1,
            )
            .map(|update| {
                if !update.errors.is_empty() {
                    log::info!(
                        "errors loading time config {:?}: {:?}",
                        update.keys,
                        update.errors
                    );
                }
                Message::TimeConfigChange(update.config)
            }),
            Subscription::run_with(TypeId::of::<WatcherSubscription>(), |_| {
                stream::channel(100, {
                    |mut output: futures::channel::mpsc::Sender<_>| async move {
                        let watcher_res = {
                            let mut output = output.clone();
                            new_debouncer(
                                time::Duration::from_millis(250),
                                Some(time::Duration::from_millis(250)),
                                move |events_res: notify_debouncer_full::DebounceEventResult| {
                                    match events_res {
                                        Ok(mut events) => {
                                            events.retain(|event| {
                                            match &event.kind {
                                                notify::EventKind::Access(_) => {
                                                    // Data not mutated
                                                    false
                                                }
                                                notify::EventKind::Modify(
                                                    notify::event::ModifyKind::Metadata(e),
                                                ) if (*e != notify::event::MetadataKind::Any
                                                    && *e
                                                        != notify::event::MetadataKind::WriteTime) =>
                                                {
                                                    // Data not mutated nor modify time changed
                                                    false
                                                }
                                                _ => true
                                            }
                                        });

                                            if !events.is_empty() {
                                                match futures::executor::block_on(async {
                                                    output.send(Message::NotifyEvents(events)).await
                                                }) {
                                                    Ok(()) => {}
                                                    Err(err) => {
                                                        log::warn!(
                                                            "failed to send notify events: {err:?}"
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                        Err(err) => {
                                            log::warn!("failed to watch files: {err:?}");
                                        }
                                    }
                                },
                            )
                        };

                        match watcher_res {
                            Ok(watcher) => {
                                match output
                                    .send(Message::NotifyWatcher(WatcherWrapper {
                                        watcher_opt: Some(watcher),
                                    }))
                                    .await
                                {
                                    Ok(()) => {}
                                    Err(err) => {
                                        log::warn!("failed to send notify watcher: {err:?}");
                                    }
                                }
                            }
                            Err(err) => {
                                log::warn!("failed to create file watcher: {err:?}");
                            }
                        }

                        std::future::pending().await
                    }
                })
            }),
            self.tab
                .subscription(
                    self.core.window.show_context
                        && matches!(
                            self.context_page,
                            ContextPage::Preview(_, PreviewKind::Selected)
                        ),
                )
                .map(Message::TabMessage),
        ];

        if let Some(scroll_speed) = self.auto_scroll_speed {
            subscriptions.push(
                iced::time::every(time::Duration::from_millis(10))
                    .with(scroll_speed)
                    .map(|(scroll_speed, _)| Message::ScrollTab(scroll_speed)),
            );
        }

        subscriptions.extend(MOUNTERS.iter().map(|(key, mounter)| {
            mounter
                .subscription()
                .with(*key)
                .map(|(key, mounter_message)| {
                    match mounter_message {
                        MounterMessage::Items(items) => Message::MounterItems(key, items),
                        // WMDE: a volume mounted from the sidebar of the dialog.
                        MounterMessage::MountResult(item, res) => {
                            Message::WmdeMountResult(item, res)
                        }
                        MounterMessage::NetworkAuth(_uri, auth, auth_tx) => {
                            Message::WmdeMountAuth(auth, auth_tx)
                        }
                        mounter_message => {
                            log::warn!("{mounter_message:?} not supported in dialog mode");
                            Message::None
                        }
                    }
                })
        }));

        Subscription::batch(subscriptions)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::wmde_resolve_open_name;

    // WMDE: the file name box of the open dialog.
    #[test]
    fn wmde_open_name_resolves_like_a_shell() {
        let home = Path::new("/home/user");
        let dir = Some(Path::new("/srv/data"));
        let resolve = |name| wmde_resolve_open_name(name, home, dir);

        assert_eq!(resolve("~"), Some(PathBuf::from("/home/user")));
        assert_eq!(
            resolve("~/a/b.txt"),
            Some(PathBuf::from("/home/user/a/b.txt"))
        );
        assert_eq!(
            resolve("/etc/hostname"),
            Some(PathBuf::from("/etc/hostname"))
        );
        assert_eq!(
            resolve("notes.txt"),
            Some(PathBuf::from("/srv/data/notes.txt"))
        );
        assert_eq!(
            resolve("sub/notes.txt"),
            Some(PathBuf::from("/srv/data/sub/notes.txt"))
        );
        // Only a leading "~/" is the home folder; "~name" is a plain name.
        assert_eq!(resolve("~notes"), Some(PathBuf::from("/srv/data/~notes")));
        // A relative name needs a folder to be relative to.
        assert_eq!(wmde_resolve_open_name("notes.txt", home, None), None);
        assert_eq!(
            wmde_resolve_open_name("/etc/hostname", home, None),
            Some(PathBuf::from("/etc/hostname"))
        );
    }
}
