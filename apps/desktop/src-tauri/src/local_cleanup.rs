//! Deterministic, zero-latency transcript cleanup inspired by Hex:
//! 1. Prompt-echo filter: strips leaked vocabulary/prompt lists that Whisper or
//!    Qwen3-ASR occasionally emit on silence, noise, or clip boundaries.
//! 2. Trailing subtitle-credit filter: strips broadcast subtitle credits
//!    invented at the very end of a recording ("Subtítulos por Amara.org", etc.).
//! 3. Optional offline spoken formatting in Spanish and English ("nuevo párrafo",
//!    "nueva línea", "abrir comillas", "cerrar comillas", etc.).

use std::collections::HashSet;

/// Prompt wrappers, already folded (lowercase, no accents, words split on
/// punctuation). Matched as whole words and repeatedly, so the full prompt the
/// app sends ("Transcripcion fiel, con puntuacion. Vocabulario y ortografia
/// preferida: ...") and any tail of it are recognised.
const WRAPPER_PREFIXES: &[&str] = &[
    "transcripcion fiel",
    "con puntuacion",
    "vocabulario y ortografia preferida",
    "ortografia preferida",
    "vocabulary",
    "vocabulario",
    "glossary",
    "glosario",
    "hotwords",
    "hotword list",
    "terms",
    "keywords",
    "context",
    "prompt",
];

/// Broadcast subtitle credits models occasionally hallucinate at the very end of
/// an audio clip. Matched case- and accent-insensitively on trailing text only.
const TRAILING_CREDITS: &[&str] = &[
    "subtitulos realizados por la comunidad de amara.org",
    "subtitulos por la comunidad de amara.org",
    "subtitulado por la comunidad de amara.org",
    "subtitulos de amara.org",
    "subtitles by the amara.org community",
    "sous-titres realises par la communaute d'amara.org",
    "sous-titres par la communaute d'amara.org",
    "sous-titrage societe radio-canada",
    "sous-titrage st' 501",
    "untertitel der amara.org-community",
    "gracias por ver el video",
    "gracias por ver este video",
    "suscribete al canal",
    "thanks for watching",
    "thank you for watching",
];

/// Closings that are also ordinary speech ("…y gracias por ver"): only dropped
/// when they are the whole transcript, i.e. a hallucination over silence.
const STANDALONE_CREDITS: &[&str] = &[
    "gracias por ver",
    "gracias por mirar",
    "no olvides suscribirte",
    "please subscribe",
];

fn fold_char(c: char) -> char {
    match c {
        'á' | 'à' | 'ä' | 'â' | 'ã' => 'a',
        'é' | 'è' | 'ë' | 'ê' => 'e',
        'í' | 'ì' | 'ï' | 'î' => 'i',
        'ó' | 'ò' | 'ö' | 'ô' | 'õ' => 'o',
        'ú' | 'ù' | 'ü' | 'û' => 'u',
        'ñ' => 'n',
        'ç' => 'c',
        other => other,
    }
}

