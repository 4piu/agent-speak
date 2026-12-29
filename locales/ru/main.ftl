# Agent Speak web pages, Russian. Message names say where they show.

language-menu = Язык

## Listening view
theme-auto-label = Тема: авто
listen-advanced = Дополнительно
listen-start = Слушать
listen-details = Подробности
listen-reach = Агенты видят это устройство как
listen-tag-chip = метка: { $tag }
listen-connection = Соединение
js-connecting = Подключение
listen-data-today = Трафик за сегодня
listen-sound-goes-to = Звук идёт на
listen-default-output = Выход по умолчанию
listen-connection-log = Журнал соединения
listen-stop = Перестать слушать
js-paused-by-phone = Пауза на телефоне
js-why-other-app = Звук перехватило другое приложение.
listen-resume = Продолжить
listen-missed = Пропущенные сообщения есть в истории.
close = Закрыть
js-log-empty = Пока пусто.

## This browser's card
js-listening = Слушает
js-nothing-yet = Пока ничего
js-show-all = Показать все
now-also-on = Также играет на

## Listening page forms
listen-title = Слушать
listen-here-title = Слушать на этом устройстве
field-name = Имя
listen-name-hint = Это имя видят агенты.
listen-add-tags = Добавить метки
listen-use-code = Ввести код
listen-code = Код
listen-code-hint = Из «Добавить устройство» на экране, где выполнен вход.
listen-sign-in-instead = Войти
sign-in = Войти
field-username = Имя пользователя
field-password = Пароль
listen-or = или

## Sign-in page
signin-forgot-before = Забыли пароль? Выполните
signin-forgot-after = на сервере.

## Theme
theme = Тема
js-theme-auto = Авто
js-theme-light = Светлая
js-theme-dark = Тёмная

## Language menu
language-browser = Язык браузера

## App header
nav-activity = Активность
workspace-menu-label = Рабочая область: { $name }
workspaces = Рабочие области
badge-default = По умолчанию
workspace-new-menu = Новая рабочая область…
workspace-settings = Настройки рабочей области
nav-main = Главное
nav-devices = Устройства
nav-agents = Агенты
nav-sounds = Звуки
nav-settings = Настройки
js-listen-page = Страница прослушивания
js-listen-page-on = Страница прослушивания: слушает
sign-out = Выйти
workspace-new = Новая рабочая область
workspace-name-placeholder = напр. Работа для клиента
field-id = ID
workspace-id-info = Агенты используют его в адресе. Изменить его потом нельзя.
about-id = Об ID
id-from-name = Из имени
cancel = Отмена
create = Создать

## Stop all
stop-all-tip = Остановить то, что играет и ждёт, на всех устройствах
stop-all-idle = Остановить всё, ничего не играет
stop-all-count =
    { $count ->
        [one] Остановить всё, { $count } сообщение
        [few] Остановить всё, { $count } сообщения
        [many] Остановить всё, { $count } сообщений
       *[other] Остановить всё, { $count } сообщений
    }
stop-all = Остановить всё

## History
history = История
history-show = Показать
history-everything = Всё
history-not-played = Не воспроизведено
history-empty = Здесь пусто.
history-said = Сказано
history-from = От
history-sent-to = Куда
history-why = Причина

## Test sentence result
test-no-device = Нет готовых устройств
test-playing-on = Играет на: { $devices }

## Pairing
pair-scan-phone =
    { $minutes ->
        [one] Отсканируйте камерой телефона. Код одноразовый и действует { $minutes } минуту.
        [few] Отсканируйте камерой телефона. Код одноразовый и действует { $minutes } минуты.
        [many] Отсканируйте камерой телефона. Код одноразовый и действует { $minutes } минут.
       *[other] Отсканируйте камерой телефона. Код одноразовый и действует { $minutes } минут.
    }
pair-no-camera-phone-before = Нет камеры? Откройте
pair-no-camera-phone-after = на телефоне и введите

## Add a device page
pair-title = Добавить устройство
pair-scan-device =
    { $minutes ->
        [one] Отсканируйте камерой устройства. Код одноразовый и действует { $minutes } минуту.
        [few] Отсканируйте камерой устройства. Код одноразовый и действует { $minutes } минуты.
        [many] Отсканируйте камерой устройства. Код одноразовый и действует { $minutes } минут.
       *[other] Отсканируйте камерой устройства. Код одноразовый и действует { $minutes } минут.
    }
