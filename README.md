# CocoNoyau

Chercher, vérifier, télécharger et lancer des modèles d'IA en local. Un seul `.exe`, écrit en Rust.

## Démarrer (Windows 10/11 64 bits)

1. Double-clique sur `coconoyau.exe` (ou sur le raccourci) : la fenêtre de CocoNoyau s'ouvre. Aucun navigateur ni serveur web pour l'interface.
2. Télécharge les moteurs (ils ne sont pas inclus) et décompresse chaque archive dans son propre dossier, en gardant les DLL à côté du `.exe` :
   - Texte : https://github.com/ggml-org/llama.cpp/releases (archive `win-cpu-x64`)
   - Images : https://github.com/leejet/stable-diffusion.cpp/releases (archive `win-cpu-x64`)
3. **Réglages** : colle le chemin de `llama-server.exe` et de `sd-cli.exe`, puis Enregistrer.
4. **Chercher des modèles** : un nom, `auteur/modèle` ou un lien Hugging Face. Télécharge le fichier ⭐.
5. **Nouveau chat** : choisis le modèle en bas, écris, appuie sur Entrée. Le modèle se charge tout seul.

## Démarrer (Linux : Arch, Manjaro, EndeavourOS et dérivés)

1. Installe les dépendances : `sudo pacman -S webkit2gtk-4.1 gtk3`.
2. Trois façons d'installer :
   - **Paquet déjà construit (le plus simple)** : télécharge `coconoyau-*-x86_64.pkg.tar.zst` (dossier `dist/`), puis `sudo pacman -U coconoyau-*-x86_64.pkg.tar.zst`. Rien à compiler, une seule commande.
   - **Paquet Arch via `makepkg`** : `git clone` ce dépôt, puis `cd packaging/arch && makepkg -si` — construit le paquet et installe les dépendances tout seul (voir `packaging/arch/README.md`). Recommandé si tu veux vérifier/adapter le `PKGBUILD` toi-même.
   - **Archive manuelle** : télécharge `CocoNoyau-Linux-x86_64.tar.gz` (dossier `dist/`), extrais-le dans un dossier à toi, puis `chmod +x coconoyau && ./coconoyau`. C'est un seul fichier, l'interface est intégrée dedans.
3. Mêmes étapes que sous Windows pour les moteurs (Réglages, Chercher des modèles, Nouveau chat), mais les archives à télécharger sont différentes : llama.cpp en `bin-ubuntu-x64.tar.gz` et stable-diffusion.cpp en `-x86_64.zip` (CocoNoyau les repère et les installe tout seul en un clic, comme sous Windows).

Limites de cette version Linux : pas d'onglet Musique (le moteur audio.cpp n'a pas de version Linux), pas de détection de carte graphique AMD/Intel (NVIDIA seulement), et pas de mise à jour en un clic (retélécharger l'archive à la main pour l'instant).

## L'interface (organisée comme Ollama)

- À gauche : nouveau chat, pages, historique des conversations, « Mon PC » (CPU, RAM, GPU, disque).
- En bas : zone de saisie avec le choix du modèle. Le bouton `+` joint un fichier texte (ou glisse-le dedans, 100 Ko maximum ; un gros fichier demande un contexte plus grand) ou ouvre les commandes.
- Modèle d'image choisi : chaque message crée une image.
- L'historique (40 conversations maximum) est gardé sur ce PC, dans `%LOCALAPPDATA%\CocoNoyau\fenetre`.

## Animation de démarrage

À chaque ouverture : Coco surfe au soleil couchant (environ 14 s, bouton « Passer » ou Échap). La musique est le fichier `musique.mp3` placé à côté de `coconoyau.exe` ; sans lui, l'animation est silencieuse. Si le navigateur refuse le son automatique, un bouton « Démarrer » apparaît. Recharger la page ne rejoue pas l'animation. Réglages : désactiver l'animation ou la musique, ou la revoir.

## Commandes du chat (traitées sans tokens IA)

