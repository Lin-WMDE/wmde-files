wmde-files = Files
comment = File manager for the WMDE desktop
keywords = Folder;Manager;WMDE;
empty-folder = Empty folder
empty-folder-hidden = Empty folder (has hidden items)
searching-network = Searching the network...
no-results = No results found
filesystem = Filesystem
home = Home
networks = Network
# Sidebar group headers
devices = Devices
# Hint of a fixed drive row, under its mount point
drive-space = { $free } free of { $total }
browse-network = Browse network
notification-in-progress = File operations are in progress
trash = Trash
recents = Recents
undo = Undo
today = Today

# Desktop view options
desktop-view-options = Desktop view options...
window-view-options = Desktop view options
window-preview = Preview
show-on-desktop = Show on Desktop
desktop-folder-content = Desktop folder content
mounted-drives = Mounted drives
trash-folder-icon = Trash folder icon
icon-size-and-spacing = Icon size and spacing
icon-size = Icon size
grid-spacing = Grid spacing

# List view
name = Name
modified = Modified
trashed-on = Trashed
size = Size
# WMDE: the Size column of a folder, its number of children.
item-count = {$items} {$items ->
    [one] item
    *[other] items
}

# WMDE: the pause and resume buttons of an operation block in the operations window.
pause = Pause
resume = Resume

# Dialogs

## Compress Dialog
create-archive = Create archive

## Copy To Dialog
copy-to-title = Select copy destination
copy-to-button-label = Copy

## Extract Dialog
extract-password-required = Password required
extract-to = Extract To...
extract-to-title = Extract to folder

## Empty Trash Dialog
empty-trash = Empty trash
empty-trash-title = Empty trash?
empty-trash-warning = Items in the Trash folder will be permanently deleted

## Mount Error Dialog
mount-error = Unable to access drive

## Move To Dialog
move-to-title = Select move destination
move-to-button-label = Move

## New File/Folder Dialog
create-new-file = Create new file
create-new-folder = Create new folder
file-name = File name
folder-name = Folder name
file-already-exists = A file with that name already exists
folder-already-exists = A folder with that name already exists
name-hidden = Names starting with "." will be hidden
name-invalid = Name cannot be "{$filename}"
name-no-slashes = Name cannot contain slashes

## Open/Save Dialog
cancel = Cancel
create = Create
open = Open
open-file = Open file
open-folder = Open folder
open-in-new-tab = Open in new tab
open-in-new-window = Open in new window
open-item-location = Open item location
open-multiple-files = Open multiple files
open-multiple-folders = Open multiple folders
save = Save
save-file = Save file

## Open With Dialog
open-with-title = How do you want to open "{$name}"?
browse-store = Browse {$store}
other-apps = Other applications
related-apps = Related applications
context-action = Context action
context-action-confirm-title = Run "{$name}"?
context-action-confirm-warning = This will run on {$items} {$items ->
    [one] item
    *[other] items
  }.
run = Run

## Permanently delete Dialog
selected-items = The {$items} selected items
permanently-delete-question = Permanently delete?
delete = Delete
permanently-delete-warning = {$target} will be permanently deleted. This action can't be undone.

## Rename Dialog
rename-file = Rename file
rename-folder = Rename folder
rename-confirm = Rename

## Change Sidebar Label Dialog
sidebar-label = Sidebar label

## Replace Dialog
replace = Replace
replace-title = "{$filename}" already exists in this location
replace-warning = Do you want to replace it with the one you are saving? Replacing it will overwrite its content.
replace-warning-operation = Do you want to replace it? Replacing it will overwrite its content.
original-file = Original file
replace-with = Replace with
apply-to-all = Apply to all
keep-both = Keep both
skip = Skip

## Set as Executable and Launch Dialog
set-executable-and-launch = Set as executable and launch
set-executable-and-launch-description = Do you want to set "{$name}" as executable and launch it?
set-and-launch = Set and launch

## Metadata Dialog
open-with = Open with
owner = Owner
group = Group
other = Other
mixed = Mixed
### Mode 0
none = None
### Mode 1 (unusual)
execute-only = Execute-only
### Mode 2 (unusual)
write-only = Write-only
### Mode 3 (unusual)
write-execute = Write and execute
### Mode 4
read-only = Read-only
### Mode 5
read-execute = Read and execute
### Mode 6
read-write = Read and write
### Mode 7
read-write-execute = Read, write, and execute

