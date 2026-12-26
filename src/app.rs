// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use crate::scan::has_recents;
use crate::trash::TrashItem;
use cosmic::app::{self, Core, Task, Template, WindowAction, WindowType, context_drawer};
use cosmic::core::Auto;
use cosmic::cosmic_config::{self, ConfigGet, ConfigSet};
use cosmic::iced::clipboard::dnd::DndAction;
use cosmic::iced::core::SmolStr;
use cosmic::iced::core::widget::operation::focusable::unfocus;
use cosmic::iced::futures::{self, SinkExt};
use cosmic::iced::keyboard::key::Physical;
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers};
#[cfg(all(feature = "wayland", feature = "desktop-applet"))]
use cosmic::iced::platform_specific::shell::wayland::commands::overlap_notify::overlap_notify;
use cosmic::iced::runtime::{clipboard, task};
use cosmic::iced::widget::button::focus;
use cosmic::iced::widget::scrollable;
use cosmic::iced::widget::scrollable::AbsoluteOffset;
use cosmic::iced::window::{self, Event as WindowEvent, Id as WindowId};
use cosmic::iced::{self, Alignment, Event, Length, Size, Subscription, event, mouse, stream};
#[cfg(all(feature = "wayland", feature = "desktop-applet"))]
use cosmic::iced::{
    Limits, Point, Rectangle,
    event::wayland::{Event as WaylandEvent, OutputEvent, OverlapNotifyEvent},
    platform_specific::runtime::wayland::layer_surface::{
        IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
    },
    platform_specific::shell::wayland::commands::layer_surface::{
        Anchor, KeyboardInteractivity, Layer, destroy_layer_surface,
    },
};
use cosmic::widget::about::About;
use cosmic::widget::dnd_destination::DragId;
use cosmic::widget::menu::action::MenuAction;
use cosmic::widget::menu::key_bind::KeyBind;
use cosmic::widget::segmented_button::{self, Entity, ReorderEvent};
use cosmic::widget::{self, icon, settings, space};
use cosmic::{Application, ApplicationExt, Element, cosmic_theme, executor, surface, theme};
use mime_guess::Mime;
use notify_debouncer_full::notify::{self, RecommendedWatcher};
use notify_debouncer_full::{DebouncedEvent, Debouncer, RecommendedCache, new_debouncer};
use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::Key as SlotMapKey;
use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::num::NonZeroU16;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::{self, Duration, Instant};
use std::{env, fmt, fs, io, process};
use tokio::sync::mpsc;
#[cfg(all(feature = "wayland", feature = "desktop-applet"))]
use wayland_client::{Proxy, protocol::wl_output::WlOutput};

use crate::clipboard::{
    ClipboardCache, ClipboardCopy, ClipboardKind, ClipboardPaste, ClipboardPasteImage,
    ClipboardPasteText, ClipboardPasteVideo, offers_pasteable,
};
use crate::config::{
    AppTheme, Config, DesktopConfig, Favorite, IconSizes, State, TIME_CONFIG_ID, TabConfig,
    TimeConfig, TypeToSearch,
};
use crate::dialog::{Dialog, DialogKind, DialogMessage, DialogResult, DialogSettings};
use crate::item::{DirSize, FsKind, Item, ItemMetadata, folder_icon_symbolic, item_from_path};
use crate::key_bind::key_binds;
use crate::localize::LANGUAGE_SORTER;
use crate::location::{Location, SearchLocation};
use crate::mime_app::{self, MimeApp, MimeAppCache, MimeAppMatch};
use crate::mounter::{
    MOUNTERS, MounterAuth, MounterItem, MounterItems, MounterKey, MounterMessage,
};
use crate::mouse_area::MouseArea;
use crate::operation::{
    Controller, Counts, Operation, OperationError, OperationSelection, ReplaceResult,
    copy_unique_path, rename_problem,
};
use crate::properties::{self, Properties};
use crate::spawn_detached::spawn_detached;
use crate::tab::{self, HOVER_DURATION, HeadingOptions, SORT_OPTION_FALLBACK, Tab};
use crate::trash::{Trash, TrashExt};
use crate::zoom::{zoom_in_view, zoom_out_view, zoom_to_default};
use crate::{FxOrderMap, context_action, fl, home_dir, menu, mime_icon};
use cosmic::wmde_sidebar as sidebar;

/// Window-manager app id used for floating file-chooser dialog windows.
/// Must stay byte-identical to wmde-comp's tiling exception for this id.
pub const DIALOG_APP_ID: &str = "fun.wmde.files.dialog";

/// WMDE: the main window, its tabs in the title bar.
pub(crate) const MAIN_WINDOW: WindowType =
    WindowType::tabs(Size::new(1024.0, 768.0), Size::new(360.0, 180.0));

/// The desktop view options window.
const VIEW_OPTIONS_WINDOW: WindowType =
    WindowType::normal(Size::new(480.0, 444.0), Size::new(360.0, 180.0));

/// The preview window.
const PREVIEW_WINDOW: WindowType =
    WindowType::normal(Size::new(480.0, 600.0), Size::new(360.0, 180.0));

/// WMDE: the properties window.
const PROPERTIES_WINDOW: WindowType =
    WindowType::normal(Size::new(480.0, 640.0), Size::new(360.0, 180.0))
        .without_minimize()
        .without_maximize();

/// WMDE: app id of the file operations window.
///
/// Its own, not `DIALOG_APP_ID`: the panel groups and paints by app id, so this is what earns
/// the window its own button, its own icon (`res/fun.wmde.files.operations.desktop`) and the
/// progress bar of the operation it is showing. Adding an app id means four places - the
/// entry, the icon, this constant, and the tiling exception in wmde-comp.
pub const OPERATIONS_APP_ID: &str = "fun.wmde.files.operations";

/// WMDE: the file operations window. A second copy started while the first one runs adds a row
/// to it rather than a window. The template leaves its closing to the application: Alt+F4 asks
/// the same question the close button does.
const OPERATIONS_WINDOW: WindowType = WindowType::Template(Template::Progress {
    size: Size::new(520.0, 220.0),
});

/// WMDE: how long an operation has to run before it is worth a window of its own. Copying a
/// single small file finishes well inside this, and the window never appears.
const OPERATIONS_WINDOW_DELAY: Duration = Duration::from_millis(500);

const REPOSITORY_URL: &str = "https://github.com/Lin-WMDE/wmde-files";
/// WMDE: problems of every program of the desktop are reported in one place.
const ISSUES_URL: &str = "https://github.com/Lin-WMDE/wmde-desktop/issues";

/// Scrollable body of a framed secondary window. The frame paints the background.
fn window_body<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    widget::container(widget::scrollable(content.into()))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

static PERMANENT_DELETE_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("permanent-delete-button"));

static DELETE_TRASH_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("delete-trash-button"));

static CONFIRM_OPEN_WITH_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("confirm-open-with-button"));

static CONFIRM_CONTEXT_ACTION_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("confirm-context-action-button"));

static EMPTY_TRASH_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("empty-trash-button"));

static SET_EXECUTABLE_AND_LAUNCH_CONFIRM_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("set-executable-and-launch-confirm-button"));

static FAVORITE_PATH_ERROR_REMOVE_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("favorite-path-error-remove-button"));

static MOUNT_ERROR_TRY_AGAIN_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("mount-error-try-again-button"));

pub(crate) static REPLACE_BUTTON_ID: LazyLock<widget::Id> =
    LazyLock::new(|| widget::Id::new("replace-button"));

#[derive(Clone, Debug)]
pub enum Mode {
    App,
    Desktop,
}

#[derive(Clone, Debug)]
pub struct Flags {
    pub config_handler: Option<cosmic_config::Config>,
    pub config: Config,
    pub state_handler: Option<cosmic_config::Config>,
    pub state: State,
    pub mode: Mode,
    pub locations: Vec<Location>,
    pub uris: Vec<url::Url>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    About,
    /// WMDE: the "add network drive" panel, from the menu of the network view.
    AddNetworkDrive,
    AddToSidebar,
    Compress,
    Copy,
    /// WMDE: the address of the selected network devices.
    CopyAddress,
    CopyPath,
    CopyTo,
    Cut,
    CosmicSettingsDesktop,
    CosmicSettingsDisplays,
    CosmicSettingsWallpaper,
    DesktopViewOptions,
    Delete,
    EditHistory,
    EditLocation,
    Eject,
    EmptyTrash,
    #[cfg(feature = "desktop")]
    ExecEntryAction(usize),
    ExtractHere,
    ExtractTo,
    HistoryNext,
    HistoryPrevious,
    ItemDown,
    ItemLeft,
    ItemPageDown,
    ItemPageUp,
    ItemRight,
    ItemUp,
    LocationUp,
    MoveTo,
    NewFile,
    NewFolder,
    Open,
    OpenInNewTab,
    OpenInNewWindow,
    OpenItemLocation,
    OpenTerminal,
    /// WMDE: the web UI of the selected network devices, in the browser.
    OpenWebInterface,
    OpenWith,
    RunContextAction(usize),
    Paste,
    PermanentlyDelete,
    Preview,
    Properties,
    Reload,
    RemoveFromRecents,
    Rename,
    /// WMDE: the "Help" menu.
    ReportProblem,
    /// WMDE: the "Help" menu.
    Repository,
    RestoreFromTrash,
    SearchActivate,
    SelectFirst,
    SelectLast,
    SelectAll,
    SetSort(HeadingOptions, bool),
    Settings,
    TabClose,
    TabNew,
    TabNext,
    TabPrev,
    TabViewGrid,
    TabViewList,
    ToggleFoldersFirst,
    ToggleShowHidden,
    ToggleSort(HeadingOptions),
    WindowClose,
    WindowNew,
    ZoomDefault,
    ZoomIn,
    ZoomOut,
    Recents,
}

impl Action {
    fn message(&self, entity_opt: Option<Entity>) -> Message {
        match self {
            Self::About => Message::OpenAbout,
            Self::AddNetworkDrive => Message::TabMessage(entity_opt, tab::Message::AddNetworkDrive),
            Self::AddToSidebar => Message::AddToSidebar(entity_opt),
            Self::Compress => Message::Compress(entity_opt),
            Self::Copy => Message::Copy(entity_opt),
            Self::CopyAddress => Message::CopyAddress(entity_opt),
            Self::CopyPath => Message::CopyPath(entity_opt),
            Self::CopyTo => Message::CopyTo(entity_opt),
            Self::Cut => Message::Cut(entity_opt),
            Self::CosmicSettingsDesktop => Message::CosmicSettings("desktop"),
            Self::CosmicSettingsDisplays => Message::CosmicSettings("displays"),
            Self::CosmicSettingsWallpaper => Message::CosmicSettings("wallpaper"),
            Self::Delete => Message::Delete(entity_opt),
            Self::DesktopViewOptions => Message::DesktopViewOptions,
            Self::EditHistory => Message::ToggleContextPage(ContextPage::EditHistory),
            Self::EditLocation => Message::TabMessage(entity_opt, tab::Message::EditLocationEnable),
            Self::Eject => Message::Eject,
            Self::EmptyTrash => Message::TabMessage(None, tab::Message::EmptyTrash),
            Self::ExtractHere => Message::ExtractHere(entity_opt),
            Self::ExtractTo => Message::ExtractTo(entity_opt),
            #[cfg(feature = "desktop")]
            Self::ExecEntryAction(action) => {
                Message::TabMessage(entity_opt, tab::Message::ExecEntryAction(None, *action))
            }
            Self::HistoryNext => Message::TabMessage(entity_opt, tab::Message::GoNext),
            Self::HistoryPrevious => Message::TabMessage(entity_opt, tab::Message::GoPrevious),
            Self::ItemDown => Message::TabMessage(entity_opt, tab::Message::ItemDown),
            Self::ItemLeft => Message::TabMessage(entity_opt, tab::Message::ItemLeft),
            Self::ItemPageDown => Message::TabMessage(entity_opt, tab::Message::ItemPageDown),
            Self::ItemPageUp => Message::TabMessage(entity_opt, tab::Message::ItemPageUp),
            Self::ItemRight => Message::TabMessage(entity_opt, tab::Message::ItemRight),
            Self::ItemUp => Message::TabMessage(entity_opt, tab::Message::ItemUp),
            Self::LocationUp => Message::TabMessage(entity_opt, tab::Message::LocationUp),
            Self::MoveTo => Message::MoveTo(entity_opt),
            Self::NewFile => Message::NewItem(entity_opt, false),
            Self::NewFolder => Message::NewItem(entity_opt, true),
            Self::Open => Message::TabMessage(entity_opt, tab::Message::Open(None)),
            Self::OpenInNewTab => Message::OpenInNewTab(entity_opt),
            Self::OpenWebInterface => Message::OpenWebInterface(entity_opt),
            Self::OpenInNewWindow => Message::OpenInNewWindow(entity_opt),
            Self::OpenItemLocation => Message::OpenItemLocation(entity_opt),
            Self::OpenTerminal => Message::OpenTerminal(entity_opt),
            Self::OpenWith => Message::OpenWithDialog(entity_opt),
            Self::RunContextAction(action) => {
                Message::TabMessage(entity_opt, tab::Message::RunContextAction(*action))
            }
            Self::Paste => Message::Paste(entity_opt),
            Self::PermanentlyDelete => Message::PermanentlyDelete(entity_opt),
            Self::Preview => Message::Preview(entity_opt),
            Self::Properties => Message::Properties(entity_opt),
            Self::Reload => Message::TabMessage(entity_opt, tab::Message::Reload),
            Self::RemoveFromRecents => Message::RemoveFromRecents(entity_opt),
            Self::Rename => Message::Rename(entity_opt),
            Self::ReportProblem => Message::LaunchUrl(ISSUES_URL.to_string()),
            Self::Repository => Message::LaunchUrl(REPOSITORY_URL.to_string()),
            Self::RestoreFromTrash => Message::RestoreFromTrash(entity_opt),
            Self::SearchActivate => Message::SearchActivate,
            Self::SelectAll => Message::TabMessage(entity_opt, tab::Message::SelectAll),
            Self::SelectFirst => Message::TabMessage(entity_opt, tab::Message::SelectFirst),
            Self::SelectLast => Message::TabMessage(entity_opt, tab::Message::SelectLast),
            Self::SetSort(sort, dir) => {
                Message::TabMessage(entity_opt, tab::Message::SetSort(*sort, *dir))
            }
            Self::Settings => Message::ToggleContextPage(ContextPage::Settings),
            Self::TabClose => Message::TabClose(entity_opt),
            Self::TabNew => Message::TabNew,
            Self::TabNext => Message::TabNext,
            Self::TabPrev => Message::TabPrev,
            Self::TabViewGrid => Message::TabView(entity_opt, tab::View::Grid),
            Self::TabViewList => Message::TabView(entity_opt, tab::View::List),
            Self::ToggleFoldersFirst => Message::ToggleFoldersFirst,
            Self::ToggleShowHidden => Message::ToggleShowHidden,
            Self::ToggleSort(sort) => {
                Message::TabMessage(entity_opt, tab::Message::ToggleSort(*sort))
            }
            Self::WindowClose => Message::WindowClose,
            Self::WindowNew => Message::WindowNew,
            Self::ZoomDefault => Message::ZoomDefault(entity_opt),
            Self::ZoomIn => Message::ZoomIn(entity_opt),
            Self::ZoomOut => Message::ZoomOut(entity_opt),
            Self::Recents => Message::Recents,
        }
    }
}

impl MenuAction for Action {
    type Message = Message;

    fn message(&self) -> Message {
        self.message(None)
    }
}

#[derive(Clone, Debug)]
pub struct PreviewItem(pub Box<Item>);

impl PartialEq for PreviewItem {
    fn eq(&self, other: &Self) -> bool {
        self.0.location_opt == other.0.location_opt
    }
}

impl Eq for PreviewItem {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PreviewKind {
    Custom(PreviewItem),
    Location(Location),
    Selected,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum NavMenuAction {
    ClearRecents,
    EmptyTrash,
    Open(segmented_button::Entity),
    OpenWith(segmented_button::Entity),
    OpenInNewTab(segmented_button::Entity),
    OpenInNewWindow(segmented_button::Entity),
    Preview(segmented_button::Entity),
    RunContextAction(segmented_button::Entity, usize),
    RemoveFromSidebar(segmented_button::Entity),
    ChangeSidebarLabel(segmented_button::Entity),
}

impl MenuAction for NavMenuAction {
    type Message = Message;

