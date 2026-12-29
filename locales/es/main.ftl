# Agent Speak web pages, Spanish. Message names say where they show.

language-menu = Idioma

## Listening view
theme-auto-label = Tema: automático
listen-advanced = Avanzado
listen-start = Escuchar
listen-details = Detalles
listen-reach = Los agentes llegan a este dispositivo como
listen-tag-chip = etiqueta: { $tag }
listen-connection = Conexión
js-connecting = Conectando
listen-data-today = Datos de hoy
listen-sound-goes-to = El sonido sale por
listen-default-output = Salida predeterminada
listen-connection-log = Registro de conexión
listen-stop = Dejar de escuchar
js-paused-by-phone = Pausado por tu teléfono
js-why-other-app = Otra app tomó el control del sonido.
listen-resume = Reanudar
listen-missed = Los mensajes perdidos aparecen en el historial.
close = Cerrar
js-log-empty = Nada todavía.

## This browser's card
js-listening = Escuchando
js-nothing-yet = Nada todavía
js-show-all = Mostrar todo
now-also-on = También suena en

## Listening page forms
listen-title = Escuchar
listen-here-title = Escuchar en este dispositivo
field-name = Nombre
listen-name-hint = Los agentes ven este nombre.
listen-add-tags = Añadir etiquetas
listen-use-code = Usar un código
listen-code = Código
listen-code-hint = Desde “Añadir dispositivo” en una pantalla con sesión iniciada.
listen-sign-in-instead = Iniciar sesión en su lugar
sign-in = Iniciar sesión
field-username = Usuario
field-password = Contraseña
listen-or = o

## Sign-in page
signin-forgot-before = ¿Olvidaste la contraseña? Ejecuta
signin-forgot-after = en el servidor.

## Theme
theme = Tema
js-theme-auto = Automático
js-theme-light = Claro
js-theme-dark = Oscuro

## Language menu
language-browser = Idioma del navegador

## App header
nav-activity = Actividad
workspace-menu-label = Espacio de trabajo: { $name }
workspaces = Espacios de trabajo
badge-default = Predeterminado
workspace-new-menu = Nuevo espacio de trabajo…
workspace-settings = Ajustes del espacio de trabajo
nav-main = Principal
nav-devices = Dispositivos
nav-agents = Agentes
nav-sounds = Sonidos
nav-settings = Ajustes
js-listen-page = Página de escucha
js-listen-page-on = Página de escucha: escuchando
sign-out = Cerrar sesión
workspace-new = Nuevo espacio de trabajo
workspace-name-placeholder = p. ej., Trabajo para clientes
field-id = ID
workspace-id-info = Los agentes lo usan en la dirección. No se puede cambiar después.
about-id = Acerca del ID
id-from-name = A partir del nombre
cancel = Cancelar
create = Crear

## Stop all
stop-all-tip = Detener lo que suena y lo que espera, en todos los dispositivos
stop-all-idle = Detener todo, no suena nada
stop-all-count =
    { $count ->
        [one] Detener todo, { $count } mensaje
       *[other] Detener todo, { $count } mensajes
    }
stop-all = Detener todo

## History
history = Historial
history-show = Mostrar
history-everything = Todo
history-not-played = No se reprodujo
history-empty = No hay nada.
history-said = Dicho
history-from = De
history-sent-to = Enviado a
history-why = Motivo

## Test sentence result
test-no-device = Ningún dispositivo listo
test-playing-on = Reproduciendo en { $devices }

## Pairing
pair-scan-phone =
    { $minutes ->
        [one] Escanea con la cámara del teléfono. El código sirve una vez, durante { $minutes } minuto.
       *[other] Escanea con la cámara del teléfono. El código sirve una vez, durante { $minutes } minutos.
    }
pair-no-camera-phone-before = ¿Sin cámara? Abre
pair-no-camera-phone-after = en el teléfono e introduce

## Add a device page
pair-title = Añadir un dispositivo
pair-scan-device =
    { $minutes ->
        [one] Escanea con la cámara del dispositivo. El código sirve una vez, durante { $minutes } minuto.
       *[other] Escanea con la cámara del dispositivo. El código sirve una vez, durante { $minutes } minutos.
    }