fn fold_alnum(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars() {
        for lc in ch.to_lowercase() {
            let f = fold_char(lc);
            if f.is_alphanumeric() {
                out.push(f);
                last_space = false;
            } else if !last_space {
                out.push(' ');
                last_space = true;
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Drops a transcript that is purely an echoed vocabulary/prompt list (common on
/// silence or brief clicks when Whisper/Qwen3-ASR receive vocabulary hints).
/// Never drops genuine speech that merely mentions one or two dictionary terms.
pub fn strip_prompt_echo(text: &str, vocabulary: &[String]) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || vocabulary.is_empty() {
        return trimmed.to_owned();
    }
    let folded_text = fold_alnum(trimmed);
    if folded_text.is_empty() {
        return String::new();
    }
    // Strip known wrapper prefixes (e.g. "Vocabulario y ortografia preferida: ...").
    let mut candidate = folded_text.as_str();
    let mut had_wrapper = false;
    loop {
        let stripped = WRAPPER_PREFIXES
            .iter()
            .find_map(|prefix| strip_word_prefix(candidate, prefix));
        match stripped {
            Some(rest) => {
                candidate = rest;
                had_wrapper = true;
            }
            None => break,
        }
    }
    let words: Vec<&str> = candidate.split_whitespace().collect();
    if words.is_empty() {
        return if had_wrapper {
            String::new()
        } else {
            trimmed.to_owned()
        };
    }

    let vocab_tokens: HashSet<String> = vocabulary
        .iter()
        .flat_map(|term| {
            fold_alnum(term)
                .split_whitespace()
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .collect();
    if vocab_tokens.is_empty() {
        return trimmed.to_owned();
    }

    let matched = words.iter().filter(|w| vocab_tokens.contains(**w)).count();
    let ratio = matched as f32 / words.len() as f32;
    // Require either an explicit wrapper prefix OR at least 3 distinct vocabulary
    // terms making up >=85% of the utterance with list-like punctuation (commas/semicolons).
    let list_separators = trimmed.matches(',').count() + trimmed.matches(';').count();
    let distinct_matched: HashSet<&str> = words
        .iter()
        .copied()
        .filter(|w| vocab_tokens.contains(*w))
        .collect();
    if (had_wrapper && ratio >= 0.6)
        || (distinct_matched.len() >= 3 && ratio >= 0.85 && list_separators >= 2)
    {
        return String::new();
    }
    trimmed.to_owned()
}

/// `prefix` followed by a word boundary (end or space); returns the rest.
fn strip_word_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = text.strip_prefix(prefix)?;
    if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix(' ')
    }
}

/// Removes known broadcast subtitle credits ONLY if they sit at the very end of
/// `text` (several stacked credits included). Preserves preceding speech.
pub fn strip_trailing_subtitle_credit(text: &str) -> String {
    let mut current = text.trim().to_owned();
    loop {
        let next = strip_one_trailing_credit(&current);
        if next == current {
            return current;
        }
        current = next;
    }
}

fn strip_one_trailing_credit(trimmed: &str) -> String {
    if trimmed.is_empty() {
        return String::new();
    }
    let folded = fold_alnum(trimmed);
    if STANDALONE_CREDITS.iter().any(|c| folded == fold_alnum(c)) {
        return String::new();
    }
    for credit in TRAILING_CREDITS {
        let credit_folded = fold_alnum(credit);
        if folded == credit_folded {
            return String::new();
        }
        if let Some(prefix_folded) = folded.strip_suffix(&format!(" {credit_folded}")) {
            // Walk back from the end of `trimmed` by matching word count of the credit.
            let drop_words = credit_folded.split_whitespace().count();
            if let Some(cut) = trim_last_n_words(trimmed, drop_words) {
                if fold_alnum(&cut) == prefix_folded {
                    return cut;
                }
            }
        }
    }
    trimmed.to_owned()
}

fn trim_last_n_words(text: &str, count: usize) -> Option<String> {
    if count == 0 {
        return Some(text.trim().to_owned());
    }
    let mut seen = 0usize;
    let mut in_word = false;
    let mut cut_at = None;
    for (idx, ch) in text.char_indices().rev() {
        if ch.is_alphanumeric() {
            if !in_word {
                in_word = true;
            }
        } else if in_word {
            seen += 1;
            in_word = false;
            if seen == count {
                cut_at = Some(idx);
                break;
            }
        }
    }
    if in_word && seen + 1 == count {
        return Some(String::new());
    }
    let idx = cut_at?;
    let head = text[..idx].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '-' | '–' | '—')
    });
    Some(head.trim_end().to_owned())
}

#[derive(Clone, Copy)]
enum FormatCmd {
    Break(&'static str),
    OpenQuote,
    CloseQuote,
}

const SPOKEN_COMMANDS: &[(&[&str], FormatCmd)] = &[
    (&["nuevo", "parrafo"], FormatCmd::Break("\n\n")),
    (&["new", "paragraph"], FormatCmd::Break("\n\n")),
    (&["salto", "de", "linea"], FormatCmd::Break("\n")),
    (&["nueva", "linea"], FormatCmd::Break("\n")),
    (&["new", "line"], FormatCmd::Break("\n")),
    (&["line", "break"], FormatCmd::Break("\n")),
    (&["abrir", "comillas"], FormatCmd::OpenQuote),
    (&["abre", "comillas"], FormatCmd::OpenQuote),
    (&["open", "quote"], FormatCmd::OpenQuote),
    (&["cerrar", "comillas"], FormatCmd::CloseQuote),
    (&["cierra", "comillas"], FormatCmd::CloseQuote),
    (&["close", "quote"], FormatCmd::CloseQuote),
];

struct WordSpan {
    start: usize,
    end: usize,
    folded: String,
}

fn tokenize_words(text: &str) -> Vec<WordSpan> {
    let mut spans = Vec::new();
    let mut word_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            if word_start.is_none() {
                word_start = Some(idx);
            }
        } else if let Some(start) = word_start.take() {
            spans.push(WordSpan {
                start,
                end: idx,
                folded: fold_alnum(&text[start..idx]),
            });
        }
    }
    if let Some(start) = word_start {
        spans.push(WordSpan {
            start,
            end: text.len(),
            folded: fold_alnum(&text[start..]),
        });
    }
    spans
}