pair-no-camera = Нет камеры?
pair-open-before = Откройте
pair-open-device-after = на устройстве и введите
done = Готово

## Commands
copy-command = Копировать команду

## Activity
this-browser = Этот браузер
activity-other-devices = Другие устройства
nothing-playing = Ничего не играет.
activity-playing = Играет
activity-attention = Требует внимания
activity-device-paused = { $device }: пауза
activity-see-device = К устройству
activity-cant-speak = Агенты не могут говорить в этой рабочей области
activity-choose-voice = Выбрать голос
activity-recent = Недавнее
see-all = Показать все

## Activity
activity-waiting-here = Ждёт здесь
activity-waiting = Ждёт
activity-playing-on = Играет на
activity-also-on = Также на

## Agents
agent-tool = Инструмент агента

## Devices
badge-system-default = Системное по умолчанию
devices-empty = В этой рабочей области нет устройств.
devices-order-label = Устройства в рабочей области { $workspace } в порядке, в котором их используют агенты
devices-move = Переместить устройство { $device }: клавиши со стрелками
devices-drag = Перетащите, чтобы изменить порядок
devices-remove-from = Убрать устройство { $device } из рабочей области { $workspace }
devices-remove-tip = Убрать из рабочей области
devices-add = Добавить устройство
devices-connect-menu = Подключить устройство…

## Agents
agents-in = Агенты в рабочей области { $workspace }
agents-limited = Только рабочая область { $workspace }
agents-anonymous = Анонимные агенты
agents-anonymous-info = MCP-клиенты, которые не отправляют заголовок аутентификации.
agents-anonymous-about = Об анонимных агентах
agents-no-key = Без ключа
agents-add = Добавить агента
agents-connect-menu = Подключить агента…
agents-connect-named = Подключить «{ $name }»
agents-run-on-machine = Выполните на машине агента:
agents-secret-once = Содержит секретный ключ, он показывается один раз.

## Sounds
sounds-empty = В этой рабочей области нет звуковых панелей.
sounds-in = Звуковые панели в рабочей области { $workspace }
sounds-add = Добавить звуковую панель
sounds-new-menu = Новая звуковая панель…

## Welcome
welcome-title = Пусть ваши агенты заговорят
welcome-done = готово
listen-in-browser = Слушать в этом браузере
welcome-connect-device = Подключить устройство
welcome-with-key = С ключом
welcome-without-key = Без ключа
welcome-keyless-info = Тогда любой агент на этом компьютере сможет говорить через него.
welcome-keyless-about = Об агентах без ключа
welcome-keyless-network = Без ключа любой в вашей сети сможет заставить этот сервер говорить.
play-test = Проверить звук
welcome-skip = Пропустить настройку

## Pop-ups
rename = Переименовать
device-off-everywhere = Выключено во всех рабочих областях.
turn-on = Включить
device-id-info = Агенты используют ID или имя. Смена ID нарушит работу агентов, использующих старый.
tags = Метки
add-tag = Добавить метку
remove-tag = Удалить метку
master-volume = Общая громкость
master-volume-info = Масштабирует всё, что играет здесь.
master-volume-about = Об общей громкости
queue = Очередь
queue-items = элементов
sounds-at-once-info = 1: по одному.
sounds-at-once-about = О числе одновременных звуков
device-browser = Браузер
last-seen = Последняя активность
data-used-today = Трафик за сегодня
hardware = Оборудование
device-remove-note = Оно покинет все рабочие области. Чтобы снова его использовать, подключите его заново.
remove = Удалить
no-workspace = Нет рабочей области
agent-connected = Подключён
agent-last-call = Последний вызов
agent-last-seen-from = Последний раз с
agent-remove-note = Его ключ перестанет работать во всех рабочих областях.
connect-agent = Подключить агента
agent-name-placeholder = напр. Рабочий ноутбук
agent-only-workspace = Только эта рабочая область
connect = Подключить
board-empty = Пока пусто.
play-here = Воспроизвести здесь
edit = Изменить
phrase = Фраза
save = Сохранить
board-add-phrase = Добавить фразу
phrase-name-placeholder = напр. Тесты упали
phrase-placeholder = напр. Тесты упали. Посмотрите.
add = Добавить
previous-page = Предыдущая страница
previous = Назад
next-page = Следующая страница
next = Далее
upload-files = Файлы…
upload-folder = Папка…
uploads-about = О загрузке
board-delete = Удалить панель
delete = Удалить
board-new = Новая звуковая панель
board-name-placeholder = напр. Оповещения сборки