pair-no-camera = ¿Sin cámara?
pair-open-before = Abre
pair-open-device-after = en el dispositivo e introduce
done = Listo

## Commands
copy-command = Copiar comando

## Activity
this-browser = Este navegador
activity-other-devices = Otros dispositivos
nothing-playing = No suena nada.
activity-playing = Reproduciendo
activity-attention = Requiere atención
activity-device-paused = { $device } está en pausa
activity-see-device = Ver dispositivo
activity-cant-speak = Los agentes no pueden hablar en este espacio de trabajo
activity-choose-voice = Elegir una voz
activity-recent = Recientes
see-all = Ver todo

## Activity
activity-waiting-here = En espera aquí
activity-waiting = En espera
activity-playing-on = Reproduciendo en
activity-also-on = También en

## Agents
agent-tool = Herramienta del agente

## Devices
badge-system-default = Predeterminado del sistema
devices-empty = No hay dispositivos en este espacio de trabajo.
devices-order-label = Dispositivos en { $workspace }, en el orden que usan los agentes
devices-move = Mover { $device }: teclas de flecha
devices-drag = Arrastra para reordenar
devices-remove-from = Quitar { $device } de { $workspace }
devices-remove-tip = Quitar del espacio de trabajo
devices-add = Añadir dispositivo
devices-connect-menu = Conectar dispositivo…

## Agents
agents-in = Agentes en { $workspace }
agents-limited = Limitado a { $workspace }
agents-anonymous = Agentes anónimos
agents-anonymous-info = Clientes MCP que no envían encabezado de autenticación.
agents-anonymous-about = Acerca de los agentes anónimos
agents-no-key = Sin clave
agents-add = Añadir agente
agents-connect-menu = Conectar agente…
agents-connect-named = Conectar “{ $name }”
agents-run-on-machine = Ejecuta en el equipo del agente:
agents-secret-once = Incluye una clave secreta que solo se muestra una vez.

## Sounds
sounds-empty = No hay tableros de sonidos en este espacio de trabajo.
sounds-in = Tableros de sonidos en { $workspace }
sounds-add = Añadir tablero de sonidos
sounds-new-menu = Nuevo tablero de sonidos…

## Welcome
welcome-title = Hagamos que tus agentes hablen
welcome-done = listo
listen-in-browser = Escuchar en este navegador
welcome-connect-device = Conectar dispositivo
welcome-with-key = Con clave
welcome-without-key = Sin clave
welcome-keyless-info = Así, cualquier agente de este equipo puede hacerlo hablar.
welcome-keyless-about = Acerca de los agentes sin clave
welcome-keyless-network = Sin clave, cualquiera en tu red puede hacer hablar a este servidor.
play-test = Reproducir prueba
welcome-skip = Omitir configuración

## Pop-ups
rename = Cambiar nombre
device-off-everywhere = Desactivado en todos los espacios de trabajo.
turn-on = Activar
device-id-info = Los agentes usan el ID o el nombre. Cambiar el ID deja sin funcionar a los agentes que usan el anterior.
tags = Etiquetas
add-tag = Añadir etiqueta
remove-tag = Quitar etiqueta
master-volume = Volumen general
master-volume-info = Ajusta todo lo que suena aquí.
master-volume-about = Acerca del volumen general
queue = Cola
queue-items = elementos
sounds-at-once-info = 1: de uno en uno.
sounds-at-once-about = Acerca de los sonidos simultáneos
device-browser = Navegador
last-seen = Última conexión
data-used-today = Datos usados hoy
hardware = Hardware
device-remove-note = Sale de todos los espacios de trabajo. Para volver a usarlo, conéctalo de nuevo.
remove = Quitar
no-workspace = Sin espacio de trabajo
agent-connected = Conectado
agent-last-call = Última llamada
agent-last-seen-from = Última conexión desde
agent-remove-note = Su clave deja de funcionar en todos los espacios de trabajo.
connect-agent = Conectar agente
agent-name-placeholder = p. ej., Portátil del trabajo
agent-only-workspace = Solo este espacio de trabajo
connect = Conectar
board-empty = Aún no hay elementos.
play-here = Reproducir aquí
edit = Editar
phrase = Frase
save = Guardar
board-add-phrase = Añadir una frase
phrase-name-placeholder = p. ej., Pruebas fallidas
phrase-placeholder = p. ej., Las pruebas fallaron. Échales un vistazo.
add = Añadir
previous-page = Página anterior
previous = Anterior
next-page = Página siguiente
next = Siguiente
upload-files = Archivos…
upload-folder = Carpeta…
uploads-about = Acerca de las subidas
board-delete = Eliminar tablero
delete = Eliminar
board-new = Nuevo tablero de sonidos
board-name-placeholder = p. ej., Alertas de compilación

