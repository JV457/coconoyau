# Signature du code et vie privée

## Signature
Les fichiers Windows de CocoNoyau (`coconoyau.exe` et `CocoNoyau-Installer.exe`) sont compilés sur GitHub Actions à partir de ce dépôt public, puis signés gratuitement par la [SignPath Foundation](https://signpath.org/) (une fois la demande acceptée).
Une fois signé, l’installateur est déposé dans `dist/`, `update.json` est mis à jour (c’est ce qui fait apparaître la mise à jour dans l’appli) et une Release GitHub est créée avec l’explication de la version.
Seules les versions compilées par le workflow `.github/workflows/signature.yml` sont envoyées à la signature. Chaque version est approuvée à la main par le propriétaire du dépôt, JV457, avant d'être signée.

## Vie privée
CocoNoyau fonctionne sur ton PC. Il ne se connecte à Internet que pour : chercher et télécharger des modèles sur Hugging Face, télécharger les moteurs sur GitHub, et vérifier les mises à jour sur ce dépôt. Aucune donnée personnelle n'est envoyée au développeur.
