# Agent Speak web pages, French. Message names say where they show.

language-menu = Langue

## Listening view
theme-auto-label = Thème : auto
listen-advanced = Avancé
listen-start = Écouter
listen-details = Détails
listen-reach = Les agents joignent cet appareil sous le nom
listen-tag-chip = étiquette : { $tag }
listen-connection = Connexion
js-connecting = Connexion…
listen-data-today = Données aujourd’hui
listen-sound-goes-to = Le son sort sur
listen-default-output = Sortie par défaut
listen-connection-log = Journal de connexion
listen-stop = Arrêter l’écoute
js-paused-by-phone = Mis en pause par votre téléphone
js-why-other-app = Une autre app a pris le son.
listen-resume = Reprendre
listen-missed = Les messages manqués sont dans l’historique.
close = Fermer
js-log-empty = Rien pour l’instant.

## This browser's card
js-listening = À l’écoute
js-nothing-yet = Rien pour l’instant
js-show-all = Tout afficher
now-also-on = Aussi en lecture sur

## Listening page forms
listen-title = Écouter
listen-here-title = Écouter sur cet appareil
field-name = Nom
listen-name-hint = Les agents voient ce nom.
listen-add-tags = Ajouter des étiquettes
listen-use-code = Utiliser un code
listen-code = Code
listen-code-hint = Depuis « Ajouter un appareil » sur un écran connecté.
listen-sign-in-instead = Se connecter plutôt
sign-in = Se connecter
field-username = Nom d’utilisateur
field-password = Mot de passe
listen-or = ou

## Sign-in page
signin-forgot-before = Mot de passe oublié ? Exécutez
signin-forgot-after = sur le serveur.

## Theme
theme = Thème
js-theme-auto = Auto
js-theme-light = Clair
js-theme-dark = Sombre

## Language menu
language-browser = Langue du navigateur

## App header
nav-activity = Activité
workspace-menu-label = Espace de travail : { $name }
workspaces = Espaces de travail
badge-default = Par défaut
workspace-new-menu = Nouvel espace de travail…
workspace-settings = Paramètres de l’espace de travail
nav-main = Principal
nav-devices = Appareils
nav-agents = Agents
nav-sounds = Sons
nav-settings = Paramètres
js-listen-page = Page d’écoute
js-listen-page-on = Page d’écoute : à l’écoute
sign-out = Se déconnecter
workspace-new = Nouvel espace de travail
workspace-name-placeholder = ex. Travail client
field-id = ID
workspace-id-info = Les agents l’utilisent dans l’adresse. Il ne pourra plus changer.
about-id = À propos de l’ID
id-from-name = D’après le nom
cancel = Annuler
create = Créer

## Stop all
stop-all-tip = Arrêter ce qui joue et ce qui attend, sur tous les appareils
stop-all-idle = Tout arrêter, rien en lecture
stop-all-count =
    { $count ->
        [one] Tout arrêter, { $count } message
       *[other] Tout arrêter, { $count } messages
    }
stop-all = Tout arrêter

## History
history = Historique
history-show = Afficher
history-everything = Tout
history-not-played = Non lus
history-empty = Rien ici.
history-said = Dit
history-from = De
history-sent-to = Envoyé à
history-why = Raison

## Test sentence result
test-no-device = Aucun appareil prêt
test-playing-on = Lecture sur { $devices }

## Pairing
pair-scan-phone =
    { $minutes ->
        [one] Scannez avec l’appareil photo du téléphone. Le code sert une fois, pendant { $minutes } minute.
       *[other] Scannez avec l’appareil photo du téléphone. Le code sert une fois, pendant { $minutes } minutes.
    }
pair-no-camera-phone-before = Pas d’appareil photo ? Ouvrez
pair-no-camera-phone-after = sur le téléphone et saisissez

## Add a device page
pair-title = Ajouter un appareil
pair-scan-device =
    { $minutes ->
        [one] Scannez avec l’appareil photo de l’appareil. Le code sert une fois, pendant { $minutes } minute.
       *[other] Scannez avec l’appareil photo de l’appareil. Le code sert une fois, pendant { $minutes } minutes.
    }
