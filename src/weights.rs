//! Poids des tags : `(tag:1.2)`, `(tag)` et `[tag]`.
//!
//! Comment ça marche : stable-diffusion.cpp calcule chaque mot du prompt en « embedding » (une liste de
//! nombres), puis MULTIPLIE les nombres des mots entre parenthèses par leur poids. Ici on lit la syntaxe
//! nous-mêmes, comme le fait Stable Diffusion WebUI :
//!   `(tag:1.2)` -> ×1.2      `(tag)` -> ×1.1      `[tag]` -> ×(1/1.1) ≈ ×0.91
//! Les parenthèses s'imbriquent : `((tag))` = ×1.21, `(a [b]:1.5)` = b ×1.36.
//! `\(` et `\)` donnent des parenthèses « vraies » (non interprétées).
//!
//! Résultat : on réécrit le prompt en forme plate et explicite `(texte:poids)`, que le moteur applique
//! partout pareil, quelle que soit sa version. Aucun mot n'est filtré ni retiré.

const STEP: f32 = 1.1;

/// Morceaux de texte avec leur multiplicateur final.
pub fn parse(prompt: &str) -> Vec<(String, f32)> {
    let chars: Vec<char> = prompt.chars().collect();
    let mut out: Vec<(String, f32)> = Vec::new();
    let mut round: Vec<usize> = Vec::new();
    let mut square: Vec<usize> = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    fn flush(buf: &mut String, out: &mut Vec<(String, f32)>) {
        if !buf.is_empty() { out.push((std::mem::take(buf), 1.0)); }
    }
    fn scale(out: &mut [(String, f32)], from: usize, k: f32) { for p in &mut out[from..] { p.1 *= k; } }
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\\' if i + 1 < chars.len() && "()[]\\".contains(chars[i + 1]) => { buf.push(chars[i + 1]); i += 1; }
            '(' => { flush(&mut buf, &mut out); round.push(out.len()); }
            '[' => { flush(&mut buf, &mut out); square.push(out.len()); }
            ')' if !round.is_empty() => { flush(&mut buf, &mut out); scale(&mut out, round.pop().unwrap(), STEP); }
            ']' if !square.is_empty() => { flush(&mut buf, &mut out); scale(&mut out, square.pop().unwrap(), 1.0 / STEP); }
            // « :1.2) » ferme la parenthèse avec un poids choisi.
            ':' if !round.is_empty() => {
                let rest: String = chars[i + 1..].iter().take_while(|c| **c != ')').collect();
                let closed = chars.get(i + 1 + rest.chars().count()) == Some(&')');
                match (closed, rest.trim().parse::<f32>()) {
                    (true, Ok(w)) if w.is_finite() => {
                        flush(&mut buf, &mut out);
                        scale(&mut out, round.pop().unwrap(), w);
                        i += rest.chars().count() + 1; // saute le nombre et la parenthèse
                    }
                    _ => buf.push(c),
                }
            }
            _ => buf.push(c),
        }
        i += 1;
    }
    flush(&mut buf, &mut out);
    // Parenthèses jamais refermées : comme dans la WebUI, elles s'appliquent jusqu'à la fin.
    for start in round { scale(&mut out, start, STEP); }
    for start in square { scale(&mut out, start, 1.0 / STEP); }
    // Fusionne les morceaux voisins de même poids.
    let mut merged: Vec<(String, f32)> = Vec::new();
    for (t, w) in out {
        match merged.last_mut() {
            Some(last) if (last.1 - w).abs() < 1e-4 => last.0.push_str(&t),
            _ => merged.push((t, w)),
        }
    }
    merged
}

fn escape(t: &str) -> String {
    let mut s = String::with_capacity(t.len());
    for c in t.chars() { if "()[]\\".contains(c) { s.push('\\'); } s.push(c); }
    s
}