/// Applies offline spoken formatting phrases ("nuevo párrafo", "nueva línea",
/// "abrir comillas", "cerrar comillas", and English equivalents).
pub fn apply_spoken_formatting(text: &str) -> String {
    if text.trim().is_empty() {
        return text.to_owned();
    }
    let spans = tokenize_words(text);
    if spans.len() < 2 {
        return text.to_owned();
    }

    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let mut i = 0usize;
    let mut capitalize_next = false;

    while i < spans.len() {
        let mut matched: Option<(usize, FormatCmd)> = None;
        for &(phrase, cmd) in SPOKEN_COMMANDS {
            if i + phrase.len() <= spans.len()
                && phrase
                    .iter()
                    .enumerate()
                    .all(|(offset, expected)| spans[i + offset].folded == *expected)
            {
                // Ensure the gap between words in the phrase has only spaces/commas.
                let clean_gaps = (0..phrase.len() - 1).all(|offset| {
                    let gap = &text[spans[i + offset].end..spans[i + offset + 1].start];
                    gap.chars().all(|c| c.is_whitespace() || c == ',')
                });
                if clean_gaps {
                    matched = Some((phrase.len(), cmd));
                    break;
                }
            }
        }

        if let Some((len, cmd)) = matched {
            let cmd_start = spans[i].start;
            let cmd_end = spans[i + len - 1].end;
            let before = &text[cursor..cmd_start];
            match cmd {
                FormatCmd::Break(br) => {
                    // Commas belong to the spoken command; a sentence's own
                    // period, question or exclamation mark stays.
                    let cleaned = before.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
                    out.push_str(cleaned);
                    out.push_str(br);
                    capitalize_next = true;
                }
                FormatCmd::OpenQuote => {
                    let cleaned = before.trim_end_matches(|c: char| c == ',');
                    out.push_str(cleaned);
                    if !out.is_empty() && !out.ends_with([' ', '\n', '(']) {
                        out.push(' ');
                    }
                    out.push('"');
                }
                FormatCmd::CloseQuote => {
                    let cleaned = before.trim_end_matches(|c: char| c.is_whitespace() || c == ',');
                    out.push_str(cleaned);
                    out.push('"');
                }
            }
            // Advance past spaces (and, except after a closing quote, the
            // punctuation the model attached to the command itself). After a
            // closing quote the punctuation belongs to the sentence: `"hola".`
            let mut next_cursor = cmd_end;
            let rest = &text[cmd_end..];
            let skip_punctuation = !matches!(cmd, FormatCmd::CloseQuote);
            for (rel, ch) in rest.char_indices() {
                if ch.is_whitespace() || (skip_punctuation && matches!(ch, ',' | '.')) {
                    next_cursor = cmd_end + rel + ch.len_utf8();
                } else {
                    break;
                }
            }
            if matches!(cmd, FormatCmd::CloseQuote) && next_cursor < text.len() {
                let next_ch = text[next_cursor..].chars().next();
                if next_ch.is_some_and(|c| c.is_alphanumeric()) {
                    out.push(' ');
                }
            }
            cursor = next_cursor;
            i += len;
        } else {
            if capitalize_next && cursor <= spans[i].start {
                out.push_str(&text[cursor..spans[i].start]);
                let word = &text[spans[i].start..spans[i].end];
                let mut chars = word.chars();
                if let Some(first) = chars.next() {
                    for uc in first.to_uppercase() {
                        out.push(uc);
                    }
                    out.push_str(chars.as_str());
                }
                cursor = spans[i].end;
                capitalize_next = false;
            }
            i += 1;
        }
    }

    if cursor < text.len() {
        out.push_str(&text[cursor..]);
    }
    out.trim().to_owned()
}

