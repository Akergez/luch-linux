# Тексты окна по-русски, словами из словаря docs/ux-review.md.
language-name = Русский

## Header

app-subtitle = Показ экрана на ТВ
header-showing = Идёт показ: { $name }
header-showing-many = Показ на нескольких приёмниках
header-no-service = Служба не запущена
settings = Настройки
back = Назад
dismiss = Закрыть

## A receiver

projector = Проектор
tv = Телевизор
no-mirror = На этом ТВ нет Луча, поэтому экран показать нельзя
showing = Идёт показ
show-screen = Показать экран
show = Показать
source-monitor = Выбрать экран
source-window = Одно окно
source-virtual = Как второй экран
source-audio = Только звук
source-fast169 = В формате 16:9
pick-window = Какое окно?
pick-monitor = Какой экран?
pick-click = Щёлкнуть по нему на экране
more = Другие способы и настройки
less = Свернуть
more-settings = Дополнительно
sound-and-picture = Звук и картинка

## A show

starting = Запускаю показ…
cancel = Отмена
stopping = Останавливаю…
reading = Читаю настройки приёмника…
waiting-title = Жду вашего разрешения
waiting-text = На этом компьютере открылось окно общего доступа к экрану. Выберите в нём, что показать.
waiting-click-title = Щёлкните окно, которое показать
waiting-click-text = Указатель стал крестиком: щёлкните окно, которое показать на телевизоре. Правый щелчок отменяет.
sound-playing = Звук этого компьютера играет на приёмнике.
stat-fps = кадров/с
stat-delay = задержка
stat-picture = картинка
milliseconds = ≈{ $ms } мс
stop = Остановить показ
ended-title = Показ остановлен на приёмнике
screen-off = Экран этого компьютера выключен
failed-title = Показ остановился
p2p-not-ready-title = Wi-Fi Direct на этом компьютере ещё не готов
p2p-not-ready-text = Его Wi-Fi переподключается. Повторите чуть позже.
failed-text = Проверьте, что приёмник включён и в той же сети.
failed-details = Подробности: { $reason }
retry = Попробовать ещё раз
close = Закрыть

## A receiver's settings

sound = Звук
sound-auto = Авто
sound-on = Без задержки
sound-sync = Синхронно
sound-off = Выключен
sound-auto-hint = Если на старом ТВ звук отстаёт, картинка немного подождёт его.
sound-on-hint = Картинка и звук идут сразу. На старых ТВ звук может отставать.
sound-sync-hint = Картинка всегда ждёт звук: точное совпадение, но задержка больше.
sound-off-hint = Только картинка, без звука. Задержка наименьшая.
sound-next = Подействует со следующего показа.
codec = Видеокодек
codec-auto = Авто
size = Размер картинки
size-default = Обычный
next-show = Изменения здесь действуют со следующего показа.

## Files

show-file = Показать файл…
file = Файл
file-title = Что показать на «{ $name }»
casting = Показывает файл
sending = Отправляю…
cast-failed = Не получилось показать файл
present-file = Показать презентацию…
move-to = Перенести на
moving = Переношу…
move-to-tv = Перенести на «{ $name }»
move-no-video = не играет видео
move-no-screen = не может показать этот экран
move-no-sound = не может играть этот звук
page-of = Страница { $page } из { $pages }
page-back = Назад
page-next = Дальше
presenter-view = Открыть вид докладчика
show-link = Показать ссылку…
link-title = Показать ссылку
link-text = «{ $name }» откроет её сам: видео, музыку или картинку.
drop-title = Где показать файлы?
photo-on = Фото на экране. Листать можно пультом.
document-on = Документ на экране.
media-failed = Приёмник не смог это воспроизвести.
media-waiting = ТВ не открыл плеер. Откройте Луч на ТВ: показ откроется сам (ждёт минуту). Чтобы открывалось без этого: на ТВ Луч → Настройки → «Открывать показ самому».
play = Играть
pause = Пауза
replay = Сначала
back-10 = Назад на 10 секунд
forward-10 = Вперёд на 10 секунд
volume = Громкость
mute = Выключить звук
unmute = Включить звук
position = Позиция