pair-no-camera = Pas d’appareil photo ?
pair-open-before = Ouvrez
pair-open-device-after = sur l’appareil et saisissez
done = Terminé

## Commands
copy-command = Copier la commande

## Activity
this-browser = Ce navigateur
activity-other-devices = Autres appareils
nothing-playing = Rien en lecture.
activity-playing = En lecture
activity-attention = À vérifier
activity-device-paused = { $device } est en pause
activity-see-device = Voir l’appareil
activity-cant-speak = Les agents ne peuvent pas parler dans cet espace de travail
activity-choose-voice = Choisir une voix
activity-recent = Récent
see-all = Tout voir

## Activity
activity-waiting-here = En attente ici
activity-waiting = En attente
activity-playing-on = En lecture sur
activity-also-on = Aussi sur

## Agents
agent-tool = Outil de l’agent

## Devices
badge-system-default = Par défaut du système
devices-empty = Aucun appareil dans cet espace de travail.
devices-order-label = Appareils de { $workspace }, dans l’ordre utilisé par les agents
devices-move = Déplacer { $device } : touches fléchées
devices-drag = Glisser pour réordonner
devices-remove-from = Retirer { $device } de { $workspace }
devices-remove-tip = Retirer de l’espace de travail
devices-add = Ajouter un appareil
devices-connect-menu = Connecter un appareil…

## Agents
agents-in = Agents de { $workspace }
agents-limited = Limité à { $workspace }
agents-anonymous = Agents anonymes
agents-anonymous-info = Clients MCP qui n’envoient aucun en-tête d’authentification.
agents-anonymous-about = À propos des agents anonymes
agents-no-key = Sans clé
agents-add = Ajouter un agent
agents-connect-menu = Connecter un agent…
agents-connect-named = Connecter « { $name } »
agents-run-on-machine = À exécuter sur la machine de l’agent :
agents-secret-once = Contient une clé secrète, affichée une seule fois.

## Sounds
sounds-empty = Aucune table de sons dans cet espace de travail.
sounds-in = Tables de sons de { $workspace }
sounds-add = Ajouter une table de sons
sounds-new-menu = Nouvelle table de sons…

## Welcome
welcome-title = Faisons parler vos agents
welcome-done = fait
listen-in-browser = Écouter dans ce navigateur
welcome-connect-device = Connecter un appareil
welcome-with-key = Avec une clé
welcome-without-key = Sans clé
welcome-keyless-info = Tout agent sur cet ordinateur peut alors le faire parler.
welcome-keyless-about = À propos des agents sans clé
welcome-keyless-network = Sans clé, n’importe qui sur votre réseau peut faire parler ce serveur.
play-test = Lire un test
welcome-skip = Passer la configuration

## Pop-ups
rename = Renommer
device-off-everywhere = Désactivé pour tous les espaces de travail.
turn-on = Activer
device-id-info = Les agents utilisent l’ID ou le nom. Changer l’ID casse les agents qui utilisent l’ancien.
tags = Étiquettes
add-tag = Ajouter une étiquette
remove-tag = Retirer l’étiquette
master-volume = Volume principal
master-volume-info = S’applique à tout ce qui joue ici.
master-volume-about = À propos du volume principal
queue = File d’attente
queue-items = éléments
sounds-at-once-info = 1 : un à la fois.
sounds-at-once-about = À propos des sons simultanés
device-browser = Navigateur
last-seen = Vu pour la dernière fois
data-used-today = Données utilisées aujourd’hui
hardware = Matériel
device-remove-note = Il quitte tous les espaces de travail. Pour le réutiliser, reconnectez-le.
remove = Retirer
no-workspace = Aucun espace de travail
agent-connected = Connecté
agent-last-call = Dernier appel
agent-last-seen-from = Vu pour la dernière fois depuis
agent-remove-note = Sa clé cesse de fonctionner dans tous les espaces de travail.
connect-agent = Connecter un agent
agent-name-placeholder = ex. Portable du travail
agent-only-workspace = Cet espace de travail uniquement
connect = Connecter
board-empty = Aucun élément pour l’instant.
play-here = Lire ici
edit = Modifier
phrase = Phrase
save = Enregistrer
board-add-phrase = Ajouter une phrase
phrase-name-placeholder = ex. Tests échoués
phrase-placeholder = ex. Les tests ont échoué. Jetez un œil.
add = Ajouter
previous-page = Page précédente
previous = Précédent
next-page = Page suivante
next = Suivant
upload-files = Fichiers…
upload-folder = Dossier…
uploads-about = À propos des envois
board-delete = Supprimer la table
delete = Supprimer
board-new = Nouvelle table de sons
board-name-placeholder = ex. Alertes de build

