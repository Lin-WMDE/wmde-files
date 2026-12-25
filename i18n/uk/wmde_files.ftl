wmde-files = Файли
empty-folder = Порожня тека
empty-folder-hidden = Порожня тека (містить приховані елементи)
searching-network = Пошук у мережі...
filesystem = Файлова система
home = Домівка
# Sidebar group headers
devices = Пристрої
# Hint of a fixed drive row, under its mount point
drive-space = { $free } вільно з { $total }
browse-network = Огляд мережі
trash = Смітник
recents = Нещодавні
undo = Скасувати
# List view
name = Назва
modified = Змінено
size = Розмір
# WMDE: the Size column of a folder, its number of children.
item-count =
    { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    }

# Dialogs


## Empty Trash Dialog

empty-trash = Спорожнити смітник
empty-trash-warning = Елементи зі смітника будуть остаточно видалені

## New File/Folder Dialog

create-new-file = Створити новий файл
create-new-folder = Створити нову теку
file-name = Назва файлу
folder-name = Назва теки
file-already-exists = Файл з такою назвою вже існує
folder-already-exists = Тека з такою назвою вже існує
name-hidden = Назви, що починаються з «.», приховано
name-invalid = Назва не може бути «{ $filename }»
name-no-slashes = Назва не може містити скісні риски

## Open/Save Dialog

cancel = Скасувати
open = Відкрити
open-file = Відкрити файл
open-folder = Відкрити теку
open-in-new-tab = Відкрити в новій вкладці
open-in-new-window = Відкрити в новому вікні
open-multiple-files = Відкрити кілька файлів
open-multiple-folders = Відкрити кілька тек
save = Зберегти
save-file = Зберегти файл

## Rename Dialog

rename-file = Перейменувати файл
rename-folder = Перейменувати теку

## Replace Dialog

replace = Замінити
replace-title = «{ $filename }» вже існує в цій теці
replace-warning = Бажаєте замінити файл тим, що зберігаєте? Після заміни його вміст буде перезаписано.
replace-warning-operation = Бажаєте замінити його? Це перезапише його вміст.
original-file = Початковий файл
replace-with = Замінити на
apply-to-all = Застосувати до всіх
keep-both = Залишити обидва
skip = Пропустити

# Context Pages


## About


## Operations
# WMDE: the file operations window, which replaced the window footer.
window-operations = Файлові операції
operations-percent = {$percent}% завершено
operations-rate = {$rate}/с
operations-rate-remaining = {$rate}/с - залишилось {$time}
operations-items = Елементів: {$done} з {$total}
operations-items-size = Елементів: {$done} з {$total} ({$size})
operations-cancel-title = Скасувати всі операції?
operations-cancel-body = Те, що вже скопійовано чи перенесено, залишиться на місці.
operations-cancel-confirm = Скасувати всі
operations-cancel-dismiss = Продовжити
time-hours = {$value} год
time-minutes = {$value} хв
time-seconds = {$value} с

edit-history = Історія дій
history = Історія...
no-history = Історія порожня.
pending = Очікується
failed = Не виконано
complete = Завершено
copy_noun = копія
creating = Створення «{ $name }» в «{ $parent }»
created = Створено «{ $name }» в «{ $parent }»
copying =
    Копіювання { $items } { $items ->
        [one] елемента
       *[other] елементів
    } з «{ $from }» до «{ $to }» ({ $progress })...
copied =
    Скопійовано { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } з «{ $from }» в «{ $to }»
emptying-trash = Спорожнення { trash } ({ $progress })...
emptied-trash = Спорожнено { trash }
moving =
    Переміщення { $items } { $items ->
        [one] елемента
       *[other] елементів
    } з «{ $from }» до «{ $to }» ({ $progress })...
moved =
    Переміщено { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } з «{ $from }» в «{ $to }»
renaming = Перейменування «{ $from }» на «{ $to }»
renamed = Перейменовано «{ $from }» на «{ $to }»
restoring =
    Відновлення { $items } { $items ->
        [one] елемента
       *[other] елементів
    } зі смітника ({ $progress })...
restored =
    Відновлено { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } зі смітника
restore-failed = Не вдалося відновити «{ $name }» до «{ $folder }»: { $error }
unknown-folder = невідома тека

## Open with

menu-open-with = Відкрити за допомогою...
default-app = { $name } (звичайний)

## Properties


## Settings

settings = Налаштування

### Appearance

appearance = Вигляд
theme = Тема
match-desktop = Підігнати під стільницю
dark = Темна
light = Світла
# Context menu
add-to-sidebar = Додати до бічної панелі
new-file = Новий файл...
new-folder = Нова тека...
open-in-terminal = Відкрити у терміналі
move-to-trash = Пересунути до смітника
restore-from-trash = Відновити зі смітника
remove-from-sidebar = Вилучити з бічної панелі
sort-by-name = Упорядкувати за назвою
sort-by-modified = Упорядкувати за зміною
sort-by-size = Упорядкувати за розміром

# Menu


## File

file = Файл
new-tab = Нова вкладка
new-window = Нове вікно
rename = Перейменувати...
close-tab = Закрити вкладку
quit = Завершити