## Favorite Path Error Dialog
favorite-path-error = Error opening directory
favorite-path-error-description =
    Unable to open "{$path}"
    "{$path}" might not exist or you might not have permission to open it

    Would you like to remove it from the sidebar?
remove = Remove
keep = Keep

# Context Pages

## About
repository = Repository
support = Support

## Add Network Drive
add-network-drive = Add network drive
recent-servers = Recent servers
network-refresh = Refresh
open-web-interface = Open web interface
copy-address = Copy address
type-heading = Type
device-computer = Computer
device-printer = Printer
device-scanner = Scanner
device-other = Other
address = Address
device-web-interface = Web interface: {$url}
connect = Connect
connect-anonymously = Connect anonymously
connecting = Connecting...
domain = Domain
enter-server-address = Enter server address
network-drive-description =
    Server addresses include a protocol prefix and address.
    Examples: ssh://192.168.0.1, ftp://[2001:db8::1]
### Make sure to keep the comma which separates the columns
network-drive-schemes =
    Available protocols,Prefix
    AppleTalk,afp://
    File Transfer Protocol,ftp:// or ftps://
    Network File System,nfs://
    Server Message Block,smb://
    SSH File Transfer Protocol,sftp:// or ssh://
    WebDAV,dav:// or davs://
network-drive-error = Unable to access network drive
password = Password
remember-password = Remember password
try-again = Try again
username = Username

## Operations
# WMDE: the file operations window, which replaced the window footer.
window-operations = File operations
operations-percent = {$percent}% complete
operations-rate = {$rate}/s
operations-rate-remaining = {$rate}/s - {$time} left
operations-items = {$done} of {$total} items
operations-items-size = {$done} of {$total} items ({$size})
operations-cancel-title = Cancel all operations?
operations-cancel-body = Whatever has already been copied or moved stays where it is.
operations-cancel-confirm = Cancel all
operations-cancel-dismiss = Keep going
time-hours = {$value} h
time-minutes = {$value} min
time-seconds = {$value} s
cancelled = Cancelled
edit-history = Edit history
history = History...
no-history = No items in history.
pending = Pending
progress = {$percent}%
progress-cancelled = {$percent}%, cancelled
progress-failed = {$percent}%, failed
progress-paused = {$percent}%, paused
failed = Failed
complete = Complete
compressing = Compressing {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}" ({$progress})...
compressed = Compressed {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}"
copy_noun = Copy
pasted-image = Pasted Image
pasted-text = Pasted Text
pasted-video = Pasted Video
creating = Creating "{$name}" in "{$parent}"
created = Created "{$name}" in "{$parent}"
copying = Copying {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}" ({$progress})...
copied = Copied {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}"
deleting = Deleting {$items} {$items ->
        [one] item
        *[other] items
    } from {trash} ({$progress})...
deleted = Deleted {$items} {$items ->
        [one] item
        *[other] items
    } from {trash}
emptying-trash = Emptying {trash} ({$progress})...
emptied-trash = Emptied {trash}
extracting = Extracting {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}" ({$progress})...
extracted = Extracted {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}"
setting-executable-and-launching = Setting "{$name}" as executable and launching
set-executable-and-launched = Set "{$name}" as executable and launched
setting-permissions = Setting permissions for "{$name}" to {$mode}
set-permissions = Set permissions for "{$name}" to {$mode}
moving = Moving {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}" ({$progress})...
moved = Moved {$items} {$items ->
        [one] item
        *[other] items
    } from "{$from}" to "{$to}"
permanently-deleting = Permanently deleting {$items} {$items ->
        [one] item
        *[other] items
    }
permanently-deleted = Permanently deleted {$items} {$items ->
        [one] item
        *[other] items
    }
removing-from-recents = Removing {$items} {$items ->
        [one] item
        *[other] items
    } from {recents}
removed-from-recents = Removed {$items} {$items ->
        [one] item
        *[other] items
    } from {recents}
renaming = Renaming "{$from}" to "{$to}"
renamed = Renamed "{$from}" to "{$to}"
restoring = Restoring {$items} {$items ->
        [one] item
        *[other] items
    } from {trash} ({$progress})...
restored = Restored {$items} {$items ->
        [one] item
        *[other] items
    } from {trash}
restore-failed = Could not restore "{$name}" to "{$folder}": {$error}
unknown-folder = unknown folder