## Pop-ups
sounds-at-once = Sonidos simultáneos
rename-named = Cambiar nombre de { $name }
remove-tag-named = Quitar etiqueta { $tag }
create-tag-before = Crear etiqueta “
create-tag-after = ”
remove-named-question = ¿Quitar { $name }?
board-items-in = Elementos de { $name }
play-named-here = Reproducir { $name } aquí
edit-named = Editar { $name }
remove-named = Quitar { $name }
board-pages-of = Páginas de { $name }
page-number = Página { $number }
delete-named-question = ¿Eliminar { $name }?

## Pop-ups
unhide = Mostrar
hide = Ocultar
device-remove = Quitar dispositivo
agent-remove = Quitar agente
pager-range = { $range } de { $total }
board-add-phrase-button = Añadir frase
upload = Subir
board-delete-items =
    { $count ->
        [0] Está vacío.
        [one] También se elimina su único elemento.
       *[other] También se eliminan sus { $count } elementos.
    }

## Settings
voice = Voz
turn-off = Desactivar
keep-for = Conservar durante
engine = Motor
default-volume = Volumen predeterminado
volume-range = Rango de volumen permitido
workspace = Espacio de trabajo
default-volume-info = Cuando un agente no indica volumen.
computer-speakers-off-question = ¿Desactivar los altavoces de este equipo?
browsers-off-question = ¿Desactivar navegadores y teléfonos?
trusted-proxy = Proxy de confianza
this-workspace = Este espacio de trabajo
computer-speakers = Altavoces de este equipo
soundboards = Tableros de sonidos
signed-in = Sesiones iniciadas
set-at-start = Se define al iniciar el servidor.
server-log-level = Nivel de registro del servidor
server-log = Registro del servidor
speech-text-off-info = Desactivado: solo se guarda quién, cuándo y dónde, durante 24 horas.
longest-sound-off = Desactivado: límite predeterminado del motor.
any-text-off = Desactivado: los agentes solo pueden reproducir elementos de tableros de sonidos.
no-soundboards = Aún no hay tableros de sonidos.
no-agents = Aún no hay agentes.
more-voices = Más voces…
unit-mb = MB
make-default = Hacer predeterminado
longest-upload-seconds = Subida más larga en segundos
longest-upload = Subida más larga
longest-text = Texto más largo
longest-sound-seconds = Sonido más largo en segundos
largest-upload-mb = Subida más grande en megabytes
largest-upload = Subida más grande
computer-speakers-off-note = Sus altavoces salen de todos los espacios de trabajo y los agentes no pueden reproducir en ellos.
workspace-delete-note = Sus dispositivos, agentes y tableros de sonidos se conservan; solo salen de él.
global = Global
for-every-workspace = Para todos los espacios de trabajo.
workspace-delete = Eliminar espacio de trabajo
data-folder = Carpeta de datos
current-password = Contraseña actual
copy-address = Copiar dirección
copy = Copiar
confirm-password = Confirmar nueva contraseña
unit-characters = caracteres
browsers-off-note = Los navegadores y teléfonos salen de todos los espacios de trabajo y los agentes no pueden reproducir en ellos.
browsers-and-phones = Navegadores y teléfonos
password-info = Al menos 8 caracteres. Se cierra la sesión en los demás navegadores.
longest-sound-info = Todo sonido o habla se detiene aquí. 0: sin límite.
always-encrypted = Siempre cifrado.
default-workspace-info = Los agentes que usan la dirección simple usan el predeterminado.
volume-range-info = Los agentes pueden pedir cualquier volumen de este rango. Cada dispositivo lo ajusta según su volumen general.
activity-log = Registro de actividad
volume-range-about = Acerca del rango de volumen
text-limit-about = Acerca del límite de texto
password-about = Acerca de la contraseña
default-about = Acerca del predeterminado
address-about = Acerca de la dirección
speech-text-about = Acerca del texto hablado
longest-sound-about = Acerca del sonido más largo
global-about = Acerca de los ajustes globales
folders-about = Acerca de las carpetas
default-volume-about = Acerca del volumen predeterminado
audio-about = Acerca del audio
any-text-about = Acerca de cualquier texto