- `/image un renard, neige` : formulaire avec tags (une virgule crée une étiquette), tags négatifs et dossier de sauvegarde (`./outputs/images` par défaut). Le modèle texte est fermé avant la création ; il se recharge au prochain message envoyé avec lui.
- `/code C:\chemin | description` : formulaire avec « Parcourir… », aperçu, puis écriture des fichiers. Choisis un modèle de texte en bas : il se charge tout seul.

Protections de `/code` : les fichiers restent dans le dossier choisi (`..`, chemins absolus, `.git` et liens vers l'extérieur sont refusés), les fichiers coupés ne sont jamais écrits, tout fichier remplacé est d'abord copié dans `.coconoyau-backup`. **Relis le code avant de l'exécuter** : un petit modèle peut produire du code faux.

Pour modifier un fichier existant, sélectionne **le fichier** : son contenu est envoyé au modèle. Avec un dossier, seuls les noms de ses éléments sont envoyés. Avec un contexte de 2048, les réponses sont courtes : prends 4096 ou 8192 pour coder.

## Processeurs

`coconoyau.exe` est compilé pour le x86-64 de base : il n'exige ni AVX ni AVX2. Il faut Windows 10/11 **64 bits** ; les PC 32 bits ne sont pas pris en charge. Les archives CPU officielles des moteurs embarquent plusieurs variantes et choisissent celle qui convient au processeur. Sur un vieux PC, l'application fonctionne, mais les modèles seront très lents.

Modèles protégés : définis la variable d'environnement `HF_TOKEN` avant de lancer.
Pour recompiler : installe Rust (https://rustup.rs, avec les « Build Tools » C++ de Microsoft proposés par l'installateur, qui servent d'éditeur de liens), puis `compiler.bat`. Aucune bibliothèque C/C++ n'est compilée.

## Architecture

| Fichier | Rôle |
|---|---|
| `src/main.rs` | Actions de l'application, temps restant |
| `src/window.rs` | La fenêtre et le protocole interne (aucun port) |
| `src/web.rs` | Les demandes de l'interface |
| `src/hardware.rs` | CPU, RAM, GPU (NVML / DXGI), disque, test mémoire |
| `src/hf.rs` | API Hugging Face, tailles exactes, GGUF en plusieurs parties |
| `src/compat.rs` | Badges, mémoire nécessaire, vitesses et durées estimées |
| `src/storage.rs` | Téléchargement avec reprise, scan, suppression |
| `src/runner.rs` | Lancement des moteurs, options mémoire, progression |
| `src/chat.rs` | Chat intégré, réponse mot par mot |
| `src/code.rs` | `/code` : prompt strict, lecture de la réponse, écriture avec sauvegarde |
| `src/dialog.rs` | Fenêtre « Parcourir… » (`rfd`) |
| `src/memory_compressor.rs` | Q4_0, ternaire, calcul couche par couche (`memmap2` + `rayon`) |
| `src/jobs.rs` | Compression en arrière-plan : progression, temps restant, annulation |
| `ui/index.html` | Interface (intégrée dans l'exe à la compilation) |

`Cargo.toml` remplace le `requirements.txt` de Python.

Pourquoi pas Python, Gradio, Tailwind ou `huggingface_hub` ? Le programme est demandé en Rust. L'API web de Hugging Face est appelée directement, et le CSS est écrit à la main pour fonctionner sans CDN et rester léger.

## Économie de RAM (Réglages)

La case « Mode Ultra-Économie RAM » correspond à la ligne « RAM minimale » ci-dessous.

L'application lit le `--help` de ton moteur et n'ajoute que les options qu'il connaît.

| Mode | `llama-server` | `stable-diffusion.cpp` |
|---|---|---|
| Normale | aucune option ajoutée | aucune option ajoutée |
| Économie | `--load-mode mmap` (ou `--mmap`), `--flash-attn on`, cache K/V `q8_0`, `--parallel 1`, `--cache-ram 0` | `--mmap`, `--flash-attn on` (ou `--diffusion-fa`), `--vae-tiling` |
| RAM minimale | comme Économie avec cache `q4_0`, `--batch-size 256 --ubatch-size 64` | comme Économie, plus `--type q4_0` pour les modèles non GGUF |

Il n'existe pas ici de compression « révolutionnaire ». Compresser le fichier comme un ZIP n'économiserait pas de RAM.

Exemple pour un fichier de 2 Go, contexte 4096, selon la formule de l'application : environ 2,70 Go en Normale, 2,50 Go en Économie, 2,33 Go en RAM minimale. Le mode minimal est plus lent à lire les longs messages et peut réduire la qualité des réponses. `mmap` charge le fichier à la demande, il ne le rend pas plus petit.

## Compresseur (`Mes modèles` > Compresser / tester)

| Choix | Résultat | Limite |
|---|---|---|
| 4 bits (Q4_0) | nouveau GGUF, même découpage en blocs que ggml | demande un modèle F32/F16/BF16 non découpé en plusieurs fichiers |
| 2 bits ternaire | fichier `.mcz` (10 octets pour 32 poids) | forte perte de précision ; **aucun moteur de chat ne le lit** |
| Test couche par couche | une matrice mappée à la fois, calcul sur tous les cœurs | test de calcul et de mémoire, pas de génération de texte |

Seules les grandes matrices sont compressées (normes et positions copiées). La conversion lit le fichier par fenêtres de quelques Mo ; l'original est conservé. Le gain sur le fichier entier est donc inférieur au gain sur les matrices seules.

Pendant le chat, c'est llama.cpp qui calcule : il n'utilise pas ce module et ne fait pas de streaming disque couche par couche (il utilise `mmap`). Pour un Q4_K_M, meilleur que Q4_0 en qualité, télécharge un fichier déjà quantifié ou utilise `llama-quantize` fourni avec llama.cpp.

« X → Y actifs » n'est affiché que si la RAM mesurée du moteur est inférieure à la taille du modèle.

Vérifié avec llama.cpp compilé sous Linux et un petit modèle aléatoire (34,8 Mo F32 → 5,5 Mo, erreur 8,6 % sur les matrices compressées) : le Q4_0 est relu par `gguf-py`, chargé par `llama-server` en modes Économie et Ultra, et génère des tokens. La qualité des réponses n'a pas été évaluée sur un vrai modèle.

## Les calculs (modifiables dans `compat.rs`)

- Mémoire texte = fichier × (1 + cache) + 0,3 Go (0,22 en RAM minimale). Cache : 15 % (2048), 20 % (4096), 25 % (8192), proportionnel au-delà ; multiplié par 0,5 en mode Économie et 0,28 en RAM minimale. C'est une approximation : le cache réel dépend de l'architecture du modèle.
- 🔴 dépasse la mémoire utilisable (0,8 Go gardé pour Windows) ou le disque (1 Go de marge). 🟢 utilise au plus 70 % et reste rapide. 🟡 le reste, et les modèles « thinking ».
- Vitesses et durées : estimations à partir d'un mini-test mémoire, du nombre de cœurs et d'AVX. **Elles ne sont pas encore calibrées sur de vrais modèles.** Pendant une image ou une réponse, le temps restant utilise la vitesse réellement mesurée.

## Limites

- Les dépôts « diffusers » découpés en dossiers (unet, vae…) ne se lancent pas avec stable-diffusion.cpp : prends un modèle en un seul fichier.
- Les modèles qui demandent des fichiers séparés (Flux, Qwen-Image… en « diffusion model » seul) ne sont pas pris en charge par le bouton de création.
- VRAM AMD : la quantité libre est estimée (85 % du total). Avec une carte AMD, il faut la version Vulkan ou ROCm des moteurs.
- Le filtre « abliterated / uncensored » cherche parmi les modèles de texte et masque les dépôts marqués « not-for-all-audiences ».
- « Parcourir… » ouvre une fenêtre Windows qui peut apparaître derrière la fenêtre de CocoNoyau : regarde la barre des tâches.
- L'interface reprend l'organisation d'Ollama ; CocoNoyau est un programme distinct.
- Le `.exe` n'a pas été testé sur un vrai Windows.

## Application à fenêtre (version 2)

- L'interface s'affiche avec **Microsoft Edge WebView2**, présent sur la plupart des PC Windows 10 et 11. S'il manque, un message l'explique.
- `WebView2Loader.dll` doit rester à côté de `coconoyau.exe` (inutile si tu recompiles avec `compiler.bat` et l'outil Microsoft « MSVC »).
- L'interface n'ouvre aucun port. Le moteur de chat `llama-server`, lui, communique avec CocoNoyau sur `127.0.0.1:8081` (ce PC seulement) quand un modèle de texte est chargé.
- WebView2 n'est plus mis à jour pour Windows 7 et 8 : ces systèmes ne sont pas pris en charge.
- Essais automatiques : `cargo build --features dev-server` (jamais pour la version à distribuer). Sous Linux, il faut les paquets de développement GTK 3 et WebKitGTK 4.1.

## Mises à jour (v2.7.0)
Réglages → champ « Mises à jour » : `proprietaire/depot` (Releases GitHub, avec un fichier *Installer*.exe joint) ou l'adresse https d'un fichier
`{"version":"2.8.0","url":"https://…/CocoNoyau-Installer.exe","notes":"…"}`. Vérification à chaque ouverture puis toutes les 30 min ; un bouton « 🔄 Mise à jour disponible » apparaît dans le menu. Source par défaut : JV457/coconoyau.
Une fenêtre propose « Mettre à jour / Plus tard / Ignorer cette version » ; rien ne s'installe sans clic.

## Modèles locaux, poids des tags
- **Charger un .safetensors** : onglet « Mes modèles » → « 📂 Charger un .safetensors » (ou « 📁 Charger un dossier » pour tous ceux d'un dossier). Le fichier est vérifié, puis lié (instantané) ou copié dans `models/local/`. L'original n'est pas touché.
- **Poids** : `(tag:1.2)` ×1,2 ; `(tag)` ×1,1 ; `[tag]` ×0,91 ; imbriqué = multiplié. Réécrits en forme explicite avant d'être envoyés à stable-diffusion.cpp (`src/weights.rs`).
- Aucun filtre de mots sur les prompts. Seul le reformulateur (modèle de texte) refuse les demandes concernant des mineurs.

## Mises à jour sans « release »
Si le dépôt n'a pas de release, l'appli lit `update.json` à la racine de la branche `main` :
```json
{
  "version": "2.9.23",
  "url": "https://…/dist/CocoNoyau-Installer.exe",
  "notes": "…",
  "page": "https://github.com/JV457/coconoyau",
  "exe_sha256": "…",
  "linux_pkg_url": "https://…/dist/coconoyau-2.9.23-1-x86_64.pkg.tar.zst",
  "linux_tar_url": "https://…/dist/CocoNoyau-Linux-x86_64.tar.gz"
}
```
`url` (installateur Windows), `linux_pkg_url` (paquet Arch `.pkg.tar.zst`) et `linux_tar_url` (archive portable Linux `.tar.gz`) peuvent tous les trois pointer vers un fichier du dossier `dist/` de ce dépôt — aucune release GitHub n'est nécessaire, une simple branche `main` publique suffit.

**Installation/mise à jour sous Arch Linux sans passer par une release GitHub :**
```
curl -LO https://raw.githubusercontent.com/JV457/coconoyau/main/dist/coconoyau-2.9.23-1-x86_64.pkg.tar.zst
sudo pacman -U coconoyau-2.9.23-1-x86_64.pkg.tar.zst
```
(remplace `2.9.23` par le numéro affiché dans `update.json` si une version plus récente est sortie). Une fois installé, le bouton **« Mettre à jour »** dans Réglages suffit ensuite pour les fois suivantes : CocoNoyau détecte l'installation via pacman et lance `pkexec pacman -U` tout seul (mot de passe demandé par une fenêtre système). Le dépôt doit rester public pour que ces adresses `raw.githubusercontent.com` restent accessibles sans authentification.
