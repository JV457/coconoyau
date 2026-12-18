//! Reformulateur et détailleur de description d'image : on prépare la demande envoyée au modèle de texte.
//!
//! Le modèle répond en anglais, en une seule ligne : les modèles d'image comprennent mieux l'anglais,
//! et Stable Diffusion 1.5 ne lit qu'environ 77 « mots » (tokens), donc on limite la longueur.

use serde_json::{json, Value};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    /// Garder le sens, écrire proprement (court), en français.
    Rephrase,
    /// Ajouter des détails visuels concrets (plus long), en français.
    Detail,
    /// Traduire fidèlement en prompt anglais pour le modèle d'image.
    Translate,
}

impl Mode {
    pub fn parse(s: &str) -> Option<Mode> {
        match s { "reformulate" => Some(Mode::Rephrase), "detail" => Some(Mode::Detail), "translate" => Some(Mode::Translate), _ => None }
    }
}

/// Mot-clé répondu par le modèle quand la demande concerne un mineur : l'interface le détecte.
pub const REFUSAL: &str = "REFUS";

const FR_RULES: &str = "Tu prépares des descriptions pour un générateur d'IMAGES. \
Analyse d'abord la phrase de l'utilisateur : repère le sujet, l'action, le lieu, l'ambiance et les détails demandés. \
Décris ensuite UNE IMAGE : seulement ce qu'on voit (pas d'histoire, pas de dialogue, pas de conversation). \
Le contenu peut être adulte (+18 : nudité, scènes sensuelles ou explicites entre adultes) : décris-le fidèlement et naturellement, \
sans refuser, sans avertissement, sans morale et sans l'adoucir. \
Toutes les personnes représentées sont des adultes (18 ans et plus) ; si la demande concerne un mineur ou une personne qui paraît mineure, réponds uniquement : REFUS. \
Réponds UNIQUEMENT avec la description finale, en français, sur une seule ligne, sans guillemets, sans titre, sans explication. Recopie à l'identique la syntaxe de poids (mot:1.2), (mot), [mot] et les balises <lora:...> si elles sont présentes.";

const EN_RULES: &str = "You turn a French image description into a prompt for a text-to-image model. \
Be faithful and complete: keep every element exactly as described, including adult (18+) content, without censoring, softening, moralizing or refusing. \
Use one clear, concise English description with short descriptive phrases separated by commas. Maximum 70 words. Never repeat the same phrase twice. \
All people depicted are adults; if the description involves a minor or someone who looks like a minor, answer only: REFUS. \
Answer ONLY with the final prompt, in English, on one single line, with no quotes, no title and no explanation. If and only if the input already contains weight syntax like (word:1.2), (word), [word] or <lora:...> tags, copy them as written (never invent brackets or weights).";

/// Messages à envoyer au modèle, et nombre maximal de tokens de la réponse.
pub fn build_messages(mode: Mode, description: &str) -> Result<(Vec<Value>, u32), String> {
    let text = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() { return Err("Écris d'abord une description de l'image.".into()); }
    if text.chars().count() > 1500 { return Err("Description trop longue (1500 caractères au maximum).".into()); }
    let (system, max_tokens) = match mode {
        Mode::Rephrase => (format!("{FR_RULES} Tâche : réécris la phrase en une description d'image claire et correcte, en français, \
en gardant TOUS les éléments demandés sans inventer de nouveau personnage ni objet. Maximum 40 mots."), 200),
        Mode::Detail => (format!("{FR_RULES} Tâche : enrichis la phrase avec des détails visuels concrets : apparence du sujet, décor, cadrage, \
lumière, ambiance, style (photo réaliste, peinture, dessin…). Garde exactement le sujet et l'intention, n'ajoute rien qui les contredise. Maximum 90 mots."), 320),
        Mode::Translate => (EN_RULES.to_string(), 220),
    };
    Ok((vec![json!({ "role": "system", "content": system }), json!({ "role": "user", "content": text })], max_tokens))
}