## Edit

edit = Редагувати
cut = Вирізати
copy = Копіювати
paste = Вставити
select-all = Вибрати все

## View

zoom-in = Збільшити
default-size = Стандартний розмір
zoom-out = Зменшити
view = Вид
grid-view = Значки
list-view = Таблиця
show-hidden-files = Показати приховані файли
list-directories-first = Теки спочатку
menu-settings = Налаштування...
repository = Репозиторій
support = Підтримка
remove = Вилучити
cancelled = Скасовані
no-results = Нічого не знайдено
networks = Мережа
notification-in-progress = Триває обробка файлів
today = Сьогодні
desktop-view-options = Параметри вигляду стільниці...
window-view-options = Параметри вигляду стільниці
window-preview = Перегляд
show-on-desktop = Показувати на стільниці
desktop-folder-content = Вміст теки Стільниця
mounted-drives = Змонтовані диски
trash-folder-icon = Піктограма Смітника
icon-size-and-spacing = Розмір піктограм і відстань між ними
icon-size = Розмір піктограм
grid-spacing = Відстань між піктограмами
trashed-on = У смітнику
pause = Призупинити
resume = Продовжити
create-archive = Створити архів
extract-password-required = Потрібен пароль
extract-to = Розпакувати до...
extract-to-title = Розпакувати до теки
mount-error = Доступ до диска відсутній
create = Створити
open-item-location = Відкрити розташування елемента
open-with-title = Як ви бажаєте відкрити «{ $name }»?
browse-store = Переглянути { $store }
other-apps = Інші застосунки
related-apps = Повʼязані застосунки
permanently-delete-question = Остаточно видалити?
delete = Видалити
permanently-delete-warning = { $target } буде остаточно видалено. Цю дію не можна скасувати.
set-executable-and-launch = Зробити виконуваним і запустити
set-executable-and-launch-description = Бажаєте зробити «{ $name }» виконуваним і запустити його?
set-and-launch = Зробити і запустити
open-with = Відкрити за допомогою
owner = Власник
group = Група
other = Інші
none = Немає прав
execute-only = Тільки виконання
write-only = Тільки запис
write-execute = Запис і виконання
read-only = Тільки перегляд
read-execute = Перегляд і виконання
read-write = Перегляд і запис
read-write-execute = Перегляд, запис і виконання
favorite-path-error = Помилка при відкритті каталогу
favorite-path-error-description =
    Не вдалося відкрити «{ $path }»
    «{ $path }» можливо не існує або у вас немає прав на відкриття

    Вилучити з бічної панелі?
keep = Залишити
add-network-drive = Додати мережевий диск
recent-servers = Нещодавні сервери
network-refresh = Оновити
open-web-interface = Відкрити веб-інтерфейс
copy-address = Копіювати адресу
type-heading = Тип
device-computer = Компʼютер
device-printer = Принтер
device-scanner = Сканер
device-other = Інше
address = Адреса
device-web-interface = Веб-інтерфейс: { $url }
connect = Зʼєднати
connect-anonymously = Зʼєднатись анонімно
connecting = Зʼєднання…
domain = Домен
enter-server-address = Введіть адресу сервера
network-drive-description =
    Серверні адреси містять префікс протоколу і саму адресу.
    Наприклад: ssh://192.168.0.1, ftp://[2001:db8::1]
network-drive-schemes =
    Доступні протоколи,Префікс
    AppleTalk,afp://
    Протокол Передавання Файлів,ftp:// або ftps://
    Мережева Файлова Система,nfs://
    Серверний Блок Повідомлень,smb://
    Протокол Передавання Файлів SSH,sftp:// або ssh://
    WebDAV,dav:// або davs://
network-drive-error = Доступ до мережевого диска відсутній
password = Пароль
remember-password = Запамʼятати пароль
try-again = Спробувати знову
username = Імʼя користувача
progress = { $percent }%
progress-cancelled = { $percent }%, скасовано
progress-failed = { $percent }%, не вдалося
progress-paused = { $percent }%, призупинено
compressing =
    Стиснення { $items } { $items ->
        [one] елемента
       *[other] елементів
    } з «{ $from }» до «{ $to }» ({ $progress })...
compressed =
    Стиснуто { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } з «{ $from }» до «{ $to }»
deleting =
    Видалення { $items } { $items ->
        [one] елемента
       *[other] елементів
    } з { trash } ({ $progress })...
deleted =
    Видалено { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементи
    } з { trash }
extracting =
    Розпакування { $items } { $items ->
        [one] елемента
       *[other] елементів
    } з «{ $from }» до «{ $to }» ({ $progress })...
extracted =
    Розпаковано { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } з «{ $from }» в «{ $to }»