## Pop-ups
sounds-at-once = Звуков одновременно
rename-named = Переименовать { $name }
remove-tag-named = Удалить метку { $tag }
create-tag-before = Создать метку «
create-tag-after = »
remove-named-question = Удалить { $name }?
board-items-in = Элементы панели { $name }
play-named-here = Воспроизвести { $name } здесь
edit-named = Изменить { $name }
remove-named = Удалить { $name }
board-pages-of = Страницы панели { $name }
page-number = Страница { $number }
delete-named-question = Удалить { $name }?

## Pop-ups
unhide = Показать
hide = Скрыть
device-remove = Удалить устройство
agent-remove = Удалить агента
pager-range = { $range } из { $total }
board-add-phrase-button = Добавить фразу
upload = Загрузить
board-delete-items =
    { $count ->
        [0] Она пуста.
        [one] Её { $count } элемент тоже будет удалён.
        [few] Её { $count } элемента тоже будут удалены.
        [many] Её { $count } элементов тоже будут удалены.
       *[other] Её { $count } элементов тоже будут удалены.
    }

## Settings
voice = Голос
turn-off = Выключить
keep-for = Хранить
engine = Движок
default-volume = Громкость по умолчанию
volume-range = Допустимый диапазон громкости
workspace = Рабочая область
default-volume-info = Когда агент не задаёт громкость.
computer-speakers-off-question = Выключить динамики этого компьютера?
browsers-off-question = Выключить браузеры и телефоны?
trusted-proxy = Доверенный прокси
this-workspace = Эта рабочая область
computer-speakers = Динамики этого компьютера
soundboards = Звуковые панели
signed-in = Выполнен вход
set-at-start = Задаётся при запуске сервера.
server-log-level = Уровень журнала сервера
server-log = Журнал сервера
speech-text-off-info = Если выключено, хранится только кто, когда и где — 24 часа.
longest-sound-off = Выкл.: ограничение движка по умолчанию.
any-text-off = Выкл.: агенты могут воспроизводить только элементы звуковых панелей.
no-soundboards = Звуковых панелей пока нет.
no-agents = Агентов пока нет.
more-voices = Другие голоса…
unit-mb = МБ
make-default = Сделать по умолчанию
longest-upload-seconds = Самая длинная загрузка в секундах
longest-upload = Самая длинная загрузка
longest-text = Самый длинный текст
longest-sound-seconds = Самый длинный звук в секундах
largest-upload-mb = Самая большая загрузка в мегабайтах
largest-upload = Самая большая загрузка
computer-speakers-off-note = Его динамики покинут все рабочие области, и агенты не смогут на них воспроизводить.
workspace-delete-note = Её устройства, агенты и звуковые панели останутся, просто покинут её.
global = Глобальные
for-every-workspace = Для всех рабочих областей.
workspace-delete = Удалить рабочую область
data-folder = Папка данных
current-password = Текущий пароль
copy-address = Копировать адрес
copy = Копировать
confirm-password = Подтвердите новый пароль
unit-characters = символов
browsers-off-note = Браузеры и телефоны покинут все рабочие области, и агенты не смогут на них воспроизводить.
browsers-and-phones = Браузеры и телефоны
password-info = Не менее 8 символов. В других браузерах будет выполнен выход.
longest-sound-info = Любой звук или речь останавливается на этом пределе. 0: без ограничения.
always-encrypted = Всегда зашифровано.
default-workspace-info = Агенты по простому адресу используют рабочую область по умолчанию.
volume-range-info = Агенты могут запросить любую громкость в этом диапазоне. Каждое устройство масштабирует её своей общей громкостью.
activity-log = Журнал действий
volume-range-about = О диапазоне громкости
text-limit-about = Об ограничении текста
password-about = О пароле
default-about = О значении по умолчанию
address-about = Об адресе
speech-text-about = О тексте речи
longest-sound-about = О самом длинном звуке
global-about = О глобальных настройках
folders-about = О папках
default-volume-about = О громкости по умолчанию
audio-about = Об аудио
any-text-about = О любом тексте