## Settings
model = Modelo
dismiss = Descartar
url = URL
update = Actualizar
stop-downloading = Detener descarga
stop = Detener
hf-token-info = Basta con acceso de lectura. Si no hay uno, se usa el token guardado por el comando hf en este equipo.
engine-versions-note = Solo versiones que este Agent Speak conoce, verificadas antes de usarse.
engine-remove-note = Se detiene y se eliminan sus archivos.
installed-voices = Voces instaladas
install = Instalar
accept-licenses = Acepto las licencias
endpoint = Endpoint
download = Descargar
api-key = Clave de API
hf-accept = Aceptar en Hugging Face
hf-token-about = Acerca del token

## Settings
address = Dirección
allow-any-text = Permitir cualquier texto
limit-text = Limitar longitud del texto
keep-speech-text = Conservar texto hablado
new-password = Nueva contraseña
longest-sound = Sonido más largo
audio-folder = Carpeta de audio
audio = Audio

## Settings
hf-token = Token de Hugging Face

## Settings
address-info = Los agentes se conectan aquí.
address-info-id = ID: { $id }.
hidden = Oculto
change = Cambiar
set = Definir
none = Ninguno
last-change = Último cambio
log-older =
    { $count ->
        [one] { $count } más antiguo
       *[other] { $count } más antiguos
    }
footnote-version = Agent Speak { $version } · en marcha desde hace { $uptime }

## Engines
in-use = En uso
close-named = Cerrar { $name }
saved = Guardado
used-by = Usado por { $names }
model-terms = CC BY 4.0 y los términos de Kyutai
voices = Voces
add-voices = Añadir voces
engine-in-use = { $name } está en uso
engine-switch-first = Cambia primero estos espacios de trabajo: { $names }.

## Page scripts
js-theme-label = Tema: { $name }
js-paused = En pausa
js-why-system-controls = Pausado desde la pantalla de bloqueo o los auriculares.
js-why-needs-tap = El navegador detuvo el sonido hasta que toques la pantalla.
js-why-stopped = El sonido se detuvo.
js-not-connected = Sin conexión
js-connection-good = Buena
js-connection-lost = Perdida
js-reconnecting = Reconectando
js-not-listening = Sin escuchar
js-show-less = Mostrar menos
js-just-now = ahora mismo
js-over-an-hour-ago = hace más de una hora
js-minutes-ago = hace { $minutes } min
js-today = Hoy
js-yesterday = Ayer
js-copied = Copiado
js-press-to-copy = Pulsa Ctrl+C para copiar
js-copy-command = Copiar comando
js-didnt-play = Eso no se reprodujo.
js-uploading = Subiendo { $index } de { $total }…
js-more-count = { $count } más
js-that-folder = Esa carpeta
js-those-files = Esos archivos

## Activity rows
ago-just-now = Ahora mismo
ago-minutes = hace { $count } min
ago-hours = hace { $count } h
ago-yesterday = Ayer
ago-days =
    { $count ->
        [one] hace 1 día
       *[other] hace { $count } días
    }
span-under-minute = menos de un minuto
span-minutes = { $count } min
span-hours = { $count } h
span-days =
    { $count ->
        [one] 1 día
       *[other] { $count } días
    }
retention-days =
    { $count ->
        [one] 1 día
       *[other] { $count } días
    }