## The TV itself

tv-section = Телевизор
input-choice = Управление с телевизора
input-ask = Спрашивать
input-always = Всегда разрешено
input-hint = Касания, клавиатура или мышь ТВ могут управлять этим компьютером.
turn-off = Выключить ТВ
forget = Забыть сопряжение…
forget-title = Забыть «{ $name }»?
forget-text = В следующий раз он снова покажет код.
forget-yes = Забыть
turn-on-menu = Включить…
turn-on = Включить
waking = Включаю…
learn = Запомнить пульт
learn-hint = В режиме сна этот телевизор пропадает из сети. Чтобы включать его отсюда: выключите его, нажмите «Запомнить пульт», а затем кнопку питания на пульте.
learning = Нажмите кнопку питания на пульте ТВ.

## Finding

not-listed = Не видно телевизора?
search-harder = Искать настойчивее
miracast-search = Искать Miracast-экраны
miracast-hint = Откройте на ТВ «Screen Mirroring» (Miracast, «Дублирование экрана»).
maybe-screens = Возможно, экраны (Miracast не ответил)
add-address = Добавить по адресу…
add-title = Добавить приёмник
add-text = Его адрес или ссылка из QR-кода. Сначала откройте на нём Луч.
add = Добавить
add-failed = Не получилось добавить: { $reason }
rung-mdns = Сеть
rung-scan = Все адреса сети
rung-sound = Звук ТВ (микрофон)
rung-qr = QR-код (камера)
rung-direct = Прямое подключение
search-sound-hint = На ТВ выберите «Сказать адрес звуком».

## Direct

direct-button = Прямое подключение (Wi-Fi Direct)…
direct-title = Прямое подключение
direct-text = Когда общей сети между компьютером и ТВ нет: ТВ создаёт свою сеть Wi-Fi.
direct-leaves = Пока компьютер в сети ТВ, он выйдет из «{ $network }».
direct-none = Рядом нет ТВ, который это умеет. Откройте Луч на ТВ с включённым Bluetooth.
direct-looking = Слушаю по Bluetooth…
direct-opening = Договариваюсь с ТВ по Bluetooth…
direct-asking = Разрешите подключение на ТВ.
direct-joining = Захожу в сеть ТВ…
direct-on = В сети ТВ «{ $network }».
direct-failed = Прямое подключение не получилось: { $reason }
direct-off = Выйти из сети ТВ

## The web receiver

web = Приёмник в браузере
web-hint = ТВ или компьютер с браузером тоже может показывать: откройте на нём этот адрес.
copy = Скопировать
open-here = Открыть здесь
web-forget = Забыть
web-ask = Браузер хочет смотреть
web-who = «{ $name }» ({ $address }) хочет видеть этот экран.
web-same-code = Разрешайте, только если на его странице тот же код.
allow = Разрешить
deny = Не разрешать

## Reporting

report = Сообщить о проблеме…
report-title = Сообщить о проблеме
report-text = Что случилось? Названия и адреса в отчёте заменяются.
report-writing = Собираю нужное…
report-written = Файл лежит в { $path }.
report-folder = Открыть папку
report-send = Отправить
report-sending = Отправляю…
report-thanks = Спасибо за отзыв!
report-thanks-number = Номер отчёта: { $number }
report-thanks-later = Он отправится сам, как только сервер станет доступен.
report-cannot-send = Эта сборка не умеет отправлять отчёты. Сохраните файл и пришлите его нам сами.
report-join = ТВ «{ $tv }» сообщает о проблеме: опишите её здесь
report-attach = Приложить файлы…
report-attached = Приложены: { $files }
report-not-sent = Не ушли: { $files }. Пришлите их, если попросим.

## Pairing