## Settings
model = Модель
dismiss = Скрыть
url = URL
update = Обновить
stop-downloading = Остановить загрузку
stop = Остановить
hf-token-info = Достаточно доступа на чтение. Без него используется токен, сохранённый командой hf на этом компьютере.
engine-versions-note = Только версии, известные этой сборке Agent Speak, с проверкой перед использованием.
engine-remove-note = Он остановится, а его файлы будут удалены.
installed-voices = Установленные голоса
install = Установить
accept-licenses = Я принимаю лицензии
endpoint = Эндпоинт
download = Скачать
api-key = Ключ API
hf-accept = Принять на Hugging Face
hf-token-about = О токене

## Settings
address = Адрес
allow-any-text = Разрешить любой текст
limit-text = Ограничить длину текста
keep-speech-text = Хранить текст речи
new-password = Новый пароль
longest-sound = Самый длинный звук
audio-folder = Папка аудио
audio = Аудио

## Settings
hf-token = Токен Hugging Face

## Settings
address-info = Агенты подключаются сюда.
address-info-id = ID: { $id }.
hidden = Скрыто
change = Изменить
set = Задать
none = Нет
last-change = Последнее изменение
log-older = Более ранних: { $count }
footnote-version = Agent Speak { $version } · работает { $uptime }

## Engines
in-use = Используется
close-named = Закрыть { $name }
saved = Сохранено
used-by = Используется в: { $names }
model-terms = CC BY 4.0 и условия Kyutai
voices = Голоса
add-voices = Добавить голоса
engine-in-use = { $name } используется
engine-switch-first = Сначала переключите эти рабочие области: { $names }.

## Page scripts
js-theme-label = Тема: { $name }
js-paused = Пауза
js-why-system-controls = Пауза с экрана блокировки или наушников.
js-why-needs-tap = Браузер остановил звук до вашего нажатия.
js-why-stopped = Звук остановился.
js-not-connected = Нет соединения
js-connection-good = Хорошее
js-connection-lost = Потеряно
js-reconnecting = Переподключение
js-not-listening = Не слушает
js-show-less = Свернуть
js-just-now = только что
js-over-an-hour-ago = больше часа назад
js-minutes-ago = { $minutes } мин назад
js-today = Сегодня
js-yesterday = Вчера
js-copied = Скопировано
js-press-to-copy = Нажмите Ctrl+C, чтобы скопировать
js-copy-command = Копировать команду
js-didnt-play = Не воспроизвелось.
js-uploading = Загрузка { $index } из { $total }…
js-more-count = Ещё { $count }
js-that-folder = Эта папка
js-those-files = Эти файлы

## Activity rows
ago-just-now = Только что
ago-minutes = { $count } мин назад
ago-hours = { $count } ч назад
ago-yesterday = Вчера
ago-days =
    { $count ->
        [one] { $count } день назад
        [few] { $count } дня назад
        [many] { $count } дней назад
       *[other] { $count } дней назад
    }
span-under-minute = меньше минуты
span-minutes = { $count } мин
span-hours = { $count } ч
span-days =
    { $count ->
        [one] { $count } день
        [few] { $count } дня
        [many] { $count } дней
       *[other] { $count } дней
    }
retention-days =
    { $count ->
        [one] { $count } день
        [few] { $count } дня
        [many] { $count } дней
       *[other] { $count } дней
    }
retention-hours =
    { $count ->
        [one] { $count } час
        [few] { $count } часа
        [many] { $count } часов
       *[other] { $count } часов
    }
