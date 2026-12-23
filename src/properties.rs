// SPDX-License-Identifier: GPL-3.0-only

//! WMDE: the properties window of a file, a folder or several of them.
//!
//! The window keeps its own copy of what it shows: the tab it was opened from may go to another
//! folder or close. It changes nothing itself. [`Properties::update`] hands the application
//! [`Command`]s, and the application tells back how they ended.

use cosmic::iced::core::text::Wrapping;
use cosmic::iced::futures::{SinkExt, channel::mpsc};
use cosmic::iced::stream;
use cosmic::iced::{Alignment, ContentFit, Length, Task};
use cosmic::widget::segmented_button::{self, Entity};
use cosmic::{Element, theme, widget};
use mime_guess::Mime;
use std::collections::BTreeSet;
use std::fs::{self, Metadata};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::format_time::{date_time_formatter, format_time, time_formatter};
#[cfg(unix)]
use crate::item::Access;
use crate::item::{DirSize, FsKind, Item, ItemMetadata, TreeTotals, open_with_row, tree_totals};
use crate::location::Location;
use crate::mime_app::MimeAppCache;
use crate::operation::{Controller, Operation, rename_problem};
use crate::tab::set_mode_part;
use crate::trash::TrashItemSize;
use crate::{fl, format_size};

/// How often the sums shown while counting move on.
const COUNT_INTERVAL: Duration = Duration::from_millis(200);

const ICON_SIZE: u16 = 48;

/// Size of the sign that the counting goes on.
const COUNTING_SIZE: f32 = 16.0;

/// Next to the two parts of the title.
const VALUE_WIDTH: Length = Length::FillPortion(3);

/// Write permission of the owner, which is what the read-only attribute is.
const OWNER_WRITE: u32 = 0o200;

#[derive(Clone, Debug)]
pub enum Message {
    Count(Count),
    DismissError,
    Hidden(bool),
    /// What the files look like now. `None` for the ones that could not be read.
    Metadata(Vec<(PathBuf, Option<Metadata>)>),
    Name(String),
    Page(Entity),
    /// The `MODE_SHIFT_*` of who it is about, and what they may do.
    Permissions(u32, u32),
    ReadOnly(bool),
    Rename,
    SetOpenWith(Mime, String),
}

/// What the window asks the application to do.
#[derive(Clone, Debug)]
pub enum Command {
    Operations(Vec<Operation>),
    SetOpenWith(Mime, String),
}

/// How far the sizes and numbers of what is inside have got.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Count {
    /// Nothing has to be read for them, or nothing can be.
    None,
    Running(TreeTotals),
    Done(TreeTotals),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Page {
    General,
    #[cfg(unix)]
    Permissions,
}

/// One of the files and folders the window is about.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    mime: Mime,
    icon: widget::icon::Handle,
    is_dir: bool,
    /// The folder it lies in, as text. For a file in the trash, the one it came from.
    folder: Option<String>,
    source: Source,
}

#[derive(Clone, Debug)]
enum Source {
    File {
        path: PathBuf,
        metadata: Option<Metadata>,
        /// Reached through gvfs. What it does not know, such as the owner or the space taken
        /// on the disk, its files report all the same, made up.
        gvfs: bool,
        /// Whether to look inside: folders on the network are too slow for that.
        walk: bool,
        /// Known before `metadata` is.
        size: Option<u64>,
        modified: Option<SystemTime>,
    },
    Trash {
        size: TrashItemSize,
        deleted: Option<SystemTime>,
    },
}

impl Entry {
    /// `None` for an item that is neither a file nor in the trash: a device on the network, a
    /// share that is not mounted, the trash itself.
    fn new(item: &Item) -> Option<Self> {
        let source = match &item.metadata {
            ItemMetadata::Trash { size, entry } => Source::Trash {
                size: *size,
                deleted: entry.time_deleted,
            },
            metadata => {
                let path = item.path_opt()?.clone();
                let (metadata_opt, gvfs) = match metadata {
                    ItemMetadata::Path { metadata, .. } => (
                        Some(metadata.clone()),
                        matches!(FsKind::new(metadata), FsKind::Gvfs),
                    ),
                    #[cfg(feature = "gvfs")]
                    ItemMetadata::GvfsPath { .. } => (None, true),
                    _ => (None, false),
                };
                Source::File {
                    path,
                    metadata: metadata_opt,
                    gvfs,
                    walk: !metadata.is_dir() || !matches!(item.dir_size, DirSize::NotDirectory),
                    size: metadata.file_size(),
                    modified: metadata.modified(),
                }
            }
        };
        let folder = match (&item.metadata, &item.location_opt) {
            (ItemMetadata::Trash { entry, .. }, _) => parent_text(&entry.original_path),
            (_, Some(Location::Network(uri, ..))) => parent_uri_text(uri),
            (_, Some(location)) => location.path_opt().and_then(|path| parent_text(path)),
            (_, None) => None,
        };
        Some(Self {
            name: item.name.clone(),
            mime: item.mime.clone(),
            icon: item.icon_handle_grid.clone(),
            is_dir: item.metadata.is_dir(),
            folder,
            source,
        })
    }