pair-title = Код с экрана
pair-allow = На «{ $name }» разрешите подключение этого компьютера.
pair-text = На «{ $name }» появились шесть цифр. Это нужно только в первый раз.
pair-text-tv = Введите код с экрана ТВ: его сейчас показывает «{ $name }». Это нужно только в первый раз.
pair-wrong = Не получилось. На «{ $name }» появится новый код.
pair-failed = Не удалось подключиться к «{ $name }».
pair-expired = «{ $name }» больше не показывает этот код. Попробуйте снова, чтобы получить новый.
pair-step-pin-start = ТВ не показал код ({ $step }). Попробуйте снова.
pair-step-busy = ТВ сейчас подключает другое устройство ({ $step }). Подождите немного и попробуйте снова.
pair-step-unavailable = ТВ сейчас не принимает новые подключения ({ $step }). Попробуйте позже.
pair-step-start = ТВ не начал подключение ({ $step }). Попробуйте снова.
pair-step-proof = ТВ не подтвердил код ({ $step }). Попробуйте снова: он покажет новый код.
pair-step-last = ТВ не подтвердил себя на последнем шаге ({ $step }). Попробуйте снова: он покажет новый код.
pair-step-verify = ТВ больше не узнаёт этот компьютер ({ $step }). Подключитесь снова: он покажет новый код.
pair-step-other = ТВ прервал подключение на шаге { $step }. Попробуйте снова: он покажет новый код.
password-title = Пароль
pair-password = «{ $name }» просит свой пароль AirPlay, который задал его владелец. Это нужно только в первый раз.
password-wrong = Пароль не подошёл.
password = Пароль
code = Код
code-digits = Цифр: { $n }
code-wait = ТВ примет код через { $n } с
code-tv = Код с экрана ТВ
connect = Подключить
connecting = Подключаю…

## A second show

second-title = Показ уже идёт
second-text = Сейчас показ идёт на «{ $other }». Переключить на «{ $name }» или показывать на оба?
second-switch = Переключить
second-both = Показывать на оба

## Nothing to list

searching-title = Ищу приёмники…
searching-text = Откройте Луч на телевизоре: телевизор появится здесь.
service-title = Служба Луча не запущена
service-text = Без неё приёмников не видно.
service-start = Запустить службу Луча
fast-off = После обновления быстрый режим выключен, пока не разрешить его снова.
fast-allow = Разрешить (спросит пароль)
fast-no-copy = Помощник быстрого режима не найден. Установите Луч заново через install.sh (строка с сайта): установка сама спросит пароль. Остальные режимы работают.
service-starting = Запускаю службу…

## Settings

theme = Тема
theme-system = Как в системе
theme-light = Светлая
theme-dark = Тёмная
language = Язык
language-system = Как в системе
cards = Приёмники
cards-compact = Компактно
cards-full = Подробно
cards-compact-hint = Одна строка на приёмник, остальное под стрелкой.
cards-full-hint = Все способы показа всегда на виду.
local-audio = Звук и на этом компьютере
local-audio-hint = Во время показа звук играет здесь и на приёмнике.
watch-device = Следить за нагревом ТВ
watch-device-hint = Приёмник покажет значок, когда греется. Со следующего показа.
update-check = Проверять обновления
update-check-hint = Сообщать о новой версии Луча.
quiet = Уведомления во время показа
quiet-ask = Спрашивать
quiet-hide = Скрывать
quiet-keep = Оставлять
receive-here = Принимать на этом компьютере
receive-here-hint = Телефоны, Mac и другие компьютеры смогут показывать свой экран здесь, в окне.
desktop = Встраивание в рабочий стол
desktop-hint = Ничего из этого не обязательно: Луч работает и сам. Добавьте его в панель или файловый менеджер, если хотите.
tray-icon = Значок в трее
tray-icon-hint = Значок Луча на панели: что показывается, телевизоры, «Открыть Луч».
tray-icon-panel = Выключен, пока меню Луча есть на панели (его расширение GNOME или виджет KDE).
tray-icon-gnome = GNOME показывает значки в трее только с расширением, например AppIndicator. Собственное расширение Луча ниже добавит его в меню верхней панели.
tray-icon-auto = Как удобно рабочему столу
integration-gnome-shell = GNOME Shell: Луч в меню верхней панели
integration-plasma = KDE Plasma: виджет Луча
integration-phosh = Phosh: плитка Луча в быстрых настройках
integration-nautilus = Файлы GNOME: меню «Показать на ТВ»
integration-dolphin = Dolphin: меню «Показать на ТВ»
integration-installed-user = Установлено для вас
integration-installed-system = Установлено системным пакетом { $package }
integration-not-installed = Не установлено
integration-package = Ставится системным пакетом { $package }
integration-version = версия { $version }
integration-not-placed = ещё не на панели
integration-off = выключено
integration-update = Готова к установке версия { $version }.
integration-relogin = Появится после выхода из сеанса и нового входа.
integration-needs = Нужен пакет { $package }.
integration-install = Установить
integration-update-now = Обновить
integration-enable = Включить
integration-remove = Удалить
integration-remove-own = Удалить мою копию
next-done = Готово.
next-relogin = Готово. Выйдите из сеанса и войдите снова (один раз): GNOME Shell загружает расширения при входе.
next-add-widget = Готово. Виджет в системном трее (стрелка на панели). Чтобы поставить его на саму панель: правый щелчок по панели, «Добавить виджеты…», Луч.
next-restart-files = Готово. Закройте «Файлы» один раз, чтобы меню обновилось.
next-turn-on-tile = Готово. Включите плитку Луча в «Мобильных настройках», «Быстрые настройки».
next-package = Система устанавливает { $package }; она может спросить пароль.
integration-failed = Не получилось: { $reason }
version = Версия { $version }
update-latest = Это последняя версия.
update-available = Доступна версия { $version }.
update-check-now = Проверить
update-install = Обновить
update-checking = Проверяю…
update-downloading = Скачиваю… { $percent }%
update-installing = Устанавливаю…
update-waiting = Установлено. Заработает, когда ничего не будет показываться.
update-restarting = Перезапускаю…
update-failed = Обновить не получилось: { $reason }