retention-hours =
    { $count ->
        [one] 1 hora
       *[other] { $count } horas
    }
status-playing = Reproduciendo
status-ready = Listo
status-paused = En pausa
status-offline = Sin conexión
status-off = Desactivado
result-waiting = En espera
result-playing = Reproduciendo
result-played = Reproducido
result-stopped = Detenido
result-not-played = No reproducido
reason-joined = : { $reason }
reason-nothing-listening = nada estaba escuchando
reason-nothing-listening-sentence = Nada estaba escuchando.
reason-speaker = no se pudo usar el altavoz
reason-speaker-sentence = No se pudo usar el altavoz.
reason-timed-out = tardó demasiado
reason-timed-out-sentence = Tardó demasiado.
reason-too-long = el sonido es demasiado largo
reason-too-long-sentence = El sonido es demasiado largo.
reason-unreadable = no se pudo leer el audio
reason-unreadable-sentence = No se pudo leer el audio.
reason-engine = falló el motor de voz
reason-engine-sentence = Falló el motor de voz.
reason-other = algo salió mal
reason-other-sentence = Algo salió mal.
summary-sound = Sonido { $name }
kind-speech = habla
quote-speech = Habla
quote-text = “{ $text }”
kind-sound = sonido “{ $name }”
quote-sound = Sonido “{ $name }”
kind-audio = archivo de audio
quote-audio = Archivo de audio
sent-nothing-listening = nada escuchando
sent-tag = etiqueta { $tag }

## Devices and agents
connection-paused-browser = Pausado por el navegador
connection-paused-device = Pausado en el dispositivo
connection-tcp = Conectado (ruta alternativa, TCP)
connection-connected = Conectado
seen-now = Ahora
seen-never = Nunca
step-hear = Elige dónde escucharlo
step-agent = Conecta un agente
error-device-id = Ese ID no se puede usar: los ID son únicos y usan letras, dígitos, “.”, “_” o “-”.
error-tag = Las etiquetas usan letras minúsculas, dígitos y guiones.
error-device-name = Ese nombre no se puede usar: es el nombre o ID de otro dispositivo, o tiene más de 64 caracteres.
error-not-saved = Cambiado, pero no guardado: se restablece al reiniciar el servidor.
error-playback = La cola admite de 1 a 256 elementos; sonidos simultáneos, de 1 a 8.
error-generic = Eso no funcionó.
command-other = Otro
agent-not-used = Aún sin usar
active-now = Activo ahora

## Settings summaries
count-devices =
    { $count ->
        [one] 1 dispositivo
       *[other] { $count } dispositivos
    }
count-agents =
    { $count ->
        [one] 1 agente
       *[other] { $count } agentes
    }
count-agent-keys =
    { $count ->
        [one] 1 clave de agente
       *[other] { $count } claves de agente
    }
count-boards =
    { $count ->
        [one] 1 tablero
       *[other] { $count } tableros
    }
count-addresses =
    { $count ->
        [one] 1 dirección
       *[other] { $count } direcciones
    }
count-voices =
    { $count ->
        [one] 1 voz
       *[other] { $count } voces
    }
count-signed-in =
    { $count ->
        [one] 1 navegador con sesión iniciada
       *[other] { $count } navegadores con sesión iniciada
    }
count-items =
    { $count ->
        [one] 1 elemento
       *[other] { $count } elementos
    }
choice-tag = Etiqueta: { $tag }
error-whole-number = Usa un número entero.
error-text-limit = El texto más largo es de 1 a { $maximum } caracteres.
error-agent-exists = Otro agente ya tiene ese nombre.
error-name-length = Usa de 1 a 64 caracteres.
error-agent-named-exists = Ya existe un agente llamado “{ $name }”.
speech-boards-only = Solo tableros de sonidos
speech-text-up-to = Cualquier texto, hasta { $count } caracteres
speech-any-text = Cualquier texto
history-kept = Texto hablado conservado { $time }
history-not-kept = Texto hablado no conservado
engine-no-endpoint = Sin endpoint
engine-no-model = Sin modelo
engine-on-computer = En este equipo
engine-not-installed = No instalado
engine-not-built = No compilado para este equipo
account-no-password = Sin contraseña
account-password-set = Contraseña definida