    fn path(&self) -> Option<&Path> {
        match &self.source {
            Source::File { path, .. } => Some(path),
            Source::Trash { .. } => None,
        }
    }

    fn metadata(&self) -> Option<&Metadata> {
        match &self.source {
            Source::File { metadata, .. } => metadata.as_ref(),
            Source::Trash { .. } => None,
        }
    }

    fn is_gvfs(&self) -> bool {
        matches!(self.source, Source::File { gvfs: true, .. })
    }

    /// Length of a file. A folder has none until it is counted.
    fn size(&self) -> Option<u64> {
        if self.is_dir {
            return None;
        }
        match &self.source {
            Source::File { metadata, size, .. } => metadata.as_ref().map(Metadata::len).or(*size),
            Source::Trash { size, .. } => match size {
                TrashItemSize::Bytes(size) => Some(*size),
                TrashItemSize::Entries(_) => None,
            },
        }
    }

    /// Permission bits, where they are real.
    #[cfg(unix)]
    fn mode(&self) -> Option<u32> {
        use std::os::unix::fs::MetadataExt;
        if self.is_gvfs() {
            return None;
        }
        self.metadata().map(MetadataExt::mode)
    }

    #[cfg(not(unix))]
    fn mode(&self) -> Option<u32> {
        None
    }
}

/// State of one properties window.
pub struct Properties {
    entries: Vec<Entry>,
    /// Whether the name can be changed here, and with it the hidden attribute.
    can_rename: bool,
    pages: segmented_button::SingleSelectModel,
    /// The name as it is being typed.
    name: String,
    /// Why the typed name cannot be given.
    name_problem: Option<String>,
    /// Why the last change was not made.
    error: Option<String>,
    #[cfg(unix)]
    access: Option<Access>,
    count: Count,
    /// Belongs to the walk that is under way. Dropping it, as closing the window does, stops
    /// the walk.
    counting: Option<Controller>,
}

impl Properties {
    /// Whether an item has anything to show here.
    pub fn supports(item: &Item) -> bool {
        matches!(item.metadata, ItemMetadata::Trash { .. }) || item.path_opt().is_some()
    }