## Several receivers

group-entry = Показать на нескольких…
group-title = Несколько приёмников
role-both = Картинка и звук
role-picture = Картинка
role-sound = Звук
group-busy = Сейчас что-то показывает
group-old = Нужна новая версия Луча, чтобы играть вместе с другими
group-how = Как показывать
group-fast = Быстро
group-together = Все в такт
group-fast-hint = Картинка без задержки, звук на других приёмниках подстраивается под неё.
group-together-hint = Одинаковая небольшая задержка везде. Для нескольких комнат.
group-here-in-step = Звук и с этого компьютера, в такт
group-here-on-hint = Компьютер играет звук вместе с приёмниками, без эха.
group-here-at-once-hint = Компьютер играет звук сразу, раньше приёмников.
group-here-off = Звук на этом компьютере выключен в настройках.
group-start = Показать на выбранных ({ $count })
group-pick-two = Выберите хотя бы два приёмника.
group-matching = Подстраиваю приёмники друг под друга…
group-delay = Задержка для всех ≈{ $ms } мс
group-sound-waits = Картинка без задержки, звук ждёт её ≈{ $ms } мс
group-at-once = Картинка и звук без задержки
group-remove = Убрать
group-offset-sound = Поправка звука
group-offset-picture = Поправка картинки
group-ms = { $ms } мс
group-offset-hint = Двигайте поправку, если звук на приёмнике опережает другие или отстаёт от них.
group-here = Этот компьютер
group-here-late = Выход звука этого компьютера медленный, поэтому звук здесь немного опаздывает.
group-here-no-output = Нет выхода звука
group-here-cannot = Сейчас не может играть в такт
group-adding = Добавляю «{ $name }»…
group-add = Добавить приёмник
group-stop = Остановить на всех
group-with = Вместе с: { $names }
group-manage = Управлять показом
group-left = Больше не в показе: { $names }
group-left-text = Остальные приёмники показывают дальше.
group-refused-old = «{ $name }» пока не умеет играть вместе с другими. Обновите на нём Луч.
group-refused-busy = «{ $name }» уже что-то показывает. Сначала остановите это.
group-refused-picture = «{ $name }» не может показать картинку этого показа. Добавьте его только для звука.
group-start-failed = Не удалось начать показ
group-add-failed = Не удалось добавить приёмник
group-remove-failed = Не удалось убрать приёмник