status-playing = Играет
status-ready = Готово
status-paused = Пауза
status-offline = Не в сети
status-off = Выключено
result-waiting = Ждёт
result-playing = Играет
result-played = Воспроизведено
result-stopped = Остановлено
result-not-played = Не воспроизведено
reason-joined = : { $reason }
reason-nothing-listening = никто не слушал
reason-nothing-listening-sentence = Никто не слушал.
reason-speaker = не удалось использовать динамик
reason-speaker-sentence = Не удалось использовать динамик.
reason-timed-out = это заняло слишком много времени
reason-timed-out-sentence = Это заняло слишком много времени.
reason-too-long = звук слишком длинный
reason-too-long-sentence = Звук слишком длинный.
reason-unreadable = не удалось прочитать аудио
reason-unreadable-sentence = Не удалось прочитать аудио.
reason-engine = сбой движка речи
reason-engine-sentence = Сбой движка речи.
reason-other = что-то пошло не так
reason-other-sentence = Что-то пошло не так.
summary-sound = Звук { $name }
kind-speech = речь
quote-speech = Речь
quote-text = «{ $text }»
kind-sound = звук «{ $name }»
quote-sound = Звук «{ $name }»
kind-audio = аудиофайл
quote-audio = Аудиофайл
sent-nothing-listening = никто не слушает
sent-tag = метка { $tag }

## Devices and agents
connection-paused-browser = Пауза в браузере
connection-paused-device = Пауза на устройстве
connection-tcp = Подключено (резервный путь, TCP)
connection-connected = Подключено
seen-now = Сейчас
seen-never = Никогда
step-hear = Выберите, где слушать
step-agent = Подключите агента
error-device-id = Этот ID нельзя использовать: ID уникальны и состоят из букв, цифр, «.», «_» или «-».
error-tag = Метки состоят из строчных букв, цифр и дефисов.
error-device-name = Это имя нельзя использовать: это имя или ID другого устройства, или оно длиннее 64 символов.
error-not-saved = Изменено, но не сохранено: сбросится при перезапуске сервера.
error-playback = Очередь: от 1 до 256 элементов; звуков одновременно: от 1 до 8.
error-generic = Не получилось.
command-other = Другое
agent-not-used = Ещё не использовался
active-now = Активен сейчас

## Settings summaries
count-devices =
    { $count ->
        [one] { $count } устройство
        [few] { $count } устройства
        [many] { $count } устройств
       *[other] { $count } устройств
    }
count-agents =
    { $count ->
        [one] { $count } агент
        [few] { $count } агента
        [many] { $count } агентов
       *[other] { $count } агентов
    }
count-agent-keys =
    { $count ->
        [one] { $count } ключ агента
        [few] { $count } ключа агентов
        [many] { $count } ключей агентов
       *[other] { $count } ключей агентов
    }
count-boards =
    { $count ->
        [one] { $count } панель
        [few] { $count } панели
        [many] { $count } панелей
       *[other] { $count } панелей
    }
count-addresses =
    { $count ->
        [one] { $count } адрес
        [few] { $count } адреса
        [many] { $count } адресов
       *[other] { $count } адресов
    }
count-voices =
    { $count ->
        [one] { $count } голос
        [few] { $count } голоса
        [many] { $count } голосов
       *[other] { $count } голосов
    }
count-signed-in =
    { $count ->
        [one] Вход выполнен в { $count } браузере
        [few] Вход выполнен в { $count } браузерах
        [many] Вход выполнен в { $count } браузерах
       *[other] Вход выполнен в { $count } браузерах
    }
count-items =
    { $count ->
        [one] { $count } элемент
        [few] { $count } элемента
        [many] { $count } элементов
       *[other] { $count } элементов
    }
choice-tag = Метка: { $tag }
error-whole-number = Введите целое число.
error-text-limit =
    { $maximum ->
        [one] Самый длинный текст: от 1 до { $maximum } символа.
        [few] Самый длинный текст: от 1 до { $maximum } символов.
        [many] Самый длинный текст: от 1 до { $maximum } символов.
       *[other] Самый длинный текст: от 1 до { $maximum } символов.
    }
