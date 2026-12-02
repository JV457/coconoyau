# Historique des versions de CocoNoyau

Toutes les versions, de la plus récente à la plus ancienne, avec ce qui a changé **et pourquoi**.
(GitHub refuse la création de « Releases » depuis ma session : cet historique en tient lieu. Chaque entrée est aussi résumée dans `update.json`, que l'application lit pour proposer la mise à jour.)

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