/// Runs the full deterministic cleanup pipeline on a raw transcript.
pub fn clean_transcript(text: &str, vocabulary: &[String], spoken_formatting: bool) -> String {
    let mut out = strip_prompt_echo(text, vocabulary);
    out = strip_trailing_subtitle_credit(&out);
    if spoken_formatting {
        out = apply_spoken_formatting(&out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_echo_strips_leaked_vocab_list_but_keeps_real_sentences() {
        let vocab = vec![
            "Whispera".into(),
            "Syka".into(),
            "Tauri".into(),
            "Groq".into(),
        ];
        assert_eq!(
            strip_prompt_echo("Vocabulario: Whispera, Syka, Tauri, Groq", &vocab),
            ""
        );
        assert_eq!(
            strip_prompt_echo("Whispera, Syka, Tauri, Groq", &vocab),
            ""
        );
        assert_eq!(
            strip_prompt_echo("Hoy mejore Whispera y Syka con Tauri", &vocab),
            "Hoy mejore Whispera y Syka con Tauri"
        );
    }

    #[test]
    fn trailing_subtitle_credits_removed_only_at_end() {
        assert_eq!(
            strip_trailing_subtitle_credit("Subtítulos realizados por la comunidad de Amara.org"),
            ""
        );
        assert_eq!(
            strip_trailing_subtitle_credit("Hola equipo. Gracias por ver el video."),
            "Hola equipo."
        );
        assert_eq!(
            strip_trailing_subtitle_credit("Gracias por ver el documento antes de las cinco."),
            "Gracias por ver el documento antes de las cinco."
        );
    }

    #[test]
    fn spoken_formatting_handles_spanish_and_english_commands() {
        assert_eq!(
            apply_spoken_formatting("Hola equipo, nuevo párrafo esto sigue abajo."),
            "Hola equipo\n\nEsto sigue abajo."
        );
        assert_eq!(
            apply_spoken_formatting("Primera línea nueva línea segunda línea"),
            "Primera línea\nSegunda línea"
        );
        assert_eq!(
            apply_spoken_formatting("Dijo abrir comillas hola mundo cerrar comillas hoy"),
            "Dijo \"hola mundo\" hoy"
        );
        assert_eq!(
            apply_spoken_formatting("First line, new paragraph second line"),
            "First line\n\nSecond line"
        );
    }

    #[test]
    fn the_apps_own_prompt_echo_is_dropped_but_lookalike_words_are_not_wrappers() {
        let vocab = vec!["Whispera".into(), "Syka".into(), "Tauri".into()];
        // Exactly what `groq::prompt` sends (local models with a context prompt too).
        assert_eq!(
            strip_prompt_echo(
                "Transcripción fiel, con puntuación. Vocabulario y ortografía preferida: Whispera; Syka; Tauri;",
                &vocab
            ),
            ""
        );
        assert_eq!(strip_prompt_echo("Ortografía preferida: Whispera; Syka", &vocab), "");
        // "Contexto" is not the "context" wrapper with a stray "o" left over.
        assert_eq!(
            strip_prompt_echo("Contexto Whispera Syka", &vocab),
            "Contexto Whispera Syka"
        );
        assert_eq!(
            strip_prompt_echo("Prompting Whispera y Syka", &vocab),
            "Prompting Whispera y Syka"
        );
    }

    #[test]
    fn generic_closings_survive_inside_real_speech() {
        assert_eq!(
            strip_trailing_subtitle_credit("Te mando el informe y gracias por ver"),
            "Te mando el informe y gracias por ver"
        );
        assert_eq!(strip_trailing_subtitle_credit("Gracias por ver."), "");
        assert_eq!(
            strip_trailing_subtitle_credit("Listo. Gracias por ver el video. Subtítulos por la comunidad de Amara.org"),
            "Listo."
        );
        assert_eq!(strip_trailing_subtitle_credit("¿Mañana? Thanks for watching!"), "¿Mañana?");
    }

    #[test]
    fn spoken_commands_keep_the_sentences_own_punctuation() {
        assert_eq!(
            apply_spoken_formatting("Hola equipo. Nuevo párrafo. Esto sigue."),
            "Hola equipo.\n\nEsto sigue."
        );
        assert_eq!(
            apply_spoken_formatting("¿Vienen? Nueva línea, sí."),
            "¿Vienen?\nSí."
        );
        assert_eq!(
            apply_spoken_formatting("Dijo abrir comillas, hola, cerrar comillas. Fin."),
            "Dijo \"hola\". Fin."
        );
        assert_eq!(
            apply_spoken_formatting("Puso abrir comillas ñandú cerrar comillas, y se fue"),
            "Puso \"ñandú\", y se fue"
        );
    }
}