## Activity log
log-user-create = Creó el propietario
log-password-set = Definió una contraseña
log-password-clear = Quitó la contraseña
log-session-start = Inició sesión
log-session-end = Cerró sesión
log-guest-enable = Permitió agentes sin clave
log-guest-disable = Rechazó agentes sin clave
log-workspace-default = Cambió el espacio de trabajo predeterminado
log-workspace-history = Cambió el historial de un espacio de trabajo
log-workspace-policy = Cambió el control del habla o los tableros de sonidos de un espacio de trabajo
log-device-add = Añadió el dispositivo { $detail }
log-device-remove = Quitó el dispositivo { $detail }
log-device-tags = Cambió las etiquetas de { $detail }
log-device-label = Cambió el nombre del dispositivo { $detail }
log-device-on = Activó { $detail }
log-device-off = Desactivó { $detail }
log-output-save = Cambió la salida { $detail }
log-token-create = Conectó el agente { $detail }
log-token-revoke = Quitó el agente { $detail }
log-token-rename = Cambió el nombre del agente { $detail }
log-reach-set = Los agentes pueden llegar a: { $detail }
log-workspace-create = Creó el espacio de trabajo { $detail }
log-workspace-rename = Cambió el nombre de un espacio de trabajo a { $detail }
log-workspace-delete = Eliminó el espacio de trabajo { $detail }
log-workspace-device-add = Añadió el dispositivo { $detail } a un espacio de trabajo
log-workspace-device-remove = Sacó el dispositivo { $detail } de un espacio de trabajo
log-workspace-agent-add = Añadió el agente { $detail } a un espacio de trabajo
log-workspace-agent-remove = Sacó el agente { $detail } de un espacio de trabajo
log-workspace-voice = Cambió la voz de un espacio de trabajo a { $detail }
log-workspace-default-order = Definió el orden predeterminado de un espacio de trabajo: { $detail }
log-device-playback = Cambió el volumen o la cola de { $detail }
log-settings-change = Cambió los ajustes del servidor: { $detail }
log-soundboard-create = Creó el tablero de sonidos { $detail }
log-soundboard-rename = Cambió el nombre de un tablero de sonidos a { $detail }
log-soundboard-delete = Eliminó el tablero de sonidos { $detail }
log-soundboard-edit = Editó el tablero de sonidos { $detail }
log-soundboard-item-add = Añadió { $detail }
log-soundboard-item-edit = Editó el elemento de tablero { $detail }
log-soundboard-item-remove = Quitó el elemento de tablero { $detail }
log-engine-install = Empezó a instalar { $detail }
log-engine-install-failed = No pudo instalar { $detail }
log-engine-remove = Quitó { $detail }
log-engine-endpoint = Definió el endpoint compatible con OpenAI como { $detail }
log-engine-setup = Empezó a descargar { $detail }
log-session-revoke = Cerró la sesión de { $detail }
log-engine-voice-remove = Quitó la voz de Pocket TTS { $detail }
log-engine-setup-failed = No pudo descargar { $detail }
log-engine-setup-stopped = Detuvo la descarga de { $detail }
log-device-rename = Cambió el nombre del dispositivo { $old } a { $new }
log-workspace-voice-profile = Configuró un espacio de trabajo para hablar con el motor del archivo de perfil
log-workspace-default-order-none = Borró el orden predeterminado de un espacio de trabajo

## Engines, account and sounds
error-longest-sound = El sonido más largo es de 3600 s como máximo.
error-longest-upload = La subida más larga es de 1 a 600 s.
error-largest-upload = La subida más grande es de 1 a 100 MB.
license-your-recording = Tu grabación
set-up = Configurar
job-stopping = Deteniendo…
job-downloading = Descargando…
job-downloading-count = Descargando · { $done } de { $total }
job-updating = Actualizando a { $version }
job-installing = Instalando { $version }
job-of = { $done } de { $total }
job-checking = verificando
engines-none-installed = Ninguno instalado
engines-installed =
    { $count ->
        [one] { $count } instalado
       *[other] { $count } instalados
    }