## Pop-ups
sounds-at-once = Sons simultanés
rename-named = Renommer { $name }
remove-tag-named = Retirer l’étiquette { $tag }
create-tag-before = Créer l’étiquette « 
create-tag-after =  »
remove-named-question = Retirer { $name } ?
board-items-in = Éléments de { $name }
play-named-here = Lire { $name } ici
edit-named = Modifier { $name }
remove-named = Retirer { $name }
board-pages-of = Pages de { $name }
page-number = Page { $number }
delete-named-question = Supprimer { $name } ?

## Pop-ups
unhide = Afficher
hide = Masquer
device-remove = Retirer l’appareil
agent-remove = Retirer l’agent
pager-range = { $range } sur { $total }
board-add-phrase-button = Ajouter une phrase
upload = Envoyer
board-delete-items =
    { $count ->
        [0] Elle est vide.
        [one] Son élément est aussi supprimé.
       *[other] Ses { $count } éléments sont aussi supprimés.
    }

## Settings
voice = Voix
turn-off = Désactiver
keep-for = Conserver
engine = Moteur
default-volume = Volume par défaut
volume-range = Plage de volume autorisée
workspace = Espace de travail
default-volume-info = Quand un agent ne fixe aucun volume.
computer-speakers-off-question = Désactiver les haut-parleurs de cet ordinateur ?
browsers-off-question = Désactiver les navigateurs et téléphones ?
trusted-proxy = Proxy de confiance
this-workspace = Cet espace de travail
computer-speakers = Haut-parleurs de cet ordinateur
soundboards = Tables de sons
signed-in = Connecté
set-at-start = Défini au démarrage du serveur.
server-log-level = Niveau de journal du serveur
server-log = Journal du serveur
speech-text-off-info = Désactivé : seuls qui, quand et où sont gardés, 24 heures.
longest-sound-off = Désactivé : limite par défaut du moteur.
any-text-off = Désactivé : les agents ne peuvent lire que les éléments des tables de sons.
no-soundboards = Aucune table de sons pour l’instant.
no-agents = Aucun agent pour l’instant.
more-voices = Plus de voix…
unit-mb = MB
make-default = Définir par défaut
longest-upload-seconds = Envoi le plus long en secondes
longest-upload = Envoi le plus long
longest-text = Texte le plus long
longest-sound-seconds = Son le plus long en secondes
largest-upload-mb = Envoi le plus gros en mégaoctets
largest-upload = Envoi le plus gros
computer-speakers-off-note = Ses haut-parleurs quittent tous les espaces de travail, et les agents ne peuvent plus y jouer.
workspace-delete-note = Ses appareils, agents et tables de sons restent ; ils le quittent simplement.
global = Global
for-every-workspace = Pour tous les espaces de travail.
workspace-delete = Supprimer l’espace de travail
data-folder = Dossier de données
current-password = Mot de passe actuel
copy-address = Copier l’adresse
copy = Copier
confirm-password = Confirmer le nouveau mot de passe
unit-characters = caractères
browsers-off-note = Les navigateurs et téléphones quittent tous les espaces de travail, et les agents ne peuvent plus y jouer.
browsers-and-phones = Navigateurs et téléphones
password-info = Au moins 8 caractères. Les autres navigateurs sont déconnectés.
longest-sound-info = Tout son ou parole s’arrête ici. 0 : aucune limite.
always-encrypted = Toujours chiffré.
default-workspace-info = Les agents sur l’adresse simple utilisent l’espace par défaut.
volume-range-info = Les agents peuvent demander tout volume de cette plage. Chaque appareil l’ajuste selon son volume principal.
activity-log = Journal d’activité
volume-range-about = À propos de la plage de volume
text-limit-about = À propos de la limite de texte
password-about = À propos du mot de passe
default-about = À propos de l’espace par défaut
address-about = À propos de l’adresse
speech-text-about = À propos du texte de la parole
longest-sound-about = À propos du son le plus long
global-about = À propos des paramètres globaux
folders-about = À propos des dossiers
default-volume-about = À propos du volume par défaut
audio-about = À propos de l’audio
any-text-about = À propos du texte libre