    /// `None` when none of `items` has anything to show. `fixed` items keep their names: the
    /// folder a tab is in would be renamed from under it.
    pub fn new<'a>(items: impl IntoIterator<Item = &'a Item>, fixed: bool) -> Option<Self> {
        let mut can_rename = !fixed;
        let entries: Vec<_> = items
            .into_iter()
            .filter_map(|item| {
                can_rename &= !item.is_mount_point;
                Entry::new(item)
            })
            .collect();
        let name = match entries.as_slice() {
            [] => return None,
            [entry] => match entry.path().and_then(Path::file_name) {
                Some(name) => name.to_str().map(ToOwned::to_owned),
                None => None,
            },
            _ => None,
        };

        let mut pages = segmented_button::SingleSelectModel::builder()
            .insert(|page| {
                page.text(fl!("properties-general"))
                    .data(Page::General)
                    .activate()
            })
            .build();
        // Whoever owns a file in the trash is not something to change there, and gvfs makes
        // the owner up.
        #[cfg(unix)]
        if entries.iter().all(|e| e.path().is_some() && !e.is_gvfs()) {
            pages
                .insert()
                .text(fl!("properties-permissions"))
                .data(Page::Permissions);
        }

        let mut properties = Self {
            can_rename: can_rename && name.is_some(),
            name: name.unwrap_or_default(),
            name_problem: None,
            error: None,
            entries,
            pages,
            #[cfg(unix)]
            access: None,
            count: Count::None,
            counting: None,
        };
        properties.metadata_changed();
        Some(properties)
    }

    pub fn title(&self) -> String {
        match self.entries.as_slice() {
            [entry] => fl!("window-properties", name = entry.name.as_str()),
            _ => fl!("properties"),
        }
    }

    /// Whether the window is about these very items.
    pub fn is_about(&self, other: &Self) -> bool {
        let paths = |properties: &Self| {
            properties
                .entries
                .iter()
                .map(|entry| entry.path().map(Path::to_path_buf))
                .collect::<Option<BTreeSet<_>>>()
        };
        paths(self).is_some_and(|this| paths(other).is_some_and(|other| this == other))
    }

    /// The only item, when the window is about one.
    fn single(&self) -> Option<&Entry> {
        match self.entries.as_slice() {
            [entry] => Some(entry),
            _ => None,
        }
    }

    /// Reads what may have changed since the list was. Files that answer slowly, as those on
    /// the network do, keep nobody waiting.
    pub fn refresh(&self) -> Task<Message> {
        let paths: Vec<PathBuf> = self
            .entries
            .iter()
            .filter_map(|entry| entry.path().map(Path::to_path_buf))
            .collect();
        if paths.is_empty() {
            return Task::none();
        }
        Task::future(async move {
            tokio::task::spawn_blocking(move || {
                paths
                    .into_iter()
                    .map(|path| {
                        let metadata = read_metadata(&path)
                            .inspect_err(|err| {
                                log::warn!("failed to read {}: {err}", path.display());
                            })
                            .ok();
                        (path, metadata)
                    })
                    .collect()
            })
            .await
            .unwrap_or_else(|err| {
                log::error!("failed to read metadata: {err}");
                Vec::new()
            })
        })
        .map(Message::Metadata)
    }

    /// Starts counting what is inside, when there is something to count and it can be.
    pub fn start_count(&mut self) -> Task<Message> {
        self.counting = None;
        self.count = Count::None;
        let Some(roots) = self.roots() else {
            return Task::none();
        };

        let owner = Controller::default();
        let controller = owner.clone();
        self.counting = Some(owner);
        self.count = Count::Running(TreeTotals::default());
        Task::stream(stream::channel(
            4,
            move |mut output: mpsc::Sender<_>| async move {
                let mut shown = Instant::now();
                let result = tree_totals(&roots, &controller, |totals| {
                    if shown.elapsed() >= COUNT_INTERVAL {
                        shown = Instant::now();
                        // A window that is behind does without this one.
                        _ = output.try_send(Message::Count(Count::Running(*totals)));
                    }
                })
                .await;
                match result {
                    Ok(totals) => _ = output.send(Message::Count(Count::Done(totals))).await,
                    Err(err) => log::debug!("counting stopped: {err}"),
                }
            },
        ))
    }

    /// Where counting starts from. `None` when a look at the items themselves is enough, or
    /// when one of the folders is not to be looked into, which leaves the sum unknown.
    fn roots(&self) -> Option<Vec<PathBuf>> {
        let any_dir = self.entries.iter().any(|entry| entry.is_dir);
        if !any_dir && (self.entries.len() == 1 || self.entries.iter().any(Entry::is_gvfs)) {
            return None;
        }
        self.entries
            .iter()
            .map(|entry| match &entry.source {
                Source::File {
                    path, walk: true, ..
                } => Some(path.clone()),
                _ => None,
            })
            .collect()
    }

    /// Total length of the files and the space they take on the disk, as far as known.
    fn sizes(&self) -> (Option<u64>, Option<u64>) {
        let (size, disk) = match self.count {
            Count::Running(totals) | Count::Done(totals) => (totals.size, Some(totals.disk)),
            Count::None => {
                let Some(size) = self.entries.iter().map(Entry::size).sum::<Option<u64>>() else {
                    return (None, None);
                };
                (
                    size,
                    self.single().and_then(Entry::metadata).and_then(disk_size),
                )
            }
        };
        let local = |entry: &Entry| {
            entry
                .metadata()
                .is_some_and(|metadata| matches!(FsKind::new(metadata), FsKind::Local))
        };
        // A server that does not tell the space taken leaves a zero there.
        let disk = disk.filter(|disk| {
            !self.entries.iter().any(Entry::is_gvfs)
                && (*disk > 0 || size == 0 || self.entries.iter().all(local))
        });
        (Some(size), disk)
    }

    pub fn update(&mut self, message: Message) -> Option<Command> {
        match message {
            Message::Count(count) => {
                if matches!(count, Count::Done(_)) {
                    self.counting = None;
                }
                self.count = count;
            }
            Message::DismissError => self.error = None,
            Message::Hidden(hidden) => {
                let name = self.name_when_hidden(hidden)?;
                return self.rename_to(&name);
            }
            Message::Metadata(read) => {
                for (path, new) in read {
                    for entry in &mut self.entries {
                        if let Source::File {
                            path: entry_path,
                            metadata,
                            ..
                        } = &mut entry.source
                            && *entry_path == path
                            && new.is_some()
                        {
                            metadata.clone_from(&new);
                        }
                    }
                }
                self.metadata_changed();
            }
            Message::Name(name) => {
                self.name = name;
                self.name_problem = self
                    .name_changed()
                    .then(|| rename_problem(self.single()?.path()?, &self.name))
                    .flatten();
            }
            Message::Page(entity) => self.pages.activate(entity),
            Message::Permissions(shift, bits) => {
                return self.set_modes(|mode| set_mode_part(mode, shift, bits));
            }
            Message::ReadOnly(read_only) => {
                return self.set_modes(|mode| {
                    if read_only {
                        mode & !OWNER_WRITE
                    } else {
                        mode | OWNER_WRITE
                    }
                });
            }
            Message::Rename => {
                if self.name_changed() && self.name_problem.is_none() {
                    return self.rename_to(&self.name.clone());
                }
            }
            Message::SetOpenWith(mime, id) => return Some(Command::SetOpenWith(mime, id)),
        }
        None
    }

    fn rename_to(&mut self, name: &str) -> Option<Command> {
        self.error = None;
        let from = self.single()?.path()?.to_path_buf();
        let to = from.with_file_name(name);
        Some(Command::Operations(vec![Operation::Rename { from, to }]))
    }

    fn set_modes(&mut self, change: impl Fn(u32) -> u32) -> Option<Command> {
        self.error = None;
        let operations: Vec<_> = self
            .entries
            .iter()
            .filter_map(|entry| {
                let old = entry.mode()?;
                let mode = change(old);
                (mode != old).then(|| Operation::SetPermissions {
                    path: entry.path().map(Path::to_path_buf).unwrap_or_default(),
                    mode,
                })
            })
            .collect();
        (!operations.is_empty()).then_some(Command::Operations(operations))
    }

    /// Takes note of a finished operation, started here or not. Returns whether it was about
    /// what the window shows, which then has to be read again.
    pub fn operation_done(&mut self, operation: &Operation) -> bool {
        match operation {
            Operation::Rename { from, to } => {
                let mut renamed = false;
                for entry in &mut self.entries {
                    let Source::File { path, .. } = &mut entry.source else {
                        continue;
                    };
                    let Ok(rest) = path.strip_prefix(from) else {
                        continue;
                    };
                    if rest.as_os_str().is_empty() {
                        *path = to.clone();
                        if let Some(name) = to.file_name() {
                            entry.name = name.to_string_lossy().into_owned();
                        }
                    } else {
                        // One of the folders above it.
                        *path = to.join(rest);
                    }
                    // The address of a network folder is not made of its path.
                    if !matches!(entry.source, Source::File { gvfs: true, .. }) {
                        entry.folder = entry.path().and_then(parent_text);
                    }
                    renamed = true;
                }
                if renamed {
                    self.revert_name();
                }
                renamed
            }
            Operation::SetPermissions { path, .. } => {
                self.entries.iter().any(|e| e.path() == Some(path))
            }
            _ => false,
        }
    }

    /// Whether the walk under way has to start again after a rename: it reads by the old path.
    pub fn is_counting(&self) -> bool {
        self.counting.is_some()
    }

    pub fn operation_failed(&mut self, error: String) {
        self.error = Some(error);
    }

    fn metadata_changed(&mut self) {
        #[cfg(unix)]
        {
            let mut access = Access::default();
            let all_known = self.entries.iter().all(|entry| {
                entry.metadata().is_some_and(|metadata| {
                    access.add(metadata);
                    true
                })
            });
            self.access = all_known.then_some(access);
        }
    }

    fn file_name(&self) -> Option<&str> {
        self.single()?.path()?.file_name()?.to_str()
    }

    fn name_changed(&self) -> bool {
        self.can_rename && self.file_name() != Some(self.name.as_str())
    }

    /// Puts back the name the file has. Returns whether another one was typed.
    pub fn revert_name(&mut self) -> bool {
        let changed = self.name_changed();
        self.name = self.file_name().unwrap_or_default().to_owned();
        self.name_problem = None;
        changed
    }

    /// What the file has to be called to be hidden or not. `None` when it cannot: a name of
    /// dots alone has nothing else to it.
    fn name_when_hidden(&self, hidden: bool) -> Option<String> {
        let name = self.file_name()?;
        if hidden {
            Some(format!(".{name}"))
        } else {
            let shown = name.trim_start_matches('.');
            (!shown.is_empty()).then(|| shown.to_owned())
        }
    }

    pub fn view<'a>(
        &'a self,
        mime_app_cache: &'a MimeAppCache,
        military_time: bool,
    ) -> Element<'a, Message> {
        let spacing = theme::spacing();

        // What does not scroll. It is there even when empty: a widget that comes and goes in
        // front of the scrollable would make it forget how far it was scrolled.
        let mut top = widget::column::with_capacity(2);
        if self.pages.iter().count() > 1 {
            top = top.push(widget::tab_bar::horizontal(&self.pages).on_activate(Message::Page));
        }
        if let Some(error) = &self.error {
            top = top.push(
                widget::container(widget::warning(error.as_str()).on_close(Message::DismissError))
                    .padding([spacing.space_s, spacing.space_m, 0, spacing.space_m]),
            );
        }

        let body = widget::column::with_capacity(4)
            .spacing(spacing.space_s)
            .padding([
                spacing.space_s,
                spacing.space_m,
                spacing.space_m,
                spacing.space_m,
            ]);
        let body = match self.pages.active_data::<Page>() {
            #[cfg(unix)]
            Some(Page::Permissions) => body.push_maybe(self.permissions_view()),
            _ => body
                .push(self.heading_view())
                .push(self.kind_view(mime_app_cache))
                .push_maybe(self.times_view(military_time))
                .push_maybe(self.attributes_view()),
        };

        widget::column::with_capacity(2)
            .push(top)
            .push(
                widget::scrollable(body)
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .into()
    }

    /// The icon and the name, which is edited in place.
    fn heading_view(&self) -> Element<'_, Message> {
        let spacing = theme::spacing();

        let mut name = widget::column::with_capacity(2).spacing(spacing.space_xxxs);
        if self.can_rename {
            let valid = self.name_changed() && self.name_problem.is_none();
            let input = widget::text_input("", self.name.as_str())
                .on_input(Message::Name)
                .on_submit_maybe(valid.then_some(|_| Message::Rename))
                .width(Length::Fill);
            let mut row = widget::row::with_capacity(2)
                .align_y(Alignment::Center)
                .spacing(spacing.space_xxs)
                .push(input);
            if self.name_changed() {
                row = row.push(
                    widget::button::standard(fl!("rename-confirm"))
                        .on_press_maybe(valid.then_some(Message::Rename)),
                );
            }
            name = name.push(row).push_maybe(
                self.name_problem
                    .as_ref()
                    // That an empty name will not do needs no words.
                    .filter(|_| !self.name.is_empty())
                    .map(|problem| widget::text::caption(problem.as_str())),
            );
        } else {
            let text = match self.single() {
                Some(entry) => entry.name.clone(),
                None => fl!("item-count", items = self.entries.len()),
            };
            name =
                name.push(widget::selectable_text::heading(text).wrapping(Wrapping::WordOrGlyph));
        }

        widget::row::with_capacity(2)
            .align_y(Alignment::Center)
            .spacing(spacing.space_s)
            .push_maybe(self.entries.first().map(|entry| {
                widget::icon::icon(entry.icon.clone())
                    .content_fit(ContentFit::Contain)
                    .size(ICON_SIZE)
            }))
            .push(name.width(Length::Fill))
            .into()
    }

    /// Type, place and size.
    fn kind_view<'a>(&'a self, mime_app_cache: &'a MimeAppCache) -> Element<'a, Message> {
        let mut section = widget::settings::section();

        let mut kinds = self
            .entries
            .iter()
            .map(|entry| crate::mime_icon::mime_description(&entry.mime))
            .collect::<BTreeSet<_>>();
        section = section.add(value_row(
            fl!("type-heading"),
            match (kinds.pop_first(), kinds.is_empty()) {
                (Some(kind), true) => kind,
                _ => fl!("properties-mixed-types"),
            },
        ));

        if let Some(first) = self.entries.first()
            && self
                .entries
                .iter()
                .all(|entry| entry.path().is_some() && entry.mime == first.mime)
        {
            section = section.add_maybe(open_with_row(
                &first.mime,
                mime_app_cache,
                Message::SetOpenWith,
            ));
        }

        if let Some(Some(folder)) = self.entries.first().map(|entry| entry.folder.as_ref())
            && self
                .entries
                .iter()
                .all(|entry| entry.folder.as_ref() == Some(folder))
        {
            let title = if self.entries.iter().all(|entry| entry.path().is_none()) {
                fl!("properties-original-location")
            } else {
                fl!("properties-location")
            };
            section = section.add(value_row(title, folder.clone()));
        }

        let (size, disk) = self.sizes();
        if let Some(size) = size {
            section = section.add(value_row(fl!("size"), format_size(size)));
        }
        if let Some(disk) = disk {
            section = section.add(value_row(fl!("properties-disk-size"), format_size(disk)));
        }
        section = section.add_maybe(self.contents_row());

        section.into()
    }

    /// How many files and folders there are in all, or that they are still being counted.
    fn contents_row(&self) -> Option<widget::Row<'_, Message, cosmic::Theme>> {
        let title = fl!("properties-contains");
        let totals = match self.count {
            Count::Running(totals) | Count::Done(totals) => totals,
            Count::None => {
                // The trash knows how many items a folder has at its top level.
                let Source::Trash {
                    size: TrashItemSize::Entries(entries),
                    ..
                } = self.single()?.source
                else {
                    return None;
                };
                return Some(value_row(title, fl!("item-count", items = entries)));
            }
        };

        // A folder is not one of the things inside it.
        let dirs = totals
            .dirs
            .saturating_sub(u64::from(self.single().is_some()));
        let mut text = format!(
            "{}, {}",
            fl!(
                "properties-files",
                label = cosmic::units::count(totals.files),
                count = totals.files
            ),
            fl!(
                "properties-folders",
                label = cosmic::units::count(dirs),
                count = dirs
            )
        );
        if totals.unreadable > 0 {
            text.push_str(", ");
            text.push_str(&fl!(
                "properties-unreadable",
                label = cosmic::units::count(totals.unreadable),
                count = totals.unreadable
            ));
        }
        // The sign of counting is a part of the value and keeps its place afterwards, so that
        // the text does not move when the counting ends.
        let sign: Element<_> = if matches!(self.count, Count::Running(_)) {
            widget::indeterminate_circular().size(COUNTING_SIZE).into()
        } else {
            widget::space::horizontal().width(COUNTING_SIZE).into()
        };
        let value = widget::row::with_capacity(2)
            .align_y(Alignment::Center)
            .spacing(theme::spacing().space_xs)
            .width(VALUE_WIDTH)
            .push(value_text(text).width(Length::Fill))
            .push(sign);
        Some(row_with_value(title, value.into()))
    }

    fn times_view(&self, military_time: bool) -> Option<Element<'_, Message>> {
        let entry = self.single()?;
        let date_time_formatter = date_time_formatter(military_time);
        let time_formatter = time_formatter(military_time);
        let mut rows = Vec::with_capacity(3);
        let mut add = |title: String, time: Option<SystemTime>| {
            // A filesystem that keeps no such time gives the beginning of the epoch.
            if let Some(time) = time.filter(|time| *time > SystemTime::UNIX_EPOCH) {
                let text = format_time(time, &date_time_formatter, &time_formatter).to_string();
                rows.push(value_row(title, text));
            }
        };

        match &entry.source {
            Source::File {
                metadata, modified, ..
            } => {
                let metadata = metadata.as_ref();
                add(
                    fl!("properties-created"),
                    metadata.and_then(|metadata| metadata.created().ok()),
                );
                add(
                    fl!("modified"),
                    metadata
                        .and_then(|metadata| metadata.modified().ok())
                        .or(*modified),
                );
                add(
                    fl!("properties-accessed"),
                    metadata.and_then(|metadata| metadata.accessed().ok()),
                );
            }
            Source::Trash { deleted, .. } => add(fl!("properties-deleted"), *deleted),
        }

        (!rows.is_empty()).then(|| widget::settings::section().extend(rows).into())
    }

    fn attributes_view(&self) -> Option<Element<'_, Message>> {
        let entry = self.single()?;
        let name = self.file_name()?;
        let mut section = widget::settings::section();

        if let Some(mode) = entry.mode() {
            section = section.add(
                widget::settings::item::builder(fl!("properties-read-only"))
                    .toggler(mode & OWNER_WRITE == 0, Message::ReadOnly),
            );
        }

        let hidden = name.starts_with('.');
        let new_name = self.name_when_hidden(!hidden).filter(|_| self.can_rename);
        let mut item = widget::settings::item::builder(fl!("properties-hidden"));
        if let Some(new_name) = &new_name {
            item = item.description(fl!("properties-hidden-rename", name = new_name.as_str()));
        }
        section = section.add(item.toggler_maybe(hidden, new_name.map(|_| Message::Hidden)));

        Some(section.into())
    }

    #[cfg(unix)]
    fn permissions_view(&self) -> Option<Element<'_, Message>> {
        let rows = self.access.as_ref()?.rows(Message::Permissions);
        Some(widget::settings::section().extend(rows).into())
    }
}