    fn message(&self) -> Self::Message {
        Message::NavMenuAction(*self)
    }
}

/// WMDE: what a drag over a sidebar row points at - the folder of the row itself, or the slot
/// at this index in `config.favorites`, where a dropped path becomes a new bookmark.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SidebarDrop {
    Into(Location),
    Insert(usize),
}

/// Messages that are used specifically by our [`App`].
#[derive(Clone, Debug)]
pub enum Message {
    AddToSidebar(Option<Entity>),
    AppTheme(AppTheme),
    CloseToast(widget::ToastId),
    Compress(Option<Entity>),
    Config(Config),
    Copy(Option<Entity>),
    CopyAddress(Option<Entity>),
    CopyPath(Option<Entity>),
    CopyTo(Option<Entity>),
    CopyToResult(DialogResult),
    CosmicSettings(&'static str),
    Cut(Option<Entity>),
    Delete(Option<Entity>),
    DesktopConfig(DesktopConfig),
    DesktopViewOptions,
    DesktopDialogs(bool),
    /// WMDE: the window of the desktop's dialogs is there and can be given the keyboard.
    DesktopDialogsOpened,
    DialogCancel,
    DialogComplete,
    Eject,
    FileDialogMessage(DialogMessage),
    DialogPush(DialogPage, Option<widget::Id>),
    DialogUpdate(DialogPage),
    DialogUpdateComplete(DialogPage),
    ExtractHere(Option<Entity>),
    ExtractTo(Option<Entity>),
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    Focused(window::Id),
    Key(window::Id, Modifiers, Key, Physical, Option<SmolStr>),
    LaunchUrl(String),
    MaybeExit,
    ModifiersChanged(window::Id, Modifiers),
    MounterItems(MounterKey, MounterItems),
    MountResult(MounterKey, MounterItem, Result<bool, String>),
    /// WMDE: a volume plugged in during the session was mounted on its own.
    Automounted(String, PathBuf),
    Mouse(window::Id, mouse::Button),
    MoveTo(Option<Entity>),
    MoveToResult(DialogResult),
    NavBarClose(Entity),
    NavBarContext(Entity),
    NavMenuAction(NavMenuAction),
    NetworkAuth(MounterKey, String, MounterAuth, mpsc::Sender<MounterAuth>),
    NetworkDriveInput(String),
    NetworkDriveOpenEntityAfterMount {
        entity: Entity,
    },
    NetworkDriveOpenTabAfterMount {
        location: Location,
    },
    NetworkDriveSubmit,
    /// WMDE: connect to a server from the recent servers of the panel.
    NetworkDriveRecent(String),
    NetworkResult(MounterKey, String, Result<bool, String>),
    // WMDE: a background network:/// device discovery finished; re-scan any network:/// tab.
    NetworkDiscoveryUpdated,
    NewItem(Option<Entity>, bool),
    #[cfg(feature = "notify")]
    Notification(Arc<std::sync::Mutex<notify_rust::NotificationHandle>>),
    NotifyEvents(Vec<DebouncedEvent>),
    NotifyWatcher(WatcherWrapper),
    OpenAbout,
    OpenTerminal(Option<Entity>),
    OpenInNewTab(Option<Entity>),
    OpenWebInterface(Option<Entity>),
    OpenInNewWindow(Option<Entity>),
    OpenItemLocation(Option<Entity>),
    OpenWithBrowse,
    OpenWithDialog(Option<Entity>),
    OpenWithSelection(usize),
    OpenWithSearchClear,
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    Overlap(window::Id, OverlapNotifyEvent),
    Paste(Option<Entity>),
    PasteContents(PathBuf, ClipboardPaste),
    PasteImage(PathBuf),
    PasteImageContents(PathBuf, ClipboardPasteImage),
    PasteText(PathBuf),
    PasteTextContents(PathBuf, ClipboardPasteText),
    PasteVideo(PathBuf),
    PasteVideoContents(PathBuf, ClipboardPasteVideo),
    CheckClipboard,
    /// WMDE: the clipboard read by its data, where its mime types cannot be listed.
    CheckClipboardData,
    CheckClipboardImage,
    CheckClipboardVideo,
    CheckClipboardText,
    RetryCheckClipboard(ClipboardCache),
    ClipboardCached(ClipboardCache),
    // WMDE: the operations window.
    OperationsCloseRequested,
    OperationsCancelAll,
    WindowCloseRequest(window::Id),
    OperationsKeepGoing,
    PendingCancel(u64),
    PendingCancelAll,
    PendingComplete(u64, OperationSelection),
    PendingError(u64, OperationError),
    PendingResults(Vec<(u64, OperationSelection)>, Vec<(u64, OperationError)>),
    PendingPause(u64, bool),
    PendingPauseAll(bool),
    PendingTick,
    PermanentlyDelete(Option<Entity>),
    Preview(Option<Entity>),
    /// Size of the folder in the details drawer when it is not an item of a tab.
    PreviewDirSize(PathBuf, DirSize),
    /// WMDE: open the properties window of what is selected.
    Properties(Option<Entity>),
    /// WMDE: something happened in a properties window.
    PropertiesWindow(window::Id, properties::Message),
    ReloadMimeAppCache,
    ReorderTab(ReorderEvent),
    RescanRecents,
    RescanTrash,
    RemoveFromRecents(Option<Entity>),
    Rename(Option<Entity>),
    ReplaceResult(ReplaceResult),
    RestoreFromTrash(Option<Entity>),
    SaveSortNames,
    ScrollTab(i16),
    SearchActivate,
    SearchClear,
    SearchInput(String),
    SetShowDetails(bool),
    SetShowRecents(bool),
    SetAutomount(bool),
    SetTypeToSearch(TypeToSearch),
    SystemThemeModeChange,
    Size(window::Id, Size),
    TabActivate(Entity),
    TabNext,
    TabPrev,
    TabClose(Option<Entity>),
    TabConfig(TabConfig),
    TabMessage(Option<Entity>, tab::Message),
    TabNew,
    // WMDE: open a sidebar location in a background tab (middle-click)
    WmdeOpenInBackgroundTab(Location),
    // WMDE: eject/unmount the drive at this path (sidebar eject button)
    WmdeEject(PathBuf),
    /// WMDE: mount an unmounted volume picked in the sidebar.
    WmdeMount(MounterKey, MounterItem),
    TabRescan(
        Entity,
        Location,
        Option<Box<Item>>,
        Vec<Item>,
        Option<Vec<PathBuf>>,
    ),
    TabView(Option<Entity>, tab::View),
    TimeConfigChange(TimeConfig),
    ToggleContextPage(ContextPage),
    ToggleFoldersFirst,
    ToggleShowHidden,
    Undo(usize),
    UndoTrash(widget::ToastId, Arc<[PathBuf]>),
    UndoTrashStart(Vec<TrashItem>),
    WindowClose,
    WindowCloseRequested(window::Id),
    /// WMDE: the title bar of a secondary window was used.
    Window(window::Id, WindowAction),
    WindowMaximize(window::Id, bool),
    WindowNew,
    ZoomDefault(Option<Entity>),
    ZoomIn(Option<Entity>),
    ZoomOut(Option<Entity>),
    DndHoverLocTimeout(Location),
    DndHoverTabTimeout(Entity),
    DndEnterNav(SidebarDrop),
    DndExitNav(SidebarDrop),
    DndEnterTab(Entity, Vec<String>),
    DndExitTab,
    DndDropTab(Entity, Option<ClipboardPaste>, DndAction),
    DndDropNav(Location, Option<ClipboardPaste>, DndAction),
    DndAddFavorites(usize, Option<ClipboardPaste>),
    Recents,
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    OutputEvent(OutputEvent, WlOutput),
    Cosmic(app::Action),
    None,
    Surface(surface::Action<Message>),
    CutPaths(Vec<PathBuf>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ContextPage {
    EditHistory,
    NetworkDrive,
    Preview(Option<Entity>, PreviewKind),
    Settings,
}

#[derive(Clone, Debug)]
pub enum DialogPage {
    EmptyTrash,
    FailedOperation(u64),
    FailedOperations(Vec<u64>),
    MountError {
        mounter_key: MounterKey,
        item: MounterItem,
        error: String,
    },
    NetworkAuth {
        mounter_key: MounterKey,
        uri: String,
        auth: MounterAuth,
        auth_tx: mpsc::Sender<MounterAuth>,
    },
    NetworkError {
        mounter_key: MounterKey,
        uri: String,
        error: String,
    },
    NewItem {
        parent: PathBuf,
        name: String,
        dir: bool,
    },
    RunContextAction {
        action: usize,
        paths: Box<[PathBuf]>,
    },
    OpenWith {
        path: PathBuf,
        mime: mime_guess::Mime,
        selected: usize,
        store_opt: Option<Arc<MimeApp>>,
        search_app_name: String,
    },
    PermanentlyDelete {
        paths: Box<[PathBuf]>,
    },
    DeleteTrash {
        items: Vec<TrashItem>,
    },
    ChangeSidebarLabel {
        entity: Entity,
        label: String,
    },
    RenameItem {
        from: PathBuf,
        parent: PathBuf,
        name: String,
        dir: bool,
    },
    Replace {
        from: Box<Item>,
        to: Box<Item>,
        multiple: bool,
        apply_to_all: bool,
        conflict_count: usize,
        tx: mpsc::Sender<ReplaceResult>,
    },
    SetExecutableAndLaunch {
        path: PathBuf,
    },
    FavoritePathError {
        path: PathBuf,
        entity: Entity,
    },
}

pub struct DialogPages {
    pages: VecDeque<DialogPage>,
}

impl Default for DialogPages {
    fn default() -> Self {
        Self::new()
    }
}

impl DialogPages {
    pub const fn new() -> Self {
        Self {
            pages: VecDeque::new(),
        }
    }

    pub fn front(&self) -> Option<&DialogPage> {
        self.pages.front()
    }

    pub fn front_mut(&mut self) -> Option<&mut DialogPage> {
        self.pages.front_mut()
    }

    pub fn push_back(&mut self, page: DialogPage) -> Task<Message> {
        let task = if self.pages.is_empty() {
            Task::done(cosmic::Action::App(Message::DesktopDialogs(true)))
        } else {
            Task::none()
        };
        self.pages.push_back(page);
        task
    }

    pub fn push_front(&mut self, page: DialogPage) -> Task<Message> {
        let task = if self.pages.is_empty() {
            Task::done(cosmic::Action::App(Message::DesktopDialogs(true)))
        } else {
            Task::none()
        };
        self.pages.push_front(page);
        task
    }

    #[must_use]
    pub fn pop_front(&mut self) -> Option<(DialogPage, Task<Message>)> {
        let page = self.pages.pop_front()?;
        let task = if self.pages.is_empty() {
            Task::done(cosmic::Action::App(Message::DesktopDialogs(false)))
        } else {
            Task::none()
        };
        Some((page, task))
    }

    pub fn update_front(&mut self, page: DialogPage) {
        if !self.pages.is_empty() {
            self.pages[0] = page;
        }
    }

    /// WMDE: whether an operation is standing still until one of these pages is answered. The
    /// question about a replacement is the only one an operation asks.
    fn holds_operation(&self) -> bool {
        self.pages
            .iter()
            .any(|page| matches!(page, DialogPage::Replace { .. }))
    }
}

pub struct FavoriteIndex(usize);

pub struct MounterData(MounterKey, MounterItem);

#[derive(Clone, Debug)]
pub enum WindowKind {
    Desktop(Entity),
    DesktopViewOptions,
    Dialogs(widget::Id),
    FileDialog(Option<Box<[PathBuf]>>),
    /// WMDE: progress of the running file operations. Replaces the upstream window footer.
    Operations,
    Preview(Option<Entity>, PreviewKind),
    /// WMDE: its state is in `App::properties`.
    Properties,
}

pub struct WatcherWrapper {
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

struct Window {
    kind: WindowKind,
    modifiers: Modifiers,
}

impl Window {
    fn new(kind: WindowKind) -> Self {
        Self {
            kind,
            modifiers: Modifiers::empty(),
        }
    }
}

// The [`App`] stores application-specific state.
pub struct App {
    core: Core,
    about: About,
    nav_bar_context_id: segmented_button::Entity,
    nav_model: segmented_button::SingleSelectModel,
    tab_model: segmented_button::Model<segmented_button::SingleSelect>,
    config_handler: Option<cosmic_config::Config>,
    state_handler: Option<cosmic_config::Config>,
    config: Config,
    state: State,
    mode: Mode,
    app_themes: Vec<String>,
    compio_tx: mpsc::Sender<Pin<Box<dyn Future<Output = ()> + Send>>>,
    context_page: ContextPage,
    dialog_pages: DialogPages,
    dialog_text_input: widget::Id,
    key_binds: HashMap<KeyBind, Action>,
    margin: FxHashMap<window::Id, (f32, f32, f32, f32)>,
    mime_app_cache: MimeAppCache,
    modifiers: Modifiers,
    mounter_items: FxHashMap<MounterKey, MounterItems>,
    // WMDE: cached disk usage (total bytes, free bytes) per drive path; refreshed on mount
    // changes instead of stat-ing on every render (and skips remote mounts to avoid UI hangs).
    wmde_disk_usage: HashMap<PathBuf, (u64, u64)>,
    // WMDE: fixed local disks GIO does not list, refreshed with `wmde_disk_usage`.
    wmde_local_disks: Vec<crate::local_disks::LocalDisk>,
    // WMDE: cached (path, total, free) for the CURRENT tab location via a single statvfs of
    // the real path - correct for /home and other filesystems the mounter never reports.
    // Refreshed on location change and after operations, not per render.
    wmde_loc_disk: Option<(PathBuf, u64, u64)>,
    // WMDE: is the trash empty? Only so the sidebar can show the full/empty icon: Trash::icon
    // reads the trash directories, which must not happen on every render (same reason
    // tab::wmde_location_icon uses a static handle). Refreshed on RescanTrash.
    wmde_trash_empty: bool,
    // WMDE: does the history of recent files hold anything? Read from its file when the menu of
    // that sidebar row is asked for, not on every render.
    wmde_has_recents: bool,
    must_save_sort_names: bool,
    network_drive_connecting: Option<(MounterKey, String)>,
    network_drive_input: String,
    #[cfg(feature = "notify")]
    notification_opt: Option<Arc<std::sync::Mutex<notify_rust::NotificationHandle>>>,
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    overlap: FxHashMap<String, (window::Id, Rectangle)>,
    pending_operation_id: u64,
    pending_operations: BTreeMap<u64, (Operation, Controller)>,
    progress_operations: BTreeSet<u64>,
    complete_operations: BTreeMap<u64, Operation>,
    failed_operations: BTreeMap<u64, (Operation, Controller, String)>,
    // WMDE: the operations window, and whether it is currently asking to confirm a cancel.
    operations_window: Option<window::Id>,
    operations_confirm_cancel: bool,
    // WMDE: when the first operation worth a window started. The window waits out
    // `OPERATIONS_WINDOW_DELAY` before appearing, so a copy of one small file never gets one.
    operations_since: Option<Instant>,
    // WMDE: the open properties windows, and which of them started an operation: that window
    // is where its failure is told.
    properties: FxHashMap<window::Id, Properties>,
    properties_operations: FxHashMap<u64, window::Id>,
    // WMDE: rate estimate per operation id, fed by the 100 ms tick.
    operation_rates: FxHashMap<u64, RateState>,
    // WMDE: progress broadcaster for the panel. `None` in `Mode::Desktop`.
    #[cfg(feature = "unity")]
    unity: Option<crate::unity::Sender>,
    // WMDE: last value handed to it, in whole percents, so a tick that moved nothing sends
    // nothing.
    #[cfg(feature = "unity")]
    unity_last: Option<(i32, bool)>,
    scrollable_id: widget::Id,
    search_id: widget::Id,
    size: Option<Size>,
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    layer_sizes: FxHashMap<window::Id, Size>,
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    surface_ids: FxHashMap<WlOutput, WindowId>,
    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    surface_names: FxHashMap<WindowId, String>,
    toasts: widget::toaster::Toasts<Message>,
    watcher_opt: Option<(
        Debouncer<RecommendedWatcher, RecommendedCache>,
        FxHashSet<PathBuf>,
    )>,
    windows: FxHashMap<window::Id, Window>,
    nav_dnd_hover: Option<(SidebarDrop, Instant)>,
    tab_dnd_hover: Option<(Entity, Instant)>,
    type_select_prefix: String,
    type_select_last_key: Option<Instant>,
    nav_drag_id: DragId,
    tab_drag_id: DragId,
    auto_scroll_speed: Option<i16>,
    file_dialog_opt: Option<Dialog<Message>>,
    clipboard_cache: ClipboardCache,
}

impl App {
    /// Returns true if the clipboard cache contains pasteable content
    fn clipboard_has_content(&self) -> bool {
        !matches!(self.clipboard_cache, ClipboardCache::Empty)
    }

    fn push_dialog(&mut self, page: DialogPage, focus_id: Option<widget::Id>) -> Task<Message> {
        let t = self.dialog_pages.push_back(page);
        if let Some(focus_id) = focus_id {
            Task::batch([t, focus(focus_id)])
        } else {
            t
        }
    }

    /// WMDE: gives the keyboard to the dialog the desktop shows.
    ///
    /// On the desktop a dialog gets a window of its own, and focus asked for along with the
    /// dialog comes before that window and is lost. The window asks again once it is open.
    fn focus_desktop_dialog(&self) -> Task<Message> {
        let Some(page) = self.dialog_pages.front() else {
            return Task::none();
        };
        match page {
            DialogPage::NetworkAuth { .. }
            | DialogPage::NewItem { .. }
            | DialogPage::OpenWith { .. } => {
                widget::text_input::focus(self.dialog_text_input.clone())
            }
            DialogPage::ChangeSidebarLabel { .. } => Task::batch([
                widget::text_input::focus(self.dialog_text_input.clone()),
                widget::text_input::select_all(self.dialog_text_input.clone()),
            ]),
            DialogPage::RenameItem { name, .. } => Task::batch([
                widget::text_input::focus(self.dialog_text_input.clone()),
                widget::text_input::select_until_last(self.dialog_text_input.clone(), name, '.'),
            ]),
            DialogPage::EmptyTrash => focus(EMPTY_TRASH_BUTTON_ID.clone()),
            DialogPage::MountError { .. } => focus(MOUNT_ERROR_TRY_AGAIN_BUTTON_ID.clone()),
            DialogPage::RunContextAction { .. } => focus(CONFIRM_CONTEXT_ACTION_BUTTON_ID.clone()),
            DialogPage::PermanentlyDelete { .. } => focus(PERMANENT_DELETE_BUTTON_ID.clone()),
            DialogPage::DeleteTrash { .. } => focus(DELETE_TRASH_BUTTON_ID.clone()),
            DialogPage::Replace { .. } => focus(REPLACE_BUTTON_ID.clone()),
            DialogPage::SetExecutableAndLaunch { .. } => {
                focus(SET_EXECUTABLE_AND_LAUNCH_CONFIRM_BUTTON_ID.clone())
            }
            DialogPage::FavoritePathError { .. } => {
                focus(FAVORITE_PATH_ERROR_REMOVE_BUTTON_ID.clone())
            }
            // An alert answers Enter by itself, the network error names no button.
            DialogPage::FailedOperation(_)
            | DialogPage::FailedOperations(_)
            | DialogPage::NetworkError { .. } => Task::none(),
        }
    }

    fn open_file(&mut self, paths: &[impl AsRef<Path>]) -> Task<Message> {
        let mut tasks = Vec::new();

        // Associate all paths to its MIME type
        // This allows handling paths as groups if possible, such as launching a single video
        // player that is passed every path.
        // WMDE: archives are not special here. They go to their application like any file,
        // and by default that is wmde-archiver.
        let mut groups: FxHashMap<Mime, Vec<PathBuf>> = FxHashMap::default();
        for (mime, path) in paths.iter().map(|path| {
            (
                mime_icon::mime_for_path(path, None, false),
                path.as_ref().to_owned(),
            )
        }) {
            groups.entry(mime).or_default().push(path);
        }

        'outer: for (mime, paths) in groups {
            log::debug!("Attempting to launch app\n\tfor: {mime}\n\twith: {paths:?}");

            // First launch apps that can be launched directly
            if mime == "application/x-desktop" {
                #[cfg(feature = "desktop")]
                {
                    // Try opening desktop application
                    Self::launch_desktop_entries(&paths);
                    continue;
                }
            } else if mime == "application/x-executable" || mime == "application/vnd.appimage" {
                // Try opening executable
                for path in paths {
                    let mut command = std::process::Command::new(&path);
                    match spawn_detached(&mut command) {
                        Ok(()) => {}
                        Err(err) => match err.kind() {
                            io::ErrorKind::PermissionDenied => {
                                // If permission is denied, try marking as executable, then running
                                tasks.push(self.push_dialog(
                                    DialogPage::SetExecutableAndLaunch { path },
                                    Some(SET_EXECUTABLE_AND_LAUNCH_CONFIRM_BUTTON_ID.clone()),
                                ));
                            }
                            _ => {
                                log::warn!("failed to execute {}: {}", path.display(), err);
                            }
                        },
                    }
                }
                continue;
            }

            // Try mime apps, which should be faster than xdg-open
            if self.launch_from_mime_cache(&mime, &paths) {
                continue;
            }

            // loop through subclasses if available
            if let Some(mime_sub_classes) = mime_icon::parent_mime_types(&mime) {
                for sub_class in mime_sub_classes {
                    if self.launch_from_mime_cache(&sub_class, &paths) {
                        continue 'outer;
                    }
                }
            }

            // Fall back to using open crate
            for path in paths {
                match open::that_detached(&path) {
                    Ok(()) => {
                        if self.config.show_recents {
                            let _ = recently_used_xbel::update_recently_used(
                                &path,
                                Self::APP_ID.to_string(),
                                "wmde-files".to_string(),
                                None,
                            );
                        }
                    }
                    Err(err) => {
                        log::warn!("failed to open {}: {}", path.display(), err);
                    }
                }
            }
        }

        Task::batch(tasks)
    }

    #[cfg(feature = "desktop")]
    fn launch_desktop_entries(paths: &[impl AsRef<Path>]) {
        use cosmic::desktop::fde::DesktopEntry;
        let locales = cosmic::desktop::fde::get_languages_from_env();

        for path in paths.iter().map(AsRef::as_ref) {
            match DesktopEntry::from_path::<&str>(path, None) {
                Ok(entry) => match entry.exec() {
                    Some(exec) => {
                        match mime_app::exec_to_command(
                            exec,
                            entry.name(&locales).as_deref().unwrap_or_default(),
                            Some(path),
                            &[] as &[&str; 0],
                        ) {
                            Some(commands) => {
                                let cwd_opt = entry.desktop_entry("Path");

                                for mut command in commands {
                                    if let Some(cwd) = cwd_opt {
                                        command.current_dir(cwd);
                                    }
                                    // WMDE: `Terminal=true` runs in the default terminal.
                                    if entry.terminal() {
                                        command = mime_app::in_terminal(command);
                                    }

                                    if let Err(err) = spawn_detached(&mut command) {
                                        log::warn!("failed to execute {}: {}", path.display(), err);
                                    }
                                }
                            }
                            None => {
                                log::warn!(
                                    "failed to parse {}: invalid Desktop Entry/Exec",
                                    path.display()
                                );
                            }
                        }
                    }
                    None => {
                        log::warn!(
                            "failed to parse {}: missing Desktop Entry/Exec",
                            path.display()
                        );
                    }
                },
                Err(err) => {
                    log::warn!("failed to parse {}: {}", path.display(), err);
                }
            }
        }
    }

    fn launch_from_mime_cache<P>(&self, mime: &Mime, paths: &[P]) -> bool
    where
        P: std::fmt::Debug + AsRef<Path> + AsRef<std::ffi::OsStr>,
    {
        for app in self.mime_app_cache.get(mime) {
            let Some(commands) = app.command(paths) else {
                continue;
            };
            let len = commands.len();

            for (i, mut command) in commands.into_iter().enumerate() {
                match spawn_detached(&mut command) {
                    Ok(()) => {
                        if self.config.show_recents {
                            for path in paths {
                                let _ = recently_used_xbel::update_recently_used(
                                    &path.into(),
                                    Self::APP_ID.to_string(),
                                    "wmde-files".to_string(),
                                    None,
                                );
                            }
                        }

                        return true;
                    }
                    Err(err) => {
                        // More than one command: The app doesn't support lists of paths so each command
                        // is associated with one instance
                        //
                        // One command: Attempted to launch one app with multiple paths
                        let path = if len > 1 {
                            format!("{:?}", paths.get(i))
                        } else {
                            format!("{paths:?}")
                        };
                        log::warn!("failed to open {:?} with {:?}: {}", path, app.id, err);
                    }
                }
            }
        }

        // No app matched for mimes and paths
        false
    }

    #[cfg(feature = "desktop")]
    fn exec_entry_action(entry: &cosmic::desktop::DesktopEntryData, action: usize) {
        if let Some(action) = entry.desktop_actions.get(action) {
            // Largely copied from COSMIC app library
            let mut exec = shlex::Shlex::new(&action.exec);
            match exec.next() {
                Some(cmd) if !cmd.contains('=') => {
                    let mut proc = std::process::Command::new(cmd);
                    proc.args(exec.filter(|arg| !arg.starts_with('%')));
                    // WMDE: `Terminal=true` holds for the actions of the entry too.
                    if entry.terminal {
                        proc = mime_app::in_terminal(proc);
                    }
                    let _ = tokio::process::Command::from(proc).spawn();
                }
                _ => (),
            }
        } else {
            log::warn!(
                "Invalid actions index `{action}` for desktop entry {}",
                entry.name
            );
        }
    }

    fn destination_selection_dialog(
        &mut self,
        paths: &[impl AsRef<Path>],
        on_result: impl Fn(DialogResult) -> Message + 'static,
        title: impl Into<String>,
        accept_label: impl AsRef<str>,
    ) -> Task<Message> {
        if let Some(destination) = paths
            .first()
            .and_then(|first| first.as_ref().parent())
            .map(Path::to_path_buf)
        {
            let mut tasks = Vec::new();
            if let Some(old_dialog) = self.file_dialog_opt.take() {
                let old_id = old_dialog.window_id();
                self.windows.remove(&old_id);
                tasks.push(window::close(old_id));
            }
            let (mut dialog, dialog_task) = Dialog::new(
                DialogSettings::new()
                    .kind(DialogKind::OpenFolder)
                    .path(destination)
                    .parent(self.core.main_window_id()),
                Message::FileDialogMessage,
                on_result,
            );
            let set_title_task = dialog.set_title(title);
            dialog.set_accept_label(accept_label);
            self.windows.insert(
                dialog.window_id(),
                Window::new(WindowKind::FileDialog(Some(
                    paths.iter().map(|x| x.as_ref().to_path_buf()).collect(),
                ))),
            );
            self.file_dialog_opt = Some(dialog);
            tasks.push(set_title_task);
            tasks.push(dialog_task);
            Task::batch(tasks)
        } else {
            Task::none()
        }
    }

    fn move_to(&mut self, paths: &[impl AsRef<Path>]) -> Task<Message> {
        self.destination_selection_dialog(
            paths,
            Message::MoveToResult,
            fl!("move-to-title"),
            fl!("move-to-button-label"),
        )
    }

    fn copy_to(&mut self, paths: &[impl AsRef<Path>]) -> Task<Message> {
        self.destination_selection_dialog(
            paths,
            Message::CopyToResult,
            fl!("copy-to-title"),
            fl!("copy-to-button-label"),
        )
    }

    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
    fn handle_overlap(&mut self) {
        let mut overlaps: FxHashMap<_, _> = self
            .windows
            .keys()
            .map(|k| (*k, (0., 0., 0., 0.)))
            .collect();
        let mut sorted_overlaps: Box<[_]> = self.overlap.values().collect();
        sorted_overlaps
            .sort_by(|a, b| (b.1.width * b.1.height).total_cmp(&(a.1.width * b.1.height)));

        for (w_id, overlap) in sorted_overlaps {
            let Some((bl, br, tl, tr, size)) = self.layer_sizes.get(w_id).map(|s| {
                (
                    Rectangle::new(
                        Point::new(0., s.height / 2.),
                        Size::new(s.width / 2., s.height / 2.),
                    ),
                    Rectangle::new(
                        Point::new(s.width / 2., s.height / 2.),
                        Size::new(s.width / 2., s.height / 2.),
                    ),
                    Rectangle::new(Point::new(0., 0.), Size::new(s.width / 2., s.height / 2.)),
                    Rectangle::new(
                        Point::new(s.width / 2., 0.),
                        Size::new(s.width / 2., s.height / 2.),
                    ),
                    *s,
                )
            }) else {
                continue;
            };
            let tl = tl.intersects(overlap);
            let tr = tr.intersects(overlap);
            let bl = bl.intersects(overlap);
            let br = br.intersects(overlap);
            let Some((top, left, bottom, right)) = overlaps.get_mut(w_id) else {
                continue;
            };
            if tl && tr {
                *top += overlap.height;
            }
            if tl && bl {
                *left += overlap.width;
            }
            if bl && br {
                *bottom += overlap.height;
            }
            if tr && br {
                *right += overlap.width;
            }

            let min_dim =
                if overlap.width / size.width.max(1.) > overlap.height / size.height.max(1.) {
                    (0., overlap.height)
                } else {
                    (overlap.width, 0.)
                };
            // just one quadrant with overlap
            if tl && !(tr || bl) {
                *top += min_dim.1;
                *left += min_dim.0;
            }
            if tr && !(tl || br) {
                *top += min_dim.1;
                *right += min_dim.0;
            }
            if bl && !(br || tl) {
                *bottom += min_dim.1;
                *left += min_dim.0;
            }
            if br && !(bl || tr) {
                *bottom += min_dim.1;
                *right += min_dim.0;
            }
        }
        self.margin = overlaps;
    }

    fn open_tab_entity(
        &mut self,
        location: Location,
        activate: bool,
        selection_paths: Option<Vec<PathBuf>>,
        scrollable_id: widget::Id,
        window_id: Option<window::Id>,
    ) -> (Entity, Task<Message>) {
        let mut tab = Tab::new(
            location.clone(),
            self.config.tab,
            self.config.thumb_cfg,
            Some(&self.state.sort_names),
            scrollable_id,
            window_id,
        );
        tab.mode = match self.mode {
            Mode::App => tab::Mode::App,
            Mode::Desktop => {
                tab.config.view = tab::View::Grid;
                tab::Mode::Desktop
            }
        };

        let entity = self
            .tab_model
            .insert()
            .text(tab.title())
            .icon(wmde_tab_icon(&tab.location))
            .data(tab)
            .closable();

        let entity = if activate {
            entity.activate().id()
        } else {
            entity.id()
        };

        let mut tasks = Vec::with_capacity(4);
        if activate {
            tasks.push(task::widget(unfocus()));
        }
        tasks.push(self.update_title());
        tasks.push(self.update_watcher());
        tasks.push(self.update_tab(entity, location, selection_paths));
        (entity, Task::batch(tasks))
    }

    fn open_tab(
        &mut self,
        location: Location,
        activate: bool,
        selection_paths: Option<Vec<PathBuf>>,
    ) -> Task<Message> {
        self.open_tab_entity(
            location,
            activate,
            selection_paths,
            self.scrollable_id.clone(),
            None,
        )
        .1
    }

    // This wrapper ensures that local folders use trash and remote folders permanently delete with a dialog
    fn delete(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> Task<Message> {
        let mut dialog_paths = Vec::new();
        let mut trash_paths = Vec::new();

        for path in paths {
            //TODO: is there a smarter way to check this? (like checking for trash folders)
            let can_trash = match path.metadata() {
                Ok(metadata) => matches!(FsKind::new(&metadata), FsKind::Local),
                Err(err) => {
                    log::warn!("failed to get metadata for {}: {}", path.display(), err);
                    false
                }
            };
            if can_trash {
                trash_paths.push(path);
            } else {
                dialog_paths.push(path);
            }
        }

        let mut tasks = Vec::new();
        if !dialog_paths.is_empty() {
            tasks.push(self.update(Message::DialogPush(
                DialogPage::PermanentlyDelete {
                    paths: dialog_paths.into_boxed_slice(),
                },
                Some(PERMANENT_DELETE_BUTTON_ID.clone()),
            )));
        }
        if !trash_paths.is_empty() {
            tasks.push(self.operation(Operation::Delete { paths: trash_paths }));
        }
        Task::batch(tasks)
    }

    fn operation(&mut self, operation: Operation) -> Task<Message> {
        let id = self.pending_operation_id;
        let controller = Controller::default();
        let compio_tx = self.compio_tx.clone();

        self.pending_operation_id += 1;
        if operation.show_progress_notification() {
            self.progress_operations.insert(id);
            // WMDE: start the clock for the operations window. An operation joining one that
            // is already running does not restart it - the window is already earned.
            if self.operations_window.is_none() && self.operations_since.is_none() {
                self.operations_since = Some(Instant::now());
            }
        }
        self.pending_operations
            .insert(id, (operation.clone(), controller.clone()));
        // WMDE: the bar on the panel appears with the operation, not on the next tick.
        self.wmde_unity_publish();

        // Use a task to send operations to the compio runtime thread.
        cosmic::Task::stream(cosmic::iced::stream::channel(4, move |msg_tx| async move {
            let (tx, rx) = tokio::sync::oneshot::channel();

            let msg_tx = Arc::new(tokio::sync::Mutex::new(msg_tx));

            let msg_tx_clone = msg_tx.clone();

            _ = compio_tx
                .send(Box::pin(async move {
                    let msg = match operation.perform(&msg_tx_clone, controller).await {
                        Ok(result_paths) => Message::PendingComplete(id, result_paths),
                        Err(err) => Message::PendingError(id, err),
                    };

                    _ = tx.send(msg);
                }))
                .await;

            if let Ok(msg) = rx.await {
                let _ = msg_tx.lock().await.send(msg).await;
            }
        }))
        .map(cosmic::Action::App)
    }

    /// Will join operations together into a single task that will return a single
    /// Message::PendingResults message when all operations are complete.
    fn join_operations(&mut self, operations: Vec<Operation>) -> Task<Message> {
        Task::batch(
            operations
                .into_iter()
                .map(|operation| self.operation(operation)),
        )
        .collect()
        .map(|messages| {
            let results = messages.into_iter().fold(
                Message::PendingResults(Vec::new(), Vec::new()),
                |mut acc, message| {
                    if let Message::PendingResults(completed, errors) = &mut acc {
                        match message {
                            cosmic::Action::App(Message::PendingComplete(id, selection)) => {
                                completed.push((id, selection));
                            }
                            cosmic::Action::App(Message::PendingError(id, err)) => {
                                errors.push((id, err));
                            }
                            _ => {}
                        }
                    }
                    acc
                },
            );
            cosmic::Action::App(results)
        })
    }

    fn handle_completed_operations(
        &mut self,
        completed: Vec<(u64, OperationSelection)>,
    ) -> Task<Message> {
        let mut commands = Vec::with_capacity(4 * completed.len());
        let mut op_sel = OperationSelection::default();
        for (id, op_sel_pending) in completed {
            op_sel.ignored.extend(op_sel_pending.ignored);
            op_sel.selected.extend(op_sel_pending.selected);
            if let Some((op, _)) = self.pending_operations.remove(&id) {
                // Show toast for some operations
                if let Some(description) = op.toast() {
                    if let Operation::Delete { ref paths } = op {
                        let paths: Arc<[PathBuf]> = Arc::from(paths.as_slice());
                        commands.push(
                            self.toasts
                                .push(
                                    widget::toaster::Toast::new(description)
                                        .action(fl!("undo"), move |tid| {
                                            Message::UndoTrash(tid, paths.clone())
                                        }),
                                )
                                .map(cosmic::Action::App),
                        );
                    } else {
                        commands.push(
                            self.toasts
                                .push(widget::toaster::Toast::new(description))
                                .map(cosmic::Action::App),
                        );
                    }
                }

                // If a favorite for a path has been renamed or moved, update it.
                if let Operation::Rename { ref from, ref to } = op {
                    if self.update_favorites([(from, to)].as_slice()) {
                        commands.push(self.update_config());
                    }
                } else if let Operation::Move {
                    ref paths, ref to, ..
                } = op
                {
                    let path_changes: Box<[_]> = paths
                        .iter()
                        .filter_map(|from| from.file_name().map(|name| (from, to.join(name))))
                        .collect();
                    if self.update_favorites(&path_changes) {
                        commands.push(self.update_config());
                    }
                }

                if matches!(op, Operation::RemoveFromRecents { .. }) {
                    commands.push(self.rescan_recents());
                }

                self.properties_operations.remove(&id);
                commands.push(self.properties_operation_done(&op));

                self.complete_operations.insert(id, op);
            }
        }
        // Close progress notification if all relevant operations are finished
        if !self
            .pending_operations
            .values()
            .any(|(op, _)| op.show_progress_notification())
        {
            self.progress_operations.clear();
        }
        self.wmde_unity_publish();
        // WMDE: the tick goes away with the last pending operation, so the window has to be
        // told here rather than left waiting for a tick that will not come.
        commands.push(self.wmde_operations_sync());
        // Potentially show a notification
        commands.push(self.update_notification());
        // Rescan and select based on operation
        commands.push(self.rescan_operation_selection(op_sel));
        // WMDE: file counts/free space changed - refresh drive bars and the status disk
        self.wmde_refresh_disk_usage();
        self.wmde_refresh_loc_disk();

        Task::batch(commands)
    }

    fn handle_operation_errors(&mut self, errors: Vec<(u64, OperationError)>) -> Task<Message> {
        let mut tasks = Vec::new();
        let mut failed = Vec::new();
        for (id, err) in errors.into_iter() {
            if let Some((op, controller)) = self.pending_operations.remove(&id) {
                let properties_window = self.properties_operations.remove(&id);
                // Only show dialog if not cancelled
                if !controller.is_cancelled() {
                    // WMDE: the dialog is drawn only in the main window, which may be gone.
                    log::error!("operation {id} failed: {err}");
                    // WMDE: what a properties window asked for is answered in it.
                    if let Some(properties) =
                        properties_window.and_then(|window_id| self.properties.get_mut(&window_id))
                    {
                        properties.operation_failed(err.to_string());
                    } else {
                        failed.push(id);
                    }
                }

                // Remove from progress
                self.progress_operations.remove(&id);
                self.failed_operations
                    .insert(id, (op, controller, err.to_string()));
            }
        }
        if !failed.is_empty() {
            // WMDE: one failure is told in the singular.
            let page = if let [id] = failed[..] {
                DialogPage::FailedOperation(id)
            } else {
                DialogPage::FailedOperations(failed)
            };
            tasks.push(self.dialog_pages.push_back(page));
            tasks.push(widget::text_input::focus(self.dialog_text_input.clone()));
        }

        // Close progress notification if all relevant operations are finished
        if !self
            .pending_operations
            .values()
            .any(|(op, _)| op.show_progress_notification())
        {
            self.progress_operations.clear();
        }
        self.wmde_unity_publish();
        // WMDE: see `handle_completed_operations`.
        tasks.push(self.wmde_operations_sync());
        // WMDE: a failed or cancelled last operation ends the run just as a finished one
        // does: close the notification and let a process without windows exit.
        tasks.push(self.update_notification());
        Task::batch(tasks)
    }

    fn remove_window(&mut self, id: &window::Id) {
        if let Some(window) = self.windows.remove(id) {
            match window.kind {
                WindowKind::Desktop(entity) => {
                    // Remove the tab from the tab model
                    self.tab_model.remove(entity);
                }
                // Only if this is still the current one: a close event for a window that has
                // already been replaced would otherwise disown its successor.
                WindowKind::Operations if self.operations_window == Some(*id) => {
                    self.operations_window = None;
                    self.operations_confirm_cancel = false;
                }
                WindowKind::Properties => {
                    // This also stops the counting.
                    self.properties.remove(id);
                }
                _ => {}
            }
        }
    }

    /// WMDE: opens the properties window of the selected items or, in a window of the file
    /// manager, of the folder it shows when nothing is selected.
    fn open_properties(&mut self, entity_opt: Option<Entity>) -> Task<Message> {
        let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
        let Some(tab) = self.tab_model.data::<Tab>(entity) else {
            return Task::none();
        };
        let mut selected = tab
            .items_opt()
            .into_iter()
            .flatten()
            .filter(|item| item.state.selected)
            .peekable();
        let properties = if selected.peek().is_some() {
            Properties::new(selected, false)
        } else if matches!(self.mode, Mode::App) {
            Properties::new(tab.parent_item_opt.as_deref(), true)
        } else {
            None
        };
        let Some(mut properties) = properties else {
            return Task::none();
        };

        if let Some((id, _)) = self
            .properties
            .iter()
            .find(|(_, open)| open.is_about(&properties))
        {
            return window::gain_focus(*id);
        }

        let (id, command) = window::open(PROPERTIES_WINDOW.settings(DIALOG_APP_ID));
        self.windows.insert(id, Window::new(WindowKind::Properties));
        let title = self.set_window_title(properties.title(), id);
        let refresh = Self::properties_task(id, properties.refresh());
        let count = Self::properties_task(id, properties.start_count());
        self.properties.insert(id, properties);
        Task::batch([
            command.map(|_id| cosmic::action::none()),
            title,
            refresh,
            count,
        ])
    }

    fn properties_task(
        id: window::Id,
        task: cosmic::iced::Task<properties::Message>,
    ) -> Task<Message> {
        task.map(move |message| cosmic::action::app(Message::PropertiesWindow(id, message)))
    }

    fn update_properties(&mut self, id: window::Id, message: properties::Message) -> Task<Message> {
        // Counting may report to a window that is gone by now.
        let Some(properties) = self.properties.get_mut(&id) else {
            return Task::none();
        };
        match properties.update(message) {
            Some(properties::Command::Operations(operations)) => {
                let first = self.pending_operation_id;
                let task = self.join_operations(operations);
                self.properties_operations
                    .extend((first..self.pending_operation_id).map(|operation| (operation, id)));
                task
            }
            Some(properties::Command::SetOpenWith(mime, app_id)) => {
                self.mime_app_cache.set_default(mime, app_id);
                Task::none()
            }
            None => Task::none(),
        }
    }

    /// WMDE: the open properties windows learn of an operation, whoever started it.
    fn properties_operation_done(&mut self, operation: &Operation) -> Task<Message> {
        let mut tasks = Vec::new();
        let mut titles = Vec::new();
        for (id, properties) in &mut self.properties {
            if !properties.operation_done(operation) {
                continue;
            }
            // The panel and the window switcher show it.
            titles.push((*id, properties.title()));
            tasks.push(Self::properties_task(*id, properties.refresh()));
            if matches!(operation, Operation::Rename { .. }) && properties.is_counting() {
                tasks.push(Self::properties_task(*id, properties.start_count()));
            }
        }
        for (id, title) in titles {
            tasks.push(self.set_window_title(title, id));
        }
        Task::batch(tasks)
    }

    fn rescan_operation_selection(&mut self, op_sel: OperationSelection) -> Task<Message> {
        log::info!("rescan_operation_selection {op_sel:?}");
        let entity = self.tab_model.active();
        let Some(tab) = self.tab_model.data::<Tab>(entity) else {
            return Task::none();
        };
        let Some(items) = tab.items_opt() else {
            return Task::none();
        };
        for item in items {
            if item.state.selected {
                if let Some(path) = item.path_opt()
                    && (op_sel.selected.contains(path) || op_sel.ignored.contains(path))
                {
                    // Ignore if path in selected or ignored paths
                    continue;
                }

                // Return if there is a previous selection not matching
                return Task::none();
            }
        }
        self.update_tab(entity, tab.location.clone(), Some(op_sel.selected))
    }

    fn update_tab(
        &mut self,
        entity: Entity,
        location: Location,
        selection_paths: Option<Vec<PathBuf>>,
    ) -> Task<Message> {
        if let Location::Search(_, term, ..) = location {
            self.search_set(entity, Some(term), selection_paths)
        } else {
            self.rescan_tab(entity, location, selection_paths)
        }
    }

    fn rescan_tab(
        &mut self,
        entity: Entity,
        location: Location,
        selection_paths: Option<Vec<PathBuf>>,
    ) -> Task<Message> {
        log::info!("rescan_tab {entity:?} {location:?} {selection_paths:?}");
        let icon_sizes = self.config.tab.icon_sizes;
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
                        entity,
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

    fn rescan_trash(&mut self) -> Task<Message> {
        let needs_reload: Box<[_]> = self
            .tab_model
            .iter()
            .filter_map(|entity| {
                let tab = self.tab_model.data::<Tab>(entity)?;
                tab.location
                    .is_trash()
                    .then_some((entity, tab.location.clone()))
            })
            .collect();

        let commands = needs_reload
            .into_iter()
            .map(|(entity, location)| self.update_tab(entity, location, None));

        Task::batch(commands)
    }

    fn rescan_recents(&mut self) -> Task<Message> {
        let needs_reload: Box<[_]> = self
            .tab_model
            .iter()
            .filter_map(|entity| {
                let tab = self.tab_model.data::<Tab>(entity)?;
                tab.location
                    .is_recents()
                    .then_some((entity, tab.location.clone()))
            })
            .collect();

        let commands = needs_reload
            .into_iter()
            .map(|(entity, location)| self.update_tab(entity, location, None));

        Task::batch(commands)
    }

    fn search_get(&self) -> Option<&str> {
        let entity = self.tab_model.active();
        let tab = self.tab_model.data::<Tab>(entity)?;
        match &tab.location {
            Location::Search(_, term, ..) => Some(term),
            _ => None,
        }
    }

    fn search_set_active(&mut self, term_opt: Option<String>) -> Task<Message> {
        let entity = self.tab_model.active();
        self.search_set(entity, term_opt, None)
    }

    fn search_set(
        &mut self,
        tab: Entity,
        term_opt: Option<String>,
        selection_paths: Option<Vec<PathBuf>>,
    ) -> Task<Message> {
        let mut title_location_opt = None;
        if let Some(tab) = self.tab_model.data_mut::<Tab>(tab) {
            let location_opt = match term_opt {
                Some(term) => {
                    let search_location = if let Some(path) = tab.location.path_opt() {
                        Some(SearchLocation::Path(path.clone()))
                    } else if tab.location.is_recents() {
                        Some(SearchLocation::Recents)
                    } else if tab.location.is_trash() {
                        Some(SearchLocation::Trash)
                    } else {
                        None
                    };

                    search_location.map(|search_location| {
                        (
                            Location::Search(
                                search_location,
                                term,
                                tab.config.show_hidden,
                                Instant::now(),
                            ),
                            true,
                        )
                    })
                }
                None => match &tab.location {
                    Location::Search(search_location, ..) => match search_location {
                        SearchLocation::Path(path) => Some((Location::Path(path.clone()), false)),
                        SearchLocation::Recents => Some((Location::Recents, false)),
                        SearchLocation::Trash => Some((Location::Trash, false)),
                    },
                    _ => None,
                },
            };
            if let Some((location, focus_search)) = location_opt {
                tab.change_location(&location, None);
                title_location_opt = Some((tab.title(), tab.location.clone(), focus_search));
            }
        }
        if let Some((title, location, focus_search)) = title_location_opt {
            self.tab_model.text_set(tab, title);
            self.tab_model.icon_set(tab, wmde_tab_icon(&location));
            return Task::batch([
                self.update_title(),
                self.update_watcher(),
                self.rescan_tab(tab, location, selection_paths),
                if focus_search {
                    widget::text_input::focus(self.search_id.clone())
                } else {
                    Task::none()
                },
            ]);
        }
        Task::none()
    }

    fn selected_paths(
        &self,
        entity_opt: Option<Entity>,
    ) -> impl Iterator<Item = PathBuf> + use<'_> {
        let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
        self.tab_model
            .data::<Tab>(entity)
            .into_iter()
            .flat_map(|tab| {
                tab.selected_locations()
                    .into_iter()
                    .filter_map(Location::into_path_opt)
            })
    }

    /// WMDE: the selected devices of a tab at `network:///`.
    #[cfg(feature = "gvfs")]
    fn selected_network_devices(
        &self,
        entity_opt: Option<Entity>,
    ) -> Vec<crate::network_discovery::Device> {
        let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
        self.tab_model
            .data::<Tab>(entity)
            .and_then(Tab::items_opt)
            .into_iter()
            .flatten()
            .filter(|item| item.state.selected)
            .filter_map(|item| match &item.metadata {
                ItemMetadata::NetworkDevice(device) => Some((**device).clone()),
                _ => None,
            })
            .collect()
    }

    fn set_cut(&mut self, entity_opt: Option<Entity>) {
        let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
        if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
            tab.cut_selected();
        }
    }

    /// Rebuilds the bindings from the configuration, so that a shortcut edited in
    /// the settings app takes effect in a window that is already open.
    fn update_key_binds(&mut self) {
        self.key_binds = key_binds(
            &match self.mode {
                Mode::App => tab::Mode::App,
                Mode::Desktop => tab::Mode::Desktop,
            },
            &crate::shortcuts::shortcuts_config(self.config.shortcuts_custom.clone()),
        );
    }

    fn update_config(&mut self) -> Task<Message> {
        // WMDE: removable volumes are mounted by the desktop layer alone - it lives for the
        // whole session, and a second process would mount the same volume again. A switch
        // flipped in the settings of a window reaches it through the config watch.
        if matches!(self.mode, Mode::Desktop) {
            for mounter in MOUNTERS.values() {
                mounter.automount(self.config.automount);
            }
        }
        self.update_key_binds();
        self.update_nav_model();
        // Tabs are collected first to placate the borrowck
        let tabs: Box<[_]> = self.tab_model.iter().collect();
        // Update main conf and each tab with the new config
        let commands = std::iter::once(cosmic::command::set_theme(self.config.app_theme.theme()))
            .chain(tabs.into_iter().map(|entity| {
                self.update(Message::TabMessage(
                    Some(entity),
                    tab::Message::Config(self.config.tab),
                ))
            }));
        Task::batch(commands)
    }

    fn update_desktop(&mut self) -> Task<Message> {
        let needs_reload: Box<[_]> = (self.tab_model.iter())
            .filter_map(|entity| {
                let tab = self.tab_model.data::<Tab>(entity)?;
                if let Location::Desktop(path, output, _) = &tab.location {
                    Some((
                        entity,
                        Location::Desktop(path.clone(), output.clone(), self.config.desktop),
                    ))
                } else {
                    None
                }
            })
            .collect();

        let mut commands = Vec::with_capacity(needs_reload.len());
        for (entity, location) in needs_reload {
            if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
                tab.location = location.clone();
            }
            commands.push(self.update_tab(entity, location, None));
        }
        Task::batch(commands)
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

    // WMDE: the cached disk (total, free) for the mount whose path is the longest prefix of `path`.
    fn wmde_current_disk(&self, path: &std::path::Path) -> Option<(u64, u64)> {
        match &self.wmde_loc_disk {
            Some((p, total, avail)) if p.as_path() == path => Some((*total, *avail)),
            _ => None,
        }
    }

    // WMDE: Win11-style status bar, rendered at the bottom of the body (not the libcosmic
    // footer slot, which is transparent and inset). Without a selection: item count + the
    // current disk's total/used/free. With a selection: the selected count + combined size.
    fn wmde_status_bar(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing {
            space_xxxs,
            space_s,
            ..
        } = theme::spacing();
        let tab_opt = self.tab_model.active_data::<Tab>();
        let (count, selected_count, selected_size) = match tab_opt {
            Some(tab) => match tab.items_opt() {
                Some(items) => {
                    // Count what the view actually shows (hidden items are filtered unless enabled).
                    let show_hidden = tab.config.show_hidden;
                    let count = items
                        .iter()
                        .filter(|item| show_hidden || !item.hidden)
                        .count();
                    // WMDE: the size of the selection counts only what has a size; a selection
                    // of folders or network devices has none, and no "0 B" is shown for it.
                    let (selected_count, selected_size) = items
                        .iter()
                        .filter(|item| item.state.selected)
                        .fold((0usize, None), |(c, sz): (usize, Option<u64>), item| {
                            let size = item.metadata.file_size();
                            (c + 1, sz.map_or(size, |sz| Some(sz + size.unwrap_or(0))))
                        });
                    (count, selected_count, selected_size)
                }
                None => (0, 0, None),
            },
            None => (0, 0, None),
        };

        let text = if selected_count > 0 {
            match selected_size {
                Some(size) => format!(
                    "{}  |  {}",
                    fl!("status-selected", selected = selected_count),
                    crate::format_size(size)
                ),
                None => fl!("status-selected", selected = selected_count),
            }
        } else {
            let disk = tab_opt
                .and_then(|tab| match &tab.location {
                    Location::Path(p) | Location::Desktop(p, ..) => Some(p.clone()),
                    _ => None,
                })
                .and_then(|p| self.wmde_current_disk(&p));
            match disk {
                Some((total, avail)) => format!(
                    "{}  |  {}",
                    fl!("status-items", items = count),
                    fl!(
                        "status-disk",
                        total = crate::format_size(total),
                        used = crate::format_size(total.saturating_sub(avail)),
                        free = crate::format_size(avail)
                    )
                ),
                None => fl!("status-items", items = count),
            }
        };

        widget::column::with_children(vec![
            widget::divider::horizontal::default().into(),
            widget::container(widget::text::caption(text))
                .padding([space_xxxs, space_s])
                .width(Length::Fill)
                .into(),
        ])
        .into()
    }

    // WMDE: recompute the fixed local disks and cached per-drive disk usage. Called on startup
    // and on mount changes, NOT on every render.
    fn wmde_refresh_disk_usage(&mut self) {
        let (disks, usage) = wmde_scan_drives(&self.mounter_items);
        self.wmde_disk_usage = usage;
        if disks != self.wmde_local_disks {
            self.wmde_local_disks = disks;
            self.update_nav_model();
        }
    }

    // WMDE: statvfs the current tab's real path once, so the status bar shows the correct
    // filesystem even when it is not a mounter-reported drive (e.g. a separate /home partition).
    fn wmde_refresh_loc_disk(&mut self) {
        self.wmde_loc_disk = self
            .tab_model
            .active_data::<Tab>()
            .and_then(|tab| match &tab.location {
                Location::Path(p) | Location::Desktop(p, ..) => Some(p.clone()),
                _ => None,
            })
            .and_then(|p| wmde_fs_usage(&p).map(|(total, avail)| (p, total, avail)));
    }

    fn wmde_sidebar(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing { space_xxxs, .. } = theme::spacing();
        let current_path = self
            .tab_model
            .active_data::<Tab>()
            .and_then(|t| match &t.location {
                Location::Path(p) => Some(p.clone()),
                _ => None,
            });
        let active_location = self.tab_model.active_data::<Tab>().map(|t| &t.location);
        let hover = self.nav_dnd_hover.as_ref().map(|(target, _)| target);
        // WMDE: a drop on a row lands in its folder, a drop on the edge of a bookmark makes a new
        // bookmark there; the zones themselves are drawn by the shared sidebar.
        let drops: sidebar::DropMessages<SidebarDrop, ClipboardPaste, Message> =
            sidebar::DropMessages::new(
                |target, data, action| match target {
                    SidebarDrop::Into(location) => Message::DndDropNav(location, data, action),
                    SidebarDrop::Insert(index) => Message::DndAddFavorites(index, data),
                },
                Message::DndEnterNav,
                Message::DndExitNav,
            );
        // WMDE: a right press names the row the menu is for; the menu itself is one for the
        // whole sidebar, see the end of this function.
        let with_menu = |row: Element<'static, Message>,
                         location: &Location,
                         bookmark: bool|
         -> Element<'static, Message> {
            let entity = self.wmde_nav_row(location, bookmark);
            MouseArea::new(row)
                .on_right_press(move |_| Message::NavBarContext(entity))
                .into()
        };
        let mut col = widget::column::with_capacity(self.config.favorites.len() + 8)
            .spacing(space_xxxs)
            .padding(sidebar::column_padding());

        // The bookmarks on show, with their index in `config.favorites`: a drop on the edge of
        // one inserts there.
        let shown: Vec<(usize, &Favorite, PathBuf)> = self
            .config
            .favorites
            .iter()
            .enumerate()
            .filter_map(|(index, favorite)| favorite.path_opt().map(|path| (index, favorite, path)))
            .collect();
        for (n, (index, favorite, path)) in shown.iter().enumerate() {
            let (index, favorite, path) = (*index, *favorite, path.clone());
            let after = shown
                .get(n + 1)
                .map_or(self.config.favorites.len(), |(next, ..)| *next);
            let name = favorite.display_name().unwrap_or_else(|| fl!("filesystem"));
            let ic = if path.is_dir() {
                crate::item::folder_icon(&path, 16)
            } else {
                sidebar::named("text-x-generic")
            };
            let selected = current_path.as_deref() == Some(path.as_path());
            let location = match favorite {
                Favorite::Network {
                    uri,
                    name: net_name,
                    path: net_path,
                } => Location::Network(uri.clone(), net_name.clone(), Some(net_path.clone())),
                _ => Location::Path(path.clone()),
            };
            col = col.push(sidebar::drop_bookmark(
                with_menu(
                    wmde_sidebar_entry(ic, name, location.clone(), selected),
                    &location,
                    true,
                ),
                path.is_dir().then_some(SidebarDrop::Into(location)),
                SidebarDrop::Insert(index),
                SidebarDrop::Insert(after),
                n + 1 == shown.len(),
                hover,
                &drops,
            ));
        }

        if self.config.show_recents {
            col = col.push(with_menu(
                wmde_sidebar_entry(
                    sidebar::named("document-open-recent"),
                    fl!("recents"),
                    Location::Recents,
                    active_location == Some(&Location::Recents),
                ),
                &Location::Recents,
                false,
            ));
        }

        col = col.push(sidebar::drop_row(
            with_menu(
                wmde_sidebar_entry(
                    sidebar::named(if self.wmde_trash_empty {
                        "user-trash"
                    } else {
                        "user-trash-full"
                    }),
                    fl!("trash"),
                    Location::Trash,
                    active_location == Some(&Location::Trash),
                ),
                &Location::Trash,
                false,
            ),
            SidebarDrop::Into(Location::Trash),
            hover,
            &drops,
        ));

        // --- WMDE: devices with disk-usage bars ---
        col = col.push(sidebar::header(fl!("devices")));

        // (name, icon, nav_location, fuse_path, ejectable), split by locality: local disks land
        // under Devices, gvfs mounts of remote shares under Network - as in the Nemo layout.
        let mut drives: Vec<(String, widget::icon::Handle, Location, PathBuf, bool)> = Vec::new();
        let mut shares = Vec::new();
        drives.push((
            fl!("filesystem"),
            sidebar::named("drive-harddisk"),
            Location::Path(PathBuf::from("/")),
            PathBuf::from("/"),
            false,
        ));
        // WMDE: fixed local disks right after the root, before removable ones, as Windows
        // lists C:, D: and then a stick.
        for disk in &self.wmde_local_disks {
            drives.push((
                disk.name.clone(),
                sidebar::named("drive-harddisk"),
                Location::Path(disk.mount_point.clone()),
                disk.mount_point.clone(),
                false,
            ));
        }
        // WMDE: volumes nothing has mounted - an internal partition, an encrypted stick, any
        // stick while automount is off - are listed too, as "This PC" lists every drive.
        let mut unmounted = Vec::new();
        for (key, items) in self.mounter_items.iter() {
            for item in items.iter() {
                if !item.is_mounted() {
                    if !item.is_remote() {
                        unmounted.push((*key, item.clone()));
                    }
                } else if let Some(path) = item.path() {
                    let remote = item.is_remote();
                    // WMDE: browse network mounts as their smb:// URI (GNOME/Nautilus
                    // model) so the address stays smb://... and never shows the
                    // /run/user/N/gvfs FUSE path. The fuse path is still carried for file
                    // operations, the disk-usage bar and eject.
                    let location = if remote {
                        Location::Network(item.uri(), item.name(), Some(path.clone()))
                    } else {
                        Location::Path(path.clone())
                    };
                    let ic = item.icon(false).unwrap_or_else(|| {
                        sidebar::named(if remote {
                            "folder-remote"
                        } else {
                            "drive-harddisk"
                        })
                    });
                    let entry = (item.name(), ic, location, path, true);
                    if remote {
                        shares.push(entry);
                    } else {
                        drives.push(entry);
                    }
                }
            }
        }

        let drive_row = |name: String,
                         ic: widget::icon::Handle,
                         location: Location,
                         path: PathBuf,
                         ejectable: bool| {
            let usage = self.wmde_disk_usage.get(&path).copied();
            let fraction = usage.map(|(total, avail)| {
                if total > 0 {
                    total.saturating_sub(avail) as f32 / total as f32
                } else {
                    0.0
                }
            });
            let selected = active_location == Some(&location);
            let entry = if ejectable {
                wmde_drive_entry(name, ic, location.clone(), path, selected, fraction, true)
            } else {
                let tooltip_path = path.clone();
                wmde_drive_tooltip(
                    wmde_drive_entry(name, ic, location.clone(), path, selected, fraction, false),
                    &tooltip_path,
                    usage,
                )
            };
            let entry = with_menu(entry, &location, false);
            sidebar::drop_row(entry, SidebarDrop::Into(location), hover, &drops)
        };

        for (name, ic, location, path, ejectable) in drives {
            col = col.push(drive_row(name, ic, location, path, ejectable));
        }
        // WMDE: an unmounted volume has no usage bar and no eject; a click mounts it, and the
        // mount result opens it (`Message::MountResult`).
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

        // WMDE: permanent "Network" group (like Windows Explorer). "Browse network" opens
        // network:/// to reach mounted shares and the "Add network drive" button; the mounted
        // shares themselves follow. Shown only when a mounter backend (gvfs) is present,
        // mirroring the upstream nav item.
        if !MOUNTERS.is_empty() {
            let net_selected = self.tab_model.active_data::<Tab>().is_some_and(
                |t| matches!(&t.location, Location::Network(uri, ..) if uri == "network:///"),
            );
            col = col.push(sidebar::header(fl!("networks")));
            let location = Location::Network("network:///".to_string(), fl!("networks"), None);
            col = col.push(with_menu(
                wmde_sidebar_entry(
                    sidebar::named("network-workgroup"),
                    fl!("browse-network"),
                    location.clone(),
                    net_selected,
                ),
                &location,
                false,
            ));
            for (name, ic, location, path, ejectable) in shares {
                col = col.push(drive_row(name, ic, location, path, ejectable));
            }
        }

        // WMDE: the menu wraps the scrollable, not its rows, so that it opens at the pointer in
        // a scrolled sidebar too. A right press beside the rows leaves it nothing to show.
        let rows = MouseArea::new(
            widget::scrollable(col)
                .height(Length::Fill)
                .width(Length::Fixed(sidebar::WIDTH)),
        )
        .on_right_press(|_| Message::NavBarContext(Entity::null()));
        let mut menu = widget::context_menu(rows, self.wmde_sidebar_menu())
            .item_width(widget::menu::ItemWidth::Uniform(360))
            .on_surface_action(Message::Surface);
        if let Some(window_id) = self.core.main_window_id() {
            menu = menu.window_id(window_id);
        }
        menu.into()
    }

    /// WMDE: the row of `nav_model` behind a sidebar row. A bookmark and a drive can share a
    /// location, so `bookmark` says which of the two it is.
    fn wmde_nav_row(&self, location: &Location, bookmark: bool) -> Entity {
        self.nav_model
            .iter()
            .find(|&entity| {
                self.nav_model.data::<Location>(entity) == Some(location)
                    && self.nav_model.data::<FavoriteIndex>(entity).is_some() == bookmark
            })
            .unwrap_or_else(Entity::null)
    }

    /// WMDE: the right-button menu of the sidebar row last pressed (`Message::NavBarContext`),
    /// `None` when the press was not on a row that has one.
    fn wmde_sidebar_menu(&self) -> Option<Vec<widget::menu::Tree<Message>>> {
        use widget::menu::Item;

        let entity = self.nav_bar_context_id;
        let location = self.nav_model.data::<Location>(entity)?;
        let path_opt = location.path_opt();

        let mut groups = Vec::with_capacity(5);
        groups.push(if path_opt.is_some_and(|path| path.is_file()) {
            vec![
                Item::Button(fl!("open"), None, NavMenuAction::Open(entity)),
                Item::Button(fl!("menu-open-with"), None, NavMenuAction::OpenWith(entity)),
            ]
        } else {
            vec![
                Item::Button(
                    fl!("open-in-new-tab"),
                    None,
                    NavMenuAction::OpenInNewTab(entity),
                ),
                Item::Button(
                    fl!("open-in-new-window"),
                    None,
                    NavMenuAction::OpenInNewWindow(entity),
                ),
            ]
        });
        if let Some(path) = path_opt {
            let selected_dir = usize::from(path.is_dir());
            groups.push(
                self.config
                    .context_actions
                    .iter()
                    .enumerate()
                    .filter(|(_, action)| action.matches_selection(1, selected_dir))
                    .map(|(i, action)| {
                        Item::Button(
                            action.name.clone(),
                            None,
                            NavMenuAction::RunContextAction(entity, i),
                        )
                    })
                    .collect(),
            );
        }
        if matches!(location, Location::Path(..)) {
            groups.push(vec![Item::Button(
                fl!("show-details"),
                None,
                NavMenuAction::Preview(entity),
            )]);
        }
        if self.nav_model.data::<FavoriteIndex>(entity).is_some() {
            groups.push(vec![
                Item::Button(
                    fl!("change-sidebar-label"),
                    None,
                    NavMenuAction::ChangeSidebarLabel(entity),
                ),
                Item::Button(
                    fl!("remove-from-sidebar"),
                    None,
                    NavMenuAction::RemoveFromSidebar(entity),
                ),
            ]);
        }
        if matches!(location, Location::Recents) && self.wmde_has_recents {
            groups.push(vec![Item::Button(
                fl!("clear-recents-history"),
                None,
                NavMenuAction::ClearRecents,
            )]);
        }
        if matches!(location, Location::Trash) && !self.wmde_trash_empty {
            groups.push(vec![Item::Button(
                fl!("empty-trash"),
                None,
                NavMenuAction::EmptyTrash,
            )]);
        }

        let mut items = Vec::new();
        for group in groups.into_iter().filter(|group| !group.is_empty()) {
            if !items.is_empty() {
                items.push(Item::Divider);
            }
            items.extend(group);
        }
        Some(widget::menu::items(&HashMap::new(), items))
    }

    fn update_nav_model(&mut self) {
        // WMDE: the new model numbers its rows afresh, so the row an open menu belongs to is
        // looked up again below.
        let menu_row = self
            .nav_model
            .data::<Location>(self.nav_bar_context_id)
            .cloned()
            .map(|location| {
                let bookmark = self
                    .nav_model
                    .data::<FavoriteIndex>(self.nav_bar_context_id)
                    .is_some();
                (location, bookmark)
            });
        let mut nav_model = segmented_button::ModelBuilder::default();

        if self.config.show_recents {
            nav_model = nav_model.insert(|b| {
                b.text(fl!("recents"))
                    .icon(icon::from_name("document-open-recent-symbolic"))
                    .data(Location::Recents)
            });
        }

        for (favorite_i, favorite) in self.config.favorites.iter().enumerate() {
            if let Some(path) = favorite.path_opt() {
                let name = favorite.display_name().unwrap_or_else(|| fl!("filesystem"));
                nav_model = nav_model.insert(move |b| {
                    b.text(name.clone())
                        .icon(
                            icon::icon(if path.is_dir() {
                                folder_icon_symbolic(&path, 16)
                            } else {
                                icon::from_name("text-x-generic-symbolic").size(16).handle()
                            })
                            .size(16),
                        )
                        .data(match favorite {
                            Favorite::Network { uri, name, path } => {
                                Location::Network(uri.clone(), name.clone(), Some(path.to_owned()))
                            }
                            _ => Location::Path(path.clone()),
                        })
                        .data(FavoriteIndex(favorite_i))
                });
            }
        }

        nav_model = nav_model.insert(|b| {
            b.text(fl!("trash"))
                .icon(icon::icon(Trash::icon_symbolic(16)))
                .data(Location::Trash)
                .divider_above()
        });

        if !MOUNTERS.is_empty() {
            nav_model = nav_model.insert(|b| {
                b.text(fl!("networks"))
                    .icon(icon::icon(
                        icon::from_name("network-workgroup-symbolic")
                            .size(16)
                            .handle(),
                    ))
                    .data(Location::Network(
                        "network:///".to_string(),
                        fl!("networks"),
                        None,
                    ))
                    .divider_above()
            });
        }

        // Collect all mounter items
        let mut nav_items = Vec::new();
        for (key, items) in &self.mounter_items {
            nav_items.extend(items.iter().map(|item| (*key, item)));
        }
        // Sort by name lexically
        nav_items.sort_by(|a, b| LANGUAGE_SORTER.compare(&a.1.name(), &b.1.name()));
        // Add items to nav model
        for (i, (key, item)) in nav_items.into_iter().enumerate() {
            nav_model = nav_model.insert(|mut b| {
                b = b.text(item.name()).data(MounterData(key, item.clone()));
                let uri = item.uri();
                if let Some(path) = item.path() {
                    if item.is_remote() {
                        b = b.data(Location::Network(uri, item.name(), Some(path)));
                    } else {
                        b = b.data(Location::Path(path));
                    }
                } else if !uri.is_empty() {
                    b = b.data(Location::Network(uri, item.name(), None));
                }
                if let Some(icon) = item.icon(true) {
                    b = b.icon(icon::icon(icon).size(16));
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

        // WMDE: the disks the sidebar lists that no mounter reports.
        let root = PathBuf::from("/");
        let disks = self.wmde_local_disks.iter().map(|disk| &disk.mount_point);
        for path in std::iter::once(&root).chain(disks) {
            nav_model = nav_model.insert(|b| b.data(Location::Path(path.clone())));
        }
        self.nav_model = nav_model.build();
        self.nav_bar_context_id = menu_row.map_or_else(Entity::null, |(location, bookmark)| {
            self.wmde_nav_row(&location, bookmark)
        });

        let tab_entity = self.tab_model.active();
        if let Some(tab) = self.tab_model.data::<Tab>(tab_entity) {
            self.activate_nav_model_location(&tab.location.clone());
        }
    }

    fn update_notification(&mut self) -> Task<Message> {
        // Handle closing notification if there are no operations
        if self.pending_operations.is_empty() {
            #[cfg(feature = "notify")]
            if let Some(notification_arc) = self.notification_opt.take() {
                return Task::future(async move {
                    tokio::task::spawn_blocking(move || {
                        //TODO: this is nasty
                        let notification_mutex = Arc::try_unwrap(notification_arc).unwrap();
                        let notification = notification_mutex.into_inner().unwrap();
                        notification.close();
                    })
                    .await
                    .unwrap();
                    cosmic::action::app(Message::MaybeExit)
                });
            }
            // WMDE: no notification to close - it never came, or is still on its way - does
            // not cancel the exit check.
            return Task::future(async move { cosmic::action::app(Message::MaybeExit) });
        }

        Task::none()
    }

    fn update_title(&mut self) -> Task<Message> {
        let window_title = match self.tab_model.text(self.tab_model.active()) {
            // WMDE: "<document> - <App>" with an ASCII hyphen, as every window of the stack.
            Some(tab_title) => format!("{tab_title} - {}", fl!("wmde-files")),
            None => fl!("wmde-files"),
        };
        if let Some(window_id) = self.core.main_window_id() {
            self.set_window_title(window_title, window_id)
        } else {
            Task::none()
        }
    }

    fn update_watcher(&mut self) -> Task<Message> {
        if let Some((mut watcher, old_paths)) = self.watcher_opt.take() {
            let new_paths: FxHashSet<_> = self
                .tab_model
                .iter()
                .filter_map(|entity| {
                    let tab = self.tab_model.data::<Tab>(entity)?;
                    tab.location.path_opt().cloned()
                })
                .collect();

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

    /// WMDE: the recent servers as stored. Each window is a process of its own, and another
    /// one may have connected to a server since this one read the state.
    fn reload_recent_servers(&mut self) {
        if let Some(state_handler) = self.state_handler.as_ref() {
            match state_handler.get::<Vec<String>>("recent_servers") {
                Ok(servers) => self.state.recent_servers = servers,
                // Nothing stored yet before the first connection.
                Err(err) => log::debug!("no recent servers loaded: {err:?}"),
            }
        }
    }

    /// WMDE: puts a server connected from the panel first among its recent servers.
    fn remember_server(&mut self, address: &str) {
        let Some(entry) = crate::config::recent_server_entry(address) else {
            return;
        };
        self.reload_recent_servers();
        crate::config::push_recent_server(&mut self.state.recent_servers, entry);
        if let Some(state_handler) = self.state_handler.as_ref()
            && let Err(err) =
                state_handler.set::<&Vec<String>>("recent_servers", &self.state.recent_servers)
        {
            log::warn!("failed to save recent servers: {err:?}");
        }
    }

    fn network_drive(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing {
            space_xxs,
            space_xs,
            space_m,
            ..
        } = theme::spacing();
        let mut table = widget::column::with_capacity(8);
        for (i, line) in fl!("network-drive-schemes").lines().enumerate() {
            let mut row = widget::row::with_capacity(2);
            for part in line.split(',') {
                row = row.push(
                    widget::container(if i == 0 {
                        widget::text::heading(part.to_string())
                    } else {
                        widget::text::body(part.to_string())
                    })
                    .width(Length::Fill)
                    .padding(space_xxs),
                );
            }
            table = table.push(row);
            if i == 0 {
                table = table.push(widget::divider::horizontal::light());
            }
        }
        // WMDE: the recent servers lead the panel; a click connects, unless a connection is
        // already under way.
        let mut column = widget::column::with_capacity(3).spacing(space_m);
        if !self.state.recent_servers.is_empty() {
            let connecting = self.network_drive_connecting.is_some();
            let mut recent = widget::column::with_capacity(self.state.recent_servers.len() + 1)
                .push(widget::text::heading(fl!("recent-servers")));
            for server in &self.state.recent_servers {
                recent = recent.push(
                    widget::button::custom(widget::text::body(server.clone()).width(Length::Fill))
                        .class(theme::Button::ListItem([2.0; 4]))
                        .width(Length::Fill)
                        .padding([space_xxs, space_xs])
                        .on_press_maybe(
                            (!connecting).then(|| Message::NetworkDriveRecent(server.clone())),
                        ),
                );
            }
            column = column.push(recent);
        }
        column
            .push(widget::text::body(fl!("network-drive-description")))
            .push(table)
            .into()
    }

    fn desktop_view_options(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing {
            space_m, space_l, ..
        } = theme::spacing();
        let config = self.config.desktop;

        let show_on_desktop = settings::section()
            .title(fl!("show-on-desktop"))
            .add(
                settings::item::builder(fl!("desktop-folder-content")).toggler(
                    config.show_content,
                    move |show_content| {
                        Message::DesktopConfig(DesktopConfig {
                            show_content,
                            ..config
                        })
                    },
                ),
            )
            .add(settings::item::builder(fl!("mounted-drives")).toggler(
                config.show_mounted_drives,
                move |show_mounted_drives| {
                    Message::DesktopConfig(DesktopConfig {
                        show_mounted_drives,
                        ..config
                    })
                },
            ))
            .add(settings::item::builder(fl!("trash-folder-icon")).toggler(
                config.show_trash,
                move |show_trash| {
                    Message::DesktopConfig(DesktopConfig {
                        show_trash,
                        ..config
                    })
                },
            ));

        let icon_size = config.icon_size;
        let grid_spacing = config.grid_spacing;
        let icon_size_and_spacing = settings::section()
            .title(fl!("icon-size-and-spacing"))
            .add(
                settings::item::builder(fl!("icon-size"))
                    .description(format!("{icon_size}%"))
                    .control(
                        widget::slider(50..=500, icon_size.get(), move |new_value| {
                            Message::DesktopConfig(DesktopConfig {
                                icon_size: NonZeroU16::new(new_value).unwrap_or(icon_size),
                                ..config
                            })
                        })
                        .step(25u16),
                    ),
            )
            .add(
                settings::item::builder(fl!("grid-spacing"))
                    .description(format!("{grid_spacing}%"))
                    .control(
                        widget::slider(50..=500, grid_spacing.get(), move |new_value| {
                            Message::DesktopConfig(DesktopConfig {
                                grid_spacing: NonZeroU16::new(new_value).unwrap_or(grid_spacing),
                                ..config
                            })
                        })
                        .step(25u16),
                    ),
            );

        widget::column::with_capacity(2)
            .padding([0, space_l, space_l, space_l])
            .spacing(space_m)
            .push(show_on_desktop)
            .push(icon_size_and_spacing)
            .into()
    }

    fn edit_history(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing { space_m, .. } = theme::spacing();

        let mut children = Vec::new();

        //TODO: get height from theme?
        let progress_bar_height = Length::Fixed(4.0);

        if !self.pending_operations.is_empty() {
            let mut section = widget::settings::section().title(fl!("pending"));
            for (id, (op, controller)) in self.pending_operations.iter().rev() {
                let progress = controller.progress();
                section = section.add(widget::column::with_children([
                    widget::row::with_children([
                        widget::determinate_linear(progress)
                            .width(Length::Fill)
                            .girth(progress_bar_height)
                            .into(),
                        if controller.is_paused() {
                            widget::tooltip(
                                widget::button::icon(icon::from_name(
                                    "media-playback-start-symbolic",
                                ))
                                .on_press(Message::PendingPause(*id, false))
                                .padding(8),
                                widget::text::body(fl!("resume")),
                                widget::tooltip::Position::Top,
                            )
                            .into()
                        } else {
                            widget::tooltip(
                                widget::button::icon(icon::from_name(
                                    "media-playback-pause-symbolic",
                                ))
                                .on_press(Message::PendingPause(*id, true))
                                .padding(8),
                                widget::text::body(fl!("pause")),
                                widget::tooltip::Position::Top,
                            )
                            .into()
                        },
                        widget::tooltip(
                            widget::button::icon(icon::from_name("window-close-symbolic"))
                                .on_press(Message::PendingCancel(*id))
                                .padding(8),
                            widget::text::body(fl!("cancel")),
                            widget::tooltip::Position::Top,
                        )
                        .into(),
                    ])
                    .align_y(Alignment::Center)
                    .into(),
                    widget::text::body(op.pending_text(progress, controller.state())).into(),
                ]));
            }
            children.push(section.into());
        }

        if !self.failed_operations.is_empty() {
            let mut section = widget::settings::section().title(fl!("failed"));
            for (op, controller, error) in self.failed_operations.values().rev() {
                let progress = controller.progress();
                section = section.add(widget::column::with_children([
                    widget::text::body(op.pending_text(progress, controller.state())).into(),
                    widget::text::body(error).into(),
                ]));
            }
            children.push(section.into());
        }

        if !self.complete_operations.is_empty() {
            let mut section = widget::settings::section().title(fl!("complete"));
            for op in self.complete_operations.values().rev() {
                section = section.add(widget::text::body(op.completed_text()));
            }
            children.push(section.into());
        }

        if children.is_empty() {
            children.push(widget::text::body(fl!("no-history")).into());
        }

        widget::column::with_children(children)
            .spacing(space_m)
            .into()
    }

    fn preview<'a>(
        &'a self,
        entity_opt: &Option<Entity>,
        kind: &'a PreviewKind,
        context_drawer: bool,
    ) -> Element<'a, tab::Message> {
        let cosmic_theme::Spacing { space_l, .. } = theme::spacing();

        let mut children = Vec::with_capacity(1);
        let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
        let military_time = self.config.tab.military_time;
        match kind {
            PreviewKind::Custom(PreviewItem(item)) => {
                children.push(item.preview_view(Some(&self.mime_app_cache), military_time));
            }
            PreviewKind::Location(location) => {
                if let Some(tab) = self.tab_model.data::<Tab>(entity)
                    && let Some(items) = tab.items_opt()
                {
                    for item in items {
                        if item.location_opt.as_ref() == Some(location) {
                            children
                                .push(item.preview_view(Some(&self.mime_app_cache), military_time));
                            // Only show one property view to avoid issues like hangs when generating
                            // preview images on thousands of files
                            break;
                        }
                    }
                }
            }
            PreviewKind::Selected => {
                if let Some(tab) = self.tab_model.data::<Tab>(entity)
                    && let Some(items) = tab.items_opt()
                {
                    let preview_opt = {
                        let mut selected = items.iter().filter(|item| item.state.selected);

                        match (selected.next(), selected.next()) {
                            // At least two selected items
                            (Some(_), Some(_)) => {
                                Some(tab.multi_preview_view(Some(&self.mime_app_cache)))
                            }
                            // Exactly one selected item
                            (Some(item), None) => {
                                Some(item.preview_view(Some(&self.mime_app_cache), military_time))
                            }
                            // No selected items
                            _ => None,
                        }
                    };

                    if let Some(preview) = preview_opt {
                        children.push(preview);
                    }

                    if children.is_empty()
                        && let Some(item) = &tab.parent_item_opt
                    {
                        children.push(item.preview_view(Some(&self.mime_app_cache), military_time));
                    }
                }
            }
        }
        widget::column::with_children(children)
            .padding(if context_drawer {
                [0, 0, 0, 0]
            } else {
                [0, space_l, space_l, space_l]
            })
            .into()
    }

    fn settings(&self) -> Element<'_, Message> {
        let tab_config = self.config.tab;

        settings::view_column(vec![
            settings::section()
                .title(fl!("appearance"))
                .add({
                    let app_theme_selected = match self.config.app_theme {
                        AppTheme::Dark => 1,
                        AppTheme::Light => 2,
                        AppTheme::System => 0,
                    };
                    settings::item::builder(fl!("theme")).control(widget::dropdown(
                        &self.app_themes,
                        Some(app_theme_selected),
                        move |index| {
                            Message::AppTheme(match index {
                                1 => AppTheme::Dark,
                                2 => AppTheme::Light,
                                _ => AppTheme::System,
                            })
                        },
                    ))
                })
                .into(),
            settings::section()
                .title(fl!("type-to-search"))
                .add(
                    settings::item::builder(fl!("type-to-search-recursive")).radio(
                        TypeToSearch::Recursive,
                        Some(self.config.type_to_search),
                        Message::SetTypeToSearch,
                    ),
                )
                .add(
                    settings::item::builder(fl!("type-to-search-enter-path")).radio(
                        TypeToSearch::EnterPath,
                        Some(self.config.type_to_search),
                        Message::SetTypeToSearch,
                    ),
                )
                .add(settings::item::builder(fl!("type-to-search-select")).radio(
                    TypeToSearch::SelectByPrefix,
                    Some(self.config.type_to_search),
                    Message::SetTypeToSearch,
                ))
                .into(),
            settings::section()
                .title(fl!("other"))
                .add({
                    settings::item::builder(fl!("single-click")).toggler(
                        tab_config.single_click,
                        move |single_click| {
                            Message::TabConfig(TabConfig {
                                single_click,
                                ..tab_config
                            })
                        },
                    )
                })
                .add({
                    settings::item::builder(fl!("show-recents"))
                        .toggler(self.config.show_recents, Message::SetShowRecents)
                })
                .add({
                    settings::item::builder(fl!("automount"))
                        .toggler(self.config.automount, Message::SetAutomount)
                })
                .into(),
        ])
        .into()
    }

    // Update favorites based on renaming or moving dirs.
    fn update_favorites(&mut self, path_changes: &[(impl AsRef<Path>, impl AsRef<Path>)]) -> bool {
        let mut favorites_changed = false;
        let favorites = self
            .config
            .favorites
            .iter()
            .map(|favorite| {
                match favorite {
                    Favorite::Path(path) => {
                        for (from, to) in path_changes.iter().map(|(f, t)| (f.as_ref(), t.as_ref()))
                        {
                            if path.starts_with(from)
                                && let Ok(relative) = path.strip_prefix(from)
                            {
                                favorites_changed = true;
                                return Favorite::from_path(to.join(relative));
                            }
                        }
                    }
                    Favorite::Named { path, name } => {
                        for (from, to) in path_changes.iter().map(|(f, t)| (f.as_ref(), t.as_ref()))
                        {
                            if path.starts_with(from)
                                && let Ok(relative) = path.strip_prefix(from)
                            {
                                favorites_changed = true;
                                return Favorite::Named {
                                    path: to.join(relative),
                                    name: name.clone(),
                                };
                            }
                        }
                    }
                    _ => {}
                }
                favorite.clone()
            })
            .collect();

        if favorites_changed {
            if let Some(config_handler) = &self.config_handler {
                match self.config.set_favorites(config_handler, favorites) {
                    Ok(updated) => {
                        if updated {
                            return true;
                        }
                    }
                    Err(err) => {
                        log::warn!("failed to update favorites after moving directories: {err:?}",);
                    }
                }
            } else {
                self.config.favorites = favorites;
                log::warn!(
                    "failed to update favorites after moving directories: no config handler",
                );
            }
        }

        false
    }

    /// WMDE: summary of the operations that show progress: (progress 0..=1, running, finished,
    /// all paused). `None` when there is nothing to show.
    ///
    /// Shared by the footer and by the Unity broadcast, so both always report the same number.
    fn wmde_progress_summary(&self) -> Option<(f32, usize, usize, bool)> {
        wmde_progress_of(
            self.pending_operations.values().map(|(op, controller)| {
                (
                    op.show_progress_notification(),
                    controller.is_paused(),
                    controller.progress(),
                )
            }),
            self.progress_operations.len(),
            self.progress_operations
                .iter()
                .filter(|id| self.complete_operations.contains_key(*id))
                .count(),
        )
    }

    /// WMDE: feeds every running operation's byte counter into its rate estimate.
    ///
    /// Called from the 100 ms tick, and from the places that change the picture without one -
    /// a pause can be the last thing that happens before the tick subscription goes away.
    fn wmde_rates_tick(&mut self) {
        let now = Instant::now();
        let App {
            pending_operations,
            operation_rates,
            ..
        } = self;

        operation_rates.retain(|id, _| pending_operations.contains_key(id));
        for (id, (op, controller)) in pending_operations.iter() {
            if !op.show_progress_notification() {
                continue;
            }
            let state = operation_rates.entry(*id).or_default();
            *state = wmde_rate_update(
                *state,
                now,
                controller.counts(),
                controller.progress(),
                controller.is_paused(),
            );
        }
    }

    /// WMDE: brings the operations window in line with what is running.
    ///
    /// Opens it once an operation has been going long enough to deserve one, closes it when
    /// there is nothing left to report. Both directions live here so the window cannot end up
    /// open over an empty list or absent over a running copy.
    fn wmde_operations_sync(&mut self) -> Task<Message> {
        let running = self.wmde_progress_summary().is_some();

        if !running {
            self.operations_since = None;
            return self.wmde_operations_close();
        }

        let (since, due) = wmde_operations_due(
            self.operations_since,
            Instant::now(),
            self.wmde_operation_asks(),
        );
        self.operations_since = since;
        if due {
            self.wmde_operations_open()
        } else {
            Task::none()
        }
    }

    /// WMDE: whether the user is looking at a question an operation waits on.
    ///
    /// The question is drawn in the main window, and on the desktop in a window of its own.
    /// With neither of them there is nothing to answer, and the operations window is the only
    /// sign that the operation is still there.
    fn wmde_operation_asks(&self) -> bool {
        self.dialog_pages.holds_operation()
            && (self.core.main_window_id().is_some()
                || self
                    .windows
                    .values()
                    .any(|window| matches!(window.kind, WindowKind::Dialogs(_))))
    }

    /// WMDE: brings the window with an operation's question to the front when the user is in the
    /// operations window: the operation stands still until the question is answered. The user of
    /// another window is left alone.
    ///
    /// On the desktop the first question opens a window, and a new window is in front anyway.
    fn raise_question(&self) -> Task<Message> {
        if self.operations_window.is_none() || self.core.focused_window() != self.operations_window
        {
            return Task::none();
        }
        self.core
            .main_window_id()
            .or_else(|| {
                self.windows
                    .iter()
                    .find(|(_, window)| matches!(window.kind, WindowKind::Dialogs(_)))
                    .map(|(id, _)| *id)
            })
            .map_or_else(Task::none, window::gain_focus)
    }

    /// WMDE: opens the operations window if there is still something to show in it.
    fn wmde_operations_open(&mut self) -> Task<Message> {
        if self.operations_window.is_some() || self.wmde_progress_summary().is_none() {
            return Task::none();
        }

        let (id, task) = window::open(OPERATIONS_WINDOW.settings(OPERATIONS_APP_ID));
        self.windows.insert(id, Window::new(WindowKind::Operations));
        self.operations_window = Some(id);
        self.operations_confirm_cancel = false;
        self.operations_since = None;
        // The title the compositor shows is read once, at open, and cannot be changed after.
        // The counting one lives in the header bar, which is redrawn every frame.
        let _ = self.set_window_title(fl!("window-operations"), id);
        task.map(|_id| cosmic::action::none())
    }

    /// WMDE: closes the operations window once there is nothing left to report.
    ///
    /// The entry in `windows` is left for `remove_window` to collect, the way every other
    /// secondary window is closed here. Dropping it now would leave a window id the view
    /// does not recognise, and an unrecognised id falls through to `view_main` - a second
    /// file manager drawn inside the frame of a closing dialog.
    fn wmde_operations_close(&mut self) -> Task<Message> {
        let Some(id) = self.operations_window.take() else {
            return Task::none();
        };
        self.operations_confirm_cancel = false;
        window::close(id)
    }

    /// WMDE: title in the header bar of the operations window.
    ///
    /// This one counts. The title the compositor knows about is set once, when the window opens.
    fn operations_title(&self) -> String {
        match self.wmde_progress_summary() {
            Some((progress, ..)) => fl!(
                "operations-percent",
                percent = ((progress * 100.0) as isize)
            ),
            None => fl!("window-operations"),
        }
    }

    /// WMDE: body of the operations window - a block per running operation.
    ///
    /// The upstream footer drew one averaged bar for everything at once and put the per
    /// operation controls behind a link into a context drawer. Here each operation keeps its
    /// own line, its own rate and its own buttons, the way the copy dialog of Windows does.
    fn operations_view(&self) -> Element<'_, Message> {
        let cosmic_theme::Spacing {
            space_xxs, space_s, ..
        } = theme::spacing();

        //TODO: get height from theme?
        let progress_bar_height = Length::Fixed(4.0);

        let mut blocks = Vec::new();
        for (id, (op, controller)) in self.pending_operations.iter() {
            if !op.show_progress_notification() {
                continue;
            }

            let progress = controller.progress();
            let counts = controller.counts();
            let paused = controller.is_paused();

            let mut lines = vec![
                widget::text::body(op.pending_text(progress, controller.state())).into(),
                widget::determinate_linear(progress)
                    .width(Length::Fill)
                    .girth(progress_bar_height)
                    .into(),
            ];
            if let Some(text) = wmde_operation_rate_text(self.operation_rates.get(id), counts) {
                lines.push(widget::text::caption(text).into());
            }
            if let Some(text) = wmde_operation_items_text(counts) {
                lines.push(widget::text::caption(text).into());
            }

            let pause_button = if paused {
                widget::button::icon(icon::from_name("media-playback-start-symbolic"))
                    .on_press(Message::PendingPause(*id, false))
                    .padding(8)
            } else {
                widget::button::icon(icon::from_name("media-playback-pause-symbolic"))
                    .on_press(Message::PendingPause(*id, true))
                    .padding(8)
            };
            let pause_tooltip = widget::tooltip(
                pause_button,
                widget::text::body(if paused { fl!("resume") } else { fl!("pause") }),
                widget::tooltip::Position::Top,
            );

            lines.push(
                widget::row::with_children(vec![
                    widget::space::horizontal().into(),
                    pause_tooltip.into(),
                    widget::button::standard(fl!("cancel"))
                        .on_press(Message::PendingCancel(*id))
                        .into(),
                ])
                .spacing(space_xxs)
                .align_y(Alignment::Center)
                .into(),
            );

            blocks.push(
                widget::column::with_children(lines)
                    .spacing(space_xxs)
                    .into(),
            );
        }

        widget::column::with_children(blocks)
            .spacing(space_s)
            .padding(space_s)
            .width(Length::Fill)
            .into()
    }

    /// WMDE: the question the close button asks.
    ///
    /// Closing the window is the only way a stray click could throw away a copy that has been
    /// running for half an hour, so it does not close anything by itself - it asks, and the
    /// answer is what cancels. Per operation cancelling has its own button and no question:
    /// that one is deliberate by the time it is pressed.
    fn operations_cancel_view(&self) -> Element<'_, Message> {
        widget::dialog()
            .title(fl!("operations-cancel-title"))
            .body(fl!("operations-cancel-body"))
            .primary_action(
                widget::button::suggested(fl!("operations-cancel-confirm"))
                    .on_press(Message::OperationsCancelAll),
            )
            .secondary_action(
                widget::button::standard(fl!("operations-cancel-dismiss"))
                    .on_press(Message::OperationsKeepGoing),
            )
            .into()
    }

    /// WMDE: whether this process reports progress to the panel at all. The only reason to
    /// keep ticking with no main window open.
    #[cfg(feature = "unity")]
    fn wmde_unity_active(&self) -> bool {
        self.unity.is_some()
    }

    #[cfg(not(feature = "unity"))]
    fn wmde_unity_active(&self) -> bool {
        false
    }

    /// WMDE: hands the summary progress to the panel. Quantized to whole percents: the tick
    /// runs at 10 Hz, the signal is a broadcast, and one message makes the applet rebuild its
    /// view.
    #[cfg(feature = "unity")]
    fn wmde_unity_publish(&mut self) {
        let Some(unity) = self.unity.as_ref() else {
            return;
        };
        let payload = wmde_unity_payload(self.wmde_progress_summary());
        let Some(payload) = wmde_unity_next(self.unity_last, payload) else {
            return;
        };
        self.unity_last = Some(payload);
        let (percent, visible) = payload;
        unity.send(crate::unity::Update {
            progress: f64::from(percent) / 100.0,
            visible,
        });
    }

    #[cfg(not(feature = "unity"))]
    fn wmde_unity_publish(&mut self) {}
}

/// WMDE: the summary the footer draws and the bus carries, over borrowed values so it can be
/// exercised without an `App`.
///
/// `pending` yields one tuple per pending operation: (shows progress, paused, progress
/// 0..=1). `tracked` is the size of `progress_operations`, `finished` the number of those ids
/// that already completed - they count as 100 % so the bar does not jump backwards when one
/// operation of several ends.
fn wmde_progress_of(
    pending: impl Iterator<Item = (bool, bool, f32)>,
    tracked: usize,
    finished: usize,
) -> Option<(f32, usize, usize, bool)> {
    if tracked == 0 {
        return None;
    }

    let mut total_progress = 0.0;
    let mut count = 0;
    let mut all_paused = true;
    for (shows_progress, paused, progress) in pending {
        if !paused {
            all_paused = false;
        }
        if shows_progress {
            total_progress += progress;
            count += 1;
        }
    }
    let running = count;
    // Adjust the progress bar so it does not jump around when operations finish
    total_progress += finished as f32;
    count += finished;
    if count == 0 {
        // WMDE: an id left in `progress_operations` with nothing behind it would give 0/0.
        // In the footer that is a broken bar; on the bus it is a double that a receiver may
        // take for a real value.
        return None;
    }

    Some((
        total_progress / count as f32,
        running,
        count - running,
        all_paused,
    ))
}

/// WMDE: the clock of the operations window and whether it has run out.
///
/// While an operation is `asking` the clock starts over on every call: a window opened then
/// would cover the question and take the focus from it, and the time spent on the answer is
/// not time spent working. There is no clock once the window is open.
fn wmde_operations_due(
    since: Option<Instant>,
    now: Instant,
    asking: bool,
) -> (Option<Instant>, bool) {
    match since {
        Some(_) if asking => (Some(now), false),
        Some(since) => (
            Some(since),
            now.duration_since(since) >= OPERATIONS_WINDOW_DELAY,
        ),
        None => (None, false),
    }
}

/// WMDE: smoothing constant of the transfer rate, in seconds.
///
/// The tick runs at 10 Hz and a disk delivers in bursts, so the raw quotient jumps by a
/// factor of two between samples. Two seconds is long enough that the printed number sits
/// still and short enough that a stalled copy shows it within a breath.
const RATE_TIME_CONSTANT: f64 = 2.0;

/// WMDE: below this share of the work, the remaining time is a guess dressed as a fact.
const ETA_MIN_RATIO: f32 = 0.01;

/// WMDE: an estimate longer than this is not information, it is noise.
const ETA_MAX: Duration = Duration::from_secs(99 * 60 * 60);

/// WMDE: how often the printed rate and remaining time are allowed to change.
///
/// The tick runs at 10 Hz and the rate carries a decimal, so without this the last digit
/// would flicker ten times a second and the line would be unreadable while saying nothing
/// new. Smoothing fixes the number; this fixes the text.
const RATE_REFRESH: Duration = Duration::from_secs(1);

/// WMDE: running estimate of one operation's transfer rate.
///
/// Fed by the same 100 ms tick that repaints the window. Kept per operation id, dropped with
/// the operation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct RateState {
    /// When the operation was first sampled. The fallback estimate extrapolates from it.
    started: Option<Instant>,
    /// Last sample: the moment, and the bytes done by then. `None` right after a pause, so
    /// the idle stretch never enters the average.
    last: Option<(Instant, u64)>,
    /// Smoothed bytes per second. Zero until a second sample arrives.
    rate: f64,
    /// What the window prints, and when it was last allowed to change. Held apart from the
    /// live estimate so the text stands still between refreshes.
    shown: Option<(f64, Option<Duration>)>,
    shown_at: Option<Instant>,
}

impl RateState {
    /// Bytes per second, or `None` while the estimate is still empty.
    fn rate(&self) -> Option<f64> {
        (self.rate.is_finite() && self.rate > 0.0).then_some(self.rate)
    }

    /// What to draw: the rate and, if there is one, the remaining time.
    fn shown(&self) -> Option<(f64, Option<Duration>)> {
        self.shown
    }

    fn elapsed(&self, now: Instant) -> Duration {
        self.started.map_or(Duration::ZERO, |started| {
            now.saturating_duration_since(started)
        })
    }
}

/// WMDE: fold one sample into the estimate.
///
/// Pure on purpose - the moment comes in as an argument, so the smoothing can be tested
/// without a clock and without a window, the same way `wmde_progress_of` can.
fn wmde_rate_step(mut state: RateState, now: Instant, bytes: u64, paused: bool) -> RateState {
    if state.started.is_none() {
        state.started = Some(now);
    }

    // A paused operation moves nothing. Averaging that in would walk the rate down to zero
    // and take the remaining time with it, so the sample is dropped and the next one after
    // the resume starts a fresh interval.
    if paused {
        state.last = None;
        return state;
    }

    let Some((previous_at, previous_bytes)) = state.last else {
        state.last = Some((now, bytes));
        return state;
    };

    let seconds = now.saturating_duration_since(previous_at).as_secs_f64();
    if seconds <= 0.0 {
        return state;
    }

    let sample = bytes.saturating_sub(previous_bytes) as f64 / seconds;
    state.rate = if state.rate > 0.0 {
        // The weight of a sample follows the stretch of time it covers, not the number of
        // ticks, so a skipped tick does not quietly change the smoothing.
        let alpha = 1.0 - (-seconds / RATE_TIME_CONSTANT).exp();
        state.rate + alpha * (sample - state.rate)
    } else {
        sample
    };
    state.last = Some((now, bytes));
    state
}

/// WMDE: one tick of the estimate - fold in the sample, then decide whether the window is
/// allowed to print a new number yet.
fn wmde_rate_update(
    state: RateState,
    now: Instant,
    counts: Counts,
    ratio: f32,
    paused: bool,
) -> RateState {
    let mut state = wmde_rate_step(state, now, counts.bytes_done, paused);

    // Nothing is moving while paused, and a rate left standing on screen would claim it is.
    if paused {
        state.shown = None;
        state.shown_at = None;
        return state;
    }

    let due = state
        .shown_at
        .is_none_or(|at| now.saturating_duration_since(at) >= RATE_REFRESH);
    if due && let Some(rate) = state.rate() {
        state.shown = Some((
            rate,
            wmde_eta(counts, ratio, Some(rate), state.elapsed(now)),
        ));
        state.shown_at = Some(now);
    }

    state
}

/// WMDE: how much longer the operation has to run, or `None` when there is nothing honest to
/// say - too early, no rate, or an answer so large it means the estimate broke.
fn wmde_eta(counts: Counts, ratio: f32, rate: Option<f64>, elapsed: Duration) -> Option<Duration> {
    // A NaN ratio falls out of the range check as well - no comparison against it holds.
    if !(ETA_MIN_RATIO..1.0).contains(&ratio) {
        return None;
    }

    let seconds = match rate {
        // Volume is known, so divide what is left by what it is moving at.
        Some(rate) if counts.has_bytes() => {
            counts.bytes_total.saturating_sub(counts.bytes_done) as f64 / rate
        }
        // Nothing to weigh - extrapolate from how long this share took to appear. Coarse,
        // but it is what an operation counted in items can honestly offer.
        _ => elapsed.as_secs_f64() * f64::from(1.0 - ratio) / f64::from(ratio),
    };

    // The ceiling is checked before the conversion, not after: `Duration::from_secs_f64`
    // panics on a value it cannot hold, and a stalled byte counter divided into a whole disk
    // produces exactly such a value.
    if !seconds.is_finite() || seconds < 0.0 || seconds > ETA_MAX.as_secs_f64() {
        return None;
    }
    Some(Duration::from_secs_f64(seconds))
}

/// WMDE: the remaining time in the shape the Windows copy dialog uses - two units at most,
/// the smaller one dropped once the larger makes it meaningless.
fn wmde_format_duration(left: Duration) -> String {
    let total = left.as_secs();
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;

    if hours > 0 {
        format!(
            "{} {}",
            fl!("time-hours", value = (hours as usize)),
            fl!("time-minutes", value = (minutes as usize))
        )
    } else if minutes > 0 {
        format!(
            "{} {}",
            fl!("time-minutes", value = (minutes as usize)),
            fl!("time-seconds", value = (seconds as usize))
        )
    } else {
        fl!("time-seconds", value = (seconds as usize))
    }
}

/// WMDE: "86.4 MB/s - 1 min 20 s left", or the rate alone, or nothing when the operation
/// cannot weigh itself. Operations counted in items - emptying the trash, setting permissions
/// - stay silent here rather than inventing a speed.
fn wmde_operation_rate_text(state: Option<&RateState>, counts: Counts) -> Option<String> {
    if !counts.has_bytes() {
        return None;
    }
    let (rate, eta) = state?.shown()?;
    let rate = crate::format_size(rate as u64);
    Some(match eta {
        Some(left) => fl!(
            "operations-rate-remaining",
            rate = rate,
            time = wmde_format_duration(left)
        ),
        None => fl!("operations-rate", rate = rate),
    })
}

/// WMDE: the body of the "operation failed" dialog - the line the operations window shows for
/// the operation, then the error.
fn wmde_failed_operation_text(operation: &Operation, controller: &Controller, err: &str) -> String {
    format!(
        "{}\n{err}",
        operation.pending_text(controller.progress(), controller.state())
    )
}

/// WMDE: "24 of 42 items (1.2 GB)". The volume is dropped when the operation never knew it.
fn wmde_operation_items_text(counts: Counts) -> Option<String> {
    if counts.items_total == 0 {
        return None;
    }
    let done = counts.items_done.min(counts.items_total) as usize;
    let total = counts.items_total as usize;
    Some(if counts.has_bytes() {
        fl!(
            "operations-items-size",
            done = done,
            total = total,
            size = crate::format_size(counts.bytes_total)
        )
    } else {
        fl!("operations-items", done = done, total = total)
    })
}

/// WMDE: what to put on the bus given the value already there, or `None` when nothing moved.
///
/// The tick runs at 10 Hz for the whole length of an operation, and every message makes each
/// receiving applet rebuild its view, so a percentage that did not change must not be sent.
#[cfg(feature = "unity")]
fn wmde_unity_next(last: Option<(i32, bool)>, payload: (i32, bool)) -> Option<(i32, bool)> {
    (last != Some(payload)).then_some(payload)
}

/// WMDE: the value the Unity broadcast carries for a given progress summary, as (whole
/// percents, visible).
///
/// A summary that is missing or not a finite number hides the bar instead of putting an
/// unusable double on the bus.
#[cfg(feature = "unity")]
fn wmde_unity_payload(summary: Option<(f32, usize, usize, bool)>) -> (i32, bool) {
    match summary {
        Some((total, _, _, _)) if total.is_finite() => {
            ((total.clamp(0.0, 1.0) * 100.0).round() as i32, true)
        }
        _ => (0, false),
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
    const APP_ID: &'static str = "fun.wmde.files";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    /// Creates the application, and optionally emits command on initialize.
    fn init(mut core: Core, flags: Self::Flags) -> (Self, Task<Self::Message>) {
        core.window.context_is_overlay = false;
        match flags.mode {
            Mode::App => {
                core.window.show_context = flags.config.show_details;
                // WMDE: edge-to-edge body (drop libcosmic's border_padding around content)
                core.window.content_container = false;
            }
            Mode::Desktop => {
                core.window.content_container = false;
                core.window.show_window_menu = false;
                core.window.show_headerbar = false;
                core.window.sharp_corners = false;
                core.window.show_maximize = false;
                core.window.show_minimize = false;
                core.window.use_template = true;
            }
        }

        let app_themes = vec![fl!("match-desktop"), fl!("dark"), fl!("light")];

        let shortcuts_config =
            crate::shortcuts::shortcuts_config(flags.config.shortcuts_custom.clone());
        let key_binds = key_binds(
            &match flags.mode {
                Mode::App => tab::Mode::App,
                Mode::Desktop => tab::Mode::Desktop,
            },
            &shortcuts_config,
        );

        // Create a dedicated thread for the compio runtime to handle operations on.
        // WMDE builds it without the `io-uring` feature, so this runs on the polling
        // driver: a thread parked in `io_uring_enter` gets the CPU it sleeps on booked
        // as iowait for as long as it waits, and this thread waits forever. See the
        // feature comment in Cargo.toml.
        let (compio_tx, mut compio_rx) = mpsc::channel(1);
        let tokio_handle = tokio::runtime::Handle::current();
        std::thread::spawn(move || {
            let _tokio = tokio_handle.enter();
            compio::runtime::RuntimeBuilder::new()
                .build()
                .unwrap()
                .block_on(async move {
                    while let Some(task) = compio_rx.recv().await {
                        compio::runtime::spawn(task).detach();
                    }
                });
        });

        // WMDE: the panel paints the summary progress on this application's button. Only the
        // real application does it: the desktop-icons process shares this app id and lives for
        // the whole session, and a copy started on the desktop has no window to click through
        // to.
        #[cfg(feature = "unity")]
        let unity = matches!(flags.mode, Mode::App).then(crate::unity::spawn);

        let about = About::default()
            .name(fl!("wmde-files"))
            .icon(icon::from_name(Self::APP_ID))
            .version(env!("CARGO_PKG_VERSION"))
            .author("WMDE")
            .comments(fl!("comment"))
            .license("GPL-3.0-only")
            .license_url("https://spdx.org/licenses/GPL-3.0-only")
            .developers([("System76", "info@system76.com")])
            .links([
                (fl!("repository"), REPOSITORY_URL),
                (fl!("support"), ISSUES_URL),
            ]);

        if matches!(flags.mode, Mode::Desktop) {
            core.set_auto_blur(Auto::Window | Auto::Popup);
        }
        let mut app = Self {
            core,
            about,
            nav_bar_context_id: segmented_button::Entity::null(),
            nav_model: segmented_button::ModelBuilder::default().build(),
            tab_model: segmented_button::ModelBuilder::default().build(),
            config_handler: flags.config_handler,
            state_handler: flags.state_handler,
            config: flags.config,
            state: flags.state,
            mode: flags.mode,
            app_themes,
            compio_tx,
            context_page: ContextPage::Preview(None, PreviewKind::Selected),
            dialog_pages: DialogPages::new(),
            dialog_text_input: widget::Id::new("Dialog Text Input"),
            key_binds,
            margin: FxHashMap::default(),
            mime_app_cache: MimeAppCache::new(),
            modifiers: Modifiers::empty(),
            mounter_items: FxHashMap::default(),
            wmde_disk_usage: HashMap::default(),
            wmde_local_disks: Vec::new(),
            wmde_loc_disk: None,
            wmde_trash_empty: Trash::is_empty(),
            wmde_has_recents: false,
            must_save_sort_names: false,
            network_drive_connecting: None,
            network_drive_input: String::new(),
            #[cfg(feature = "notify")]
            notification_opt: None,
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            overlap: FxHashMap::default(),
            pending_operation_id: 0,
            pending_operations: BTreeMap::new(),
            progress_operations: BTreeSet::new(),
            complete_operations: BTreeMap::new(),
            failed_operations: BTreeMap::new(),
            operations_window: None,
            operations_confirm_cancel: false,
            operations_since: None,
            properties: FxHashMap::default(),
            properties_operations: FxHashMap::default(),
            operation_rates: FxHashMap::default(),
            #[cfg(feature = "unity")]
            unity,
            #[cfg(feature = "unity")]
            unity_last: None,
            scrollable_id: widget::Id::new("File Scrollable"),
            search_id: widget::Id::new("File Search"),
            size: None,
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            surface_ids: FxHashMap::default(),
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            surface_names: FxHashMap::default(),
            toasts: widget::toaster::Toasts::new(Message::CloseToast),
            watcher_opt: None,
            windows: FxHashMap::default(),
            nav_dnd_hover: None,
            tab_dnd_hover: None,
            type_select_prefix: String::new(),
            type_select_last_key: None,
            nav_drag_id: DragId::new(),
            tab_drag_id: DragId::new(),
            auto_scroll_speed: None,
            file_dialog_opt: None,
            clipboard_cache: ClipboardCache::Empty,
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            layer_sizes: FxHashMap::default(),
        };

        let mut commands = vec![app.update_config(), app.update(Message::CheckClipboard)];

        for location in flags.locations {
            if let Some(path) = location.path_opt()
                && path.is_file()
                && let Some(parent) = path.parent()
            {
                commands.push(app.open_tab(
                    Location::Path(parent.to_path_buf()),
                    true,
                    Some(vec![path.clone()]),
                ));
                continue;
            }
            commands.push(app.open_tab(location, true, None));
        }
        for location in flags.uris {
            if let Some(e) = app.nav_model.iter().find(|e| {
                app.nav_model.data::<Location>(*e).is_some_and(
                    |l| matches!(l, Location::Network(uri, ..) if *uri == *location.as_str()),
                )
            }) {
                commands.push(cosmic::task::message(cosmic::Action::App(
                    Message::NetworkDriveOpenEntityAfterMount { entity: e },
                )));
            }
        }

        if app.tab_model.entity_at(0).is_none() {
            if let Ok(current_dir) = env::current_dir() {
                commands.push(app.open_tab(Location::Path(current_dir), true, None));
            } else {
                commands.push(app.open_tab(Location::Path(home_dir()), true, None));
            }
        }

        app.wmde_refresh_disk_usage();
        app.wmde_refresh_loc_disk();

        (app, Task::batch(commands))
    }

    fn nav_bar(&self) -> Option<Element<'_, cosmic::Action<Self::Message>>> {
        // WMDE: sidebar is custom-rendered in view()
        None
    }

    fn nav_model(&self) -> Option<&segmented_button::SingleSelectModel> {
        // WMDE: custom sidebar rendered in view(); disable libcosmic nav + hamburger
        None
    }

    fn on_nav_select(&mut self, entity: Entity) -> Task<Self::Message> {
        self.nav_model.activate(entity);
        if let Some(location) = self.nav_model.data::<Location>(entity) {
            let should_open = match location {
                #[cfg(feature = "gvfs")]
                Location::Network(uri, name, Some(path))
                    if !path.try_exists().unwrap_or_default() =>
                {
                    let mut found = false;

                    if let Some(key) = self
                        .mounter_items
                        .iter()
                        .find_map(|(k, items)| {
                            items.iter().find_map(|item| {
                                found |= item.path().is_some_and(|p| path.starts_with(&p))
                                    || item.name() == *name
                                    || item.uri() == *uri;
                                (!item.is_mounted() && found).then_some(*k)
                            })
                        })
                        .or(if found {
                            None
                        } else {
                            // TODO do we need to choose the correct mounter?
                            self.mounter_items.keys().copied().next()
                        })
                        && let Some(mounter) = MOUNTERS.get(&key)
                    {
                        return mounter.network_drive(uri.clone()).map(move |mounted| {
                            if mounted {
                                cosmic::Action::App(Message::NetworkDriveOpenEntityAfterMount {
                                    entity,
                                })
                            } else {
                                cosmic::action::none()
                            }
                        });
                    }

                    log::warn!(
                        "failed to open favorite, path does not exist: {}",
                        path.display()
                    );
                    return self.push_dialog(
                        DialogPage::FavoritePathError {
                            path: path.clone(),
                            entity,
                        },
                        Some(FAVORITE_PATH_ERROR_REMOVE_BUTTON_ID.clone()),
                    );
                }
                Location::Path(path) | Location::Network(_, _, Some(path)) => {
                    match path.try_exists() {
                        Ok(true) => true,
                        Ok(false) => {
                            log::warn!(
                                "failed to open favorite, path does not exist: {}",
                                path.display()
                            );
                            return self.push_dialog(
                                DialogPage::FavoritePathError {
                                    path: path.clone(),
                                    entity,
                                },
                                Some(FAVORITE_PATH_ERROR_REMOVE_BUTTON_ID.clone()),
                            );
                        }
                        Err(err) => {
                            log::warn!(
                                "failed to open favorite for path: {}, {}",
                                path.display(),
                                err
                            );
                            return self.push_dialog(
                                DialogPage::FavoritePathError {
                                    path: path.clone(),
                                    entity,
                                },
                                Some(FAVORITE_PATH_ERROR_REMOVE_BUTTON_ID.clone()),
                            );
                        }
                    }
                }

                _ => true,
            };

            if should_open {
                let message = Message::TabMessage(None, tab::Message::Location(location.clone()));
                return self.update(message);
            }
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

    fn on_app_exit(&mut self) -> Option<Message> {
        Some(Message::WindowClose)
    }

    fn on_close_requested(&self, id: window::Id) -> Option<Self::Message> {
        // WMDE: this fires from `Action::SurfaceClosed`, after the window is already gone -
        // it reports a close, it cannot refuse one. The operations window asks its question
        // from `Message::WindowCloseRequest` instead, which is delivered while the window
        // still exists because its type sets `exit_on_close_request: false`.
        Some(Message::WindowCloseRequested(id))
    }

    fn on_context_drawer(&mut self) -> Task<Self::Message> {
        if let ContextPage::Preview(..) = self.context_page {
            // Persist state of preview page
            if self.core.window.show_context != self.config.show_details {
                return self.update(Message::Preview(None));
            }
        }
        Task::none()
    }

    fn on_escape(&mut self) -> Task<Self::Message> {
        let entity = self.tab_model.active();

        // WMDE: Esc in the destination picker or in a window of its own is the picker's: its
        // own `on_escape` gets the same key, and the main window behind it keeps its state.
        if let Some(dialog) = &self.file_dialog_opt
            && let Some(focused) = self.core.focused_window()
        {
            #[cfg(feature = "wayland")]
            let in_picker = focused == dialog.window_id() || dialog.contains_surface(&focused);
            #[cfg(not(feature = "wayland"))]
            let in_picker = focused == dialog.window_id();
            if in_picker {
                return Task::none();
            }
        }

        // WMDE: in a properties window Esc takes back a name being typed, then closes it.
        if let Some(id) = self.core.focused_window()
            && let Some(properties) = self.properties.get_mut(&id)
        {
            return if properties.revert_name() {
                Task::none()
            } else {
                window::close(id)
            };
        }

        // Close dialog if open
        if let Some((_page, task)) = self.dialog_pages.pop_front() {
            return task;
        }

        // Close menus and context panes in order per message
        // Why: It'd be weird to close everything all at once
        // Usually, the Escape key (for example) closes menus and panes one by one instead
        // of closing everything on one press
        if self.core.window.show_context {
            self.set_show_context(false);
            return cosmic::task::message(cosmic::action::app(Message::SetShowDetails(false)));
        }
        if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
            if tab.edit_location.is_some() {
                tab.edit_location = None;
                return Task::none();
            }

            let had_focused_button = tab.select_focus_id().is_some();
            if tab.select_none() {
                if had_focused_button {
                    // Unfocus if there was a focused button
                    return widget::button::focus(widget::Id::unique());
                }
                return Task::none();
            }
        }

        if self.search_get().is_some() {
            // Close search if open
            return self.search_set_active(None);
        }

        Task::none()
    }

    /// Handle application events here.
    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        // Helper for updating config values efficiently
        macro_rules! config_set {
            ($name: ident, $value: expr) => {
                match &self.config_handler {
                    Some(config_handler) => {
                        match paste::paste! { self.config.[<set_ $name>](config_handler, $value) } {
                            Ok(_) => {}
                            Err(err) => {
                                log::warn!(
                                    "failed to save config {:?}: {}",
                                    stringify!($name),
                                    err
                                );
                            }
                        }
                    }
                    None => {
                        self.config.$name = $value;
                        log::warn!(
                            "failed to save config {:?}: no config handler",
                            stringify!($name)
                        );
                    }
                }
            };
        }

        match message {
            Message::AddToSidebar(entity_opt) => {
                let mut favorites = self.config.favorites.clone();
                // check if the selected entity is in the current tab
                // else just use the selected entity and check its location
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());

                for path in self.selected_paths(entity_opt) {
                    let is_network = self.tab_model.data::<Tab>(entity).and_then(|tab| {
                        let in_current_tab = tab
                            .location
                            .path_opt()
                            .zip(path.parent())
                            .is_some_and(|(t_path, parent)| parent == t_path);
                        let tab = if in_current_tab {
                            self.tab_model
                                .data::<Tab>(self.tab_model.active())
                                .unwrap_or(tab)
                        } else {
                            tab
                        };

                        let name = Location::Path(path.clone()).title();
                        if let Location::Network(uri, _, _) = tab
                            .items_opt
                            .as_ref()
                            .and_then(|items| items.iter().find(|&i| i.path_opt() == Some(&path)))
                            .unwrap()
                            .location_opt
                            .as_ref()
                            .unwrap()
                        {
                            Some((uri.clone(), name, path.clone()))
                        } else {
                            None
                        }
                    });
                    let name = Location::Path(path.clone()).title();
                    let favorite = if let Some((uri, _, _)) = is_network.clone() {
                        Favorite::Network { uri, name, path }
                    } else {
                        Favorite::from_path(path)
                    };
                    let favorite_path = favorite.path_opt();
                    if !favorites.iter().any(|f| f.path_opt() == favorite_path) {
                        favorites.push(favorite);
                    }
                }
                config_set!(favorites, favorites);
                return self.update_config();
            }
            Message::AppTheme(app_theme) => {
                config_set!(app_theme, app_theme);
                return self.update_config();
            }
            // WMDE: packing and unpacking are wmde-archiver's; Files only starts it.
            Message::Compress(entity_opt) => {
                crate::archiver::spawn("--compress", self.selected_paths(entity_opt));
            }
            Message::Config(config) => {
                if config != self.config {
                    log::info!("update config");
                    // Show details and military time are preserved for existing instances
                    let show_details = self.config.show_details;
                    let military_time = self.config.tab.military_time;
                    self.config = config;
                    self.config.show_details = show_details;
                    self.config.tab.military_time = military_time;
                    return self.update_config();
                }
            }
            Message::Copy(entity_opt) => {
                if let Some(entity) = entity_opt
                    && let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                {
                    tab.refresh_cut(&[]);
                }
                let paths = self.selected_paths(entity_opt);
                self.clipboard_cache = ClipboardCache::Files(ClipboardPaste {
                    paths: paths.map(|p| p.to_path_buf()).collect(),
                    kind: ClipboardKind::Copy,
                    archiver: None,
                });
                let contents =
                    ClipboardCopy::new(ClipboardKind::Copy, self.selected_paths(entity_opt));
                return clipboard::write_data(contents);
            }
            Message::CopyPath(entity_opt) => {
                let paths = self.selected_paths(entity_opt);
                let path_strings: Vec<String> =
                    paths.into_iter().map(|p| p.display().to_string()).collect();
                let text = path_strings.join("\n");
                return clipboard::write(text);
            }
            Message::CopyTo(entity_opt) => {
                let selected_paths: Box<[_]> = self.selected_paths(entity_opt).collect();
                return self.copy_to(&selected_paths);
            }
            Message::CopyToResult(result) => {
                match result {
                    DialogResult::Cancel => {}
                    DialogResult::Open(selected_paths) => {
                        let mut file_paths = None;
                        if let Some(file_dialog) = &self.file_dialog_opt
                            && let Some(window) = self.windows.remove(&file_dialog.window_id())
                            && let WindowKind::FileDialog(paths) = window.kind
                        {
                            file_paths = paths;
                        }
                        if let Some(file_paths) = file_paths
                            && !selected_paths.is_empty()
                        {
                            self.file_dialog_opt = None;
                            return self.operation(Operation::Copy {
                                paths: file_paths.to_vec(),
                                to: selected_paths[0].clone(),
                            });
                        }
                    }
                }
                self.file_dialog_opt = None;
            }
            Message::Cut(entity_opt) => {
                self.set_cut(entity_opt);
                let paths = self.selected_paths(entity_opt);
                self.clipboard_cache = ClipboardCache::Files(ClipboardPaste {
                    paths: paths.map(|p| p.to_path_buf()).collect(),
                    kind: ClipboardKind::Cut { is_dnd: false },
                    archiver: None,
                });
                let contents = ClipboardCopy::new(
                    ClipboardKind::Cut { is_dnd: false },
                    self.selected_paths(entity_opt),
                );

                return clipboard::write_data(contents);
            }
            Message::CloseToast(id) => {
                self.toasts.remove(id);
            }
            Message::CosmicSettings(arg) => {
                //TODO: use special settings URL scheme instead?
                let mut command = process::Command::new("wmde-settings");
                command.arg(arg);
                match spawn_detached(&mut command) {
                    Ok(()) => {}
                    Err(err) => {
                        log::warn!("failed to run wmde-settings {arg}: {err}");
                    }
                }
            }
            Message::Delete(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data::<Tab>(entity) {
                    if tab.location.is_trash() {
                        if let Some(items) = tab.items_opt() {
                            let mut trash_items = Vec::new();
                            for item in items {
                                if item.state.selected {
                                    if let ItemMetadata::Trash { entry, .. } = &item.metadata {
                                        trash_items.push(entry.clone());
                                    } else {
                                        //TODO: error on trying to permanently delete non-trash file?
                                    }
                                }
                            }
                            if !trash_items.is_empty() {
                                return self.update(Message::DialogPush(
                                    DialogPage::DeleteTrash { items: trash_items },
                                    Some(DELETE_TRASH_BUTTON_ID.clone()),
                                ));
                            }
                        }
                    } else {
                        let paths: Box<[_]> = self.selected_paths(entity_opt).collect();
                        if !paths.is_empty() {
                            return self.delete(paths);
                        }
                    }
                }
            }
            Message::DesktopConfig(config) => {
                if config != self.config.desktop {
                    config_set!(desktop, config);
                    return self.update_desktop();
                }
            }
            Message::DesktopViewOptions => {
                // The dialog app id is what makes the window float, see wmde-comp's
                // tiling exceptions.
                let (id, command) = window::open(VIEW_OPTIONS_WINDOW.settings(DIALOG_APP_ID));
                self.windows
                    .insert(id, Window::new(WindowKind::DesktopViewOptions));
                // A window title is read once, when the window opens.
                let _ = self.set_window_title(fl!("window-view-options"), id);
                return command.map(|_id| cosmic::action::none());
            }
            Message::DesktopDialogs(show) => {
                if matches!(self.mode, Mode::Desktop) {
                    if show {
                        //TODO: would it be better to make this a layer surface?
                        let mut settings = window::Settings {
                            decorations: false,
                            level: window::Level::AlwaysOnTop,
                            max_size: Some(Size::new(1280.0, 640.0)),
                            min_size: Some(Size::new(320.0, 180.0)),
                            position: window::Position::Centered,
                            resizable: false,
                            size: Size::new(640.0, 320.0),
                            transparent: true,
                            ..Default::default()
                        };

                        #[cfg(target_os = "linux")]
                        {
                            // Use the dialog ID to make it float
                            settings.platform_specific.application_id = DIALOG_APP_ID.to_string();
                        }

                        let (id, command) = window::open(settings);
                        self.windows
                            .insert(id, Window::new(WindowKind::Dialogs(widget::Id::unique())));
                        return command
                            .map(|_id| cosmic::action::app(Message::DesktopDialogsOpened));
                    }

                    let tasks = self
                        .windows
                        .iter()
                        .filter(|(_, window)| matches!(window.kind, WindowKind::Dialogs(_)))
                        .map(|(id, _)| window::close(*id));
                    return Task::batch(tasks);
                }
            }
            Message::DesktopDialogsOpened => {
                return self.focus_desktop_dialog();
            }
            Message::DialogCancel => {
                if let Some((_page, task)) = self.dialog_pages.pop_front() {
                    return task;
                }
            }
            Message::DialogComplete => {
                if let Some((dialog_page, task)) = self.dialog_pages.pop_front() {
                    let mut tasks = vec![task];
                    match dialog_page {
                        DialogPage::EmptyTrash => {
                            tasks.push(self.operation(Operation::EmptyTrash));
                        }
                        DialogPage::FailedOperation(id) => {
                            log::warn!("TODO: retry operation {id}");
                        }
                        DialogPage::FailedOperations(_ids) => {
                            log::warn!("TODO: retry operations");
                        }
                        DialogPage::MountError {
                            mounter_key,
                            item,
                            error: _,
                        } => {
                            if let Some(mounter) = MOUNTERS.get(&mounter_key) {
                                tasks.push(mounter.mount(item).map(|()| cosmic::action::none()));
                            }
                        }
                        DialogPage::NetworkAuth {
                            mounter_key: _,
                            uri: _,
                            auth,
                            auth_tx,
                        } => {
                            tasks.push(Task::future(async move {
                                auth_tx.send(auth).await.unwrap();
                                cosmic::action::none()
                            }));
                        }
                        DialogPage::NetworkError {
                            mounter_key: _,
                            uri,
                            error: _,
                        } => {
                            //TODO: re-use mounter_key?
                            tasks.push(self.update(Message::NetworkDriveInput(uri)));
                            tasks.push(self.update(Message::NetworkDriveSubmit));
                        }
                        DialogPage::NewItem { parent, name, dir } => {
                            let path = parent.join(name);
                            tasks.push(self.operation(if dir {
                                Operation::NewFolder { path }
                            } else {
                                Operation::NewFile { path }
                            }));
                        }
                        DialogPage::RunContextAction { action, paths } => {
                            context_action::run(&self.config.context_actions, action, &paths);
                        }
                        DialogPage::OpenWith {
                            path,
                            mime,
                            selected,
                            search_app_name,
                            ..
                        } => {
                            let mut available_apps =
                                self.mime_app_cache.get_apps_for_mime(&mime, true);
                            available_apps.retain(|(app, _)| {
                                app.name
                                    .to_lowercase()
                                    .trim()
                                    .contains(search_app_name.to_lowercase().as_str().trim())
                            });

                            if let Some((app, _)) = available_apps.get(selected) {
                                if let Some(mut command) =
                                    app.command(&[&path]).and_then(|v| v.into_iter().next())
                                {
                                    match spawn_detached(&mut command) {
                                        Ok(()) => {
                                            if self.config.show_recents {
                                                let _ = recently_used_xbel::update_recently_used(
                                                    &path,
                                                    Self::APP_ID.to_string(),
                                                    "wmde-files".to_string(),
                                                    None,
                                                );
                                            }
                                        }
                                        Err(err) => {
                                            log::warn!(
                                                "failed to open {} with {:?}: {}",
                                                path.display(),
                                                app.id,
                                                err
                                            );
                                        }
                                    }
                                } else {
                                    log::warn!(
                                        "failed to open {} with {:?}: failed to get command",
                                        path.display(),
                                        app.id
                                    );
                                }
                            }
                        }
                        DialogPage::PermanentlyDelete { paths } => {
                            tasks.push(self.operation(Operation::PermanentlyDelete { paths }));
                        }
                        DialogPage::DeleteTrash { items } => {
                            tasks.push(self.operation(Operation::DeleteTrash { items }));
                        }
                        DialogPage::ChangeSidebarLabel { entity, label } => {
                            if let Some(FavoriteIndex(favorite_i)) =
                                self.nav_model.data::<FavoriteIndex>(entity)
                            {
                                let mut favorites = self.config.favorites.clone();
                                if let Some(favorite) = favorites.get_mut(*favorite_i) {
                                    *favorite = favorite.with_label(label.trim());
                                    config_set!(favorites, favorites);
                                    tasks.push(self.update_config());
                                }
                            }
                        }
                        DialogPage::RenameItem {
                            from, parent, name, ..
                        } => {
                            let to = parent.join(name);
                            tasks.push(self.operation(Operation::Rename { from, to }));
                        }
                        DialogPage::Replace { .. } => {
                            log::warn!("replace dialog should be completed with replace result");
                        }
                        DialogPage::SetExecutableAndLaunch { path } => {
                            tasks.push(self.operation(Operation::SetExecutableAndLaunch { path }));
                        }
                        DialogPage::FavoritePathError { entity, .. } => {
                            if let Some(FavoriteIndex(favorite_i)) =
                                self.nav_model.data::<FavoriteIndex>(entity)
                            {
                                let mut favorites = self.config.favorites.clone();
                                favorites.remove(*favorite_i);
                                config_set!(favorites, favorites);
                                tasks.push(self.update_config());
                            }
                        }
                    }
                    return Task::batch(tasks);
                }
            }
            Message::DialogPush(dialog_page, focused_id) => {
                let asks = matches!(dialog_page, DialogPage::Replace { .. });
                let task = self.push_dialog(dialog_page, focused_id);
                return if asks {
                    Task::batch([task, self.raise_question()])
                } else {
                    task
                };
            }
            Message::DialogUpdate(dialog_page) => {
                self.dialog_pages.update_front(dialog_page);
            }
            Message::DialogUpdateComplete(dialog_page) => {
                return Task::batch([
                    self.update(Message::DialogUpdate(dialog_page)),
                    self.update(Message::DialogComplete),
                ]);
            }
            Message::ExtractHere(entity_opt) => {
                crate::archiver::spawn("--extract-here", self.selected_paths(entity_opt));
            }
            Message::ExtractTo(entity_opt) => {
                crate::archiver::spawn("--extract-to", self.selected_paths(entity_opt));
            }
            Message::FileDialogMessage(dialog_message) => {
                if let Some(dialog) = &mut self.file_dialog_opt {
                    return dialog.update(dialog_message);
                }
            }
            Message::Key(window_id, modifiers, key, physical_key, text) => {
                #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
                let in_surface_ids = self.surface_ids.values().any(|id| *id == window_id);
                #[cfg(not(all(feature = "wayland", feature = "desktop-applet")))]
                let in_surface_ids = false;
                if self.core.main_window_id() == Some(window_id) || in_surface_ids {
                    let entity = self.tab_model.active();
                    for (key_bind, action) in &self.key_binds {
                        if key_bind.matches(modifiers, &key, Some(&physical_key)) {
                            return self.update(action.message(Some(entity)));
                        }
                    }

                    // Uncaptured keys with only shift modifiers go to the search or location box
                    if matches!(self.mode, Mode::App)
                        && !modifiers.logo()
                        && !modifiers.control()
                        && !modifiers.alt()
                        && matches!(key, Key::Character(_))
                        && let Some(text) = text
                    {
                        match self.config.type_to_search {
                            TypeToSearch::Recursive => {
                                let mut term = self.search_get().unwrap_or_default().to_string();
                                term.push_str(&text);
                                return self.search_set_active(Some(term));
                            }
                            TypeToSearch::EnterPath => {
                                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
                                    let location = tab
                                        .edit_location
                                        .as_ref()
                                        .map_or_else(|| &tab.location, |x| &x.location);
                                    // Try to add text to end of location
                                    if let Location::Network(uri, ..) = location {
                                        let mut uri_string = uri.clone();
                                        uri_string.push_str(&text);
                                        tab.edit_location =
                                            Some(location.with_uri(uri_string).into());
                                    } else if let Some(path) = location.path_opt() {
                                        let mut path_string = path.to_string_lossy().into_owned();
                                        path_string.push_str(&text);
                                        tab.edit_location =
                                            Some(location.with_path(path_string.into()).into());
                                    }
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

                                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
                                    tab.select_by_prefix(&self.type_select_prefix);
                                    if let Some(offset) = tab.select_focus_scroll() {
                                        return scrollable::scroll_to(
                                            tab.scrollable_id.clone(),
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
                }
            }
            Message::MaybeExit => {
                // WMDE: the operations window counts as a reason to stay. It can outlive the
                // main window, and quitting under it would take the window with it. The
                // desktop-icons layer has no main window at all and never exits here. An open
                // properties window outlives the main one in the same way.
                if matches!(self.mode, Mode::App)
                    && self.core.main_window_id().is_none()
                    && self.pending_operations.is_empty()
                    && self.operations_window.is_none()
                    && self.properties.is_empty()
                {
                    // Exit if window is closed and there are no pending operations
                    process::exit(0);
                }
            }
            Message::LaunchUrl(url) => match open::that_detached(&url) {
                Ok(()) => {}
                Err(err) => {
                    log::warn!("failed to open {url:?}: {err}");
                }
            },
            Message::ModifiersChanged(window_id, modifiers) => {
                #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
                let in_surface_ids = self.surface_ids.values().any(|id| *id == window_id);
                #[cfg(not(all(feature = "wayland", feature = "desktop-applet")))]
                let in_surface_ids = false;
                if self.core.main_window_id() == Some(window_id) || in_surface_ids {
                    self.modifiers = modifiers;
                }
                if let Some(window) = self.windows.get_mut(&window_id) {
                    window.modifiers = modifiers;
                }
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
                                unmounted.push(old_path);
                            }
                        }
                    }
                }

                // Go back to home in any tabs that were unmounted
                let mut commands = Vec::new();
                {
                    let home_location = Location::Path(home_dir());
                    let entities: Box<[_]> = self.tab_model.iter().collect();
                    for entity in entities {
                        let title_opt = self.tab_model.data_mut::<Tab>(entity).and_then(|tab| {
                            unmounted
                                .iter()
                                .any(|unmounted| {
                                    tab.location
                                        .path_opt()
                                        .is_some_and(|location| location.starts_with(unmounted))
                                })
                                .then(|| {
                                    tab.change_location(&home_location, None);
                                    tab.title()
                                })
                        });
                        if let Some(title) = title_opt {
                            self.tab_model.text_set(entity, title);
                            self.tab_model
                                .icon_set(entity, wmde_tab_icon(&home_location));
                            commands.push(self.update_tab(entity, home_location.clone(), None));
                        }
                    }
                    if !commands.is_empty() {
                        commands.push(self.update_title());
                        commands.push(self.update_watcher());
                    }
                }

                // Insert new items
                self.mounter_items.insert(mounter_key, mounter_items);
                // WMDE: recompute cached disk usage now that mounts changed
                self.wmde_refresh_disk_usage();

                // Update nav bar
                //TODO: this could change favorites IDs while they are in use
                self.update_nav_model();

                // Update desktop tabs
                commands.push(self.update_desktop());

                return Task::batch(commands);
            }
            Message::Automounted(name, path) => {
                #[cfg(feature = "automount")]
                return iced::Task::future(crate::automount_notify::show(name, path)).discard();
                #[cfg(not(feature = "automount"))]
                log::info!("{name} mounted at {}", path.display());
            }
            Message::MountResult(mounter_key, item, res) => match res {
                Ok(true) => {
                    log::info!("connected to {item:?}");
                    // Automatically navigate to the mounted location
                    if let Some(path) = item.path() {
                        let location = if item.is_remote() {
                            Location::Network(item.uri(), item.name(), Some(path))
                        } else {
                            Location::Path(path)
                        };
                        let message = Message::TabMessage(None, tab::Message::Location(location));
                        return self.update(message);
                    }
                }
                Ok(false) => {
                    log::info!("cancelled connection to {item:?}");
                }
                Err(error) => {
                    log::warn!("failed to connect to {item:?}: {error}");
                    return self.push_dialog(
                        DialogPage::MountError {
                            mounter_key,
                            item,
                            error,
                        },
                        Some(MOUNT_ERROR_TRY_AGAIN_BUTTON_ID.clone()),
                    );
                }
            },
            Message::Mouse(window_id, _button) => {
                // Close context menu when clicking outside.
                if self.core.main_window_id() == Some(window_id) {
                    return Task::none();
                }
            }
            Message::MoveTo(entity_opt) => {
                let selected_paths: Box<[_]> = self.selected_paths(entity_opt).collect();
                return self.move_to(&selected_paths);
            }
            Message::MoveToResult(result) => {
                match result {
                    DialogResult::Cancel => {}
                    DialogResult::Open(selected_paths) => {
                        let mut file_paths = None;
                        if let Some(file_dialog) = &self.file_dialog_opt
                            && let Some(window) = self.windows.remove(&file_dialog.window_id())
                            && let WindowKind::FileDialog(paths) = window.kind
                        {
                            file_paths = paths;
                        }
                        if let Some(file_paths) = file_paths
                            && !selected_paths.is_empty()
                        {
                            self.file_dialog_opt = None;
                            return self.operation(Operation::Move {
                                paths: file_paths.to_vec(),
                                to: selected_paths[0].clone(),
                                cross_device_copy: false,
                            });
                        }
                    }
                }
                self.file_dialog_opt = None;
            }
            Message::NetworkAuth(mounter_key, uri, auth, auth_tx) => {
                return self.push_dialog(
                    DialogPage::NetworkAuth {
                        mounter_key,
                        uri,
                        auth,
                        auth_tx,
                    },
                    Some(self.dialog_text_input.clone()),
                );
            }
            Message::NetworkDriveInput(input) => {
                self.network_drive_input = input;
            }
            Message::NetworkDriveSubmit => {
                //TODO: know which mounter to use for network drives
                if let Some((mounter_key, mounter)) = MOUNTERS.iter().next() {
                    self.network_drive_connecting =
                        Some((*mounter_key, self.network_drive_input.clone()));
                    return mounter
                        .network_drive(self.network_drive_input.clone())
                        .map(|_| cosmic::action::none());
                }
                log::warn!(
                    "no mounter found for connecting to {:?}",
                    self.network_drive_input
                );
            }
            Message::NetworkDriveRecent(address) => {
                if self.network_drive_connecting.is_none() {
                    self.network_drive_input = address;
                    return self.update(Message::NetworkDriveSubmit);
                }
            }
            Message::NetworkResult(mounter_key, uri, res) => {
                // WMDE: only a connection made from the panel goes into its recent servers, not
                // a share mounted on the way while browsing.
                let from_panel = self
                    .network_drive_connecting
                    .as_ref()
                    .is_some_and(|(m, u)| *m == mounter_key && *u == uri);
                if from_panel {
                    self.network_drive_connecting = None;
                }
                match res {
                    Ok(true) => {
                        log::info!("connected to {uri:?}");
                        if matches!(self.context_page, ContextPage::NetworkDrive) {
                            self.set_show_context(false);
                        }
                        // WMDE: a server connected from the panel opens in the active tab, the
                        // way the address bar opens a typed address.
                        if from_panel {
                            self.remember_server(&uri);
                            return self.update(Message::TabMessage(
                                None,
                                tab::Message::Location(Location::Network(uri.clone(), uri, None)),
                            ));
                        }
                    }
                    Ok(false) => {
                        log::info!("cancelled connection to {uri:?}");
                    }
                    Err(error) => {
                        log::warn!("failed to connect to {uri:?}: {error}");
                        return self.dialog_pages.push_back(DialogPage::NetworkError {
                            mounter_key,
                            uri,
                            error,
                        });
                    }
                }
            }
            #[cfg(feature = "gvfs")]
            Message::NetworkDiscoveryUpdated => {
                // A background discovery finished - re-scan any tab currently at network:///
                // so it picks up the fresh (cached) device list in place.
                let reloads: Vec<(Entity, Location)> = self
                    .tab_model
                    .iter()
                    .filter_map(|entity| {
                        let tab = self.tab_model.data::<Tab>(entity)?;
                        matches!(&tab.location, Location::Network(uri, ..) if uri == "network:///")
                            .then(|| (entity, tab.location.clone()))
                    })
                    .collect();
                return Task::batch(
                    reloads
                        .into_iter()
                        .map(|(entity, location)| self.update_tab(entity, location, None)),
                );
            }
            #[cfg(not(feature = "gvfs"))]
            Message::NetworkDiscoveryUpdated => {}
            Message::NewItem(entity_opt, dir) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                    && let Some(path) = tab.location.path_opt()
                {
                    return Task::batch([
                        self.dialog_pages.push_back(DialogPage::NewItem {
                            parent: path.clone(),
                            name: String::new(),
                            dir,
                        }),
                        widget::text_input::focus(self.dialog_text_input.clone()),
                    ]);
                }
            }
            #[cfg(feature = "notify")]
            Message::Notification(notification) => {
                self.notification_opt = Some(notification);
                // WMDE: the operations may have ended while the notification was being shown.
                return self.update_notification();
            }
            Message::NotifyEvents(events) => {
                log::debug!("{events:?}");

                let mut needs_reload = Vec::new();
                let entities: Box<[_]> = self.tab_model.iter().collect();
                for entity in entities {
                    if let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                        && let Some(path) = tab.location.path_opt()
                    {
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
                                        if let Some(items) = &mut tab.items_opt {
                                            for item in items.iter_mut() {
                                                if item.path_opt() == Some(event_path) {
                                                    //TODO: reload more, like mime types?
                                                    match fs::metadata(event_path) {
                                                        Ok(new_metadata) => {
                                                            if let ItemMetadata::Path {
                                                                metadata,
                                                                ..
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
                            needs_reload.push((entity, tab.location.clone()));
                        }
                    }
                }

                let commands = needs_reload
                    .into_iter()
                    .map(|(entity, location)| self.update_tab(entity, location, None));
                return Task::batch(commands);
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
            Message::OpenTerminal(entity_opt) => {
                let mut paths = Box::from([]);
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                    && let Some(path) = tab.location.path_opt()
                {
                    if let Some(items) = tab.items_opt() {
                        paths = items
                            .iter()
                            .filter_map(|item| {
                                if item.state.selected {
                                    item.path_opt()
                                } else {
                                    None
                                }
                            })
                            .collect();
                    }
                    if paths.is_empty() {
                        paths = Box::from([path]);
                    }
                }
                for path in paths {
                    // WMDE: the terminal chosen for the whole system; the lookup of our own
                    // stays for a system without xdg-terminal-exec.
                    let command_opt = mime_app::default_terminal(path).or_else(|| {
                        let mut command = self
                            .mime_app_cache
                            .terminal()?
                            .command::<&str>(&[])?
                            .into_iter()
                            .next()?;
                        command.current_dir(path);
                        Some(command)
                    });
                    let Some(mut command) = command_opt else {
                        log::warn!("no terminal to open {} with", path.display());
                        continue;
                    };
                    if let Err(err) = spawn_detached(&mut command) {
                        log::warn!(
                            "failed to open {} with terminal {}: {}",
                            path.display(),
                            command.get_program().display(),
                            err
                        );
                    }
                }
            }
            Message::OpenInNewTab(entity_opt) => {
                let selected_paths: Box<[_]> = self
                    .selected_paths(entity_opt)
                    .filter(|p| p.is_dir())
                    .collect();
                // WMDE: a device or a share in the network view opens by its address; a web UI
                // is the browser's.
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                let network: Vec<Location> = self
                    .tab_model
                    .data::<Tab>(entity)
                    .map(Tab::selected_locations)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|location| {
                        matches!(location, Location::Network(uri, ..) if !tab::is_web_url(uri))
                    })
                    .collect();
                let mut tasks: Vec<_> = selected_paths
                    .into_iter()
                    .map(|path| self.open_tab(Location::Path(path), false, None))
                    .collect();
                tasks.extend(
                    network
                        .into_iter()
                        .map(|location| self.open_tab(location, false, None)),
                );
                return Task::batch(tasks);
            }
            Message::OpenWebInterface(_entity_opt) => {
                #[cfg(feature = "gvfs")]
                return Task::batch(
                    self.selected_network_devices(_entity_opt)
                        .into_iter()
                        .filter_map(|device| device.web_url)
                        .map(|url| self.update(Message::LaunchUrl(url))),
                );
            }
            Message::CopyAddress(_entity_opt) => {
                // WMDE: the address the device opens by, else its web UI, else the bare IP.
                #[cfg(feature = "gvfs")]
                {
                    let addresses: Vec<String> = self
                        .selected_network_devices(_entity_opt)
                        .into_iter()
                        .map(|device| device.open_uri.or(device.web_url).unwrap_or(device.addr))
                        .collect();
                    if !addresses.is_empty() {
                        return clipboard::write(addresses.join("\n"));
                    }
                }
            }
            Message::WmdeOpenInBackgroundTab(location) => {
                return self.open_tab(location, false, None);
            }
            Message::OpenInNewWindow(entity_opt) => match env::current_exe() {
                Ok(exe) => self
                    .selected_paths(entity_opt)
                    .filter(|p| p.is_dir())
                    .for_each(|path| match process::Command::new(&exe).arg(path).spawn() {
                        Ok(_child) => {}
                        Err(err) => {
                            log::error!("failed to execute {}: {}", exe.display(), err);
                        }
                    }),
                Err(err) => {
                    log::error!("failed to get current executable path: {err}");
                }
            },
            Message::OpenItemLocation(entity_opt) => {
                let selected_paths: Box<[_]> = self.selected_paths(entity_opt).collect();
                return Task::batch(selected_paths.into_iter().filter_map(|path| {
                    path.parent()
                        .map(Path::to_path_buf)
                        .map(|parent| self.open_tab(Location::Path(parent), true, Some(vec![path])))
                }));
            }
            Message::OpenWithBrowse => match self.dialog_pages.pop_front() {
                Some((
                    DialogPage::OpenWith {
                        mime,
                        store_opt: Some(app),
                        ..
                    },
                    task,
                )) => {
                    let url = format!("mime:///{mime}");
                    // TODO: Support multiple URLs
                    if let Some(mut command) =
                        app.command(&[&url]).and_then(|v| v.into_iter().next())
                    {
                        if let Err(err) = spawn_detached(&mut command) {
                            log::warn!("failed to open {:?} with {:?}: {}", url, app.id, err);
                        }
                    } else {
                        log::warn!(
                            "failed to open {:?} with {:?}: failed to get command",
                            url,
                            app.id
                        );
                    }
                    return task;
                }
                Some((dialog_page, task)) => {
                    log::warn!("tried to open with browse from the wrong dialog");
                    return Task::batch([task, self.dialog_pages.push_front(dialog_page)]);
                }
                None => {}
            },
            Message::OpenWithDialog(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data::<Tab>(entity)
                    && let Some(items) = tab.items_opt()
                {
                    for item in items {
                        if !item.state.selected {
                            continue;
                        }
                        let Some(path) = item.path_opt() else {
                            continue;
                        };
                        return Task::batch([
                            self.push_dialog(
                                DialogPage::OpenWith {
                                    path: path.clone(),
                                    mime: item.mime.clone(),
                                    selected: 0,
                                    store_opt: "x-scheme-handler/mime"
                                        .parse::<mime_guess::Mime>()
                                        .ok()
                                        .and_then(|mime| {
                                            self.mime_app_cache.get(&mime).first().cloned()
                                        }),
                                    search_app_name: String::new(),
                                },
                                Some(CONFIRM_OPEN_WITH_BUTTON_ID.clone()),
                            ),
                            widget::text_input::focus(self.dialog_text_input.clone()),
                        ]);
                    }
                }
            }
            Message::OpenWithSelection(index) => {
                if let Some(DialogPage::OpenWith { selected, .. }) = self.dialog_pages.front_mut() {
                    *selected = index;
                }
            }
            Message::OpenWithSearchClear => {
                if let Some(DialogPage::OpenWith {
                    search_app_name, ..
                }) = self.dialog_pages.front_mut()
                {
                    *search_app_name = String::new();
                }
            }
            Message::Paste(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                    && let Some(path) = tab.location.path_opt()
                {
                    let to = path.clone();

                    // Use cached clipboard data if available (needed for Wayland popups)
                    match &self.clipboard_cache {
                        ClipboardCache::Files(contents) => {
                            if contents.paths.is_empty() {
                                return iced::Task::future(tokio::time::sleep(
                                    std::time::Duration::from_millis(300),
                                ))
                                .discard()
                                .chain(
                                    clipboard::read_data::<ClipboardPaste>().map(
                                        move |contents_opt| match contents_opt {
                                            Some(contents) => cosmic::action::app(
                                                Message::PasteContents(to.clone(), contents),
                                            ),
                                            None => {
                                                cosmic::action::app(Message::PasteImage(to.clone()))
                                            }
                                        },
                                    ),
                                );
                            }
                            return self
                                .update(Message::PasteContents(to.clone(), contents.clone()));
                        }
                        ClipboardCache::Image(contents) => {
                            return self
                                .update(Message::PasteImageContents(to.clone(), contents.clone()));
                        }
                        ClipboardCache::Video(contents) => {
                            return self
                                .update(Message::PasteVideoContents(to.clone(), contents.clone()));
                        }
                        ClipboardCache::Text(contents) => {
                            return self
                                .update(Message::PasteTextContents(to.clone(), contents.clone()));
                        }
                        // WMDE: `Offered` - the data is read now, at the paste.
                        ClipboardCache::Empty | ClipboardCache::Offered => {
                            // Cache is empty, try reading from clipboard directly
                            // (works when triggered from main window, e.g., Ctrl+V)
                            return clipboard::read_data::<ClipboardPaste>().map(
                                move |contents_opt| match contents_opt {
                                    Some(contents) => cosmic::action::app(Message::PasteContents(
                                        to.clone(),
                                        contents,
                                    )),
                                    None => cosmic::action::app(Message::PasteImage(to.clone())),
                                },
                            );
                        }
                    }
                }
            }
            Message::PasteContents(to, mut contents) => {
                // WMDE: a drag out of an archive window - the archiver unpacks it into `to`.
                if let Some(request) = contents.archiver.take() {
                    #[cfg(feature = "archiver")]
                    return Task::perform(crate::archiver::extract_to(request, to), |()| {
                        cosmic::action::none()
                    });
                    #[cfg(not(feature = "archiver"))]
                    {
                        log::warn!(
                            "a wmde-archiver drag reached a build without the archiver feature: {request:?}"
                        );
                        return Task::none();
                    }
                }
                contents.paths.retain(|p| *p != to);
                if !contents.paths.is_empty() {
                    return match contents.kind {
                        ClipboardKind::Copy => self.operation(Operation::Copy {
                            paths: contents.paths,
                            to,
                        }),
                        ClipboardKind::Cut { is_dnd } => self.operation(Operation::Move {
                            paths: contents.paths,
                            to,
                            cross_device_copy: is_dnd,
                        }),
                    };
                }
            }
            Message::PasteImage(to) => {
                return clipboard::read_data::<ClipboardPasteImage>().map(move |contents_opt| {
                    match contents_opt {
                        Some(contents) => {
                            cosmic::action::app(Message::PasteImageContents(to.clone(), contents))
                        }
                        // No image data in clipboard, try video data
                        None => cosmic::action::app(Message::PasteVideo(to.clone())),
                    }
                });
            }
            Message::PasteImageContents(to, contents) => {
                let Some(extension) = contents.extension() else {
                    log::warn!(
                        "Ignoring paste: unknown image MIME type {:?}",
                        contents.mime_type
                    );
                    return Task::none();
                };

                // Generate unique filename for the pasted image
                let base_name = format!("{}.{}", fl!("pasted-image"), extension);
                let base_path = to.join(&base_name);
                let final_path = copy_unique_path(&base_path, &to);

                // Write image data to file
                match fs::write(&final_path, &contents.data) {
                    Ok(_) => {
                        log::info!("Pasted image saved to {:?}", final_path);
                    }
                    Err(err) => {
                        log::error!("Failed to save pasted image: {}", err);
                    }
                }
            }
            Message::PasteVideo(to) => {
                return clipboard::read_data::<ClipboardPasteVideo>().map(move |contents_opt| {
                    match contents_opt {
                        Some(contents) => {
                            cosmic::action::app(Message::PasteVideoContents(to.clone(), contents))
                        }
                        // No video data in clipboard, try text data
                        None => cosmic::action::app(Message::PasteText(to.clone())),
                    }
                });
            }
            Message::PasteVideoContents(to, contents) => {
                let Some(extension) = contents.extension() else {
                    log::warn!(
                        "Ignoring paste: unknown video MIME type {:?}",
                        contents.mime_type
                    );
                    return Task::none();
                };

                // Generate unique filename for the pasted video
                let base_name = format!("{}.{}", fl!("pasted-video"), extension);
                let base_path = to.join(&base_name);
                let final_path = copy_unique_path(&base_path, &to);

                // Write video data to file
                match fs::write(&final_path, &contents.data) {
                    Ok(_) => {
                        log::info!("Pasted video saved to {:?}", final_path);
                    }
                    Err(err) => {
                        log::error!("Failed to save pasted video: {}", err);
                    }
                }
            }
            Message::PasteText(to) => {
                return clipboard::read_data::<ClipboardPasteText>().map(move |contents_opt| {
                    match contents_opt {
                        Some(contents) => {
                            cosmic::action::app(Message::PasteTextContents(to.clone(), contents))
                        }
                        None => cosmic::action::none(),
                    }
                });
            }
            Message::PasteTextContents(to, contents) => {
                // Generate unique filename for the pasted text
                let base_name = format!("{}.txt", fl!("pasted-text"));
                let base_path = to.join(&base_name);
                let final_path = copy_unique_path(&base_path, &to);

                // Write text data to file
                match fs::write(&final_path, &contents.data) {
                    Ok(_) => {
                        log::info!("Pasted text saved to {:?}", final_path);
                    }
                    Err(err) => {
                        log::error!("Failed to save pasted text: {}", err);
                    }
                }
            }
            Message::CheckClipboard => {
                // WMDE: whether something can be pasted is told by the mime types the clipboard
                // offers, which come from the compositor without asking the owner for data. An
                // owner that is slow to send its data - VirtualBox with a picture from the host -
                // froze the window on every focus here. The data is read when pasted.
                return clipboard::read_mime_types().map(|types_opt| match types_opt {
                    Some(types) => {
                        cosmic::action::app(Message::ClipboardCached(if offers_pasteable(&types) {
                            ClipboardCache::Offered
                        } else {
                            ClipboardCache::Empty
                        }))
                    }
                    None => cosmic::action::app(Message::CheckClipboardData),
                });
            }
            Message::CheckClipboardData => {
                // Check if clipboard has any paste-able content and cache it
                return clipboard::read_data::<ClipboardPaste>().map(|contents_opt| {
                    match contents_opt {
                        Some(contents) if contents.paths.is_empty() => cosmic::action::app(
                            Message::RetryCheckClipboard(ClipboardCache::Files(contents)),
                        ),
                        Some(contents) => cosmic::action::app(Message::ClipboardCached(
                            ClipboardCache::Files(contents),
                        )),
                        _ => cosmic::action::app(Message::CheckClipboardImage),
                    }
                });
            }
            Message::CheckClipboardImage => {
                return clipboard::read_data::<ClipboardPasteImage>().map(|contents_opt| {
                    match contents_opt {
                        Some(contents) => cosmic::action::app(Message::ClipboardCached(
                            ClipboardCache::Image(contents),
                        )),
                        None => cosmic::action::app(Message::CheckClipboardVideo),
                    }
                });
            }
            Message::CheckClipboardVideo => {
                return clipboard::read_data::<ClipboardPasteVideo>().map(|contents_opt| {
                    match contents_opt {
                        Some(contents) => cosmic::action::app(Message::ClipboardCached(
                            ClipboardCache::Video(contents),
                        )),
                        None => cosmic::action::app(Message::CheckClipboardText),
                    }
                });
            }
            Message::CheckClipboardText => {
                return clipboard::read_data::<ClipboardPasteText>().map(|contents_opt| {
                    cosmic::action::app(Message::ClipboardCached(match contents_opt {
                        Some(contents) => ClipboardCache::Text(contents),
                        None => ClipboardCache::Empty,
                    }))
                });
            }
            Message::RetryCheckClipboard(cache) => {
                let mut cmds = Vec::new();
                cmds.push(self.update(Message::ClipboardCached(cache)));

                cmds.push(
                    iced::Task::future(tokio::time::sleep(Duration::from_millis(300)))
                        .discard()
                        .chain(
                            clipboard::read_data::<ClipboardPaste>().map(|contents_opt| {
                                match contents_opt {
                                    Some(contents) if !contents.paths.is_empty() => {
                                        cosmic::action::app(Message::ClipboardCached(
                                            ClipboardCache::Files(contents),
                                        ))
                                    }
                                    _ => cosmic::action::app(Message::CheckClipboardImage),
                                }
                            }),
                        ),
                );
                return Task::batch(cmds);
            }
            Message::ClipboardCached(cache) => {
                self.clipboard_cache = cache;
            }
            Message::PendingCancel(id) => {
                if let Some((_, controller)) = self.pending_operations.get(&id) {
                    controller.cancel();
                    self.progress_operations.remove(&id);
                }
                self.wmde_unity_publish();
            }
            Message::PendingCancelAll => {
                for (id, (_, controller)) in &self.pending_operations {
                    controller.cancel();
                    self.progress_operations.remove(id);
                }
                self.wmde_unity_publish();
            }
            Message::OperationsCloseRequested => {
                // The window does not close itself - it asks. Everything it is showing took
                // long enough to deserve a window, which is exactly long enough for a stray
                // click on the corner to be expensive.
                self.operations_confirm_cancel = true;
            }
            Message::OperationsCancelAll => {
                return Task::batch(vec![
                    self.update(Message::PendingCancelAll),
                    self.wmde_operations_close(),
                ]);
            }
            Message::OperationsKeepGoing => {
                self.operations_confirm_cancel = false;
            }
            Message::PendingComplete(id, op_sel) => {
                return self.handle_completed_operations(vec![(id, op_sel)]);
            }
            Message::PendingError(id, err) => {
                return self.handle_operation_errors(vec![(id, err)]);
            }
            Message::PendingResults(completed, errors) => {
                return Task::batch(vec![
                    self.handle_completed_operations(completed),
                    self.handle_operation_errors(errors),
                ]);
            }
            Message::PendingPause(id, pause) => {
                if let Some((_, controller)) = self.pending_operations.get(&id) {
                    if pause {
                        controller.pause();
                    } else {
                        controller.unpause();
                    }
                }
                // WMDE: pausing every operation stops the tick, so whatever moved since the
                // last one goes out now. An unchanged value is coalesced away as usual - the
                // panel already has it, and a receiver that starts later is told by the sender
                // itself when it takes `com.canonical.Unity`.
                self.wmde_unity_publish();
                self.wmde_rates_tick();
            }
            Message::PendingPauseAll(pause) => {
                for (_, controller) in self.pending_operations.values() {
                    if pause {
                        controller.pause();
                    } else {
                        controller.unpause();
                    }
                }
                // WMDE: see `PendingPause`.
                self.wmde_unity_publish();
                self.wmde_rates_tick();
            }
            Message::PendingTick => {
                self.wmde_unity_publish();
                self.wmde_rates_tick();
                return self.wmde_operations_sync();
            }
            Message::PermanentlyDelete(entity_opt) => {
                let paths: Box<[_]> = self.selected_paths(entity_opt).collect();
                if !paths.is_empty() {
                    return self.push_dialog(
                        DialogPage::PermanentlyDelete { paths },
                        Some(PERMANENT_DELETE_BUTTON_ID.clone()),
                    );
                }
            }
            Message::Preview(entity_opt) => {
                match self.mode {
                    Mode::App => {
                        let show_details = !self.config.show_details;
                        self.context_page = ContextPage::Preview(None, PreviewKind::Selected);
                        self.core.window.show_context = show_details;
                        return cosmic::task::message(Message::SetShowDetails(show_details));
                    }
                    Mode::Desktop => {
                        let preview_kind = {
                            let mut selected_paths = self.selected_paths(entity_opt);
                            match (selected_paths.next(), selected_paths.next()) {
                                (Some(_), Some(_)) => Some(PreviewKind::Selected),
                                (Some(path), None) => {
                                    Some(PreviewKind::Location(Location::Path(path)))
                                }
                                _ => None,
                            }
                        };

                        if let Some(preview_kind) = preview_kind {
                            let (id, command) =
                                window::open(PREVIEW_WINDOW.settings(DIALOG_APP_ID));
                            self.windows.insert(
                                id,
                                Window::new(WindowKind::Preview(entity_opt, preview_kind)),
                            );
                            // A window title is read once, when the window opens.
                            let _ = self.set_window_title(fl!("window-preview"), id);
                            return Task::batch([
                                self.update_desktop(), // Force re-calculating of directory sizes
                                command.map(|_id| cosmic::action::none()),
                            ]);
                        }
                    }
                }
            }
            Message::PreviewDirSize(path, dir_size) => {
                if let ContextPage::Preview(_, PreviewKind::Custom(PreviewItem(item))) =
                    &mut self.context_page
                    && item.path_opt() == Some(&path)
                {
                    item.dir_size = dir_size;
                }
            }
            Message::Properties(entity_opt) => return self.open_properties(entity_opt),
            Message::PropertiesWindow(id, message) => return self.update_properties(id, message),
            Message::RemoveFromRecents(entity_opt) => {
                let paths: Box<[_]> = self.selected_paths(entity_opt).collect();
                return self.operation(Operation::RemoveFromRecents { paths });
            }
            Message::ReloadMimeAppCache => {
                self.mime_app_cache.reload();
            }
            Message::RescanRecents => {
                return self.rescan_recents();
            }
            Message::RescanTrash => {
                // Update trash icon if empty/full
                self.wmde_trash_empty = Trash::is_empty();
                let maybe_entity = self.nav_model.iter().find(|&entity| {
                    self.nav_model
                        .data::<Location>(entity)
                        .is_some_and(|loc| matches!(loc, Location::Trash))
                });
                if let Some(entity) = maybe_entity {
                    self.nav_model
                        .icon_set(entity, icon::icon(Trash::icon_symbolic(16)));
                }

                return Task::batch([self.rescan_trash(), self.update_desktop()]);
            }
            Message::Rename(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                    && let Some(items) = tab.items_opt()
                {
                    let selected: Box<[_]> = items
                        .iter()
                        .filter_map(|item| {
                            if item.state.selected {
                                item.path_opt().cloned()
                            } else {
                                None
                            }
                        })
                        .collect();
                    if !selected.is_empty() {
                        //TODO: batch rename
                        let mut last_name = String::new();
                        let tasks: Vec<_> = selected
                            .into_iter()
                            .filter_map(|path| {
                                let parent = path.parent()?.to_path_buf();
                                let name = path.file_name()?.to_str()?.to_string();
                                let dir = path.is_dir();
                                last_name = name.clone();
                                Some(self.dialog_pages.push_back(DialogPage::RenameItem {
                                    from: path,
                                    parent,
                                    name,
                                    dir,
                                }))
                            })
                            .collect();
                        let tasks = tasks.into_iter().chain([
                            widget::text_input::focus(self.dialog_text_input.clone()),
                            widget::text_input::select_until_last(
                                self.dialog_text_input.clone(),
                                &last_name,
                                '.',
                            ),
                        ]);
                        return Task::batch(tasks);
                    }
                }
            }
            Message::ReplaceResult(replace_result) => {
                if let Some((dialog_page, task)) = self.dialog_pages.pop_front() {
                    match dialog_page {
                        DialogPage::Replace { tx, .. } => {
                            // WMDE: `task` closes the window the question has on the desktop.
                            return Task::batch([
                                task,
                                Task::future(async move {
                                    let _ = tx.send(replace_result).await;
                                    cosmic::action::none()
                                }),
                            ]);
                        }
                        other => {
                            log::warn!("tried to send replace result to the wrong dialog");
                            return Task::batch([task, self.dialog_pages.push_front(other)]);
                        }
                    }
                }
            }
            Message::RestoreFromTrash(entity_opt) => {
                let mut trash_items = Vec::new();
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity)
                    && let Some(items) = tab.items_opt()
                {
                    for item in items {
                        if item.state.selected {
                            if let ItemMetadata::Trash { entry, .. } = &item.metadata {
                                trash_items.push(entry.clone());
                            } else {
                                //TODO: error on trying to restore non-trash file?
                            }
                        }
                    }
                }
                if !trash_items.is_empty() {
                    return self.operation(Operation::Restore { items: trash_items });
                }
            }
            Message::ScrollTab(scroll_speed) => {
                let entity = self.tab_model.active();
                return self.update(Message::TabMessage(
                    Some(entity),
                    tab::Message::ScrollTab(f32::from(scroll_speed) / 10.0),
                ));
            }
            Message::SearchActivate => {
                let mut tasks = vec![];

                if self.search_get().is_none() {
                    tasks.push(self.search_set_active(Some(String::new())));
                } else {
                    tasks.push(widget::text_input::focus(self.search_id.clone()));
                };

                return Task::batch(tasks);
            }
            Message::SearchClear => {
                return self.search_set_active(None);
            }
            Message::SearchInput(input) => {
                // WMDE: emptying the search field returns to the folder instead of
                // leaving the tab in a degenerate empty-search state
                if input.is_empty() {
                    return self.search_set_active(None);
                }
                return self.search_set_active(Some(input));
            }
            Message::SetShowDetails(show_details) => {
                config_set!(show_details, show_details);
                return self.update_config();
            }
            Message::SetShowRecents(show_recents) => {
                config_set!(show_recents, show_recents);
                return self.update_config();
            }
            Message::SetAutomount(automount) => {
                config_set!(automount, automount);
                return self.update_config();
            }
            Message::SetTypeToSearch(type_to_search) => {
                config_set!(type_to_search, type_to_search);
                return self.update_config();
            }
            Message::SystemThemeModeChange => {
                return self.update_config();
            }
            Message::TabActivate(entity) => {
                let mut tasks = vec![];

                // Activate new tab
                self.tab_model.activate(entity);
                if let Some(tab) = self.tab_model.data::<Tab>(entity) {
                    {
                        //Restore scroll
                        //TODO: why do scrollers with different IDs get the same scroll position?
                        let scroll = tab.scroll_opt.unwrap_or_default();
                        tasks.push(scrollable::scroll_to(
                            tab.scrollable_id.clone(),
                            AbsoluteOffset {
                                x: Some(scroll.x),
                                y: Some(scroll.y),
                            },
                        ));
                    }
                    self.activate_nav_model_location(&tab.location.clone());
                }
                tasks.push(self.update_title());
                return Task::batch(tasks);
            }
            Message::TabNext => {
                let len = self.tab_model.len();
                let pos = (self
                    .tab_model
                    .position(self.tab_model.active())
                    .expect("should always be at least one tab open")
                    + 1)
                    // Wraparound to 0 if i + 1 > num of tabs
                    % len as u16;

                let entity = self.tab_model.entity_at(pos);
                if let Some(entity) = entity {
                    return self.update(Message::TabActivate(entity));
                }
            }
            Message::TabPrev => {
                let pos = self
                    .tab_model
                    .position(self.tab_model.active())
                    .expect("should always be at least one tab open")
                    .checked_sub(1)
                    // Subtraction underflow => last tab; i.e. it wraps around
                    .unwrap_or_else(|| (self.tab_model.len() as u16).saturating_sub(1));

                let entity = self.tab_model.entity_at(pos);
                if let Some(entity) = entity {
                    return self.update(Message::TabActivate(entity));
                }
            }
            Message::TabClose(entity_opt) => {
                let mut tasks = Vec::with_capacity(2);

                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());

                // If the last tab is closed, close the window
                // Otherwise, activate closest item
                if self.tab_model.len() == 1 {
                    tasks.push(Task::future(async move {
                        cosmic::action::app(Message::WindowClose)
                    }));
                } else if entity == self.tab_model.active()
                    && let Some(position) = self.tab_model.position(entity)
                {
                    let new_position = if position > 0 {
                        position - 1
                    } else {
                        position + 1
                    };

                    if let Some(new_entity) = self.tab_model.entity_at(new_position) {
                        tasks.push(self.update(Message::TabActivate(new_entity)));
                    }
                }

                // Remove item
                self.tab_model.remove(entity);

                tasks.push(self.update_watcher());

                return Task::batch(tasks);
            }
            Message::TabConfig(config) => {
                if config != self.config.tab {
                    config_set!(tab, config);
                    return self.update_config();
                }
            }
            Message::ToggleFoldersFirst => {
                let mut config = self.config.tab;
                config.folders_first = !config.folders_first;
                return self.update(Message::TabConfig(config));
            }
            Message::ToggleShowHidden => {
                let mut config = self.config.tab;
                config.show_hidden = !config.show_hidden;
                return self.update(Message::TabConfig(config));
            }
            Message::TabMessage(entity_opt, tab_message) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                // The context menu opens on right-button release, so refresh paste availability now
                // WMDE: the menu over empty space offers Paste as well, and a right click there
                // arrives only as RightClickBackground.
                let right_click = matches!(
                    tab_message,
                    tab::Message::RightClick(..) | tab::Message::RightClickBackground
                );

                let tab_commands = match self.tab_model.data_mut::<Tab>(entity) {
                    Some(tab) => tab.update(tab_message, self.modifiers),
                    _ => Vec::new(),
                };

                let mut commands = Vec::new();
                if right_click {
                    commands.push(self.update(Message::CheckClipboard));
                }
                for tab_command in tab_commands {
                    match tab_command {
                        tab::Command::Action(action) => {
                            commands.push(self.update(action.message(Some(entity))));
                        }
                        tab::Command::AddNetworkDrive => {
                            self.reload_recent_servers();
                            self.context_page = ContextPage::NetworkDrive;
                            self.set_show_context(true);
                        }
                        // WMDE: double-clicking a share in the server-browse listing opens it. If
                        // it is already mounted (e.g. opened earlier from the sidebar) just navigate
                        // in - the server-browse child has no FUSE path so the tab can't tell on its
                        // own, and calling network_drive again would error "already mounted".
                        // Otherwise mount it on demand (auth dialog if needed) then navigate, like
                        // GNOME Files.
                        tab::Command::NetworkDriveOpen(uri, name) => {
                            let already_mounted =
                                self.mounter_items.values().flatten().any(|item| {
                                    item.is_mounted()
                                        && item.uri().trim_end_matches('/')
                                            == uri.trim_end_matches('/')
                                });
                            if already_mounted {
                                commands.push(self.update(Message::TabMessage(
                                    None,
                                    tab::Message::Location(Location::Network(uri, name, None)),
                                )));
                            } else if let Some((_key, mounter)) = MOUNTERS.iter().next() {
                                let nav_uri = uri.clone();
                                // 1.6 made the mount report whether it succeeded, so a failed
                                // mount no longer navigates into a location that is not there.
                                commands.push(mounter.network_drive(uri).map(move |mounted| {
                                    if mounted {
                                        cosmic::Action::App(Message::TabMessage(
                                            None,
                                            tab::Message::Location(Location::Network(
                                                nav_uri.clone(),
                                                name.clone(),
                                                None,
                                            )),
                                        ))
                                    } else {
                                        cosmic::action::none()
                                    }
                                }));
                            }
                        }
                        // WMDE: a discovered device's web UI (printer admin page) -> browser.
                        tab::Command::LaunchUrl(url) => {
                            commands.push(self.update(Message::LaunchUrl(url)));
                        }
                        tab::Command::AddToSidebar(path) => {
                            let mut favorites = self.config.favorites.clone();
                            let favorite = Favorite::from_path(path);
                            let favorite_path = favorite.path_opt();
                            if !favorites.iter().any(|f| f.path_opt() == favorite_path) {
                                favorites.push(favorite);
                            }
                            config_set!(favorites, favorites);
                            commands.push(self.update_config());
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
                        tab::Command::ChangeLocation(tab_title, tab_path, selection_paths) => {
                            self.activate_nav_model_location(&tab_path);

                            self.tab_model.text_set(entity, tab_title);
                            // WMDE: keep the tab icon in sync with the location
                            if let Some(location) = self
                                .tab_model
                                .data::<Tab>(entity)
                                .map(|t| t.location.clone())
                            {
                                self.tab_model.icon_set(entity, wmde_tab_icon(&location));
                            }
                            // WMDE: refresh the current-location disk stat for the status bar
                            self.wmde_refresh_loc_disk();
                            // clear the prefix selection buffer when changing location
                            self.type_select_prefix.clear();
                            commands.push(Task::batch([
                                self.update_title(),
                                self.update_watcher(),
                                self.update_tab(entity, tab_path, selection_paths),
                            ]));
                        }
                        tab::Command::Surface(action) => {
                            // re-type the tab's surface action the way its messages are re-typed
                            let action = action
                                .map(move |message| Message::TabMessage(Some(entity), message));
                            commands.push(self.update(Message::Surface(action)));
                        }
                        tab::Command::Delete(paths) => commands.push(self.delete(paths)),
                        tab::Command::DropFiles(to, from) => {
                            commands.push(self.update(Message::PasteContents(to, from)));
                        }
                        tab::Command::ClearRecents => {
                            match recently_used_xbel::clear_recently_used() {
                                Ok(()) => {}
                                Err(err) => {
                                    log::warn!("failed to clear recents history: {}", err);
                                }
                            }
                        }
                        tab::Command::EmptyTrash => {
                            return self.push_dialog(
                                DialogPage::EmptyTrash,
                                Some(EMPTY_TRASH_BUTTON_ID.clone()),
                            );
                        }
                        #[cfg(feature = "desktop")]
                        tab::Command::ExecEntryAction(entry, action) => {
                            Self::exec_entry_action(&entry, action);
                        }
                        tab::Command::RunContextAction(action) => {
                            let paths: Box<[_]> = self.selected_paths(Some(entity)).collect();
                            if let Some(preset) = self.config.context_actions.get(action) {
                                if preset.confirm {
                                    commands.push(self.push_dialog(
                                        DialogPage::RunContextAction { action, paths },
                                        Some(CONFIRM_CONTEXT_ACTION_BUTTON_ID.clone()),
                                    ));
                                } else {
                                    context_action::run(
                                        &self.config.context_actions,
                                        action,
                                        &paths,
                                    );
                                }
                            } else {
                                log::warn!("invalid context action index `{action}`");
                            }
                        }
                        tab::Command::Iced(iced_command) => {
                            commands.push(iced_command.0.map(move |x| {
                                cosmic::action::app(Message::TabMessage(Some(entity), x))
                            }));
                        }
                        tab::Command::OpenFile(paths) => commands.push(self.open_file(&paths)),
                        tab::Command::OpenInNewTab(path) => {
                            commands.push(self.open_tab(Location::Path(path), false, None));
                        }
                        tab::Command::OpenInNewWindow(path) => match env::current_exe() {
                            Ok(exe) => match process::Command::new(&exe).arg(path).spawn() {
                                Ok(_child) => {}
                                Err(err) => {
                                    log::error!("failed to execute {}: {}", exe.display(), err);
                                }
                            },
                            Err(err) => {
                                log::error!("failed to get current executable path: {err}");
                            }
                        },
                        tab::Command::OpenTrash => {
                            //TODO: use handler for x-scheme-handler/trash and open trash:///
                            let mut command = process::Command::new("wmde-files");
                            command.arg("--trash");
                            match spawn_detached(&mut command) {
                                Ok(()) => {}
                                Err(err) => {
                                    log::warn!("failed to run wmde-files --trash: {err}");
                                }
                            }
                        }
                        tab::Command::Preview(kind) => {
                            self.context_page = ContextPage::Preview(Some(entity), kind);
                            self.set_show_context(true);
                        }
                        tab::Command::SetOpenWith(mime, id) => {
                            //TODO: this will block for a few ms, run in background?
                            self.mime_app_cache.set_default(mime, id);
                        }
                        tab::Command::SetPermissions(path, mode) => {
                            commands.push(self.operation(Operation::SetPermissions { path, mode }));
                        }
                        tab::Command::SetMultiplePermissions(permissions) => {
                            commands.push(
                                self.join_operations(
                                    permissions
                                        .into_iter()
                                        .map(|(path, mode)| Operation::SetPermissions {
                                            path,
                                            mode,
                                        })
                                        .collect(),
                                ),
                            );
                        }
                        tab::Command::WindowDrag => {
                            if let Some(window_id) = self.core.main_window_id() {
                                commands.push(window::drag(window_id));
                            }
                        }
                        tab::Command::WindowToggleMaximize => {
                            if let Some(window_id) = self.core.main_window_id() {
                                commands.push(window::toggle_maximize(window_id));
                            }
                        }
                        tab::Command::SetSort(location, heading_options, direction) => {
                            let default_sort = tab::SORT_OPTION_FALLBACK
                                .get(&location)
                                .copied()
                                .unwrap_or((HeadingOptions::Name, true));
                            let changed = if default_sort == (heading_options, direction) {
                                self.state.sort_names.remove(&location).is_some()
                            } else {
                                // force reordering of inserted values so new settings are not dropped in the truncation step
                                _ = self.state.sort_names.remove(&location);
                                _ = self
                                    .state
                                    .sort_names
                                    .insert(location, (heading_options, direction))
                                    .is_none_or(|old| old != (heading_options, direction));

                                const MAX_SORT_NAMES: usize = 999;
                                // TODO potentially configurable limit on max size?
                                if self.state.sort_names.len() > MAX_SORT_NAMES {
                                    // truncate is not a good fit because it drops the items at the end, which are newest...
                                    self.state.sort_names = self
                                        .state
                                        .sort_names
                                        .split_off(self.state.sort_names.len() - MAX_SORT_NAMES);
                                }

                                true
                            };

                            if !self.must_save_sort_names & changed {
                                self.must_save_sort_names = true;
                                return cosmic::Task::future(async move {
                                    tokio::time::sleep(Duration::from_secs(1)).await;
                                    cosmic::action::app(Message::SaveSortNames)
                                });
                            }
                        }
                    }
                }
                return Task::batch(commands);
            }
            Message::TabNew => {
                let active = self.tab_model.active();
                let location = match self.tab_model.data::<Tab>(active) {
                    Some(tab) => tab.location.clone(),
                    None => Location::Path(home_dir()),
                };
                return self.open_tab(location, true, None);
            }
            Message::TabRescan(entity, mut location, parent_item_opt, items, selection_paths) => {
                location = location.normalize();
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
                    tab.location = tab.location.normalize();
                    if location == tab.location {
                        tab.parent_item_opt = parent_item_opt;
                        tab.set_items(items);
                        let location_str = location.to_string();
                        let sort = self
                            .state
                            .sort_names
                            .get(&location_str)
                            .or_else(|| SORT_OPTION_FALLBACK.get(&location_str))
                            .unwrap_or(&(HeadingOptions::Name, true));

                        tab.sort_name = sort.0;
                        tab.sort_direction = sort.1;

                        let mut tasks = Vec::with_capacity(2);

                        if let Some(selection_paths) = selection_paths {
                            tab.select_paths(selection_paths);

                            // Ensure selected path is scrolled to after redraw
                            tasks.push(Task::done(cosmic::action::app(Message::TabMessage(
                                Some(entity),
                                tab::Message::ScrollToFocused,
                            ))));
                        }

                        tasks.push(clipboard::read_data::<ClipboardPaste>().map(|p| {
                            cosmic::action::app(Message::CutPaths(match p {
                                Some(s) => match s.kind {
                                    ClipboardKind::Copy => Vec::new(),
                                    ClipboardKind::Cut { .. } => s.paths,
                                },
                                None => Vec::new(),
                            }))
                        }));

                        return Task::batch(tasks);
                    }
                }
            }
            Message::TabView(entity_opt, view) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                if let Some(tab) = self.tab_model.data_mut::<Tab>(entity) {
                    if matches!(tab.mode, tab::Mode::Desktop) {
                        return Task::none();
                    }

                    tab.config.view = view;
                }
                let mut config = self.config.tab;
                config.view = view;
                return self.update(Message::TabConfig(config));
            }
            Message::CutPaths(paths) => {
                if let Some(tab) = self.tab_model.active_data_mut::<Tab>() {
                    tab.refresh_cut(&paths);
                }
            }
            Message::TimeConfigChange(time_config) => {
                self.config.tab.military_time = time_config.military_time;
                return self.update_config();
            }
            Message::OpenAbout => {
                return self.open_about(self.about.clone());
            }
            Message::ToggleContextPage(context_page) => {
                //TODO: ensure context menus are closed
                if self.context_page == context_page
                    || matches!(self.context_page, ContextPage::Preview(_, _))
                {
                    self.set_show_context(!self.core.window.show_context);
                } else {
                    self.set_show_context(true);
                }
                self.context_page = context_page;
                // Preview status is preserved across restarts
                if matches!(self.context_page, ContextPage::Preview(_, _)) {
                    return cosmic::task::message(cosmic::action::app(Message::SetShowDetails(
                        self.core.window.show_context,
                    )));
                }
            }
            Message::Undo(_id) => {
                // TODO: undo
            }
            Message::UndoTrash(id, recently_trashed) => {
                self.toasts.remove(id);

                let mut paths = Vec::with_capacity(recently_trashed.len());
                let icon_sizes = self.config.tab.icon_sizes;

                return cosmic::task::future(async move {
                    match tokio::task::spawn_blocking(move || Location::Trash.scan(icon_sizes))
                        .await
                    {
                        Ok((_parent_item_opt, items)) => {
                            for path in &*recently_trashed {
                                for item in &items {
                                    if let ItemMetadata::Trash { ref entry, .. } = item.metadata
                                        && &entry.original_path == path
                                    {
                                        paths.push(entry.clone());
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            log::warn!("failed to rescan: {err}");
                        }
                    }

                    Message::UndoTrashStart(paths)
                });
            }
            Message::UndoTrashStart(items) => {
                return self.operation(Operation::Restore { items });
            }
            Message::WindowClose => {
                if let Some(window_id) = self.core.main_window_id() {
                    self.core.set_main_window_id(None);
                    return Task::batch([
                        window::close(window_id),
                        Task::future(async move { cosmic::action::app(Message::MaybeExit) }),
                    ]);
                }
            }
            Message::Window(id, action) => {
                return self.core.window_action(id, action);
            }
            Message::WindowCloseRequested(id) => {
                let properties = self.properties.contains_key(&id);
                self.remove_window(&id);
                if properties {
                    return self.update(Message::MaybeExit);
                }
            }
            Message::WindowCloseRequest(id) => {
                // WMDE: a close asked for while the window is still alive. The operations
                // window turns it into the question, the main window closes. The embedded
                // file dialog ("Copy to", "Move to") cancels itself from its own
                // subscription; closing the main window for it took the whole manager down.
                if self.operations_window == Some(id) {
                    self.operations_confirm_cancel = true;
                } else if self.core.main_window_id() == Some(id) {
                    return self.update(Message::WindowClose);
                }
            }
            Message::WindowMaximize(id, maximized) => {
                return window::maximize(id, maximized);
            }
            Message::WindowNew => match env::current_exe() {
                Ok(exe) => {
                    // initialize command to spawn another instance of this application
                    let mut command = process::Command::new(&exe);

                    // make the new window open at the same location as the currently active tab by
                    // passing respective command line arguments
                    let entity = self.tab_model.active();
                    let active_tab_location =
                        self.tab_model.data::<Tab>(entity).map(|tab| &tab.location);
                    match active_tab_location {
                        Some(
                            Location::Desktop(path, ..)
                            | Location::Path(path)
                            | Location::Search(SearchLocation::Path(path), ..),
                        ) => {
                            command.arg(path);
                        }
                        Some(Location::Network(uri, ..)) => {
                            command.arg(uri);
                        }
                        Some(Location::Recents | Location::Search(SearchLocation::Recents, ..)) => {
                            command.arg("--recents");
                        }
                        Some(Location::Trash | Location::Search(SearchLocation::Trash, ..)) => {
                            command.arg("--trash");
                        }
                        None => {}
                    };

                    // spawn the new window
                    match command.spawn() {
                        Ok(_child) => {}
                        Err(err) => {
                            log::error!("failed to execute {}: {}", exe.display(), err);
                        }
                    }
                }
                Err(err) => {
                    log::error!("failed to get current executable path: {err}");
                }
            },
            Message::ZoomDefault(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                let mut config = self.config.tab;
                if let Some(tab) = self.tab_model.data::<Tab>(entity) {
                    zoom_to_default(tab.config.view, &mut config.icon_sizes);
                }
                return self.update(Message::TabConfig(config));
            }
            Message::ZoomIn(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                let mut config = self.config.tab;
                if let Some(tab) = self.tab_model.data::<Tab>(entity) {
                    zoom_in_view(tab.config.view, &mut config.icon_sizes);
                }
                return self.update(Message::TabConfig(config));
            }
            Message::ZoomOut(entity_opt) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                let mut config = self.config.tab;
                if let Some(tab) = self.tab_model.data::<Tab>(entity) {
                    zoom_out_view(tab.config.view, &mut config.icon_sizes);
                }
                return self.update(Message::TabConfig(config));
            }
            Message::DndEnterNav(target) => {
                self.nav_dnd_hover = Some((target.clone(), Instant::now()));
                if let SidebarDrop::Into(location) = target {
                    return Task::perform(tokio::time::sleep(HOVER_DURATION), move |()| {
                        cosmic::Action::App(Message::DndHoverLocTimeout(location.clone()))
                    });
                }
            }
            Message::DndExitNav(target) => {
                if self
                    .nav_dnd_hover
                    .as_ref()
                    .is_some_and(|(hovered, _)| *hovered == target)
                {
                    self.nav_dnd_hover = None;
                }
            }
            Message::DndDropNav(location, data, action) => {
                self.nav_dnd_hover = None;
                if let Some(data) = data {
                    let kind = match action {
                        DndAction::Move => ClipboardKind::Cut { is_dnd: true },
                        _ => ClipboardKind::Copy,
                    };
                    return match (&location, location.path_opt()) {
                        // WMDE: a drag out of an archive has nothing to put in the trash.
                        (Location::Trash, _) if data.archiver.is_some() => Task::none(),
                        (Location::Trash, _) if matches!(action, DndAction::Move) => {
                            self.delete(data.paths)
                        }
                        (_, Some(path)) => self.update(Message::PasteContents(
                            path.clone(),
                            ClipboardPaste {
                                kind,
                                paths: data.paths,
                                archiver: data.archiver,
                            },
                        )),
                        _ => {
                            log::warn!("{action:?} to {location:?} is not supported.");
                            Task::none()
                        }
                    };
                }
            }
            // WMDE: a drop on the edge of a bookmark adds the dropped paths as bookmarks right
            // there, the same way "Add to sidebar" adds them at the end.
            Message::DndAddFavorites(index, data) => {
                self.nav_dnd_hover = None;
                // A drag out of an archive names nothing on disk to bookmark.
                if let Some(data) = data.filter(|data| data.archiver.is_none()) {
                    let mut favorites = self.config.favorites.clone();
                    let mut at = index.min(favorites.len());
                    for path in data.paths {
                        let favorite = Favorite::from_path(path);
                        let favorite_path = favorite.path_opt();
                        if !favorites.iter().any(|f| f.path_opt() == favorite_path) {
                            favorites.insert(at, favorite);
                            at += 1;
                        }
                    }
                    if favorites != self.config.favorites {
                        config_set!(favorites, favorites);
                        return self.update_config();
                    }
                }
            }
            Message::DndHoverLocTimeout(location) => {
                if self.nav_dnd_hover.as_ref().is_some_and(|(target, i)| {
                    *target == SidebarDrop::Into(location.clone()) && i.elapsed() >= HOVER_DURATION
                }) {
                    // WMDE: the hover stays set - the drag is still over the row and the row keeps
                    // its drop highlight. The timer is armed once per enter, so the folder does not
                    // open again.
                    let entity = self.tab_model.active();
                    let title_opt = match self.tab_model.data_mut::<Tab>(entity) {
                        Some(tab) => {
                            tab.change_location(&location, None);
                            Some(tab.title())
                        }
                        None => None,
                    };
                    if let Some(title) = title_opt {
                        self.tab_model.text_set(entity, title);
                        self.tab_model.icon_set(entity, wmde_tab_icon(&location));
                        return Task::batch([
                            self.update_title(),
                            self.update_watcher(),
                            self.update_tab(entity, location, None),
                        ]);
                    }
                }
            }
            Message::DndEnterTab(entity, mimes) => {
                if mimes.iter().all(|m| m.as_str() != "x-wmde-files/tab-dnd") {
                    self.tab_dnd_hover = Some((entity, Instant::now()));
                    return Task::perform(tokio::time::sleep(HOVER_DURATION), move |()| {
                        cosmic::Action::App(Message::DndHoverTabTimeout(entity))
                    });
                }
            }
            Message::DndExitTab => {
                self.nav_dnd_hover = None;
            }
            Message::DndDropTab(entity, data, action) => {
                self.nav_dnd_hover = None;
                if let Some((tab, data)) = self.tab_model.data::<Tab>(entity).zip(data) {
                    let kind = match action {
                        DndAction::Move => ClipboardKind::Cut { is_dnd: true },
                        _ => ClipboardKind::Copy,
                    };
                    let ret = match &tab.location {
                        // WMDE: a drag out of an archive has nothing to put in the trash.
                        Location::Trash if data.archiver.is_some() => Task::none(),
                        Location::Trash if matches!(action, DndAction::Move) => {
                            self.delete(data.paths)
                        }
                        _ => {
                            if let Some(path) = tab.location.path_opt() {
                                self.update(Message::PasteContents(
                                    path.clone(),
                                    ClipboardPaste {
                                        kind,
                                        paths: data.paths,
                                        archiver: data.archiver,
                                    },
                                ))
                            } else {
                                log::warn!("{:?} to {:?} is not supported.", action, tab.location);
                                Task::none()
                            }
                        }
                    };
                    return ret;
                }
            }
            Message::DndHoverTabTimeout(entity) => {
                if self
                    .tab_dnd_hover
                    .as_ref()
                    .is_some_and(|(e, i)| *e == entity && i.elapsed() >= HOVER_DURATION)
                {
                    self.tab_dnd_hover = None;
                    return self.update(Message::TabActivate(entity));
                }
            }
            Message::NavBarClose(entity) => {
                if let Some(data) = self.nav_model.data::<MounterData>(entity)
                    && let Some(mounter) = MOUNTERS.get(&data.0)
                {
                    return mounter
                        .unmount(data.1.clone())
                        .map(|()| cosmic::action::none());
                }
            }
            Message::NavBarContext(entity) => {
                self.nav_bar_context_id = entity;
                if self.nav_model.data::<Location>(entity) == Some(&Location::Recents) {
                    self.wmde_has_recents = has_recents();
                }

                let tab_entity = self.tab_model.active();
                if let Some(tab) = self.tab_model.data_mut::<Tab>(tab_entity) {
                    // Close location editing if enabled
                    tab.edit_location = None;
                }
            }
            Message::NavMenuAction(action) => match action {
                NavMenuAction::ClearRecents => match recently_used_xbel::clear_recently_used() {
                    Ok(()) => {}
                    Err(err) => {
                        log::warn!("failed to clear recents history: {}", err);
                    }
                },
                NavMenuAction::EmptyTrash => {
                    return self
                        .push_dialog(DialogPage::EmptyTrash, Some(EMPTY_TRASH_BUTTON_ID.clone()));
                }
                NavMenuAction::Open(entity) => {
                    if let Some(path) = self
                        .nav_model
                        .data::<Location>(entity)
                        .and_then(Location::path_opt)
                        .cloned()
                    {
                        return self.open_file(&[path]);
                    }
                }
                NavMenuAction::OpenWith(entity) => {
                    if let Some(path) = self
                        .nav_model
                        .data::<Location>(entity)
                        .and_then(Location::path_opt)
                        .cloned()
                    {
                        match item_from_path(&path, IconSizes::default()) {
                            Ok(item) => {
                                return self.push_dialog(
                                    DialogPage::OpenWith {
                                        path,
                                        mime: item.mime,
                                        selected: 0,
                                        store_opt: "x-scheme-handler/mime"
                                            .parse::<mime_guess::Mime>()
                                            .ok()
                                            .and_then(|mime| {
                                                self.mime_app_cache.get(&mime).first().cloned()
                                            }),
                                        search_app_name: String::new(),
                                    },
                                    None,
                                );
                            }
                            Err(err) => {
                                log::warn!(
                                    "failed to get item for path {}: {}",
                                    path.display(),
                                    err
                                );
                            }
                        }
                    }
                }
                NavMenuAction::RunContextAction(entity, action) => {
                    if let Some(path) = self
                        .nav_model
                        .data::<Location>(entity)
                        .and_then(Location::path_opt)
                        .cloned()
                    {
                        let paths = vec![path];
                        if let Some(preset) = self.config.context_actions.get(action) {
                            if preset.confirm {
                                return self.push_dialog(
                                    DialogPage::RunContextAction {
                                        action,
                                        paths: paths.into_boxed_slice(),
                                    },
                                    Some(CONFIRM_CONTEXT_ACTION_BUTTON_ID.clone()),
                                );
                            }
                            context_action::run(&self.config.context_actions, action, &paths);
                        } else {
                            log::warn!("invalid context action index `{action}`");
                        }
                    }
                }
                NavMenuAction::OpenInNewTab(entity) => {
                    let open_task = match self.nav_model.data::<Location>(entity) {
                        Some(Location::Network(uri, display_name, path)) => self.open_tab(
                            Location::Network(uri.clone(), display_name.clone(), path.clone()),
                            false,
                            None,
                        ),
                        Some(Location::Path(path)) => {
                            self.open_tab(Location::Path(path.clone()), false, None)
                        }
                        Some(Location::Recents) => self.open_tab(Location::Recents, false, None),
                        Some(Location::Trash) => self.open_tab(Location::Trash, false, None),
                        _ => Task::none(),
                    };

                    return open_task;
                }

                // Open the selected path in a new wmde-files window.
                NavMenuAction::OpenInNewWindow(entity) => 'open_in_new_window: {
                    if let Some(location) = self.nav_model.data::<Location>(entity) {
                        match env::current_exe() {
                            Ok(exe) => {
                                let mut command = process::Command::new(&exe);
                                match location {
                                    Location::Path(path) => {
                                        command.arg(path);
                                    }
                                    Location::Trash => {
                                        command.arg("--trash");
                                    }
                                    Location::Network(uri, _, Some(_)) => {
                                        command.arg(uri);
                                    }
                                    Location::Network(..) => {
                                        command.arg("--network");
                                    }
                                    Location::Recents => {
                                        command.arg("--recents");
                                    }
                                    _ => {
                                        log::error!(
                                            "unsupported location for open in new window: {location:?}"
                                        );
                                        break 'open_in_new_window;
                                    }
                                }
                                match command.spawn() {
                                    Ok(_child) => {}
                                    Err(err) => {
                                        log::error!("failed to execute {}: {}", exe.display(), err);
                                    }
                                }
                            }
                            Err(err) => {
                                log::error!("failed to get current executable path: {err}");
                            }
                        }
                    }
                }

                NavMenuAction::Preview(entity) => {
                    if let Some(path) = self
                        .nav_model
                        .data::<Location>(entity)
                        .and_then(Location::path_opt)
                    {
                        match item_from_path(path, IconSizes::default()) {
                            Ok(item) => {
                                self.context_page = ContextPage::Preview(
                                    None,
                                    PreviewKind::Custom(PreviewItem(Box::new(item))),
                                );
                                self.set_show_context(true);
                                // The key and the menu item toggle this, so it has to say
                                // that the details are open.
                                return cosmic::task::message(cosmic::action::app(
                                    Message::SetShowDetails(true),
                                ));
                            }
                            Err(err) => {
                                log::warn!(
                                    "failed to get item from path {}: {}",
                                    path.display(),
                                    err
                                );
                            }
                        }
                    }
                }

                NavMenuAction::RemoveFromSidebar(entity) => {
                    if let Some(FavoriteIndex(favorite_i)) =
                        self.nav_model.data::<FavoriteIndex>(entity)
                    {
                        let mut favorites = self.config.favorites.clone();
                        favorites.remove(*favorite_i);
                        config_set!(favorites, favorites);
                        return self.update_config();
                    }
                }

                NavMenuAction::ChangeSidebarLabel(entity) => {
                    if let Some(favorite) = self.nav_model.data::<FavoriteIndex>(entity).and_then(
                        |FavoriteIndex(favorite_i)| self.config.favorites.get(*favorite_i),
                    ) {
                        let label = favorite.display_name().unwrap_or_else(|| fl!("filesystem"));
                        return Task::batch([
                            self.dialog_pages
                                .push_back(DialogPage::ChangeSidebarLabel { entity, label }),
                            widget::text_input::focus(self.dialog_text_input.clone()),
                            widget::text_input::select_all(self.dialog_text_input.clone()),
                        ]);
                    }
                }
            },
            Message::Recents => {
                if self.config.show_recents {
                    return self.open_tab(Location::Recents, false, None);
                }
            }
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            Message::OutputEvent(output_event, output) => {
                // WMDE: only the desktop-applet (Mode::Desktop) manages per-output
                // layer surfaces + their Desktop tab. In a workspace build the
                // `desktop-applet` feature unifies into the regular file-manager
                // binary too, so without this guard the normal window (Mode::App)
                // also spawns a spurious "Desktop" tab from output events.
                if !matches!(self.mode, Mode::Desktop) {
                    return Task::none();
                }
                match output_event {
                    OutputEvent::Created(output_info_opt) => {
                        let output_id = output.id();
                        log::info!("output {output_id}: created");

                        let surface_id = WindowId::unique();
                        if let Some(old_surface_id) =
                            self.surface_ids.insert(output.clone(), surface_id)
                        {
                            //TODO: remove old surface?
                            log::warn!(
                                "output {output_id}: already had surface ID {old_surface_id:?}"
                            );
                        }

                        let display = match output_info_opt {
                            Some(output_info) => match output_info.name {
                                Some(output_name) => {
                                    self.surface_names.insert(surface_id, output_name.clone());
                                    output_name
                                }
                                None => {
                                    log::warn!("output {output_id}: no output name");
                                    String::new()
                                }
                            },
                            None => {
                                log::warn!("output {output_id}: no output info");
                                String::new()
                            }
                        };

                        let (entity, command) = self.open_tab_entity(
                            Location::Desktop(crate::desktop_dir(), display, self.config.desktop),
                            false,
                            None,
                            widget::Id::unique(),
                            Some(surface_id),
                        );
                        self.windows
                            .insert(surface_id, Window::new(WindowKind::Desktop(entity)));
                        return Task::batch([
                            command,
                            cosmic::task::message(cosmic::Action::Surface(
                                cosmic::surface::action::app_layer_shell(
                                    |_| Default::default(),
                                    move |_: &mut App| SctkLayerSurfaceSettings {
                                        id: surface_id,
                                        layer: Layer::Bottom,
                                        keyboard_interactivity: KeyboardInteractivity::OnDemand,
                                        input_zone: None,
                                        anchor: Anchor::TOP
                                            | Anchor::BOTTOM
                                            | Anchor::LEFT
                                            | Anchor::RIGHT,
                                        output: IcedOutput::Output(output.clone()),
                                        namespace: "wmde-files-applet".into(),
                                        size: Some((None, None)),
                                        margin: IcedMargin {
                                            top: 0,
                                            bottom: 0,
                                            left: 0,
                                            right: 0,
                                        },
                                        exclusive_zone: 0,
                                        size_limits: Limits::NONE.min_width(1.0).min_height(1.0),
                                    },
                                    None,
                                ),
                            )),
                            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
                            overlap_notify(surface_id, true),
                        ]);
                    }
                    OutputEvent::Removed => {
                        log::info!("output {}: removed", output.id());
                        match self.surface_ids.remove(&output) {
                            Some(surface_id) => {
                                self.remove_window(&surface_id);
                                self.surface_names.remove(&surface_id);
                                return destroy_layer_surface(surface_id);
                            }
                            None => {
                                log::warn!("output {}: no surface found", output.id());
                            }
                        }
                    }
                    OutputEvent::InfoUpdate(_output_info) => {
                        log::info!("output {}: info update", output.id());
                    }
                }
            }
            Message::Cosmic(cosmic) => {
                // Forward cosmic messages
                return Task::perform(async move { cosmic }, cosmic::action::cosmic);
            }
            Message::None => {}
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            Message::Overlap(w_id, overlap_notify_event) => match overlap_notify_event {
                OverlapNotifyEvent::OverlapLayerAdd {
                    identifier,
                    namespace,
                    logical_rect,
                    exclusive,
                    ..
                } => {
                    if exclusive > 0 || namespace == "Dock" || namespace == "Panel" {
                        self.overlap.insert(identifier, (w_id, logical_rect));
                        self.handle_overlap();
                    }
                }
                OverlapNotifyEvent::OverlapLayerRemove { identifier } => {
                    self.overlap.remove(&identifier);
                    self.handle_overlap();
                }
                _ => {}
            },
            Message::Size(window_id, size) => {
                if self.core.main_window_id() == Some(window_id) {
                    self.size = Some(size);
                } else {
                    #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
                    self.layer_sizes.insert(window_id, size);
                }
            }
            Message::Eject => {
                #[cfg(feature = "gvfs")]
                {
                    let mut paths = self.selected_paths(None);
                    if let Some(p) = paths.next() {
                        {
                            for (k, mounter_items) in &self.mounter_items {
                                if let Some(mounter) = MOUNTERS.get(k)
                                    && let Some(item) = mounter_items
                                        .iter()
                                        .find(|&item| item.path().is_some_and(|path| path == p))
                                {
                                    return mounter
                                        .unmount(item.clone())
                                        .map(|()| cosmic::action::none());
                                }
                            }
                        }
                    }
                }
            }
            Message::WmdeMount(key, item) => {
                if let Some(mounter) = MOUNTERS.get(&key) {
                    return mounter.mount(item).map(|()| cosmic::action::none());
                }
            }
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
            #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
            Message::Focused(id) => {
                if let Some(w) = self.windows.get(&id) {
                    match &w.kind {
                        WindowKind::Desktop(entity) => self.tab_model.activate(*entity),
                        _ => {}
                    };
                }
                // Check clipboard when window gains focus
                // HACK: Wait a moment for the data to be available.
                return cosmic::task::future(async {
                    _ = tokio::time::sleep(Duration::from_millis(300)).await;
                    cosmic::action::app(Message::CheckClipboard)
                });
            }
            Message::Surface(action) => {
                return cosmic::task::message(cosmic::Action::Surface(action));
            }
            Message::SaveSortNames => {
                self.must_save_sort_names = false;
                if let Some(state_handler) = self.state_handler.as_ref()
                    && let Err(err) = state_handler
                        .set::<&FxOrderMap<String, (HeadingOptions, bool)>>(
                            "sort_names",
                            &self.state.sort_names,
                        )
                {
                    log::warn!("Failed to save sort names: {err:?}");
                }
            }
            Message::NetworkDriveOpenEntityAfterMount { entity } => {
                return self.on_nav_select(entity);
            }
            Message::NetworkDriveOpenTabAfterMount { location } => {
                return self.open_tab(location, false, None);
            }
            Message::ReorderTab(ReorderEvent {
                dragged,
                target,
                position,
            }) => {
                _ = self.tab_model.reorder(dragged, target, position);
            }
        }

        Task::none()
    }

    fn context_drawer(&self) -> Option<context_drawer::ContextDrawer<'_, Message>> {
        if !self.core.window.show_context {
            return None;
        }

        Some(match &self.context_page {
            ContextPage::EditHistory => context_drawer::context_drawer(
                self.edit_history(),
                Message::ToggleContextPage(ContextPage::EditHistory),
            )
            .title(fl!("edit-history")),
            ContextPage::Settings => context_drawer::context_drawer(
                self.settings(),
                Message::ToggleContextPage(ContextPage::Settings),
            )
            .title(fl!("settings")),
            ContextPage::NetworkDrive => {
                let mut text_input =
                    widget::text_input(fl!("enter-server-address"), &self.network_drive_input);
                let button = if self.network_drive_connecting.is_some() {
                    widget::button::standard(fl!("connecting"))
                } else {
                    text_input = text_input
                        .on_input(Message::NetworkDriveInput)
                        .on_submit(|_| Message::NetworkDriveSubmit);
                    widget::button::standard(fl!("connect")).on_press(Message::NetworkDriveSubmit)
                };
                context_drawer::context_drawer(
                    self.network_drive(),
                    Message::ToggleContextPage(ContextPage::NetworkDrive),
                )
                .title(fl!("add-network-drive"))
                .header(text_input)
                .footer(widget::row::with_children([
                    widget::space::horizontal().into(),
                    button.into(),
                ]))
            }
            ContextPage::Preview(entity_opt, kind) => {
                let entity = entity_opt.unwrap_or_else(|| self.tab_model.active());
                let actions = self
                    .tab_model
                    .data::<Tab>(entity)
                    .and_then(|tab| {
                        let mut selected =
                            tab.items_opt()?.iter().filter(|item| item.state.selected);

                        match (selected.next(), selected.next()) {
                            // Exactly one item
                            (Some(item), None) => Some(
                                item.preview_actions()
                                    .map(move |x| Message::TabMessage(Some(entity), x)),
                            ),
                            // Zero or more than one item
                            _ => None,
                        }
                    })
                    .unwrap_or_else(|| widget::space::horizontal().into());
                context_drawer::context_drawer(
                    self.preview(entity_opt, kind, true)
                        .map(move |x| Message::TabMessage(Some(entity), x)),
                    Message::ToggleContextPage(ContextPage::Preview(Some(entity), kind.clone())),
                )
                .actions(actions)
            }
        })
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        let dialog_page = self.dialog_pages.front()?;

        let cosmic_theme::Spacing {
            space_xxs, space_s, ..
        } = theme::spacing();

        let dialog = match dialog_page {
            DialogPage::EmptyTrash => widget::dialog()
                .title(fl!("empty-trash-title"))
                .body(fl!("empty-trash-warning"))
                .primary_action(
                    widget::button::suggested(fl!("empty-trash"))
                        .on_press(Message::DialogComplete)
                        .id(EMPTY_TRASH_BUTTON_ID.clone()),
                )
                .secondary_action(
                    widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                ),
            DialogPage::FailedOperation(id) => {
                //TODO: try next dialog page (making sure index is used by Dialog messages)?
                let (operation, controller, err) = self.failed_operations.get(id)?;

                // WMDE: localized title; the body says what was being done and why it failed,
                // as the operations window does, not a debug dump of the operation.
                //TODO: retry action
                return Some(
                    widget::alert(fl!("failed-operation"), Message::DialogCancel)
                        .body(wmde_failed_operation_text(operation, controller, err))
                        .icon(icon::from_name("dialog-error").size(64))
                        .into(),
                );
            }
            DialogPage::FailedOperations(ids) => {
                let errors: Vec<String> = ids
                    .iter()
                    .filter_map(|id| match self.failed_operations.get(id) {
                        Some((operation, controller, err)) => {
                            Some(wmde_failed_operation_text(operation, controller, err))
                        }
                        _ => None,
                    })
                    .collect();

                // WMDE: localized title.
                //TODO: retry action
                return Some(
                    widget::alert(fl!("failed-operations"), Message::DialogCancel)
                        .body(errors.join("\n\n"))
                        .icon(icon::from_name("dialog-error").size(64))
                        .into(),
                );
            }
            DialogPage::MountError {
                mounter_key: _,
                item: _,
                error,
            } => widget::dialog()
                .title(fl!("mount-error"))
                .body(error)
                .icon(icon::from_name("dialog-error").size(64))
                .primary_action(
                    widget::button::standard(fl!("try-again"))
                        .on_press(Message::DialogComplete)
                        .id(MOUNT_ERROR_TRY_AGAIN_BUTTON_ID.clone()),
                )
                .secondary_action(
                    widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                ),
            DialogPage::NetworkAuth {
                mounter_key,
                uri,
                auth,
                auth_tx,
            } => {
                //TODO: use URI!
                let mut controls = widget::column::with_capacity(4);
                let mut id_assigned = false;

                if let Some(username) = &auth.username_opt {
                    //TODO: what should submit do?
                    let mut input = widget::text_input(fl!("username"), username)
                        .on_input(move |value| {
                            Message::DialogUpdate(DialogPage::NetworkAuth {
                                mounter_key: *mounter_key,
                                uri: uri.clone(),
                                auth: MounterAuth {
                                    username_opt: Some(value),
                                    ..auth.clone()
                                },
                                auth_tx: auth_tx.clone(),
                            })
                        })
                        .on_submit(|_| Message::DialogComplete);
                    if !id_assigned {
                        input = input.id(self.dialog_text_input.clone());
                        id_assigned = true;
                    }
                    controls = controls.push(input);
                }

                if let Some(domain) = &auth.domain_opt {
                    //TODO: what should submit do?
                    let mut input = widget::text_input(fl!("domain"), domain)
                        .on_input(move |value| {
                            Message::DialogUpdate(DialogPage::NetworkAuth {
                                mounter_key: *mounter_key,
                                uri: uri.clone(),
                                auth: MounterAuth {
                                    domain_opt: Some(value),
                                    ..auth.clone()
                                },
                                auth_tx: auth_tx.clone(),
                            })
                        })
                        .on_submit(|_| Message::DialogComplete);
                    if !id_assigned {
                        input = input.id(self.dialog_text_input.clone());
                        id_assigned = true;
                    }
                    controls = controls.push(input);
                }

                if let Some(password) = &auth.password_opt {
                    //TODO: what should submit do?
                    //TODO: button for showing password
                    let mut input = widget::secure_input(fl!("password"), password, None, true)
                        .on_input(move |value| {
                            Message::DialogUpdate(DialogPage::NetworkAuth {
                                mounter_key: *mounter_key,
                                uri: uri.clone(),
                                auth: MounterAuth {
                                    password_opt: Some(value),
                                    ..auth.clone()
                                },
                                auth_tx: auth_tx.clone(),
                            })
                        })
                        .on_submit(|_| Message::DialogComplete);
                    if !id_assigned {
                        input = input.id(self.dialog_text_input.clone());
                    }
                    controls = controls.push(input);
                }

                if let Some(remember) = &auth.remember_opt {
                    //TODO: what should submit do?
                    //TODO: button for showing password
                    controls = controls.push(
                        widget::checkbox(*remember)
                            .label(fl!("remember-password"))
                            .on_toggle(move |value| {
                                Message::DialogUpdate(DialogPage::NetworkAuth {
                                    mounter_key: *mounter_key,
                                    uri: uri.clone(),
                                    auth: MounterAuth {
                                        remember_opt: Some(value),
                                        ..auth.clone()
                                    },
                                    auth_tx: auth_tx.clone(),
                                })
                            }),
                    );
                }

                let mut parts = auth.message.splitn(2, '\n');
                let title = parts.next().unwrap_or_default();
                let body = parts.next().unwrap_or_default();

                let mut widget = widget::dialog()
                    .title(title)
                    .body(body)
                    .control(controls.spacing(space_s))
                    .primary_action(
                        widget::button::suggested(fl!("connect")).on_press(Message::DialogComplete),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    );

                if let Some(_anonymous) = &auth.anonymous_opt {
                    widget = widget.tertiary_action(
                        widget::button::text(fl!("connect-anonymously")).on_press(
                            Message::DialogUpdateComplete(DialogPage::NetworkAuth {
                                mounter_key: *mounter_key,
                                uri: uri.clone(),
                                auth: MounterAuth {
                                    anonymous_opt: Some(true),
                                    ..auth.clone()
                                },
                                auth_tx: auth_tx.clone(),
                            }),
                        ),
                    );
                }

                widget
            }
            DialogPage::NetworkError {
                mounter_key: _,
                uri: _,
                error,
            } => widget::dialog()
                .title(fl!("network-drive-error"))
                .body(error)
                .icon(icon::from_name("dialog-error").size(64))
                .primary_action(
                    widget::button::standard(fl!("try-again")).on_press(Message::DialogComplete),
                )
                .secondary_action(
                    widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                ),
            DialogPage::NewItem { parent, name, dir } => {
                let mut dialog = widget::dialog().title(if *dir {
                    fl!("create-new-folder")
                } else {
                    fl!("create-new-file")
                });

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
                            widget::text::body(if *dir {
                                fl!("folder-name")
                            } else {
                                fl!("file-name")
                            })
                            .into(),
                            widget::text_input("", name.as_str())
                                .id(self.dialog_text_input.clone())
                                .on_input(move |name| {
                                    Message::DialogUpdate(DialogPage::NewItem {
                                        parent: parent.clone(),
                                        name,
                                        dir: *dir,
                                    })
                                })
                                .on_submit_maybe(complete_maybe.map(|maybe| move |_| maybe.clone()))
                                .into(),
                        ])
                        .spacing(space_xxs),
                    )
            }
            DialogPage::RunContextAction { action, paths } => {
                let name = self
                    .config
                    .context_actions
                    .get(*action)
                    .map_or_else(|| fl!("context-action"), |preset| preset.name.clone());

                widget::dialog()
                    .title(fl!("context-action-confirm-title", name = name))
                    .body(fl!("context-action-confirm-warning", items = paths.len()))
                    .icon(icon::from_name("dialog-error").size(64))
                    .primary_action(
                        widget::button::suggested(fl!("run"))
                            .on_press(Message::DialogComplete)
                            .id(CONFIRM_CONTEXT_ACTION_BUTTON_ID.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
            }
            DialogPage::OpenWith {
                path,
                mime,
                selected,
                store_opt,
                search_app_name,
                ..
            } => {
                let name = match path.file_name() {
                    Some(file_name) => file_name.to_str(),
                    None => path.as_os_str().to_str(),
                };

                let mut column = widget::list_column();
                let mut available_apps = self.mime_app_cache.get_apps_for_mime(mime, true);
                available_apps.retain(|(app, _)| {
                    app.name
                        .to_lowercase()
                        .trim()
                        .contains(search_app_name.to_lowercase().as_str().trim())
                });
                let item_height = 32.0;
                let mut displayed_default = false;
                let mut last_kind = MimeAppMatch::Exact;
                for (i, &(app, kind)) in available_apps.iter().enumerate() {
                    if kind != last_kind {
                        match kind {
                            MimeAppMatch::Related => {
                                column = column.add(widget::text::heading(fl!("related-apps")));
                            }
                            MimeAppMatch::Other => {
                                column = column.add(widget::text::heading(fl!("other-apps")));
                            }
                            _ => {}
                        }
                        last_kind = kind;
                    }
                    column = column.add(
                        widget::mouse_area(
                            widget::button::custom(
                                widget::row::with_children([
                                    icon(app.icon()).size(32).into(),
                                    if app.is_default(mime) && !displayed_default {
                                        displayed_default = true;
                                        widget::text::body(fl!(
                                            "default-app",
                                            name = Some(app.name.as_str())
                                        ))
                                        .into()
                                    } else {
                                        widget::text::body(app.name.clone()).into()
                                    },
                                    widget::space::horizontal().into(),
                                    if *selected == i {
                                        icon::from_name("checkbox-checked-symbolic").size(16).into()
                                    } else {
                                        widget::space::horizontal()
                                            .width(Length::Fixed(16.0))
                                            .into()
                                    },
                                ])
                                .spacing(space_s)
                                .height(Length::Fixed(item_height))
                                .align_y(Alignment::Center),
                            )
                            .width(Length::Fill)
                            .class(theme::Button::MenuItem)
                            .force_enabled(true),
                        )
                        .on_press(Message::OpenWithSelection(i))
                        .on_double_press(Message::DialogComplete),
                    );
                }

                let mut dialog = widget::dialog()
                    .title(fl!("open-with-title", name = name))
                    .primary_action(
                        widget::button::suggested(fl!("open"))
                            .on_press(Message::DialogComplete)
                            .id(CONFIRM_OPEN_WITH_BUTTON_ID.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .control(
                        widget::text_input::search_input(
                            fl!("search-application"),
                            search_app_name,
                        )
                        .id(self.dialog_text_input.clone())
                        .on_clear(Message::OpenWithSearchClear)
                        .on_input(move |search_app_name| {
                            Message::DialogUpdate(DialogPage::OpenWith {
                                path: path.clone(),
                                mime: mime.clone(),
                                selected: *selected,
                                store_opt: store_opt.clone(),
                                search_app_name,
                            })
                        })
                        .on_submit(|_| Message::DialogComplete),
                    )
                    .control(widget::scrollable(column).height({
                        let max_size = self
                            .size
                            .map_or(480.0, |size| (size.height - 256.0).min(480.0));
                        // (32 (item_height) + 5.0 (custom button padding)) + (space_xxs (list item spacing) * 2)
                        let scrollable_height = available_apps.len() as f32
                            * f32::from(space_xxs).mul_add(2.0, item_height + 5.0);

                        if scrollable_height > max_size {
                            Length::Fixed(max_size)
                        } else {
                            Length::Shrink
                        }
                    }));

                if let Some(app) = store_opt {
                    dialog = dialog.tertiary_action(
                        widget::button::text(fl!("browse-store", store = app.name.as_str()))
                            .on_press(Message::OpenWithBrowse),
                    );
                }

                dialog
            }
            DialogPage::PermanentlyDelete { paths } => {
                let target = if paths.len() == 1 {
                    format!(
                        "\"{}\"",
                        paths[0].file_name().map_or_else(
                            || paths[0].to_string_lossy(),
                            std::ffi::OsStr::to_string_lossy
                        )
                    )
                } else {
                    fl!("selected-items", items = paths.len())
                };

                widget::dialog()
                    .title(fl!("permanently-delete-question"))
                    .primary_action(
                        widget::button::destructive(fl!("delete"))
                            .on_press(Message::DialogComplete)
                            .id(PERMANENT_DELETE_BUTTON_ID.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .control(widget::text(fl!(
                        "permanently-delete-warning",
                        target = target
                    )))
            }
            DialogPage::DeleteTrash { items } => {
                let target = if items.len() == 1 {
                    format!("\"{}\"", items[0].name.to_string_lossy())
                } else {
                    fl!("selected-items", items = items.len())
                };

                widget::dialog()
                    .title(fl!("permanently-delete-question"))
                    .primary_action(
                        widget::button::destructive(fl!("delete"))
                            .on_press(Message::DialogComplete)
                            .id(DELETE_TRASH_BUTTON_ID.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .control(widget::text(fl!(
                        "permanently-delete-warning",
                        target = target
                    )))
            }
            DialogPage::ChangeSidebarLabel { entity, label } => {
                let entity = *entity;
                let complete_maybe = if label.trim().is_empty() {
                    None
                } else {
                    Some(Message::DialogComplete)
                };

                widget::dialog()
                    .title(fl!("change-sidebar-label"))
                    .primary_action(
                        widget::button::suggested(fl!("save"))
                            .on_press_maybe(complete_maybe.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .control(
                        widget::column::with_children([
                            widget::text::body(fl!("sidebar-label")).into(),
                            widget::text_input("", label.as_str())
                                .id(self.dialog_text_input.clone())
                                .on_input(move |label| {
                                    Message::DialogUpdate(DialogPage::ChangeSidebarLabel {
                                        entity,
                                        label,
                                    })
                                })
                                .on_submit_maybe(complete_maybe.map(|maybe| move |_| maybe.clone()))
                                .into(),
                        ])
                        .spacing(space_xxs),
                    )
            }
            DialogPage::RenameItem {
                from,
                parent,
                name,
                dir,
            } => {
                //TODO: combine logic with NewItem
                let mut dialog = widget::dialog().title(if *dir {
                    fl!("rename-folder")
                } else {
                    fl!("rename-file")
                });

                // WMDE: the check is shared with the properties window.
                let complete_maybe = if name.is_empty() {
                    None
                } else if let Some(problem) = rename_problem(from, name) {
                    dialog = dialog.tertiary_action(widget::text::body(problem));
                    None
                } else {
                    if name.starts_with('.') {
                        dialog = dialog.tertiary_action(widget::text::body(fl!("name-hidden")));
                    }
                    Some(Message::DialogComplete)
                };

                dialog
                    .primary_action(
                        widget::button::suggested(fl!("rename-confirm"))
                            .on_press_maybe(complete_maybe.clone()),
                    )
                    .secondary_action(
                        widget::button::standard(fl!("cancel")).on_press(Message::DialogCancel),
                    )
                    .control(
                        widget::column::with_children([
                            widget::text::body(if *dir {
                                fl!("folder-name")
                            } else {
                                fl!("file-name")
                            })
                            .into(),
                            widget::text_input("", name.as_str())
                                .id(self.dialog_text_input.clone())
                                .double_click_select_delimiter('.')
                                .on_input(move |name| {
                                    Message::DialogUpdate(DialogPage::RenameItem {
                                        from: from.clone(),
                                        parent: parent.clone(),
                                        name,
                                        dir: *dir,
                                    })
                                })
                                .on_submit_maybe(complete_maybe.map(|maybe| move |_| maybe.clone()))
                                .into(),
                        ])
                        .spacing(space_xxs),
                    )
            }
            DialogPage::Replace {
                from,
                to,
                multiple,
                apply_to_all,
                conflict_count,
                tx,
            } => {
                let military_time = self.config.tab.military_time;
                let dialog = widget::dialog()
                    .title(fl!("replace-title", filename = to.name.as_str()))
                    .body(fl!("replace-warning-operation"))
                    .control(
                        to.replace_view(fl!("original-file"), military_time)
                            .map(|x| Message::TabMessage(None, x)),
                    )
                    .control(
                        from.replace_view(fl!("replace-with"), military_time)
                            .map(|x| Message::TabMessage(None, x)),
                    )
                    .primary_action(
                        widget::button::suggested(fl!("replace"))
                            .on_press(Message::ReplaceResult(ReplaceResult::Replace(
                                *apply_to_all,
                            )))
                            .id(REPLACE_BUTTON_ID.clone()),
                    );
                if *multiple {
                    dialog
                        .control(
                            widget::checkbox(*apply_to_all)
                                .label(format!("{} ({})", fl!("apply-to-all"), *conflict_count))
                                .on_toggle(|apply_to_all| {
                                    Message::DialogUpdate(DialogPage::Replace {
                                        from: from.clone(),
                                        to: to.clone(),
                                        multiple: *multiple,
                                        apply_to_all,
                                        conflict_count: *conflict_count,
                                        tx: tx.clone(),
                                    })
                                }),
                        )
                        .secondary_action(
                            widget::button::standard(fl!("skip")).on_press(Message::ReplaceResult(
                                ReplaceResult::Skip(*apply_to_all),
                            )),
                        )
                        .tertiary_action(
                            widget::button::text(fl!("cancel"))
                                .on_press(Message::ReplaceResult(ReplaceResult::Cancel)),
                        )
                } else {
                    dialog
                        .secondary_action(
                            widget::button::standard(fl!("cancel"))
                                .on_press(Message::ReplaceResult(ReplaceResult::Cancel)),
                        )
                        .tertiary_action(
                            widget::button::text(fl!("keep-both"))
                                .on_press(Message::ReplaceResult(ReplaceResult::KeepBoth)),
                        )
                }
            }
            DialogPage::SetExecutableAndLaunch { path } => {
                let name = match path.file_name() {
                    Some(file_name) => file_name.to_str(),
                    None => path.as_os_str().to_str(),
                };
                widget::dialog()
                    .title(fl!("set-executable-and-launch"))
                    .primary_action(
                        widget::button::text(fl!("set-and-launch"))
                            .class(theme::Button::Suggested)
                            .on_press(Message::DialogComplete)
                            .id(SET_EXECUTABLE_AND_LAUNCH_CONFIRM_BUTTON_ID.clone()),
                    )
                    .secondary_action(
                        widget::button::text(fl!("cancel"))
                            .class(theme::Button::Standard)
                            .on_press(Message::DialogCancel),
                    )
                    .control(widget::text::text(fl!(
                        "set-executable-and-launch-description",
                        name = name
                    )))
            }
            DialogPage::FavoritePathError { path, .. } => widget::dialog()
                .title(fl!("favorite-path-error"))
                .body(fl!(
                    "favorite-path-error-description",
                    path = path.as_os_str().to_str()
                ))
                .icon(icon::from_name("dialog-error").size(64))
                .primary_action(
                    widget::button::destructive(fl!("remove"))
                        .on_press(Message::DialogComplete)
                        .id(FAVORITE_PATH_ERROR_REMOVE_BUTTON_ID.clone()),
                )
                .secondary_action(
                    widget::button::standard(fl!("keep")).on_press(Message::DialogCancel),
                ),
        };
        Some(dialog.into())
    }

    fn header_start(&self) -> Vec<Element<'_, Self::Message>> {
        // WMDE: browser-style tabs at the left of the CSD title bar (Win11-like)
        let cosmic_theme::Spacing { space_xxs, .. } = theme::spacing();
        vec![
            widget::tab_bar::horizontal(&self.tab_model)
                .button_height(32)
                .button_spacing(space_xxs)
                .style(wmde_tab_style(self.core().main_window_focused()))
                .enable_tab_drag(String::from("x-wmde-files/tab-dnd"))
                .on_reorder(Message::ReorderTab)
                .tab_drag_threshold(25.)
                .on_activate(Message::TabActivate)
                .on_close(|entity| Message::TabClose(Some(entity)))
                .on_dnd_enter(Message::DndEnterTab)
                .on_dnd_leave(|_| Message::DndExitTab)
                .on_dnd_drop(|entity, data, action| Message::DndDropTab(entity, data, action))
                .drag_id(self.tab_drag_id)
                .width(Length::Shrink)
                .into(),
        ]
    }

    /// Creates a view after each update.
    fn view(&self) -> Element<'_, Self::Message> {
        let cosmic_theme::Spacing {
            space_xxxs,
            space_xxs,
            ..
        } = theme::spacing();

        let mut tab_column = widget::column::with_capacity(4);

        // WMDE: search lives in the navigation row now (persistent field), so the old
        // condensed-mode search input here would double up on the same widget Id.

        // WMDE: tabs moved to title bar (header_center)

        let entity = self.tab_model.active();
        if let Some(tab) = self.tab_model.data::<Tab>(entity) {
            let tab_view = tab
                .view(
                    &self.key_binds,
                    &self.modifiers,
                    self.clipboard_has_content(),
                    &self.config.context_actions,
                )
                .map(move |message| Message::TabMessage(Some(entity), message));
            tab_column = tab_column.push(tab_view);
        } else {
            //TODO
        }

        // The toaster is added on top of an empty element to ensure that it does not override context menus
        tab_column = tab_column.push(widget::toaster(&self.toasts, widget::space::horizontal()));

        let content: Element<_> = tab_column.into();

        // WMDE: full-width menu above [custom sidebar | content]
        let menu = menu::menu_bar(
            &self.core,
            self.tab_model.active_data::<Tab>(),
            &self.config,
            &self.modifiers,
            &self.key_binds,
            self.clipboard_has_content(),
        );
        let active = self.tab_model.active();
        let location_bar: Element<_> = match self.tab_model.data::<Tab>(active) {
            Some(tab) => tab
                .location_view()
                .map(move |m| Message::TabMessage(Some(active), m)),
            None => widget::space::horizontal().into(),
        };
        // WMDE: Win11-style localized placeholder "Search <current folder>". Derive the name
        // from the location's folder path so an active Search tab does not nest "Search Search ...".
        let search_placeholder = self
            .tab_model
            .active_data::<Tab>()
            .map(|t| {
                let name = t
                    .location
                    .path_opt()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| t.title());
                fl!("search-placeholder", name = name)
            })
            .unwrap_or_else(|| fl!("search"));
        widget::container(
            widget::column::with_children(vec![
                widget::container(menu)
                    .class(wmde_menubar_container())
                    .width(Length::Fill)
                    .into(),
                // WMDE: address field on the left, persistent search box on the right (Win11-style)
                widget::row::with_children(vec![
                    widget::container(location_bar)
                        .class(theme::Container::Transparent)
                        .width(Length::Fill)
                        .into(),
                    widget::text_input(search_placeholder, self.search_get().unwrap_or_default())
                        .leading_icon(
                            widget::icon::from_name("system-search-symbolic")
                                .size(16)
                                .icon()
                                .into(),
                        )
                        .width(Length::Fixed(220.0))
                        .id(self.search_id.clone())
                        .on_clear(Message::SearchClear)
                        .on_input(Message::SearchInput)
                        .padding([0, space_xxs])
                        .style(tab::wmde_input_style())
                        .into(),
                ])
                .align_y(Alignment::Center)
                .spacing(space_xxs)
                .padding([0, space_xxxs, 0, 0])
                .into(),
                widget::row::with_children(vec![
                    self.wmde_sidebar(),
                    // WMDE: thin vertical separator between the sidebar and content (Win11)
                    sidebar::rule(),
                    content,
                ])
                .into(),
                // WMDE: status bar at the bottom of the body (edge-to-edge, opaque)
                self.wmde_status_bar(),
            ])
            .width(Length::Fill)
            .height(Length::Fill),
        )
        // WMDE: the window body uses the theme's background surface - the same one libcosmic
        // paints the title bar with, so body and title bar read as one Explorer window.
        .class(theme::Container::custom(|theme| widget::container::Style {
            background: Some(cosmic::iced::Background::Color(wmde_surface(theme))),
            // WMDE: this is what everything else in the window is painted against, so its own
            // edges must sit on the pixel grid - see the menu strip below.
            snap: true,
            ..Default::default()
        }))
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
    }

    fn view_window(&self, id: WindowId) -> Element<'_, Self::Message> {
        let content: Element<'_, Message> = match self.windows.get(&id) {
            Some(window) => match &window.kind {
                WindowKind::Desktop(entity) => {
                    let mut tab_column = widget::column::with_capacity(3);

                    let tab_view = match self.tab_model.data::<Tab>(*entity) {
                        Some(tab) => tab
                            .view(
                                &self.key_binds,
                                &window.modifiers,
                                self.clipboard_has_content(),
                                &self.config.context_actions,
                            )
                            .map(move |message| Message::TabMessage(Some(*entity), message)),
                        None => widget::space::vertical().into(),
                    };

                    tab_column = tab_column.push(tab_view);

                    // The toaster is added on top of an empty element to ensure that it does not override context menus
                    tab_column =
                        tab_column.push(widget::toaster(&self.toasts, widget::space::horizontal()));
                    return if let Some(margin) = self.margin.get(&id) {
                        if margin.0 >= 0. || margin.2 >= 0. {
                            tab_column = widget::column::with_children([
                                space::vertical().height(margin.0).into(),
                                tab_column.into(),
                                space::vertical().height(margin.2).into(),
                            ]);
                        }
                        if margin.1 >= 0. || margin.3 >= 0. {
                            Element::from(widget::row::with_children([
                                space::horizontal().width(margin.1).into(),
                                tab_column.into(),
                                space::horizontal().width(margin.3).into(),
                            ]))
                        } else {
                            tab_column.into()
                        }
                    } else {
                        tab_column.into()
                    };
                }
                WindowKind::DesktopViewOptions => {
                    return VIEW_OPTIONS_WINDOW.view(
                        &self.core,
                        id,
                        fl!("window-view-options"),
                        move |action| Message::Window(id, action),
                        window_body(self.desktop_view_options()),
                    );
                }
                WindowKind::Dialogs(id) => match self.dialog() {
                    Some(element) => return widget::autosize::autosize(element, id.clone()).into(),
                    None => widget::space::horizontal().into(),
                },
                WindowKind::Preview(entity_opt, kind) => {
                    return PREVIEW_WINDOW.view(
                        &self.core,
                        id,
                        fl!("window-preview"),
                        move |action| Message::Window(id, action),
                        window_body(
                            self.preview(entity_opt, kind, false)
                                .map(|x| Message::TabMessage(*entity_opt, x)),
                        ),
                    );
                }
                WindowKind::Operations => {
                    let body = if self.operations_confirm_cancel {
                        self.operations_cancel_view()
                    } else {
                        self.operations_view()
                    };
                    return OPERATIONS_WINDOW.view(
                        &self.core,
                        id,
                        self.operations_title(),
                        // The close button asks before it acts.
                        move |action| match action {
                            WindowAction::Close => Message::OperationsCloseRequested,
                            action => Message::Window(id, action),
                        },
                        window_body(body),
                    );
                }
                WindowKind::Properties => match self.properties.get(&id) {
                    Some(properties) => {
                        return PROPERTIES_WINDOW.view(
                            &self.core,
                            id,
                            properties.title(),
                            move |action| Message::Window(id, action),
                            properties
                                .view(&self.mime_app_cache, self.config.tab.military_time)
                                .map(move |message| Message::PropertiesWindow(id, message)),
                        );
                    }
                    None => widget::space::horizontal().into(),
                },
                WindowKind::FileDialog(..) => match &self.file_dialog_opt {
                    Some(dialog) => return dialog.view(id),
                    None => widget::text("Unknown window ID").into(),
                },
            },
            None => {
                // WMDE: a popup of the embedded file dialog, such as its context menu, is a
                // surface of the dialog's own Cosmic instance and is not in `self.windows`.
                #[cfg(feature = "wayland")]
                if let Some(dialog) = &self.file_dialog_opt
                    && dialog.contains_surface(&id)
                {
                    return dialog.view(id);
                }

                //TODO: distinct views per monitor in desktop mode
                return self.view_main().map(|message| match message {
                    cosmic::Action::App(app) => app,
                    cosmic::Action::Cosmic(cosmic) => Message::Cosmic(cosmic),
                    cosmic::Action::Surface(action) => Message::Surface(action),
                    cosmic::Action::None => Message::None,
                    // WMDE: libcosmic's single-instance feature adds DbusActivation. This
                    // crate is also the file dialog library of wmde-edit, which turns that
                    // feature on for the whole graph; the desktop view never produces it.
                    #[allow(unreachable_patterns)]
                    _ => Message::None,
                });
            }
        };

        widget::container(widget::id_container(
            widget::scrollable(content),
            widget::Id::new("main container for files"),
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .class(theme::Container::WindowBackground)
        .into()
    }

    fn system_theme_update(
        &mut self,
        _keys: &[&'static str],
        _new_theme: &cosmic::cosmic_theme::Theme,
    ) -> Task<Self::Message> {
        self.update(Message::SystemThemeModeChange)
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        struct WatcherSubscription;
        struct TimeSubscription;
        #[cfg(feature = "gvfs")]
        struct NetworkDiscoverySubscription;
        #[cfg(all(
            not(feature = "desktop-applet"),
            not(target_os = "ios"),
            not(target_os = "android")
        ))]
        struct RecentsWatcherSubscription;

        let mut subscriptions = vec![
            //TODO: filter more events by window id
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
                        Some(Message::Key(window_id, modifiers, key, physical_key, text))
                    }
                    event::Status::Captured => None,
                },
                Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => {
                    Some(Message::ModifiersChanged(window_id, modifiers))
                }
                #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
                Event::Window(WindowEvent::Focused) => Some(Message::Focused(window_id)),
                #[cfg(not(all(feature = "wayland", feature = "desktop-applet")))]
                Event::Window(WindowEvent::Focused) => Some(Message::CheckClipboard),
                // WMDE: carries the id. Only windows opened with `exit_on_close_request:
                // false` ever deliver this - for the rest the toolkit closes them itself.
                Event::Window(WindowEvent::CloseRequested) => {
                    Some(Message::WindowCloseRequest(window_id))
                }
                Event::Window(WindowEvent::Opened { position: _, size }) => {
                    Some(Message::Size(window_id, size))
                }
                Event::Window(WindowEvent::Resized(s)) => Some(Message::Size(window_id, s)),
                #[cfg(all(feature = "wayland", feature = "desktop-applet"))]
                Event::PlatformSpecific(event::PlatformSpecific::Wayland(wayland_event)) => {
                    match wayland_event {
                        WaylandEvent::Output(output_event, output) => {
                            Some(Message::OutputEvent(output_event, output))
                        }
                        #[cfg(feature = "desktop")]
                        WaylandEvent::OverlapNotify(event, ..) => {
                            Some(Message::Overlap(window_id, event))
                        }
                        _ => None,
                    }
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
                stream::channel(
                    100,
                    |mut output: futures::channel::mpsc::Sender<Message>| async move {
                        let watcher_res = {
                            let mut output = output.clone();
                            new_debouncer(
                                time::Duration::from_millis(250),
                                Some(time::Duration::from_millis(250)),
                                move |events_res: notify_debouncer_full::DebounceEventResult| {
                                    match events_res {
                                        Ok(mut events) => {
                                            log::debug!("{events:?}");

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
                    },
                )
            }),
            #[cfg(feature = "desktop")]
            Subscription::run(|| {
                stream::channel(
                    1,
                    |mut output: futures::channel::mpsc::Sender<Message>| async move {
                        mime_app::watch(move || {
                            futures::executor::block_on(async {
                                _ = output.send(Message::ReloadMimeAppCache).await;
                            })
                        })
                        .await;

                        std::future::pending().await
                    },
                )
            }),
            #[cfg(all(
                not(feature = "desktop-applet"),
                not(target_os = "ios"),
                not(target_os = "android")
            ))]
            Subscription::run_with(TypeId::of::<RecentsWatcherSubscription>(), |_| {
                stream::channel(
                    1,
                    |mut output: futures::channel::mpsc::Sender<Message>| async move {
                        let Some(recents_path) = recently_used_xbel::dir() else {
                            log::warn!(
                                "failed to watch recents changes: .recently_used.xbel does not exist"
                            );
                            return std::future::pending().await;
                        };

                        let watcher_res = new_debouncer(
                            time::Duration::from_millis(250),
                            Some(time::Duration::from_millis(250)),
                            move |event_res: notify_debouncer_full::DebounceEventResult| {
                                match event_res {
                                    Ok(events) => {
                                        // Programs differ in how they modify the recents file so the
                                        // rescan is triggered on any event but access.
                                        if events.iter().any(|event| {
                                            let kind = event.kind;
                                            kind.is_create()
                                                || kind.is_modify()
                                                || kind.is_remove()
                                                || kind.is_other()
                                        }) && let Err(e) = futures::executor::block_on(async {
                                            output.send(Message::RescanRecents).await
                                        }) {
                                            log::warn!(
                                                "open recents tabs need to be updated but sending message failed: {e:?}"
                                            );
                                        }
                                    }
                                    Err(e) => {
                                        log::warn!(
                                            "failed to watch recents file for changes: {e:?}"
                                        )
                                    }
                                }
                            },
                        );

                        match watcher_res {
                            Ok(mut watcher) => {
                                if let Err(e) = watcher
                                    .watch(&recents_path, notify::RecursiveMode::NonRecursive)
                                {
                                    log::warn!(
                                        "failed to add recents file `{}` to watcher: {}",
                                        recents_path.display(),
                                        e
                                    );
                                }

                                // Don't drop the watcher.
                                std::future::pending::<()>().await;
                            }
                            Err(e) => {
                                log::warn!("failed to create new watcher for recents file: {e:?}")
                            }
                        }

                        std::future::pending().await
                    },
                )
            }),
        ];

        if let Some(scroll_speed) = self.auto_scroll_speed {
            subscriptions.push(
                iced::time::every(time::Duration::from_millis(10))
                    .with(scroll_speed)
                    .map(|(scroll_speed, _)| Message::ScrollTab(scroll_speed)),
            );
        }

        // WMDE: signal from the background network:/// device discovery -> re-scan network:/// tabs.
        #[cfg(feature = "gvfs")]
        subscriptions.push(Subscription::run_with(
            TypeId::of::<NetworkDiscoverySubscription>(),
            |_| {
                stream::channel(
                    1,
                    |mut output: futures::channel::mpsc::Sender<Message>| async move {
                        if let Some(mut rx) = crate::network_discovery::take_update_receiver() {
                            while rx.recv().await.is_some() {
                                let _ = output.send(Message::NetworkDiscoveryUpdated).await;
                            }
                        }
                        std::future::pending().await
                    },
                )
            },
        ));

        subscriptions.extend(MOUNTERS.iter().map(|(key, mounter)| {
            mounter
                .subscription()
                .with(*key)
                .map(|(key, mounter_message)| match mounter_message {
                    MounterMessage::Items(items) => Message::MounterItems(key, items),
                    MounterMessage::MountResult(item, res) => Message::MountResult(key, item, res),
                    MounterMessage::NetworkAuth(uri, auth, auth_tx) => {
                        Message::NetworkAuth(key, uri, auth, auth_tx)
                    }
                    MounterMessage::NetworkResult(uri, res) => {
                        Message::NetworkResult(key, uri, res)
                    }
                    MounterMessage::Automounted(name, path) => Message::Automounted(name, path),
                    MounterMessage::TrashChanged => Message::RescanTrash,
                })
        }));

        if !self.pending_operations.is_empty() {
            //TODO: inhibit suspend/shutdown?

            // Force refresh the UI every 100ms while an operation is active, and publish the
            // summary progress to the panel on the same tick.
            // WMDE: the main window is no longer the only reason to tick. The button on the
            // panel keeps showing the progress after the window is closed, and that is exactly
            // the case where it is the only feedback the user has left.
            //
            // The third reason is the operations window: it has to be opened once the delay
            // runs out, kept current while it is up, and closed when the work ends. That is
            // also why the desktop-icons layer no longer keeps its old silence - it has
            // neither a main window nor a sender, but a copy started from the desktop still
            // earns a window, and the grid behind it is repainted only while one is running.
            if (self.core.main_window_id().is_some()
                || self.wmde_unity_active()
                || !self.progress_operations.is_empty())
                && self
                    .pending_operations
                    .values()
                    .any(|(_, controller)| !controller.is_paused())
            {
                subscriptions.push(
                    cosmic::iced::time::every(Duration::from_millis(100))
                        .map(|_| Message::PendingTick),
                );
            }

            if self.core.main_window_id().is_none() {
                // Handle notification when window is closed and operations are in progress
                #[cfg(feature = "notify")]
                {
                    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
                    struct NotificationSubscription;
                    subscriptions.push(Subscription::run_with(
                        TypeId::of::<NotificationSubscription>(),
                        |_| {
                            stream::channel(
                                1,
                                move |mut msg_tx: futures::channel::mpsc::Sender<_>| async move {
                                    tokio::task::spawn_blocking(move || {
                                        match notify_rust::Notification::new()
                                            .summary(&fl!("notification-in-progress"))
                                            .timeout(notify_rust::Timeout::Never)
                                            .show()
                                        {
                                            Ok(notification) => {
                                                let _ = futures::executor::block_on(async {
                                                    msg_tx
                                                        .send(Message::Notification(Arc::new(
                                                            std::sync::Mutex::new(notification),
                                                        )))
                                                        .await
                                                });
                                            }
                                            Err(err) => {
                                                log::warn!("failed to create notification: {err}");
                                            }
                                        }
                                    })
                                    .await
                                    .unwrap();

                                    std::future::pending().await
                                },
                            )
                        },
                    ));
                }
            }
        }

        // A folder shown by itself, such as one from the sidebar, is in no tab, so no tab counts
        // its size.
        if self.core.window.show_context
            && let ContextPage::Preview(_, PreviewKind::Custom(PreviewItem(item))) =
                &self.context_page
        {
            subscriptions.extend(tab::dir_size_subscription(item).map(|subscription| {
                subscription.map(|(path, dir_size)| Message::PreviewDirSize(path, dir_size))
            }));
        }

        let mut selected_previews = Vec::new();
        match self.mode {
            Mode::App => {
                if self.core.window.show_context
                    && let ContextPage::Preview(entity_opt, PreviewKind::Selected) =
                        self.context_page
                {
                    selected_previews
                        .push(Some(entity_opt.unwrap_or_else(|| self.tab_model.active())));
                }
            }
            Mode::Desktop => {
                for window_kind in self.windows.values().map(|window| &window.kind) {
                    if let WindowKind::Preview(entity_opt, _) = window_kind {
                        selected_previews
                            .push(Some(entity_opt.unwrap_or_else(|| self.tab_model.active())));
                    }
                }
            }
        }

        subscriptions.extend(self.tab_model.iter().filter_map(|entity| {
            let tab = self.tab_model.data::<Tab>(entity)?;
            Some(
                tab.subscription(
                    selected_previews
                        .iter()
                        .any(|preview| preview.as_ref() == Some(entity).as_ref()),
                )
                .with(entity)
                .map(|(entity, tab_msg)| Message::TabMessage(Some(entity), tab_msg)),
            )
        }));

        if let Some(dialog) = &self.file_dialog_opt {
            subscriptions.push(dialog.subscription());
        };

        Subscription::batch(subscriptions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One running operation that draws a bar, at `progress`: (shows progress, paused,
    /// progress) - the tuple `wmde_progress_of` takes.
    fn running(progress: f32) -> (bool, bool, f32) {
        (true, false, progress)
    }

    /// No pending operations at all, typed for `wmde_progress_of`.
    fn nothing_pending() -> std::iter::Empty<(bool, bool, f32)> {
        std::iter::empty()
    }

    /// The percentage is a float average, so it is compared with a tolerance; the counters and
    /// the paused flag are exact.
    fn assert_summary(got: Option<(f32, usize, usize, bool)>, want: (f32, usize, usize, bool)) {
        let got = got.expect("a summary");
        assert!(
            (got.0 - want.0).abs() < 1e-5,
            "progress {} is not {}",
            got.0,
            want.0
        );
        assert_eq!((got.1, got.2, got.3), (want.1, want.2, want.3));
    }

    #[test]
    fn progress_summary_averages_the_operations_that_show_progress() {
        let summary = wmde_progress_of([running(0.2), running(0.8)].into_iter(), 2, 0);
        assert_summary(summary, (0.5, 2, 0, false));
    }

    #[test]
    fn progress_summary_counts_finished_operations_as_whole() {
        // Without this the denominator would shrink as operations end and the bar would jump
        // backwards: three operations, two done, the third at 70 % must read 90 %, not 70 %.
        let summary = wmde_progress_of([running(0.7)].into_iter(), 3, 2);
        assert_summary(summary, (0.9, 1, 2, false));
    }

    #[test]
    fn progress_summary_ignores_operations_without_a_bar() {
        // A pending operation that shows no progress still decides `all_paused`, but its
        // percentage is not part of the average.
        let summary = wmde_progress_of([running(0.4), (false, false, 0.0)].into_iter(), 1, 0);
        assert_summary(summary, (0.4, 1, 0, false));
    }

    #[test]
    fn progress_summary_is_nothing_without_tracked_operations() {
        assert_eq!(wmde_progress_of([running(0.5)].into_iter(), 0, 0), None);
    }

    #[test]
    fn progress_summary_is_nothing_when_the_id_has_nothing_behind_it() {
        // An id left in `progress_operations` with neither a pending nor a completed operation
        // behind it would divide by zero: a broken bar in the footer, a NaN on the bus.
        assert_eq!(wmde_progress_of(nothing_pending(), 1, 0), None);
    }

    #[test]
    fn progress_summary_reports_all_paused() {
        assert_summary(
            wmde_progress_of([(true, true, 0.3)].into_iter(), 1, 0),
            (0.3, 1, 0, true),
        );
        assert_summary(
            wmde_progress_of([(true, true, 0.3), running(0.5)].into_iter(), 2, 0),
            (0.4, 2, 0, false),
        );
        // Nothing pending: every row reads as paused, which is what upstream did too.
        assert_summary(wmde_progress_of(nothing_pending(), 1, 1), (1.0, 0, 1, true));
    }

    #[test]
    fn operations_window_waits_out_the_delay() {
        let start = Instant::now();
        let early = start + OPERATIONS_WINDOW_DELAY / 2;
        assert_eq!(
            wmde_operations_due(Some(start), early, false),
            (Some(start), false)
        );
        let late = start + OPERATIONS_WINDOW_DELAY;
        assert_eq!(
            wmde_operations_due(Some(start), late, false),
            (Some(start), true)
        );
        assert_eq!(wmde_operations_due(None, late, false), (None, false));
    }

    #[test]
    fn operations_window_does_not_open_over_a_question() {
        // However long the answer takes, the delay is counted from the answer.
        let start = Instant::now();
        let answered = start + Duration::from_secs(60);
        let (since, due) = wmde_operations_due(Some(start), answered, true);
        assert_eq!((since, due), (Some(answered), false));

        let early = answered + OPERATIONS_WINDOW_DELAY / 2;
        assert!(!wmde_operations_due(since, early, false).1);
        let late = answered + OPERATIONS_WINDOW_DELAY;
        assert!(wmde_operations_due(since, late, false).1);

        // A window that is open already has no clock, and a question does not start one.
        assert_eq!(wmde_operations_due(None, answered, true), (None, false));
    }

    #[test]
    fn only_the_replace_question_holds_an_operation() {
        let mut pages = DialogPages::new();
        assert!(!pages.holds_operation());

        let _ = pages.push_back(DialogPage::EmptyTrash);
        assert!(!pages.holds_operation());

        // Queued behind another page the question still waits for its answer.
        let item = item_from_path(env::temp_dir(), IconSizes::default())
            .expect("an item for the temporary directory");
        let (tx, _rx) = mpsc::channel(1);
        let _ = pages.push_back(DialogPage::Replace {
            from: Box::new(item.clone()),
            to: Box::new(item),
            multiple: false,
            apply_to_all: false,
            conflict_count: 1,
            tx,
        });
        assert!(pages.holds_operation());

        let _ = pages.pop_front();
        let _ = pages.pop_front();
        assert!(!pages.holds_operation());
    }

    /// A steady stream: `step` bytes every `every`, starting from a fixed moment.
    fn steady(step: u64, every: Duration, samples: usize) -> (RateState, Instant, u64) {
        let start = Instant::now();
        let mut state = RateState::default();
        let mut bytes = 0;
        let mut at = start;
        for _ in 0..samples {
            state = wmde_rate_step(state, at, bytes, false);
            bytes += step;
            at += every;
        }
        (state, at, bytes)
    }

    #[test]
    fn rate_says_nothing_until_a_second_sample() {
        let state = wmde_rate_step(RateState::default(), Instant::now(), 0, false);
        assert_eq!(state.rate(), None);
    }

    #[test]
    fn rate_settles_on_a_steady_stream() {
        // 1 MB every 100 ms is 10 MB/s. The average starts at the first real sample and stays
        // there, so five seconds of it must land on the nose.
        let (state, ..) = steady(1_000_000, Duration::from_millis(100), 50);
        let rate = state.rate().expect("a rate");
        assert!(
            (rate - 10_000_000.0).abs() < 1_000.0,
            "rate {rate} is not 10 MB/s"
        );
    }

    #[test]
    fn rate_ignores_the_stretch_spent_paused() {
        // Half a minute of pause must not be averaged in as half a minute of zero throughput.
        let (state, at, bytes) = steady(1_000_000, Duration::from_millis(100), 50);
        let before = state.rate().expect("a rate");

        let paused = wmde_rate_step(state, at, bytes, true);
        let resumed_at = at + Duration::from_secs(30);
        let state = wmde_rate_step(paused, resumed_at, bytes, false);

        assert_eq!(state.rate(), Some(before), "the pause moved the estimate");
    }

    #[test]
    fn a_paused_operation_prints_no_rate() {
        let counts = Counts {
            bytes_done: 5_000_000,
            bytes_total: 10_000_000,
            ..Counts::default()
        };
        let (state, at, _) = steady(1_000_000, Duration::from_millis(100), 50);
        let running = wmde_rate_update(state, at, counts, 0.5, false);
        assert!(running.shown().is_some(), "a running copy prints its rate");

        let paused = wmde_rate_update(running, at + Duration::from_secs(2), counts, 0.5, true);
        assert_eq!(
            paused.shown(),
            None,
            "a rate left on screen would claim something is moving"
        );
    }

    #[test]
    fn eta_divides_what_is_left_by_the_rate() {
        let counts = Counts {
            items_done: 1,
            items_total: 2,
            bytes_done: 500_000_000,
            bytes_total: 1_000_000_000,
        };
        // 500 MB left at 10 MB/s is 50 seconds.
        let left = wmde_eta(counts, 0.5, Some(10_000_000.0), Duration::from_secs(50))
            .expect("an estimate");
        assert_eq!(left.as_secs(), 50);
    }

    #[test]
    fn eta_falls_back_to_the_share_done_without_a_volume() {
        // Nothing to weigh, so the only evidence is that half of it took ten seconds.
        let counts = Counts {
            items_done: 5,
            items_total: 10,
            ..Counts::default()
        };
        let left = wmde_eta(counts, 0.5, None, Duration::from_secs(10)).expect("an estimate");
        assert_eq!(left.as_secs(), 10);
    }

    #[test]
    fn eta_keeps_quiet_in_the_first_percent() {
        let counts = Counts {
            items_total: 10,
            ..Counts::default()
        };
        assert_eq!(
            wmde_eta(counts, 0.001, None, Duration::from_secs(10)),
            None,
            "a thousandth of the way in says nothing about the rest"
        );
    }

    #[test]
    fn eta_keeps_quiet_on_a_finished_or_broken_ratio() {
        let counts = Counts {
            items_total: 10,
            ..Counts::default()
        };
        assert_eq!(wmde_eta(counts, 1.0, None, Duration::from_secs(10)), None);
        assert_eq!(
            wmde_eta(counts, f32::NAN, None, Duration::from_secs(10)),
            None
        );
    }

    #[test]
    fn eta_refuses_an_answer_nobody_would_believe() {
        let counts = Counts {
            bytes_done: 1,
            bytes_total: u64::MAX,
            ..Counts::default()
        };
        assert_eq!(
            wmde_eta(counts, 0.5, Some(1.0), Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn the_printed_rate_holds_still_between_refreshes() {
        let counts = Counts {
            bytes_done: 1_000_000,
            bytes_total: 10_000_000,
            ..Counts::default()
        };
        let start = Instant::now();
        let mut state = wmde_rate_step(RateState::default(), start, 0, false);
        state = wmde_rate_update(
            state,
            start + Duration::from_millis(100),
            counts,
            0.1,
            false,
        );
        let first = state.shown().expect("something to print");

        // Ten more ticks inside the same second: the number on screen must not move.
        let mut at = start + Duration::from_millis(100);
        for step in 1..=10 {
            at += Duration::from_millis(50);
            let counts = Counts {
                bytes_done: 1_000_000 + step * 500_000,
                ..counts
            };
            state = wmde_rate_update(state, at, counts, 0.2, false);
            assert_eq!(state.shown(), Some(first), "the text moved inside a second");
        }

        // Past the refresh it is allowed to change again.
        state = wmde_rate_update(state, start + Duration::from_secs(2), counts, 0.3, false);
        assert!(state.shown().is_some());
        assert_ne!(state.shown_at, Some(start + Duration::from_millis(100)));
    }

    #[cfg(feature = "unity")]
    mod unity {
        use super::*;

        #[test]
        fn unity_payload_hides_the_bar_without_a_summary() {
            assert_eq!(wmde_unity_payload(None), (0, false));
        }

        #[test]
        fn unity_payload_reports_whole_percents() {
            assert_eq!(wmde_unity_payload(Some((0.5, 1, 0, false))), (50, true));
            assert_eq!(wmde_unity_payload(Some((0.004, 1, 0, false))), (0, true));
            assert_eq!(wmde_unity_payload(Some((0.005, 1, 0, false))), (1, true));
            assert_eq!(wmde_unity_payload(Some((1.0, 0, 1, false))), (100, true));
        }

        #[test]
        fn unity_payload_clamps_out_of_range_progress() {
            assert_eq!(wmde_unity_payload(Some((1.5, 1, 0, false))), (100, true));
            assert_eq!(wmde_unity_payload(Some((-0.2, 1, 0, false))), (0, true));
        }

        #[test]
        fn unity_payload_hides_the_bar_for_a_broken_number() {
            // 0/0 must never reach the bus: a receiver would take the double for a real value.
            assert_eq!(
                wmde_unity_payload(Some((f32::NAN, 1, 0, false))),
                (0, false)
            );
            assert_eq!(
                wmde_unity_payload(Some((f32::INFINITY, 1, 0, false))),
                (0, false)
            );
        }

        #[test]
        fn unity_payload_is_stable_for_progress_below_one_percent() {
            // What the throttle in `wmde_unity_publish` compares: a tick that moved the
            // progress by less than a percent has to produce the very same pair, or nothing
            // is coalesced.
            let first = wmde_unity_payload(Some((0.5001, 1, 0, false)));
            let second = wmde_unity_payload(Some((0.5049, 1, 0, false)));
            assert_eq!(first, second);
        }

        #[test]
        fn unity_sends_only_what_changed() {
            // The very first value always goes out: the receiver has nothing yet.
            assert_eq!(wmde_unity_next(None, (0, true)), Some((0, true)));
            // A tick that moved nothing must not put a broadcast on the bus.
            assert_eq!(wmde_unity_next(Some((40, true)), (40, true)), None);
            assert_eq!(
                wmde_unity_next(Some((40, true)), (41, true)),
                Some((41, true))
            );
            // The bar going out is a change of its own, at the same percentage.
            assert_eq!(
                wmde_unity_next(Some((40, true)), (40, false)),
                Some((40, false))
            );
        }
    }
}

// Utilities to build a temporary file hierarchy for tests.
//
// Ideally, tests would use the cap-std crate which limits path traversal.
#[cfg(test)]
pub(crate) mod test_utils {
    use std::cmp::Ordering;
    use std::fs::File;
    use std::io::{self, Write};
    use std::iter;
    use std::path::Path;

    use log::{debug, trace};
    use tempfile::{TempDir, tempdir};

    use crate::config::{IconSizes, TabConfig, ThumbCfg};
    use crate::item::Item;

    use super::*;

    // Default number of files, directories, and nested directories for test file system
    pub const NUM_FILES: usize = 2;
    pub const NUM_HIDDEN: usize = 1;
    pub const NUM_DIRS: usize = 2;
    pub const NUM_NESTED: usize = 1;
    pub const NAME_LEN: usize = 5;

    /// Add `n` temporary files in `dir`
    ///
    /// Each file is assigned a numeric name from [0, n) with a prefix.
    pub fn file_flat_hier<D: AsRef<Path>>(dir: D, n: usize, prefix: &str) -> io::Result<Vec<File>> {
        let dir = dir.as_ref();
        (0..n)
            .map(|i| -> io::Result<File> {
                let name = format!("{prefix}{i}");
                let path = dir.join(&name);

                let mut file = File::create(path)?;
                file.write_all(name.as_bytes())?;

                Ok(file)
            })
            .collect()
    }

    // Random alphanumeric String of length `len`
    fn rand_string(len: usize) -> String {
        let mut rng = fastrand::Rng::new();
        iter::repeat_with(|| rng.alphanumeric()).take(len).collect()
    }

    /// Create a small, temporary file hierarchy.
    ///
    /// # Arguments
    ///
    /// * `files` - Number of files to create in temp directories
    /// * `hidden` - Number of hidden files to create
    /// * `dirs` - Number of directories to create
    /// * `nested` - Number of nested directories to create in new dirs
    /// * `name_len` - Length of randomized directory names
    pub fn simple_fs(
        files: usize,
        hidden: usize,
        dirs: usize,
        nested: usize,
        name_len: usize,
    ) -> io::Result<TempDir> {
        // Files created inside of a TempDir are deleted with the directory
        // TempDir won't leak resources as long as the destructor runs
        let root = tempdir()?;
        debug!("Root temp directory: {}", root.as_ref().display());
        trace!(
            "Creating {files} files and {hidden} hidden files in {dirs} temp dirs with {nested} nested temp dirs"
        );

        // All paths for directories and nested directories
        let paths = iter::repeat_with(|| {
            let root = root.as_ref();
            let current = rand_string(name_len);

            iter::once(root.join(&current)).chain(
                iter::repeat_with(move || {
                    let mut path = root.join(&current);
                    path.push(rand_string(name_len));
                    path
                })
                .take(nested),
            )
        })
        .take(dirs)
        .flatten();

        // Create directories from `paths` and add a few files
        for path in paths {
            fs::create_dir_all(&path)?;

            // Normal files
            file_flat_hier(&path, files, "")?;
            // Hidden files
            file_flat_hier(&path, hidden, ".")?;

            for entry in path.read_dir()? {
                let entry = entry?;
                if entry.file_type()?.is_file() {
                    trace!("Created file: {}", entry.path().display());
                }
            }
        }

        Ok(root)
    }

    /// Empty file hierarchy
    pub fn empty_fs() -> io::Result<TempDir> {
        tempdir()
    }

    /// Sort files.
    ///
    /// Directories are placed before files.
    /// Files are lexically sorted.
    /// This is more or less copied right from the [Tab] code
    pub fn sort_files(a: &Path, b: &Path) -> Ordering {
        match (a.is_dir(), b.is_dir()) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => LANGUAGE_SORTER.compare(
                a.file_name()
                    .expect("temp entries should have names")
                    .to_str()
                    .expect("temp entries should be valid UTF-8"),
                b.file_name()
                    .expect("temp entries should have names")
                    .to_str()
                    .expect("temp entries should be valid UTF-8"),
            ),
        }
    }

    /// Read directory entries from `path` and sort.
    pub fn read_dir_sorted(path: &Path) -> io::Result<Vec<PathBuf>> {
        let mut entries: Vec<_> = path
            .read_dir()?
            .map(|maybe_entry| maybe_entry.map(|entry| entry.path()))
            .collect::<io::Result<_>>()?;
        entries.sort_by(|a, b| sort_files(a, b));

        Ok(entries)
    }

    /// Filter `path` for directories
    pub fn filter_dirs(path: &Path) -> io::Result<impl Iterator<Item = PathBuf> + use<>> {
        Ok(path.read_dir()?.filter_map(|entry| {
            entry.ok().and_then(|entry| {
                let path = entry.path();
                path.is_dir().then_some(path)
            })
        }))
    }

    // Filter `path` for files
    pub fn filter_files(path: &Path) -> io::Result<impl Iterator<Item = PathBuf> + use<>> {
        Ok(path.read_dir()?.filter_map(|entry| {
            entry.ok().and_then(|entry| {
                let path = entry.path();
                path.is_file().then_some(path)
            })
        }))
    }

    /// Boiler plate for Tab tests
    pub fn tab_click_new(
        files: usize,
        hidden: usize,
        dirs: usize,
        nested: usize,
        name_len: usize,
    ) -> io::Result<(TempDir, Tab)> {
        let fs = simple_fs(files, hidden, dirs, nested, name_len)?;
        let path = fs.path();

        // New tab with items
        let location = Location::Path(path.to_owned());
        let (parent_item_opt, items) = location.scan(IconSizes::default());
        let mut tab = Tab::new(
            location,
            TabConfig::default(),
            ThumbCfg::default(),
            None,
            widget::Id::unique(),
            None,
        );
        tab.parent_item_opt = parent_item_opt;
        tab.set_items(items);

        // Ensure correct number of directories as a sanity check
        let items = tab.items_opt().expect("tab should be populated with Items");
        assert_eq!(NUM_DIRS, items.len());

        Ok((fs, tab))
    }

    /// Equality for [Path] and [Item].
    pub fn eq_path_item(path: &Path, item: &Item) -> bool {
        let name = path
            .file_name()
            .expect("temp entries should have names")
            .to_str()
            .expect("temp entries should be valid UTF-8");
        let is_dir = path.is_dir();

        // NOTE: I don't want to change `tab::hidden_attribute` to `pub(crate)` for
        // tests without asking
        #[cfg(not(target_os = "windows"))]
        let is_hidden = name.starts_with('.');

        #[cfg(target_os = "windows")]
        let is_hidden = {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_HIDDEN: u32 = 2;
            let metadata = path.metadata().expect("fetching file metadata");
            metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN == FILE_ATTRIBUTE_HIDDEN
        };

        name == item.name
            && is_dir == item.metadata.is_dir()
            && path == item.path_opt().expect("item should have path")
            && is_hidden == item.hidden
    }

    /// Asserts `tab`'s location changed to `path`
    pub fn assert_eq_tab_path(tab: &Tab, path: &Path) {
        // Paths should be the same
        let Some(tab_path) = tab.location.path_opt() else {
            panic!("Expected tab's location to be a path");
        };

        assert_eq!(
            path,
            tab_path,
            "Tab's path is {} instead of being updated to {}",
            tab_path.display(),
            path.display()
        );
    }

    /// Assert that tab's items are equal to a path's entries.
    pub fn assert_eq_tab_path_contents(tab: &Tab, path: &Path) {
        let Some(tab_path) = tab.location.path_opt() else {
            panic!("Expected tab's location to be a path");
        };

        // Tab items are sorted so paths from read_dir must be too
        let entries = read_dir_sorted(path).expect("should be able to read paths from temp dir");

        // Check lengths.
        // `items_opt` is optional and the directory at `path` may have zero entries
        // Therefore, this doesn't panic if `items_opt` is None
        let items_len = tab.items_opt().map(Vec::len).unwrap_or_default();
        assert_eq!(entries.len(), items_len);

        assert!(
            entries
                .into_iter()
                .zip(tab.items_opt().map_or([].as_slice(), Vec::as_slice))
                .all(|(a, b)| eq_path_item(&a, b)),
            "Path ({}) and Tab path ({}) don't have equal contents",
            path.display(),
            tab_path.display()
        );
    }
}

// WMDE: Explorer chrome colors, read from the active palette rather than hardcoded, so the
// light theme renders correctly too. The menu row and the active tab sit one container layer
// above the body (primary), which is what keeps the strip distinct in either theme; the WMDE
// palette carries the Win11 blue on that layer.
pub(crate) fn wmde_surface(theme: &theme::Theme) -> cosmic::iced::Color {
    cosmic::iced::Color::from(theme.cosmic().background(false).base)
}
pub(crate) fn wmde_field_border(theme: &theme::Theme) -> cosmic::iced::Color {
    cosmic::iced::Color::from(theme.cosmic().background(false).divider)
}

// WMDE: the menu row is the strip under the title bar, filled the way libcosmic fills every
// such strip. The address row below it is a bare row and renders on the body surface.
fn wmde_menubar_container() -> theme::Container<'static> {
    cosmic::widget::header_strip_class()
}

// WMDE: Win11-style tabs - active tab uses the body surface color so it connects to the
// content below, rounded only on top, no accent underline, neutral text. In a window without
// focus every tab takes the dimmed title bar tone; the tab under the pointer stays bright.
fn wmde_tab_style(focused: bool) -> theme::SegmentedButton {
    use cosmic::widget::segmented_button::{Appearance, ItemAppearance, ItemStatusAppearance};
    theme::SegmentedButton::Custom(Box::new(move |theme| {
        let cosmic = theme.cosmic();
        let rad = cosmic.corner_radii.radius_s;
        let top_round = cosmic::iced::border::Radius::from([rad[0], rad[1], 0.0, 0.0]);
        // active tab uses the menu-row color so it connects to the strip below it
        let body = cosmic::iced::Color::from(cosmic.primary(false).base);
        let on = cosmic::iced::Color::from(cosmic.background(false).on);
        let on_dim = cosmic::iced::Color::from(cosmic.background(false).component.on);
        let (ink, ink_dim) = if focused {
            (on, on_dim)
        } else {
            let unfocused = cosmic::widget::header_unfocused_color(theme);
            (unfocused, unfocused)
        };
        let item = |radius| ItemAppearance {
            border: cosmic::iced::Border {
                radius,
                ..Default::default()
            },
        };
        let active = ItemStatusAppearance {
            background: Some(cosmic::iced::Background::Color(body)),
            first: item(top_round),
            middle: item(top_round),
            last: item(top_round),
            text_color: ink,
        };
        Appearance {
            background: None,
            border: cosmic::iced::Border::default(),
            active_width: 0.0,
            active,
            inactive: ItemStatusAppearance {
                background: None,
                text_color: ink_dim,
                ..active
            },
            hover: ItemStatusAppearance {
                background: Some(cosmic::iced::Background::Color(cosmic::iced::Color {
                    a: 0.5,
                    ..body
                })),
                text_color: on,
                ..active
            },
            pressed: ItemStatusAppearance {
                background: Some(cosmic::iced::Background::Color(body)),
                text_color: on,
                ..active
            },
        }
    }))
}

// WMDE: the fixed local disks GIO does not list (`crate::local_disks`), and the disk usage
// of the root, of them and of every local mount the mounters list. Remote mounts are skipped
// so a hung network mount can't freeze the UI.
pub(crate) fn wmde_scan_drives(
    mounter_items: &FxHashMap<MounterKey, MounterItems>,
) -> (
    Vec<crate::local_disks::LocalDisk>,
    HashMap<PathBuf, (u64, u64)>,
) {
    let mounted = || {
        mounter_items
            .values()
            .flat_map(|items| items.iter())
            .filter(|item| item.is_mounted())
    };
    let shown: HashSet<PathBuf> = mounted().filter_map(|item| item.path()).collect();
    let local_disks = crate::local_disks::scan(&shown);
    let paths = std::iter::once(PathBuf::from("/"))
        .chain(local_disks.iter().map(|disk| disk.mount_point.clone()))
        .chain(
            mounted()
                .filter(|item| !item.is_remote())
                .filter_map(|item| item.path()),
        );
    let usage = paths
        .filter_map(|path| wmde_fs_usage(&path).map(|usage| (path, usage)))
        .collect();
    (local_disks, usage)
}

// WMDE: the hint of a fixed drive row: where it is mounted and how much of it is free, worded
// as Windows words it under This PC.
pub(crate) fn wmde_drive_tooltip<M: 'static>(
    row: Element<'static, M>,
    path: &Path,
    usage: Option<(u64, u64)>,
) -> Element<'static, M> {
    let mut lines: Vec<Element<'static, M>> =
        vec![widget::text::body(path.display().to_string()).into()];
    if let Some((total, avail)) = usage {
        lines.push(
            widget::text::body(fl!(
                "drive-space",
                free = crate::format_size(avail),
                total = crate::format_size(total)
            ))
            .into(),
        );
    }
    widget::tooltip(
        row,
        widget::column::with_children(lines),
        widget::tooltip::Position::Right,
    )
    .into()
}

// WMDE: total and available bytes for the filesystem containing `path`, via statvfs.
pub(crate) fn wmde_fs_usage(path: &std::path::Path) -> Option<(u64, u64)> {
    use std::os::unix::ffi::OsStrExt;
    let cpath = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let total = (stat.f_blocks as u64).saturating_mul(stat.f_frsize as u64);
    let avail = (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64);
    if total == 0 {
        return None;
    }
    Some((total, avail))
}

// WMDE: icon for a tab based on its location
fn wmde_tab_icon(location: &Location) -> widget::Icon {
    icon::icon(tab::wmde_location_icon(location)).size(16)
}

// WMDE: the shared sidebar rows, wired to this window's actions - left click navigates the
// active tab, middle click opens the target in a background tab.
fn wmde_sidebar_entry(
    icon_handle: widget::icon::Handle,
    name: String,
    location: Location,
    selected: bool,
) -> Element<'static, Message> {
    sidebar::entry(
        icon_handle,
        name,
        selected,
        Message::TabMessage(None, tab::Message::Location(location.clone())),
        Some(Message::WmdeOpenInBackgroundTab(location)),
    )
}

fn wmde_drive_entry(
    name: String,
    icon_handle: widget::icon::Handle,
    location: Location,
    path: PathBuf,
    selected: bool,
    fraction: Option<f32>,
    ejectable: bool,
) -> Element<'static, Message> {
    sidebar::drive(
        icon_handle,
        name,
        selected,
        fraction,
        Message::TabMessage(None, tab::Message::Location(location.clone())),
        Some(Message::WmdeOpenInBackgroundTab(location)),
        ejectable.then(|| (Message::WmdeEject(path), fl!("eject"))),
    )
}
