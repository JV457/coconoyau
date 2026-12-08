# Paquet Arch Linux (PKGBUILD)

Paquet **binaire** : il télécharge l'exécutable déjà compilé
(`dist/CocoNoyau-Linux-x86_64.tar.gz`) et l'installe, sans rien recompiler
sur ta machine — rapide et léger, même sur un vieux PC.

## Installer

```sh
git clone https://github.com/JV457/coconoyau.git
cd coconoyau/packaging/arch
makepkg -si
```

`-s` installe automatiquement les dépendances manquantes (`webkit2gtk-4.1`,
`gtk3`), `-i` installe le paquet une fois construit.

Une fois installé : `coconoyau` dans un terminal, ou « CocoNoyau » dans le
menu d'applications (raccourci `.desktop` installé automatiquement).

## Mettre à jour

À chaque nouvelle version, deux lignes à changer dans `PKGBUILD` :
`pkgver` (le numéro de version) et `sha256sums` (l'empreinte du nouveau
`.tar.gz`, visible dans `dist/` du dépôt ou calculable avec
`sha256sum CocoNoyau-Linux-x86_64.tar.gz`). Puis refaire `makepkg -si`.

## Désinstaller

```sh
sudo pacman -R coconoyau
```