setting-executable-and-launching = Надання «{ $name }» прав на виконання та запуск
set-executable-and-launched = «{ $name }» надано права на виконання і відкрито
selected-items = Вибрані { $items } елементи
setting-permissions = Надання прав { $mode } для «{ $name }»
set-permissions = Надано права { $mode } для «{ $name }»
show-details = Показати подробиці...
type = Тип: { $mime }
items = Елементів: { $items }
item-size = Розмір: { $size }
item-created = Створено: { $created }
item-modified = Змінено: { $modified }
item-accessed = Дата доступу: { $accessed }
calculating = Обчислення...
single-click = Відкривати одним клацанням
type-to-search = Введіть для пошуку
type-to-search-recursive = Шукає у поточній теці та всіх підтеках
type-to-search-enter-path = Вводить шлях до каталогу або файлу
compress = Стиснути...
delete-permanently = Остаточно видалити
eject = Безпечно вилучити
extract-here = Розпакувати
sort-by-trashed = Упорядкувати за часом видалення
sort-by-type = Упорядкувати за типом
remove-from-recents = Вилучити з нещодавніх
change-wallpaper = Змінити зображення тла...
desktop-appearance = Вигляд стільниці...
display-settings = Налаштування дисплея...
reload-folder = Оновити теку
sort = Упорядкувати
sort-a-z = А-Я
sort-z-a = Я-А
sort-newest-first = Спочатку найновіші
sort-oldest-first = Спочатку найстаріші
sort-smallest-to-largest = Від найменшого до найбільшого
sort-largest-to-smallest = Від найбільшого до найменшого
permanently-deleting =
    Остаточне вилучення { $items } { $items ->
        [one] елемента
       *[other] елементів
    }
permanently-deleted =
    Остаточно вилучено { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    }
removing-from-recents =
    Вилучення { $items } { $items ->
        [one] елемента
       *[other] елементів
    } з { recents }
removed-from-recents =
    Вилучено { $items } { $items ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } з { recents }
empty-trash-title = Спорожнити смітник?
type-to-search-select = Вибирає перший відповідний файл або теку
pasted-image = Вставлене зображення
pasted-text = Вставлений текст
pasted-video = Вставлене видиво
copy-to-button-label = Копіювати
move-to-button-label = Перемістити
copy-to = Копіювати до…
move-to = Перемістити до…
copy-to-title = Виберіть місце призначення
move-to-title = Виберіть місце призначення
comment = Менеджер файлів для середовища WMDE
keywords = Тека;Папка;Провідник;Менеджер;Каталог;WMDE;
show-recents = Тека «Нещодавні» на бічній панелі
automount = Автоматично підключати знімні диски
automount-connected = Знімний диск підключено
copy-path = Копіювати шлях
clear-recents-history = Очистити нещодавні
context-action-confirm-title = Запустити «{ $name }»?
run = Виконати
context-action-confirm-warning =
    Запуститься для { $items } { $items ->
        [one] елемента
       *[other] елементів
    }.
context-action = Контекстна дія
rename-confirm = Перейменувати
mixed = Змішано
checksum = контрольна сума { $kind }
calculate = Вирахувати
error = Помилка
sidebar-label = Назва в бічній панелі
search-application = Пошук за назвою застосунку
change-sidebar-label = Змінити назву в бічній панелі

# WMDE additions (Win11-style chrome)
search = Пошук
search-placeholder = Пошук: { $name }
search-title = Пошук «{ $term }»: { $name }
status-items =
    { $items } { $items ->
        [one] елемент
        [few] елементи
        [many] елементів
       *[other] елемента
    }
status-selected = { $selected } вибрано
status-disk = { $total } | зайнято { $used } | вільно { $free }

## Tooltips for icon-only buttons (address row, details pane, file chooser)
previous-item = Попередній елемент
next-item = Наступний елемент
go-back = Назад
go-forward = Уперед
go-up = На рівень вище
cancel-edit = Скасувати редагування
clear-search = Очистити пошук

## WMDE: file chooser
wmde-open-title = Відкрити
wmde-file-not-found = Файл не знайдено. Перевірте імʼя файлу й повторіть спробу.
folder-access-denied = Немає доступу до цієї теки

## WMDE: failed file operations
failed-operation = Операцію не виконано
failed-operations = Операції не виконано
error-permission-denied = Немає прав на цю дію
error-read-only-filesystem = Файлова система доступна лише для читання
error-not-found = Файл або теку не знайдено
error-name-too-long = Назва задовга

## WMDE: properties window
properties = Властивості
window-properties = Властивості: { $name }
properties-general = Загальні
properties-permissions = Права
properties-mixed-types = Різні типи
properties-location = Розташування
properties-original-location = Початкове розташування
properties-disk-size = На диску
properties-contains = Містить
properties-files =
    { $label } { $count ->
        [one] файл
        [few] файли
       *[other] файлів
    }
properties-folders =
    { $label } { $count ->
        [one] тека
        [few] теки
       *[other] тек
    }
properties-unreadable =
    { $label } { $count ->
        [one] елемент
        [few] елементи
       *[other] елементів
    } не вдалося прочитати
properties-created = Створено
properties-accessed = Дата доступу
properties-deleted = Видалено
properties-read-only = Лише читання
properties-hidden = Прихований
properties-hidden-rename = Назва зміниться на «{ $name }»

## WMDE: the Help menu
menu-help = Довідка
report-problem = Повідомити про помилку
about = Про програму