## Settings
model = Modèle
dismiss = Ignorer
url = URL
update = Mettre à jour
stop-downloading = Arrêter le téléchargement
stop = Arrêter
hf-token-info = L’accès en lecture suffit. Sans jeton, celui enregistré par la commande hf sur cet ordinateur est utilisé.
engine-versions-note = Uniquement les versions connues de cet Agent Speak, vérifiées avant usage.
engine-remove-note = Il s’arrête, et ses fichiers sont supprimés.
installed-voices = Voix installées
install = Installer
accept-licenses = J’accepte les licences
endpoint = Point de terminaison
download = Télécharger
api-key = Clé API
hf-accept = Accepter sur Hugging Face
hf-token-about = À propos du jeton

## Settings
address = Adresse
allow-any-text = Autoriser tout texte
limit-text = Limiter la longueur du texte
keep-speech-text = Conserver le texte de la parole
new-password = Nouveau mot de passe
longest-sound = Son le plus long
audio-folder = Dossier audio
audio = Audio

## Settings
hf-token = Jeton Hugging Face

## Settings
address-info = Les agents se connectent ici.
address-info-id = ID : { $id }.
hidden = Masqué
change = Modifier
set = Définir
none = Aucun
last-change = Dernière modification
log-older =
    { $count ->
        [one] { $count } plus ancienne
       *[other] { $count } plus anciennes
    }
footnote-version = Agent Speak { $version } · actif depuis { $uptime }

## Engines
in-use = Utilisé
close-named = Fermer { $name }
saved = Enregistré
used-by = Utilisé par { $names }
model-terms = CC BY 4.0 et conditions de Kyutai
voices = Voix
add-voices = Ajouter des voix
engine-in-use = { $name } est utilisé
engine-switch-first = Changez d’abord ces espaces de travail : { $names }.

## Page scripts
js-theme-label = Thème : { $name }
js-paused = En pause
js-why-system-controls = Mis en pause depuis l’écran verrouillé ou le casque.
js-why-needs-tap = Le navigateur a coupé le son jusqu’à ce que vous touchiez l’écran.
js-why-stopped = Le son s’est arrêté.
js-not-connected = Non connecté
js-connection-good = Bonne
js-connection-lost = Perdue
js-reconnecting = Reconnexion…
js-not-listening = Pas à l’écoute
js-show-less = Afficher moins
js-just-now = à l’instant
js-over-an-hour-ago = il y a plus d’une heure
js-minutes-ago = il y a { $minutes } min
js-today = Aujourd’hui
js-yesterday = Hier
js-copied = Copié
js-press-to-copy = Appuyez sur Ctrl+C pour copier
js-copy-command = Copier la commande
js-didnt-play = Ça n’a pas été lu.
js-uploading = Envoi { $index } sur { $total }…
js-more-count = { $count } de plus
js-that-folder = Ce dossier
js-those-files = Ces fichiers

## Activity rows
ago-just-now = À l’instant
ago-minutes = Il y a { $count } min
ago-hours = Il y a { $count } h
ago-yesterday = Hier
ago-days =
    { $count ->
        [one] Il y a { $count } jour
       *[other] Il y a { $count } jours
    }
span-under-minute = moins d’une minute
span-minutes = { $count } min
span-hours = { $count } h
span-days =
    { $count ->
        [one] { $count } jour
       *[other] { $count } jours
    }
retention-days =
    { $count ->
        [one] { $count } jour
       *[other] { $count } jours
    }
retention-hours =
    { $count ->
        [one] { $count } heure
       *[other] { $count } heures
    }