/// A row with a value that can be selected and copied. The values of all rows start at one
/// line, and a long path takes as many lines as it needs.
fn value_row<'a>(title: String, value: String) -> widget::Row<'a, Message, cosmic::Theme> {
    row_with_value(title, value_text(value).width(VALUE_WIDTH).into())
}

fn value_text<'a>(value: String) -> widget::SelectableText<'a> {
    widget::selectable_text::body(value).wrapping(Wrapping::WordOrGlyph)
}

/// The value has to be `VALUE_WIDTH` wide.
fn row_with_value<'a>(
    title: String,
    value: Element<'a, Message>,
) -> widget::Row<'a, Message, cosmic::Theme> {
    widget::settings::item_row(vec![
        widget::text::body(title)
            .wrapping(Wrapping::Word)
            .width(Length::FillPortion(2))
            .into(),
        value,
    ])
}

/// As the list reads it: a link stands for what it leads to, unless that is gone.
fn read_metadata(path: &Path) -> std::io::Result<Metadata> {
    fs::metadata(path).or_else(|_| fs::symlink_metadata(path))
}

fn parent_text(path: &Path) -> Option<String> {
    path.parent().map(|parent| parent.display().to_string())
}

/// The address of the folder a network file lies in, without the escapes of a URI.
fn parent_uri_text(uri: &str) -> Option<String> {
    #[cfg(feature = "gvfs")]
    {
        use gio::prelude::FileExt;
        gio::File::for_uri(uri)
            .parent()
            .map(|parent| parent.parse_name().to_string())
    }
    #[cfg(not(feature = "gvfs"))]
    {
        uri.trim_end_matches('/')
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_owned())
    }
}