fn number(w: f32) -> String {
    let s = format!("{w:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Réécrit le prompt avec des poids explicites. Sans poids, le texte est rendu tel quel.
pub fn normalize(prompt: &str) -> String {
    let parts = parse(prompt);
    // Un « : » dans un texte pondéré ne peut pas s'écrire sans ambiguïté : on laisse alors le prompt intact.
    if parts.iter().any(|(t, w)| (w - 1.0).abs() > 1e-4 && t.contains(':')) { return prompt.to_string(); }
    parts.iter().map(|(t, w)| {
        if (w - 1.0).abs() < 1e-4 { return escape(t); }
        // Les espaces autour restent en dehors de la parenthèse.
        let core = t.trim();
        let (lead, trail) = (&t[..t.len() - t.trim_start().len()], &t[t.trim_end().len()..]);
        format!("{lead}({}:{}){trail}", escape(core), number(*w))
    }).collect()
}

/// Découpe aux virgules et retours à la ligne, mais SEULEMENT hors parenthèses/crochets :
/// `(red hair, long:1.2), sky` donne 2 tags, pas 3.
pub fn split_tags(raw: &str) -> Vec<String> {
    let mut tags = Vec::new();
    let (mut depth, mut cur, mut escaped) = (0i32, String::new(), false);
    for c in raw.chars() {
        if escaped { cur.push(c); escaped = false; continue; }
        match c {
            '\\' => { cur.push(c); escaped = true; }
            '(' | '[' => { depth += 1; cur.push(c); }
            ')' | ']' => { depth = (depth - 1).max(0); cur.push(c); }
            ',' | '\n' if depth == 0 => tags.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    tags.push(cur);
    tags
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &str) -> Vec<(String, f32)> { parse(p) }
    fn close(a: f32, b: f32) -> bool { (a - b).abs() < 1e-3 }

    #[test]
    fn explicit_round_and_square() {
        let p = w("a (b:1.2) [c] (d) e");
        assert_eq!(p.iter().map(|x| x.0.as_str()).collect::<String>(), "a b c d e");
        assert!(close(p[1].1, 1.2));
        assert!(close(p[3].1, 1.0 / 1.1));
        assert!(close(p[5].1, 1.1));
    }
    #[test]
    fn nesting_multiplies() {
        assert!(close(w("((x))")[0].1, 1.21));
        let p = w("(a [b]:1.5)");
        assert!(close(p[0].1, 1.5) && close(p[1].1, 1.5 / 1.1));
        assert!(close(w("[[x]]")[0].1, 1.0 / 1.21));
    }
    #[test]
    fn escapes_and_unclosed() {
        assert_eq!(w(r"\(not a weight\)"), vec![("(not a weight)".to_string(), 1.0)]);
        assert!(close(w("(open")[0].1, 1.1)); // jamais refermée
        assert!(close(w("[open")[0].1, 1.0 / 1.1));
        assert_eq!(w("a:b")[0].0, "a:b"); // « : » hors parenthèse = texte
        assert_eq!(w("(a:oops)")[0].0, "a:oops");
    }
    #[test]
    fn normalize_is_flat_and_keeps_every_word() {
        assert_eq!(normalize("masterpiece, (red hair:1.2), [blur]"), "masterpiece, (red hair:1.2), (blur:0.91)");
        assert_eq!(normalize("((x))"), "(x:1.21)");
        assert_eq!(normalize("plain text, nothing special"), "plain text, nothing special");
        assert_eq!(normalize(r"\(literal\) (y:0.5)"), r"\(literal\) (y:0.5)");
        assert_eq!(normalize("<lora:style:0.8> (cat:1.3)"), "<lora:style:0.8> (cat:1.3)");
        // texte avec « : » dans un poids : rendu intact plutôt qu'abîmé
        assert_eq!(normalize("(a:b:1.2)"), "(a:b:1.2)");
    }
    #[test]
    fn commas_inside_weights_do_not_split() {
        assert_eq!(split_tags("(red hair, long:1.2), sky\n sea"), vec!["(red hair, long:1.2)", " sky", " sea"]);
        assert_eq!(split_tags("a,b"), vec!["a", "b"]);
    }
}