status-playing = En lecture
status-ready = Prêt
status-paused = En pause
status-offline = Hors ligne
status-off = Désactivé
result-waiting = En attente
result-playing = En lecture
result-played = Lu
result-stopped = Arrêté
result-not-played = Non lu
reason-joined =  : { $reason }
reason-nothing-listening = rien n’était à l’écoute
reason-nothing-listening-sentence = Rien n’était à l’écoute.
reason-speaker = le haut-parleur était inutilisable
reason-speaker-sentence = Le haut-parleur était inutilisable.
reason-timed-out = c’était trop long
reason-timed-out-sentence = C’était trop long.
reason-too-long = le son est trop long
reason-too-long-sentence = Le son est trop long.
reason-unreadable = l’audio est illisible
reason-unreadable-sentence = L’audio est illisible.
reason-engine = le moteur vocal a échoué
reason-engine-sentence = Le moteur vocal a échoué.
reason-other = un problème est survenu
reason-other-sentence = Un problème est survenu.
summary-sound = Son { $name }
kind-speech = parole
quote-speech = Parole
quote-text = « { $text } »
kind-sound = son « { $name } »
quote-sound = Son « { $name } »
kind-audio = fichier audio
quote-audio = Fichier audio
sent-nothing-listening = rien à l’écoute
sent-tag = étiquette { $tag }

## Devices and agents
connection-paused-browser = Mis en pause par le navigateur
connection-paused-device = Mis en pause sur l’appareil
connection-tcp = Connecté (route de secours, TCP)
connection-connected = Connecté
seen-now = Maintenant
seen-never = Jamais
step-hear = Choisir où l’entendre
step-agent = Connecter un agent
error-device-id = Cet ID est inutilisable : les ID sont uniques et utilisent lettres, chiffres, « . », « _ » ou « - ».
error-tag = Les étiquettes utilisent minuscules, chiffres et traits d’union.
error-device-name = Ce nom est inutilisable : c’est le nom ou l’ID d’un autre appareil, ou il dépasse 64 caractères.
error-not-saved = Modifié mais non enregistré : réinitialisé au redémarrage du serveur.
error-playback = File d’attente : 1 à 256 éléments ; sons simultanés : 1 à 8.
error-generic = Ça n’a pas marché.
command-other = Autre
agent-not-used = Pas encore utilisé
active-now = Actif maintenant

## Settings summaries
count-devices =
    { $count ->
        [one] { $count } appareil
       *[other] { $count } appareils
    }
count-agents =
    { $count ->
        [one] { $count } agent
       *[other] { $count } agents
    }
count-agent-keys =
    { $count ->
        [one] { $count } clé d’agent
       *[other] { $count } clés d’agent
    }
count-boards =
    { $count ->
        [one] { $count } table
       *[other] { $count } tables
    }
count-addresses =
    { $count ->
        [one] { $count } adresse
       *[other] { $count } adresses
    }
count-voices =
    { $count ->
        [one] { $count } voix
       *[other] { $count } voix
    }
count-signed-in =
    { $count ->
        [one] { $count } navigateur connecté
       *[other] { $count } navigateurs connectés
    }
count-items =
    { $count ->
        [one] { $count } élément
       *[other] { $count } éléments
    }
choice-tag = Étiquette : { $tag }
error-whole-number = Utilisez un nombre entier.
error-text-limit = Le texte le plus long fait de 1 à { $maximum } caractères.
error-agent-exists = Un autre agent porte ce nom.
error-name-length = Utilisez de 1 à 64 caractères.
error-agent-named-exists = Un agent nommé « { $name } » existe déjà.
speech-boards-only = Tables de sons uniquement
speech-text-up-to =
    { $count ->
        [one] Tout texte, jusqu’à { $count } caractère
       *[other] Tout texte, jusqu’à { $count } caractères
    }
speech-any-text = Tout texte
history-kept = Texte de la parole conservé { $time }
history-not-kept = Texte de la parole non conservé
engine-no-endpoint = Aucun point de terminaison
engine-no-model = Aucun modèle
engine-on-computer = Sur cet ordinateur
engine-not-installed = Non installé
engine-not-built = Non compilé pour cet ordinateur
account-no-password = Aucun mot de passe
account-password-set = Mot de passe défini