error-pocket-no-answer = Pocket TTS no respondió.
error-token = Ese token no se puede usar.
error-choose-voice = Elige una voz para descargar.
error-accept-licenses = Acepta las licencias para descargar.
error-couldnt-remove = No se pudo quitar { $name }.
error-whole-numbers = Usa números enteros.
error-wrong-password = La contraseña actual no es correcta.
error-too-many = Demasiados intentos. Vuelve a intentarlo en { $seconds } s.
error-password-mismatch = Las contraseñas nuevas no coinciden.
server-sounds-any-length = Sonidos de cualquier duración
server-sounds-up-to = Sonidos de hasta { $seconds } s
server-uploads-up-to = subidas de hasta { $megabytes } MB
log-level-errors = Errores
log-level-warnings = Advertencias
log-level-info = Información
log-level-debug = Depuración
log-level-trace = Traza
error-id-taken = Ese ID ya está en uso.
error-workspace-id = Los ID usan letras minúsculas, dígitos y guiones simples, y empiezan por una letra.
error-name-is-length = Un nombre tiene de 1 a 64 caracteres.
unknown-browser = Navegador desconocido
skipped-big = más de { $megabytes } MB
skipped-long = más de { $seconds } s
skipped-format = no es WAV, MP3, FLAC ni Ogg
skipped-decode = no se puede decodificar el audio: está dañado o usa una codificación no compatible
skipped-length = no se puede leer la duración: puede estar dañado
skipped-other = no se pudo guardar
skipped-group = { $names } ({ $reason })
skipped = No añadidos: { $groups }.
sound-phrase = Frase · “{ $text }”
sound-file = Sonido
error-names-length = Los nombres tienen de 1 a 64 caracteres.
error-phrase-length = Una frase tiene de 1 a 1000 caracteres.
error-item-id = Otro elemento ya tiene ese ID.
error-file-big = Ese archivo ocupa más de { $megabytes } MB.
error-file-long = Ese sonido dura más de { $seconds } s.
error-file-decode = No se puede decodificar el audio de ese archivo: está dañado o usa una codificación no compatible.
error-file-length = No se puede leer la duración de ese archivo; puede estar dañado.
error-file-format = Ese archivo no es WAV, MP3, FLAC ni Ogg.

## Sign-in errors
error-wrong-password-only = Contraseña incorrecta.
error-wrong-user-or-password = Usuario o contraseña incorrectos.
error-code-wait = Demasiados intentos. Espera { $seconds } s y vuelve a intentarlo.
error-code =
    { $minutes ->
        [one] Ese código no funcionó. Un código sirve una vez, durante { $minutes } minuto.
       *[other] Ese código no funcionó. Un código sirve una vez, durante { $minutes } minutos.
    }

## Agents and queue
agent-removed = agente quitado
agent-no-key = { $name } (sin clave)
agent-without-key = agente sin clave
queue-playing = { $count } en reproducción
queue-waiting = { $count } en espera
queue-nothing = no suena nada

## Settings sections
settings-general = General
settings-speech = Control del habla
nav-history = Historial
settings-engines = Motores
settings-account = Cuenta
settings-server = Servidor
settings-network = Red
settings-appearance = Apariencia
appearance-summary = Tema e idioma, para este navegador

## Engines, devices and uploads
error-device-name-taken = “{ $name }” ya es el nombre de un dispositivo.
error-device-not-saved = No se guardó el dispositivo.
error-engine-not-installed = { $engine } no está instalado.
error-os-cant-speak = La voz del sistema no puede hablar. Elige un motor.
voice-cant-speak = No puede hablar
error-voice-not-offered = Esa voz no está disponible.
error-no-voices = Este motor no tiene voces instaladas.
error-choose-engine = Primero elige un motor.
error-voice-in-use = { $name } lo usa { $names }.
upload-note = WAV, MP3, FLAC u Ogg, hasta { $seconds } s y { $megabytes } MB cada uno. Una carpeta añade todos sus sonidos. También puedes soltar archivos o una carpeta en el tablero.
unit-seconds = s