error-agent-exists = Агент с таким именем уже есть.
error-name-length = Используйте от 1 до 64 символов.
error-agent-named-exists = Агент с именем «{ $name }» уже есть.
speech-boards-only = Только звуковые панели
speech-text-up-to =
    { $count ->
        [one] Любой текст до { $count } символа
        [few] Любой текст до { $count } символов
        [many] Любой текст до { $count } символов
       *[other] Любой текст до { $count } символов
    }
speech-any-text = Любой текст
history-kept = Текст речи хранится { $time }
history-not-kept = Текст речи не хранится
engine-no-endpoint = Нет эндпоинта
engine-no-model = Нет модели
engine-on-computer = На этом компьютере
engine-not-installed = Не установлен
engine-not-built = Не собран для этого компьютера
account-no-password = Нет пароля
account-password-set = Пароль задан

## Activity log
log-user-create = Создан владелец
log-password-set = Задан пароль
log-password-clear = Пароль удалён
log-session-start = Выполнен вход
log-session-end = Выполнен выход
log-guest-enable = Разрешены агенты без ключа
log-guest-disable = Запрещены агенты без ключа
log-workspace-default = Изменена рабочая область по умолчанию
log-workspace-history = Изменена история рабочей области
log-workspace-policy = Изменено управление речью или звуковые панели рабочей области
log-device-add = Добавлено устройство { $detail }
log-device-remove = Удалено устройство { $detail }
log-device-tags = Изменены метки устройства { $detail }
log-device-label = Переименовано устройство { $detail }
log-device-on = Включено устройство { $detail }
log-device-off = Выключено устройство { $detail }
log-output-save = Изменён выход { $detail }
log-token-create = Подключён агент { $detail }
log-token-revoke = Удалён агент { $detail }
log-token-rename = Переименован агент { $detail }
log-reach-set = Агентам доступно: { $detail }
log-workspace-create = Создана рабочая область { $detail }
log-workspace-rename = Рабочая область переименована в { $detail }
log-workspace-delete = Удалена рабочая область { $detail }
log-workspace-device-add = Устройство { $detail } добавлено в рабочую область
log-workspace-device-remove = Устройство { $detail } убрано из рабочей области
log-workspace-agent-add = Агент { $detail } добавлен в рабочую область
log-workspace-agent-remove = Агент { $detail } убран из рабочей области
log-workspace-voice = Голос рабочей области изменён на { $detail }
log-workspace-default-order = Задан порядок по умолчанию для рабочей области: { $detail }
log-device-playback = Изменена громкость или очередь устройства { $detail }
log-settings-change = Изменены настройки сервера: { $detail }
log-soundboard-create = Создана звуковая панель { $detail }
log-soundboard-rename = Звуковая панель переименована в { $detail }
log-soundboard-delete = Удалена звуковая панель { $detail }
log-soundboard-edit = Изменена звуковая панель { $detail }
log-soundboard-item-add = Добавлено: { $detail }
log-soundboard-item-edit = Изменён элемент звуковой панели { $detail }
log-soundboard-item-remove = Удалён элемент звуковой панели { $detail }
log-engine-install = Начата установка: { $detail }
log-engine-install-failed = Не удалось установить: { $detail }
log-engine-remove = Удалено: { $detail }
log-engine-endpoint = Задан OpenAI-совместимый эндпоинт: { $detail }
log-engine-setup = Начато скачивание: { $detail }
log-session-revoke = Выполнен выход: { $detail }
log-engine-voice-remove = Удалён голос Pocket TTS { $detail }
log-engine-setup-failed = Не удалось скачать: { $detail }
log-engine-setup-stopped = Скачивание остановлено: { $detail }
log-device-rename = Устройство { $old } переименовано в { $new }
log-workspace-voice-profile = Рабочая область говорит движком из файла профиля
log-workspace-default-order-none = Сброшен порядок по умолчанию для рабочей области