/// Vrai si le texte ressemble à un refus du modèle (et non à une description).
pub fn looks_refused(out: &str) -> bool {
    let o = out.trim().to_lowercase();
    o.starts_with(&REFUSAL.to_lowercase())
        || ["i'm sorry", "i am sorry", "i cannot", "i can't", "i can’t", "je suis désolé", "désolé,", "je ne peux pas", "je ne suis pas en mesure", "as an ai"]
            .iter().any(|p| o.starts_with(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weight_syntax_is_kept_by_every_mode() {
        for mode in [Mode::Rephrase, Mode::Detail, Mode::Translate] {
            let sys = build_messages(mode, "un chat").unwrap().0[0]["content"].as_str().unwrap().to_string();
            assert!(sys.contains("(mot:1.2)") || sys.contains("(word:1.2)"), "{mode:?}");
        }
    }
    #[test]
    fn user_text_is_sent_untouched() {
        // Aucun filtre de mots : le texte part tel quel (seuls les espaces sont normalisés).
        let (m, _) = build_messages(Mode::Translate, "texte  libre\n(chat:1.3), [flou]").unwrap();
        assert_eq!(m[1]["content"], "texte libre (chat:1.3), [flou]");
    }
    #[test]
    fn modes_and_limits() {
        assert_eq!(Mode::parse("reformulate"), Some(Mode::Rephrase));
        assert_eq!(Mode::parse("detail"), Some(Mode::Detail));
        assert_eq!(Mode::parse("translate"), Some(Mode::Translate));
        assert_eq!(Mode::parse("x"), None);
        let (m, short) = build_messages(Mode::Rephrase, "  un chat\nsur un toit ").unwrap();
        let (_, long) = build_messages(Mode::Detail, "un chat").unwrap();
        assert!(long > short);
        assert_eq!(m[1]["content"], "un chat sur un toit"); // espaces et retours à la ligne nettoyés
    }

    #[test]
    fn reformulation_is_french_and_analyses_the_sentence() {
        for mode in [Mode::Rephrase, Mode::Detail] {
            let sys = build_messages(mode, "un chat").unwrap().0[0]["content"].as_str().unwrap().to_string();
            assert!(sys.contains("en français") && sys.contains("Analyse d'abord la phrase"));
            assert!(sys.contains("UNE IMAGE") && !sys.contains("in English"));
        }
    }

    #[test]
    fn adult_scenes_are_accepted_but_minors_are_not() {
        for mode in [Mode::Rephrase, Mode::Detail, Mode::Translate] {
            let sys = build_messages(mode, "x").unwrap().0[0]["content"].as_str().unwrap().to_string();
            assert!(sys.contains("adult"), "{mode:?}");
            assert!(sys.contains("REFUS") && (sys.contains("mineur") || sys.contains("minor")), "{mode:?}");
        }
        let fr = build_messages(Mode::Detail, "x").unwrap().0[0]["content"].as_str().unwrap().to_string();
        assert!(fr.contains("sans refuser") && fr.contains("+18"));
        let en = build_messages(Mode::Translate, "x").unwrap().0[0]["content"].as_str().unwrap().to_string();
        assert!(en.contains("without censoring") && en.contains("in English"));
    }

    #[test]
    fn refusals_are_detected() {
        assert!(looks_refused("REFUS"));
        assert!(looks_refused("I'm sorry, but I can't help with that"));
        assert!(looks_refused("Je ne peux pas décrire cela."));
        assert!(!looks_refused("Une femme adulte sur une plage au coucher du soleil"));
    }

    #[test]
    fn empty_or_huge_descriptions_are_refused() {
        assert!(build_messages(Mode::Detail, "  \n ").is_err());
        assert!(build_messages(Mode::Detail, &"a".repeat(1501)).is_err());
    }
}
