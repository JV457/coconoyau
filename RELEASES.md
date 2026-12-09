# Historique des versions de CocoNoyau

Toutes les versions, de la plus récente à la plus ancienne, avec ce qui a changé **et pourquoi**.
(GitHub refuse la création de « Releases » depuis ma session : cet historique en tient lieu. Chaque entrée est aussi résumée dans `update.json`, que l'application lit pour proposer la mise à jour.)

## 2.9.22 — 9 décembre 2026 : corrige la fausse alerte « révision disponible » sous Linux
- **Le bug, trouvé en vrai sur ton poste Arch :** une fois la 2.9.21 installée, le panneau Réglages affichait bien « Version installée : 2.9.21 », mais la pastille de la barre latérale continuait d'afficher « 🔄 Révision de la version 2.9.21 disponible » — en permanence, même déjà à jour.
- **La cause :** en plus de comparer les numéros de version, CocoNoyau détecte aussi si le fichier publié a changé *sans* changer de numéro (une « révision » du même exécutable) : pour ça, il compare le hash du fichier en cours d'exécution à celui que `update.json` publie. Problème sous Linux : `update.json` ne contient que le hash de l'installateur **Windows**, jamais calculé pour le binaire Linux. Le hash du programme Linux lancé ne peut donc *jamais* correspondre à celui d'un `.exe` Windows — même juste après une mise à jour réussie — et la pastille restait allumée pour toujours.
- **Le correctif :** sous Linux, cette comparaison de hash est désormais tout simplement ignorée ; seule une vraie nouvelle version (numéro plus grand) déclenche encore une notification. Côté Windows, rien ne change : le hash publié correspond bien au `.exe` Windows, donc cette détection continue de fonctionner normalement là-bas.
- **Comment j'ai vérifié :** un nouveau test automatique simule un `update.json` à la même version que celle installée, avec un faux hash Windows (forcément différent du binaire de test), et vérifie qu'aucune notification n'apparaît sous Linux. Les 72 tests automatiques passent. Le binaire Linux recompilé a aussi été relancé réellement (Xvfb), depuis le binaire fraîchement compilé et depuis l'archive `.tar.gz` finale extraite dans un dossier neuf.
- **Côté Windows :** aucun changement de comportement — ce bug n'existait que sous Linux. Recompilé et re-signé par principe, comme pour chaque version.
- Paquet Arch (`coconoyau-2.9.22-1-x86_64.pkg.tar.zst`) et `PKGBUILD` mis à jour avec le nouveau fichier et son empreinte.

## 2.9.21 — 9 décembre 2026 : corrige la mise à jour sous Linux (« Permission non accordée »)
- **Le bug, trouvé en vrai sur ton poste Arch :** cliquer sur « Mettre à jour » affichait « Impossible de lancer l'installateur : Permission non accordée (os error 13) » et ne faisait rien. En creusant le code (et pas en devinant), la cause : `update.json` pointe toujours vers `CocoNoyau-Installer.exe`, un programme Windows. Sous Linux, CocoNoyau téléchargeait quand même ce fichier Windows et essayait de le lancer comme n'importe quel programme — ce qui échoue forcément (ce n'est pas exécutable sur Linux), et c'est exactement cette erreur système que le message affichait. Rien à voir avec une vraie histoire de permissions Windows.
- **Le correctif :** sous Linux, l'adresse de l'installateur n'est plus jamais proposée. Le bouton « Mettre à jour » devient alors « Ouvrir la page » (ce que l'appli savait déjà très bien faire quand aucun installateur n'est disponible) et ouvre simplement la page GitHub du projet, où se trouvent le `.tar.gz` et le paquet Arch (`packaging/arch/`).
- **Comment j'ai vérifié :** un nouveau test automatique construit un faux `update.json` pointant vers un `.exe` et vérifie que l'adresse ressort bien vide sous Linux (la page, elle, reste proposée). Les 71 tests automatiques passent. Le binaire Linux final a aussi été relancé réellement (Xvfb) depuis l'archive `.tar.gz` recompilée, pour confirmer qu'il démarre toujours normalement.
- **Côté Windows :** aucun changement de comportement — ce bug n'existait que sous Linux. Recompilé et re-signé par principe, comme pour chaque version.
- **Ajouté le jour même : un paquet Arch déjà construit (`coconoyau-2.9.21-1-x86_64.pkg.tar.zst`)**, dans `dist/`. `sudo pacman -U coconoyau-2.9.21-1-x86_64.pkg.tar.zst` et c'est installé, sans passer par `git clone` + `makepkg`. Construit à la main (fabrication du `.PKGINFO` et du `.MTREE` selon leur format officiel, `usr/bin`, raccourci menu) car ce bac à sable n'a pas d'Arch pour lancer `makepkg` lui-même — la structure a été relue et comparée à celle d'un vrai paquet, mais seul un vrai `pacman -U` sur Arch peut le confirmer à 100 %. En cas de souci avec ce fichier, `packaging/arch/` (`makepkg -si`) reste la version testée pour de vrai.

## 2.9.20 — 8 décembre 2026 : première version Linux (Arch et dérivés)
- **Pourquoi :** le patron a demandé une version Arch Linux, en pensant que ce serait plus simple — et effectivement, l'essentiel de l'appli (fenêtre, détection matérielle, téléchargement, lancement des modèles) fonctionnait déjà sous Linux depuis le début de ce projet (ça avait été écrit en pensant à GTK dès le départ, pour pouvoir tester ici même). Il manquait deux choses : télécharger les bons fichiers (les moteurs IA ne sont pas distribués dans le même format sous Linux) et la fenêtre « Parcourir un fichier ».
- **Nouveau :** `CocoNoyau-Linux-x86_64.tar.gz`, un seul exécutable autonome (l'interface est intégrée dedans) pour Arch, Manjaro, EndeavourOS et dérivés. Il télécharge et lance llama.cpp (texte) et stable-diffusion.cpp (images) sous leur format Linux (`.tar.gz` pour le premier, `.zip` pour le second — contrairement à Windows qui n'utilise que des `.zip`), avec la même vérification de sécurité contre les chemins piégés (« zip slip ») déjà en place côté Windows, étendue au format `.tar.gz`. La fenêtre « Parcourir... » utilise maintenant le portail de fichiers du bureau (fonctionne avec GNOME, KDE, etc.) au lieu d'être réservée à Windows.
- **Limite assumée : pas de Musique sous Linux.** Le moteur utilisé pour la Musique (`audio.cpp`) ne publie aucun exécutable Linux, nulle part — contrairement aux deux autres moteurs. Plutôt que de faire semblant que ça marche (et planter au premier clic), l'onglet Musique se masque tout seul sur la version Linux, et le bouton d'installation refuse clairement avec un message explicite si jamais il était appelé quand même.
- **Autres limites connues de cette première version Linux**, écrites dans le LISEZMOI du dossier Linux : pas de détection de carte graphique AMD/Intel (seulement NVIDIA, comme avant), lancer le programme deux fois ouvre deux fenêtres au lieu de remettre la première au premier plan, et la mise à jour automatique en un clic ne fonctionne que sous Windows (sous Linux il faudra retélécharger le fichier à la main pour l'instant).
- **Comment j'ai vérifié, cette fois pour de vrai :** contrairement au `.exe` Windows (jamais exécutable dans ce bac à sable), le programme Linux natif, lui, tourne vraiment ici. Je l'ai compilé nativement, lancé dans un environnement graphique virtuel (Xvfb), et vérifié qu'il démarre et reste stable sans planter — puis refait le test depuis l'archive `.tar.gz` finale, extraite dans un dossier neuf, pour m'assurer que c'est bien ce que tu recevras qui fonctionne. Les 70 tests automatiques passent (2 nouveaux tests ajoutés pour le téléchargement et la sécurité côté Linux).
- **Côté Windows : rien ne change dans le comportement.** Même moteur, même interface, mêmes fonctionnalités. Recompilé et re-signé uniquement parce que le code est commun aux deux systèmes et que chaque changement, même invisible pour Windows, reçoit un nouveau numéro de version par principe.
- **Ajouté le jour même : un vrai paquet Arch (`PKGBUILD`)**, dans `packaging/arch/`. `git clone` puis `cd packaging/arch && makepkg -si` installe les dépendances et le programme automatiquement (binaire déjà compilé, rien à recompiler sur ta machine), avec un raccourci dans le menu d'applications. Testé en recréant la même structure de dossier qu'`makepkg` produirait (`package()` exécuté à la main faute d'Arch dans ce bac à sable) : les fichiers atterrissent au bon endroit (`/usr/bin`, `/usr/share/applications`, `/usr/share/doc`) et le binaire installé démarre et reste stable. L'archive manuelle (`.tar.gz`) reste disponible pour qui préfère.

## 2.9.19 — 5 décembre 2026 : la recherche de modèles explique où trouver la musique
- **Pourquoi :** le patron cherchait la musique dans l'onglet « Chercher des modèles » (recherche Hugging Face générique) et ne la trouvait pas — c'est normal, elle n'y a jamais été : son installation est spéciale (deux dépôts, dont un à licence à accepter), donc elle a son propre onglet « Musique » depuis la 2.9.18, mais rien ne le disait dans l'onglet recherche.
- **Correctif :** l'onglet « Chercher des modèles » affiche maintenant un rappel visible, et si tu tapes un mot lié à la musique (musique, music, chanson, song, audio, stable audio…) dans la recherche, un message te redirige directement vers l'onglet Musique au lieu de chercher pour rien.
- **Non testé en conditions réelles** : comme toujours, impossible de lancer le .exe Windows dans ce bac à sable Linux. Changement uniquement côté interface (JavaScript), vérifié syntaxiquement valide ; le code Rust compile toujours sans erreur et les 68 tests automatiques passent.

## 2.9.18 — 5 décembre 2026 : nouvel onglet Musique (Stable Audio 3 Small Music)
- **Pourquoi :** le patron a demandé d'ajouter un système d'IA de musique qui provienne de Hugging Face et qui s'installe, avec une exigence claire : pas d'installation annexe qui ne fonctionne pas.
- **Recherche avant de choisir :** plusieurs modèles de musique disponibles en GGUF ont été examinés (HeartMuLa, ACE-Step, SoulX-Singer, Stable Audio via un autre dépôt). Tous étaient soit beaucoup trop gros (6 à 11 Go, même compressés), soit avaient des fichiers d'accompagnement manquants ou incomplets dans leur dépôt Hugging Face — exactement le genre d'« installation annexe qui ne marche pas » à éviter. Le patron a choisi **Stable Audio 3 Small Music** (≈ 1,7 Go), malgré une contrainte : son fichier d'accompagnement (petit encodeur de texte, ≈ 39 Mo) est sur un dépôt dont la licence doit être acceptée (acceptation automatique et immédiate, pas une vraie attente), ce qui demande un compte Hugging Face gratuit et un jeton personnel, à coller une seule fois dans le nouvel onglet.
- **Nouveau (onglet Musique) :** décris une musique (ambiance, instruments, style), choisis une durée (15 s à 2 min), une graine optionnelle et un dossier, puis « Créer ». La musique apparaît avec un lecteur audio intégré, et toutes les musiques créées sont gardées dans une galerie avec suppression possible, comme pour les images.
- **Installation guidée, en une fois :** l'onglet explique les étapes (compte Hugging Face → acceptation de licence → jeton « Read » à coller), installe le moteur `audio.cpp` (CPU uniquement, pas de carte graphique nécessaire) en un clic, puis télécharge le modèle une fois le jeton enregistré.
- **Sécurité RAM :** comme pour le texte et les images, une estimation de RAM nécessaire est calculée avant de lancer une génération (le moteur de musique tourne toujours en mode économie de mémoire), avec le même message de confirmation si c'est trop juste pour ton PC.
- **Non testé en conditions réelles :** comme toujours ici, impossible de lancer le .exe Windows dans ce bac à sable Linux — et cette fois encore moins possible de vérifier le rendu sonore réel. Les 68 tests automatiques passent toujours, le code Rust compile sans erreur, et le JavaScript de l'onglet a été vérifié syntaxiquement valide. Le téléchargement du modèle (≈ 1,7 Go + 39 Mo) peut prendre du temps selon ta connexion : dis-moi si une étape coince.

## 2.9.17 — 5 décembre 2026 : vérification de compatibilité avec llama-server
- **Pourquoi :** le patron a demandé une vérification de compatibilité avec llama-server, pour généraliser ce qui avait été corrigé au cas par cas en 2.9.14 (le plantage « dflash requires ctx_other »).
- **Nouveau (vérification à l'installation) :** après avoir téléchargé un moteur (llama.cpp ou stable-diffusion.cpp), CocoNoyau le lance une fois avec `--help` pour vérifier qu'il démarre vraiment et répond correctement, avant de le considérer comme installé. Une archive corrompue ou un exécutable qui ne fonctionne pas sur ce PC est donc détecté tout de suite, au moment de l'installation, au lieu d'échouer plus tard sans explication au premier chargement d'un modèle.
- **Nouveau (vérification au lancement d'un modèle) :** si llama-server plante avant d'être prêt alors que les options d'économie de RAM (mode Éco/Ultra) étaient actives, CocoNoyau relance automatiquement, une seule fois, le même modèle sans ces options. Certains modèles ne sont tout simplement pas compatibles avec ces options précises (c'était le cas du plantage « dflash » corrigé en 2.9.14) : avant, il fallait changer le mode RAM à la main et relancer soi-même ; maintenant c'est fait tout seul, avec un message clair pendant la tentative. Si le modèle plante même sans les options d'économie de RAM, le message l'indique clairement (ce n'est alors pas ce problème-là).
- **Non testé en conditions réelles :** comme toujours ici, impossible de lancer le .exe Windows dans ce bac à sable Linux. Les 67 tests automatiques passent toujours, et le code a été relu avec soin pour éviter toute boucle de relance infinie (une seule tentative automatique, jamais plus). Dis-moi comment ça se comporte chez toi.

## 2.9.16 — 5 décembre 2026 : correction d'une fausse alerte de mise à jour en boucle
- **Bug :** en publiant la 2.9.15 (ci-dessous), j'ai calculé l'empreinte (SHA-256) du mauvais fichier : celle de l'**installateur**, au lieu de celle du **programme** (`coconoyau.exe`) une fois installé. Résultat : l'application comparait son empreinte réelle à une empreinte qui ne pouvait jamais correspondre, et proposait sans arrêt « Révision de la version 2.9.15 disponible », même juste après avoir installé cette même révision — en boucle.
- **Corrigé :** le patron a demandé un vrai nouveau numéro de version plutôt qu'une simple correction d'empreinte sous le même numéro, pour que la boucle s'arrête net. `update.json` pointe donc maintenant vers la version **2.9.16**, avec la bonne empreinte (celle du programme réellement installé).
- **Aucun autre changement de code** par rapport à la 2.9.15 : seul le numéro de version et l'empreinte diffèrent. La chaîne de fabrication automatique (`.github/workflows/signature.yml`) n'a pas ce bug — elle hache bien le bon fichier ; l'erreur venait uniquement du calcul fait à la main lors de la publication de la 2.9.15.

## 2.9.15 — 5 décembre 2026 : ton message s'affiche toujours, même pour une image
- **Pourquoi :** le patron a remarqué que lorsqu'on génère une image (ou autre chose), on ne revoit pas forcément clairement ce qu'on a écrit.
- **Changé :** avant, la description tapée pour une image n'apparaissait que comme une petite ligne grisée dans la carte de progression — jamais comme un vrai message. Maintenant, dès l'envoi, ton texte apparaît en haut comme une vraie bulle de discussion « moi », exactement comme pour une conversation en texte : il reste bien visible, même en rouvrant la conversation plus tard dans l'historique, même si la génération échoue.
- **Toujours affiché en plus :** si la description est traduite en anglais avant d'être envoyée au moteur d'image, le prompt final réellement utilisé continue d'apparaître sous la barre de progression (« Prompt envoyé au moteur : … »).
- **Non testé en conditions réelles :** comme toujours ici, je n'ai pas pu lancer le .exe Windows dans ce bac à sable Linux. J'ai vérifié le code JavaScript (syntaxe valide) et que les 67 tests automatiques de l'application passent toujours ; dis-moi si l'affichage ne te convient pas.

## 2.9.14 — 3 décembre 2026 : moteur de texte llama.cpp mis à jour (corrige un plantage)
- **Pourquoi :** le patron a eu un plantage au chargement d'un modèle récent, avec l'erreur « dflash requires ctx_other to be set ». C'était une incompatibilité entre la version du moteur alors utilisée et ce modèle.
- **Changé :** le moteur de secours intégré (utilisé seulement si GitHub ne répond pas lors de l'installation automatique) passe de la version b12380 à la version **b12948** de llama.cpp (3 décembre 2026). Cette chaîne de caractères « dflash »/« ctx_other » n'existe plus du tout dans le code source de cette nouvelle version : le bug semble corrigé ou son code a été retravaillé.
- **Important à savoir :** CocoNoyau allait déjà chercher tout seul la toute dernière version du moteur sur GitHub à chaque installation (le numéro épinglé n'est qu'une version de secours, utilisée hors connexion). Ce correctif met donc surtout à jour cette version de secours, et garantit qu'une réinstallation complète utilisera la dernière version propre.
- **Non testé en conditions réelles :** je n'ai pas pu lancer ce .exe Windows ici (environnement Linux, l'émulateur Wine disponible plante au démarrage pour une raison propre au bac à sable, pas au moteur). J'ai seulement vérifié : la présence de `llama-server.exe` dans l'archive téléchargée, la disparition totale du texte du bug dans le code source de la nouvelle version, et que les tests automatiques de CocoNoyau passent toujours. Dis-moi si le plantage revient.
- Côté stable-diffusion.cpp (images) : la dernière version publiée par ses auteurs est toujours celle déjà utilisée (16 septembre 2026) ; rien à changer.

## 2.9.13 — 3 décembre 2026 : une correction est détectée même sans nouveau numéro
- **Pourquoi :** le patron veut que CHAQUE mise à jour, même la plus insignifiante, soit détectée. Jusqu'ici, un correctif publié sous le même numéro de version passait inaperçu.
- **Nouveau :** `update.json` contient maintenant l'empreinte (SHA-256) du programme publié. CocoNoyau calcule l'empreinte de son propre fichier : si elle diffère à numéro égal, il propose « Révision de la version X » (jamais de retour en arrière vers un numéro plus petit).
- **Aussi :** le robot GitHub écrit cette empreinte tout seul à chaque publication.
- **À savoir :** les anciennes versions (≤ 2.9.12) ne savent pas lire l'empreinte ; elles passent à 2.9.13 par le numéro, puis tout est détecté.

## 2.9.12 — 2 décembre 2026 : Réglages en sous-pages
- **Pourquoi :** la page Réglages était devenue une longue liste où l'on se perdait.
- **Nouveau :** six sous-pages (Texte, Images, Mémoire, Fichiers et moteurs, Apparence, Mises à jour).
- **Nouveaux réglages :** créativité des réponses, instruction permanente, format d'image (carré / portrait / paysage), graine, taille du texte, réduction des animations, mise à jour automatique activable.
- **Évolution :** le format portrait répond au problème des personnages en pied sans tête ; la graine permet de refaire la même image.

## 2.9.11 — 2 décembre 2026 : vraie installation des mises à jour
- **Pourquoi :** le bouton téléchargeait mais l'installation n'était pas réellement automatique, et un champ d'adresse inutile prêtait à confusion.
- **Changé :** l'adresse de la source est fixe (plus de champ à remplir) ; l'installateur reçoit l'option `--maj` : il attend la fermeture de l'appli, remplace les fichiers, puis relance CocoNoyau tout seul.

## 2.9.10 — 2 décembre 2026 : adresse GitHub acceptée
- **Pourquoi :** coller l'adresse de la page GitHub (`https://github.com/…`) donnait « Fichier de version illisible ».
- **Changé :** l'adresse de la page est convertie automatiquement vers le bon dépôt.

## 2.9.9 — 2 décembre 2026 : messages d'erreur clairs
- **Pourquoi :** un dépôt GitHub introuvable était annoncé comme « Introuvable sur Hugging Face ».
- **Changé :** les messages disent maintenant de quel site il s'agit et pourquoi ça échoue (introuvable, privé…).

## 2.9.8 — 2 décembre 2026 : mises à jour via `update.json`
- **Pourquoi :** les « Releases » GitHub ne peuvent pas être créées depuis ma session.
- **Changé :** l'appli lit un fichier `update.json` du dépôt (version, notes, lien de l'installateur) ; l'installateur est stocké dans `dist/`.

## 2.9.0 → 2.9.7 — 2 décembre 2026 (versions intermédiaires)
Ces versions ont enchaîné les demandes du patron :
- import de modèles `.safetensors` locaux et gestion des poids des tags `(mot:1.2)` / `[mot]` ;
- LoRA/VAE reconnus comme « pièces » et non comme modèles complets ;
- listes d'images sans censure/abliterated incluant les `.safetensors` ;
- plafond de RAM maximale réglable ;
- filtres de modèles de code (normal, abliterated, uncensored) ;
- suppression de `/code` (trop difficile à utiliser) puis de `/image` : les images se créent directement dans le chat, réglages dans Réglages → Images ;
- la barre de recherche comprend les noms de dossiers locaux.

## 2.8.0 — 2 décembre 2026 : mise à jour des IA locales
- **Pourquoi :** les modèles téléchargés pouvaient être dépassés sans que personne ne le voie.
- **Nouveau :** CocoNoyau compare chaque modèle installé à sa version en ligne et propose la mise à jour.

## 2.7.6 — code source initial
Première version versionnée dans ce dépôt : recherche et téléchargement de modèles Hugging Face, chat texte/vision via llama.cpp, images via stable-diffusion.cpp, installateur personnalisé.