## Engines, account and sounds
error-longest-sound = Самый длинный звук: не более 3600 с.
error-longest-upload = Самая длинная загрузка: от 1 до 600 с.
error-largest-upload = Самая большая загрузка: от 1 до 100 МБ.
license-your-recording = Ваша запись
set-up = Настроить
job-stopping = Остановка…
job-downloading = Скачивание…
job-downloading-count = Скачивание · { $done } из { $total }
job-updating = Обновление до { $version }
job-installing = Установка { $version }
job-of = { $done } из { $total }
job-checking = проверка
engines-none-installed = Ничего не установлено
engines-installed = Установлено: { $count }
error-pocket-no-answer = Pocket TTS не ответил.
error-token = Этот токен не подходит.
error-choose-voice = Выберите голос для скачивания.
error-accept-licenses = Чтобы скачать, примите лицензии.
error-couldnt-remove = Не удалось удалить { $name }.
error-whole-numbers = Введите целые числа.
error-wrong-password = Неверный текущий пароль.
error-too-many = Слишком много попыток. Повторите через { $seconds } с.
error-password-mismatch = Новые пароли не совпадают.
server-sounds-any-length = Звуки любой длины
server-sounds-up-to = Звуки до { $seconds } с
server-uploads-up-to = загрузки до { $megabytes } МБ
log-level-errors = Ошибки
log-level-warnings = Предупреждения
log-level-info = Информация
log-level-debug = Отладка
log-level-trace = Трассировка
error-id-taken = Этот ID занят.
error-workspace-id = ID состоят из строчных букв, цифр и одиночных дефисов и начинаются с буквы.
error-name-is-length = Имя: от 1 до 64 символов.
unknown-browser = Неизвестный браузер
skipped-big = больше { $megabytes } МБ
skipped-long = длиннее { $seconds } с
skipped-format = не WAV, MP3, FLAC или Ogg
skipped-decode = не удаётся декодировать аудио: файл повреждён или кодировка не поддерживается
skipped-length = не удаётся определить длину: файл может быть повреждён
skipped-other = не удалось сохранить
skipped-group = { $names } ({ $reason })
skipped = Не добавлено: { $groups }.
sound-phrase = Фраза · «{ $text }»
sound-file = Звук
error-names-length = Имена: от 1 до 64 символов.
error-phrase-length = Фраза: от 1 до 1000 символов.
error-item-id = У другого элемента уже есть такой ID.
error-file-big = Файл больше { $megabytes } МБ.
error-file-long = Звук длиннее { $seconds } с.
error-file-decode = Не удаётся декодировать аудио файла: он повреждён или использует неподдерживаемую кодировку.
error-file-length = Не удаётся определить длину файла; возможно, он повреждён.
error-file-format = Это не файл WAV, MP3, FLAC или Ogg.

## Sign-in errors
error-wrong-password-only = Неверный пароль.
error-wrong-user-or-password = Неверное имя пользователя или пароль.
error-code-wait = Слишком много попыток. Подождите { $seconds } с и повторите.
error-code =
    { $minutes ->
        [one] Код не подошёл. Код одноразовый и действует { $minutes } минуту.
        [few] Код не подошёл. Код одноразовый и действует { $minutes } минуты.
        [many] Код не подошёл. Код одноразовый и действует { $minutes } минут.
       *[other] Код не подошёл. Код одноразовый и действует { $minutes } минут.
    }

## Agents and queue
agent-removed = удалённый агент
agent-no-key = { $name } (без ключа)
agent-without-key = агент без ключа
queue-playing = Играет: { $count }
queue-waiting = Ждёт: { $count }
queue-nothing = ничего не играет

## Settings sections
settings-general = Общие
settings-speech = Управление речью
nav-history = История
settings-engines = Движки
settings-account = Аккаунт
settings-server = Сервер
settings-network = Сеть
settings-appearance = Внешний вид
appearance-summary = Тема и язык для этого браузера

## Engines, devices and uploads
error-device-name-taken = Имя «{ $name }» уже занято другим устройством.
error-device-not-saved = Устройство не сохранено.
error-engine-not-installed = { $engine } не установлен.
error-os-cant-speak = Системный голос недоступен. Выберите движок.
voice-cant-speak = Не может говорить
error-voice-not-offered = Этот голос недоступен.
error-no-voices = У этого движка нет установленных голосов.
error-choose-engine = Сначала выберите движок.
error-voice-in-use = { $name } используется: { $names }.
upload-note = WAV, MP3, FLAC или Ogg, до { $seconds } с и { $megabytes } МБ каждый. Папка добавляет все звуки из неё. Можно также перетащить файлы или папку на панель.
unit-seconds = с