## Activity log
log-user-create = A créé le propriétaire
log-password-set = A défini un mot de passe
log-password-clear = A supprimé le mot de passe
log-session-start = S’est connecté
log-session-end = S’est déconnecté
log-guest-enable = A autorisé les agents sans clé
log-guest-disable = A refusé les agents sans clé
log-workspace-default = A changé l’espace de travail par défaut
log-workspace-history = A changé l’historique d’un espace de travail
log-workspace-policy = A changé le contrôle de la parole ou les tables de sons d’un espace de travail
log-device-add = A ajouté l’appareil { $detail }
log-device-remove = A retiré l’appareil { $detail }
log-device-tags = A changé les étiquettes de { $detail }
log-device-label = A renommé l’appareil { $detail }
log-device-on = A activé { $detail }
log-device-off = A désactivé { $detail }
log-output-save = A changé la sortie { $detail }
log-token-create = A connecté l’agent { $detail }
log-token-revoke = A retiré l’agent { $detail }
log-token-rename = A renommé l’agent { $detail }
log-reach-set = Les agents peuvent joindre : { $detail }
log-workspace-create = A créé l’espace de travail { $detail }
log-workspace-rename = A renommé un espace de travail en { $detail }
log-workspace-delete = A supprimé l’espace de travail { $detail }
log-workspace-device-add = A ajouté l’appareil { $detail } à un espace de travail
log-workspace-device-remove = A retiré l’appareil { $detail } d’un espace de travail
log-workspace-agent-add = A ajouté l’agent { $detail } à un espace de travail
log-workspace-agent-remove = A retiré l’agent { $detail } d’un espace de travail
log-workspace-voice = A changé la voix d’un espace de travail en { $detail }
log-workspace-default-order = A défini l’ordre par défaut d’un espace de travail : { $detail }
log-device-playback = A changé le volume ou la file d’attente de { $detail }
log-settings-change = A changé les paramètres du serveur : { $detail }
log-soundboard-create = A créé la table de sons { $detail }
log-soundboard-rename = A renommé une table de sons en { $detail }
log-soundboard-delete = A supprimé la table de sons { $detail }
log-soundboard-edit = A modifié la table de sons { $detail }
log-soundboard-item-add = A ajouté { $detail }
log-soundboard-item-edit = A modifié l’élément de table de sons { $detail }
log-soundboard-item-remove = A retiré l’élément de table de sons { $detail }
log-engine-install = A lancé l’installation de { $detail }
log-engine-install-failed = N’a pas pu installer { $detail }
log-engine-remove = A retiré { $detail }
log-engine-endpoint = A défini le point de terminaison compatible OpenAI sur { $detail }
log-engine-setup = A lancé le téléchargement de { $detail }
log-session-revoke = A déconnecté { $detail }
log-engine-voice-remove = A retiré la voix Pocket TTS { $detail }
log-engine-setup-failed = N’a pas pu télécharger { $detail }
log-engine-setup-stopped = A arrêté le téléchargement de { $detail }
log-device-rename = A renommé l’appareil { $old } en { $new }
log-workspace-voice-profile = A fait parler un espace de travail avec le moteur du fichier de profil
log-workspace-default-order-none = A effacé l’ordre par défaut d’un espace de travail

## Engines, account and sounds
error-longest-sound = Le son le plus long fait au plus 3600 s.
error-longest-upload = L’envoi le plus long fait de 1 à 600 s.
error-largest-upload = L’envoi le plus gros fait de 1 à 100 MB.
license-your-recording = Votre enregistrement
set-up = Configurer
job-stopping = Arrêt…
job-downloading = Téléchargement…
job-downloading-count = Téléchargement · { $done } sur { $total }
job-updating = Mise à jour vers { $version }
job-installing = Installation de { $version }
job-of = { $done } sur { $total }
job-checking = vérification
engines-none-installed = Aucun installé
engines-installed =
    { $count ->
        [one] { $count } installé
       *[other] { $count } installés
    }