#[cfg(unix)]
fn disk_size(metadata: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    // `st_blocks` is in units of 512 bytes whatever the filesystem.
    Some(metadata.blocks() * 512)
}

#[cfg(not(unix))]
fn disk_size(_metadata: &Metadata) -> Option<u64> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::config::IconSizes;
    use crate::item::item_from_path;
    use std::os::unix::fs::PermissionsExt;

    fn item(path: &Path) -> Item {
        item_from_path(path, IconSizes::default()).unwrap()
    }

    fn properties(paths: &[&Path]) -> Properties {
        let items: Vec<_> = paths.iter().map(|path| item(path)).collect();
        Properties::new(&items, false).expect("files have properties")
    }

    fn operations(command: Option<Command>) -> Vec<Operation> {
        match command {
            Some(Command::Operations(operations)) => operations,
            other => panic!("expected operations, got {other:?}"),
        }
    }

    /// The new path of the only rename asked for.
    fn renamed_to(command: Option<Command>) -> PathBuf {
        match operations(command).as_slice() {
            [Operation::Rename { to, .. }] => to.clone(),
            other => panic!("expected a rename, got {other:?}"),
        }
    }

    #[test]
    fn one_file_needs_no_walk() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, vec![1; 5000]).unwrap();

        let properties = properties(&[&file]);

        assert_eq!(properties.roots(), None);
        let metadata = fs::metadata(&file).unwrap();
        assert_eq!(properties.sizes(), (Some(5000), disk_size(&metadata)));
    }

    #[test]
    fn a_folder_and_several_files_are_walked() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();

        assert_eq!(
            properties(&[dir.path()]).roots(),
            Some(vec![dir.path().to_path_buf()])
        );
        assert_eq!(properties(&[&a, &b]).roots(), Some(vec![a, b]));
    }

    #[test]
    fn a_folder_that_is_not_looked_into_has_no_size() {
        let dir = tempfile::tempdir().unwrap();
        let mut folder = item(dir.path());
        folder.dir_size = DirSize::NotDirectory;

        let properties = Properties::new([&folder], false).unwrap();

        assert_eq!(properties.roots(), None);
        assert_eq!(properties.sizes(), (None, None));
        assert!(properties.contents_row().is_none());
    }

    #[test]
    fn hiding_is_a_dot_in_front_of_the_name() {
        let dir = tempfile::tempdir().unwrap();
        let (shown, hidden) = (dir.path().join("file"), dir.path().join("..file"));
        fs::write(&shown, "").unwrap();
        fs::write(&hidden, "").unwrap();

        assert_eq!(
            renamed_to(properties(&[&shown]).update(Message::Hidden(true))),
            dir.path().join(".file")
        );
        assert_eq!(
            renamed_to(properties(&[&hidden]).update(Message::Hidden(false))),
            shown
        );
    }

    #[test]
    fn a_name_of_dots_stays_hidden() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("...");
        fs::write(&file, "").unwrap();

        assert!(
            properties(&[&file])
                .update(Message::Hidden(false))
                .is_none()
        );
    }

    #[test]
    fn read_only_is_the_write_bit_of_the_owner() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        let mode_after = |mode: u32, read_only: bool| {
            fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
            let command = properties(&[&file]).update(Message::ReadOnly(read_only));
            match operations(command).as_slice() {
                [Operation::SetPermissions { path, mode }] => {
                    assert_eq!(*path, file);
                    mode & 0o7777
                }
                other => panic!("expected one change, got {other:?}"),
            }
        };

        assert_eq!(mode_after(0o664, true), 0o464);
        assert_eq!(mode_after(0o444, false), 0o644);
    }

    #[test]
    fn permissions_change_only_where_they_differ() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        for (file, mode) in [(&a, 0o644), (&b, 0o600)] {
            fs::write(file, "").unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(mode)).unwrap();
        }

        let command =
            properties(&[&a, &b]).update(Message::Permissions(crate::tab::MODE_SHIFT_OTHER, 0));

        match operations(command).as_slice() {
            [Operation::SetPermissions { path, mode }] => {
                assert_eq!((path, mode & 0o7777), (&a, 0o640));
            }
            other => panic!("expected one change, got {other:?}"),
        }
    }

    #[test]
    fn a_name_in_use_cannot_be_submitted() {
        let dir = tempfile::tempdir().unwrap();
        let (file, taken) = (dir.path().join("file"), dir.path().join("taken"));
        fs::write(&file, "").unwrap();
        fs::write(&taken, "").unwrap();
        let mut properties = properties(&[&file]);

        properties.update(Message::Name("taken".into()));
        assert!(properties.name_problem.is_some());
        assert!(properties.update(Message::Rename).is_none());

        properties.update(Message::Name("free".into()));
        assert_eq!(
            renamed_to(properties.update(Message::Rename)),
            dir.path().join("free")
        );

        assert!(properties.revert_name());
        assert!(!properties.revert_name());
        assert!(properties.update(Message::Rename).is_none());
    }

    #[test]
    fn the_window_follows_a_rename() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        let file = folder.join("file");
        fs::create_dir(&folder).unwrap();
        fs::write(&file, "").unwrap();
        let mut properties = properties(&[&file]);

        let new_file = folder.join("new");
        assert!(properties.operation_done(&Operation::Rename {
            from: file.clone(),
            to: new_file.clone(),
        }));
        assert_eq!(properties.entries[0].path(), Some(new_file.as_path()));
        assert_eq!(properties.name, "new");
        assert_eq!(properties.title(), fl!("window-properties", name = "new"));

        let new_folder = dir.path().join("moved");
        assert!(properties.operation_done(&Operation::Rename {
            from: folder,
            to: new_folder.clone(),
        }));
        assert_eq!(
            properties.entries[0].path(),
            Some(new_folder.join("new").as_path())
        );
        assert_eq!(
            properties.entries[0].folder,
            Some(new_folder.display().to_string())
        );

        // Another file is none of its business.
        assert!(!properties.operation_done(&Operation::Rename {
            from: file,
            to: dir.path().join("elsewhere"),
        }));
    }

    #[test]
    fn the_folder_of_the_tab_keeps_its_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut properties = Properties::new([&item(dir.path())], true).unwrap();

        properties.update(Message::Name("other".into()));

        assert!(!properties.name_changed());
        assert!(properties.update(Message::Rename).is_none());
    }
}