## Open with
menu-open-with = Open with...
default-app = {$name} (default)
search-application = Search by app name

## Show details
show-details = Show details...
type = Type: {$mime}
items = Items: {$items}
item-size = Size: {$size}
item-created = Created: {$created}
item-modified = Modified: {$modified}
item-accessed = Accessed: {$accessed}
calculating = Calculating...
checksum = {$kind} checksum
calculate = Calculate
error = Error

## Settings
settings = Settings
single-click = Single click to open
show-recents = Recents folder in the sidebar
automount = Mount removable drives when plugged in
automount-connected = Removable drive connected

### Appearance
appearance = Appearance
theme = Theme
match-desktop = Match desktop
dark = Dark
light = Light

### Type to search
type-to-search = Type to search
type-to-search-recursive = Searches the current folder and all subfolders
type-to-search-enter-path = Enters the path to the directory or file
type-to-search-select = Selects the first matching file or folder

# Context menu
add-to-sidebar = Add to sidebar
clear-recents-history = Clear Recents history
compress = Compress...
copy-to = Copy to...
delete-permanently = Delete permanently
eject = Eject
extract-here = Extract
new-file = New file...
new-folder = New folder...
open-in-terminal = Open in terminal
move-to = Move to...
move-to-trash = Move to trash
restore-from-trash = Restore from trash
remove-from-sidebar = Remove from sidebar
change-sidebar-label = Change sidebar label
sort-by-name = Sort by name
sort-by-modified = Sort by modified
sort-by-size = Sort by size
sort-by-trashed = Sort by delete time
sort-by-type = Sort by type
remove-from-recents = Remove from recents

## Desktop
change-wallpaper = Change wallpaper...
desktop-appearance = Desktop appearance...
display-settings = Display settings...

# Menu

## File
file = File
new-tab = New tab
new-window = New window
reload-folder = Reload folder
rename = Rename...
close-tab = Close tab
quit = Quit

## Edit
edit = Edit
cut = Cut
copy = Copy
copy-path = Copy path
paste = Paste
select-all = Select all

## View
zoom-in = Zoom in
default-size = Default size
zoom-out = Zoom out
view = View
grid-view = Icons
list-view = Details
show-hidden-files = Show hidden files
list-directories-first = List directories first
menu-settings = Settings...

## Sort
sort = Sort
sort-a-z = A-Z
sort-z-a = Z-A
sort-newest-first = Newest first
sort-oldest-first = Oldest first
sort-smallest-to-largest = Smallest to largest
sort-largest-to-smallest = Largest to smallest

# WMDE additions (Win11-style chrome)
search = Search
search-placeholder = Search { $name }
search-title = Search "{ $term }": { $name }
status-items =
    { $items } { $items ->
        [one] item
       *[other] items
    }
status-selected = { $selected } selected
status-disk = { $total } | { $used } used | { $free } free

## Tooltips for icon-only buttons (address row, details pane, file chooser)
previous-item = Previous item
next-item = Next item
go-back = Back
go-forward = Forward
go-up = Up
cancel-edit = Cancel editing
clear-search = Clear search

## WMDE: file chooser
wmde-open-title = Open
wmde-file-not-found = File not found. Check the file name and try again.
folder-access-denied = You do not have access to this folder

## WMDE: failed file operations
failed-operation = Operation failed
failed-operations = Operations failed
error-permission-denied = You do not have permission to do this
error-read-only-filesystem = The filesystem is read-only
error-not-found = The file or folder was not found
error-name-too-long = The name is too long

## WMDE: properties window
properties = Properties
window-properties = Properties: { $name }
properties-general = General
properties-permissions = Permissions
properties-mixed-types = Different types
properties-location = Location
properties-original-location = Original location
properties-disk-size = Size on disk
properties-contains = Contains
properties-files =
    { $label } { $count ->
        [one] file
       *[other] files
    }
properties-folders =
    { $label } { $count ->
        [one] folder
       *[other] folders
    }
properties-unreadable =
    { $label } { $count ->
        [one] item
       *[other] items
    } could not be read
properties-created = Created
properties-accessed = Accessed
properties-deleted = Deleted
properties-read-only = Read-only
properties-hidden = Hidden
properties-hidden-rename = The name will change to "{ $name }"

## WMDE: the Help menu
menu-help = Help
report-problem = Report a problem
about = About