error-pocket-no-answer = Pocket TTS n’a pas répondu.
error-token = Ce jeton est inutilisable.
error-choose-voice = Choisissez une voix à télécharger.
error-accept-licenses = Acceptez les licences pour télécharger.
error-couldnt-remove = Impossible de retirer { $name }.
error-whole-numbers = Utilisez des nombres entiers.
error-wrong-password = Mot de passe actuel incorrect.
error-too-many = Trop de tentatives. Réessayez dans { $seconds } s.
error-password-mismatch = Les nouveaux mots de passe ne correspondent pas.
server-sounds-any-length = Sons de toute durée
server-sounds-up-to = Sons jusqu’à { $seconds } s
server-uploads-up-to = envois jusqu’à { $megabytes } MB
log-level-errors = Erreurs
log-level-warnings = Avertissements
log-level-info = Info
log-level-debug = Débogage
log-level-trace = Trace
error-id-taken = Cet ID est déjà pris.
error-workspace-id = Les ID utilisent minuscules, chiffres et traits d’union simples, et commencent par une lettre.
error-name-is-length = Un nom fait de 1 à 64 caractères.
unknown-browser = Navigateur inconnu
skipped-big = plus de { $megabytes } MB
skipped-long = plus de { $seconds } s
skipped-format = ni WAV, ni MP3, ni FLAC, ni Ogg
skipped-decode = audio non décodable : endommagé ou encodage non pris en charge
skipped-length = durée illisible : peut-être endommagé
skipped-other = enregistrement impossible
skipped-group = { $names } ({ $reason })
skipped = Non ajoutés : { $groups }.
sound-phrase = Phrase · « { $text } »
sound-file = Son
error-names-length = Les noms font de 1 à 64 caractères.
error-phrase-length = Une phrase fait de 1 à 1000 caractères.
error-item-id = Un autre élément a déjà cet ID.
error-file-big = Ce fichier dépasse { $megabytes } MB.
error-file-long = Ce son dépasse { $seconds } s.
error-file-decode = L’audio de ce fichier n’est pas décodable : il est endommagé ou son encodage n’est pas pris en charge.
error-file-length = La durée de ce fichier est illisible ; il est peut-être endommagé.
error-file-format = Ce n’est pas un fichier WAV, MP3, FLAC ou Ogg.

## Sign-in errors
error-wrong-password-only = Mot de passe incorrect.
error-wrong-user-or-password = Nom d’utilisateur ou mot de passe incorrect.
error-code-wait = Trop d’essais. Attendez { $seconds } s et réessayez.
error-code =
    { $minutes ->
        [one] Ce code n’a pas marché. Un code sert une fois, pendant { $minutes } minute.
       *[other] Ce code n’a pas marché. Un code sert une fois, pendant { $minutes } minutes.
    }

## Agents and queue
agent-removed = agent retiré
agent-no-key = { $name } (sans clé)
agent-without-key = agent sans clé
queue-playing = { $count } en lecture
queue-waiting = { $count } en attente
queue-nothing = rien en lecture

## Settings sections
settings-general = Général
settings-speech = Contrôle de la parole
nav-history = Historique
settings-engines = Moteurs
settings-account = Compte
settings-server = Serveur
settings-network = Réseau
settings-appearance = Apparence
appearance-summary = Thème et langue, pour ce navigateur

## Engines, devices and uploads
error-device-name-taken = « { $name } » est déjà le nom d’un appareil.
error-device-not-saved = L’appareil n’a pas été enregistré.
error-engine-not-installed = { $engine } n’est pas installé.
error-os-cant-speak = La voix du système ne peut pas parler. Choisissez un moteur.
voice-cant-speak = Ne peut pas parler
error-voice-not-offered = Cette voix n’est pas proposée.
error-no-voices = Ce moteur n’a aucune voix installée.
error-choose-engine = Choisissez d’abord un moteur.
error-voice-in-use = { $name } est utilisé par { $names }.
upload-note = WAV, MP3, FLAC ou Ogg, jusqu’à { $seconds } s et { $megabytes } MB chacun. Un dossier ajoute tous ses sons. Vous pouvez aussi déposer des fichiers ou un dossier sur la table.
unit-seconds = s
