//! Offline Persian/Arabic contextual shaping + width-aware BiDi display helper for `egui`.
//! NOTE: This ONLY transforms text for visual display inside `egui`. Stored SQLite text and
//! clipboard copy/paste payloads always remain untouched, original UTF-8 Unicode.

pub fn contains_rtl(s: &str) -> bool {
    s.chars().any(is_arabic_char)
}

/// Transform a single-line title or short snippet for visual rendering.
pub fn shape_for_display(input: &str) -> String {
    if !contains_rtl(input) {
        return input.to_string();
    }
    input
        .lines()
        .map(shape_line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Wrap logical lines to `max_chars` BEFORE applying BiDi reordering so that long
/// Persian paragraphs keep their top-to-bottom reading order inside `egui`.
pub fn shape_wrapped_for_display(input: &str, max_chars: usize) -> String {
    if !contains_rtl(input) {
        return input.to_string();
    }
    let limit = max_chars.max(20);
    let mut visual_lines = Vec::new();
    for raw_line in input.lines() {
        if raw_line.trim().is_empty() {
            visual_lines.push(String::new());
            continue;
        }
        if !contains_rtl(raw_line) {
            visual_lines.push(raw_line.to_string());
            continue;
        }
        for chunk in wrap_logical_line(raw_line, limit) {
            visual_lines.push(shape_line(&chunk));
        }
    }
    visual_lines.join("\n")
}

fn wrap_logical_line(line: &str, max_chars: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut cur_len = 0usize;

    for word in line.split_whitespace() {
        let wlen = word.chars().count();
        if cur_len == 0 {
            current.push_str(word);
            cur_len = wlen;
        } else if cur_len + 1 + wlen <= max_chars {
            current.push(' ');
            current.push_str(word);
            cur_len += 1 + wlen;
        } else {
            out.push(std::mem::take(&mut current));
            current.push_str(word);
            cur_len = wlen;
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn shape_line(line: &str) -> String {
    if !contains_rtl(line) {
        return line.to_string();
    }

    // Step 1: Contextually shape Arabic/Persian letters into presentation forms
    let shaped = shape_arabic_chars(line);

    // Step 2: Split line into RTL runs (Arabic/Persian) and LTR runs (Latin/digits/code)
    let mut runs: Vec<(bool, String)> = Vec::new();
    for ch in shaped.chars() {
        let is_ltr_strong = ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                '_' | ':' | '.' | '/' | '\\' | '-' | '+' | '#' | '@' | '!' | '?' | '(' | ')' | '['
                    | ']' | '{' | '}' | '<' | '>' | '=' | '&' | '*' | '%' | '$' | '\'' | '"' | '`'
                    | ';' | '|'
            );
        let is_rtl_strong = is_arabic_char(ch) || matches!(ch, '،' | '؛' | '؟');

        let is_rtl_run = if is_rtl_strong {
            true
        } else if is_ltr_strong {
            false
        } else {
            runs.last().map(|(r, _)| *r).unwrap_or(true)
        };

        if let Some((last_rtl, buf)) = runs.last_mut() {
            if *last_rtl == is_rtl_run {
                buf.push(ch);
                continue;
            }
        }
        runs.push((is_rtl_run, ch.to_string()));
    }

    // Step 3: Reverse run order (RTL base direction); reverse chars only inside RTL runs
    let mut out = String::with_capacity(shaped.len());
    for (is_rtl, segment) in runs.into_iter().rev() {
        if is_rtl {
            for ch in segment.chars().rev() {
                out.push(mirror_bracket(ch));
            }
        } else {
            out.push_str(&segment);
        }
    }
    out
}

fn mirror_bracket(ch: char) -> char {
    match ch {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        _ => ch,
    }
}

fn is_arabic_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF
    )
}

#[derive(Clone, Copy)]
struct Forms {
    isolated: char,
    final_f: char,
    initial: Option<char>,
    medial: Option<char>,
}

fn letter_forms(ch: char) -> Option<Forms> {
    let f = match ch {
        'آ' => Forms { isolated: '\u{FE81}', final_f: '\u{FE82}', initial: None, medial: None },
        'أ' => Forms { isolated: '\u{FE83}', final_f: '\u{FE84}', initial: None, medial: None },
        'ؤ' => Forms { isolated: '\u{FE85}', final_f: '\u{FE86}', initial: None, medial: None },
        'إ' => Forms { isolated: '\u{FE87}', final_f: '\u{FE88}', initial: None, medial: None },
        'ا' => Forms { isolated: '\u{FE8D}', final_f: '\u{FE8E}', initial: None, medial: None },
        'د' => Forms { isolated: '\u{FEA9}', final_f: '\u{FEAA}', initial: None, medial: None },
        'ذ' => Forms { isolated: '\u{FEAB}', final_f: '\u{FEAC}', initial: None, medial: None },
        'ر' => Forms { isolated: '\u{FEAD}', final_f: '\u{FEAE}', initial: None, medial: None },
        'ز' => Forms { isolated: '\u{FEAF}', final_f: '\u{FEB0}', initial: None, medial: None },
        'ژ' => Forms { isolated: '\u{FB8A}', final_f: '\u{FB8B}', initial: None, medial: None },
        'و' => Forms { isolated: '\u{FEED}', final_f: '\u{FEEE}', initial: None, medial: None },
        'ة' => Forms { isolated: '\u{FE93}', final_f: '\u{FE94}', initial: None, medial: None },
        'ى' => Forms { isolated: '\u{FEEF}', final_f: '\u{FEF0}', initial: None, medial: None },

        'ئ' => Forms { isolated: '\u{FE89}', final_f: '\u{FE8A}', initial: Some('\u{FE8B}'), medial: Some('\u{FE8C}') },
        'ب' => Forms { isolated: '\u{FE8F}', final_f: '\u{FE90}', initial: Some('\u{FE91}'), medial: Some('\u{FE92}') },
        'پ' => Forms { isolated: '\u{FB56}', final_f: '\u{FB57}', initial: Some('\u{FB58}'), medial: Some('\u{FB59}') },
        'ت' => Forms { isolated: '\u{FE95}', final_f: '\u{FE96}', initial: Some('\u{FE97}'), medial: Some('\u{FE98}') },
        'ث' => Forms { isolated: '\u{FE99}', final_f: '\u{FE9A}', initial: Some('\u{FE9B}'), medial: Some('\u{FE9C}') },
        'ج' => Forms { isolated: '\u{FE9D}', final_f: '\u{FE9E}', initial: Some('\u{FE9F}'), medial: Some('\u{FEA0}') },
        'چ' => Forms { isolated: '\u{FB7A}', final_f: '\u{FB7B}', initial: Some('\u{FB7C}'), medial: Some('\u{FB7D}') },
        'ح' => Forms { isolated: '\u{FEA1}', final_f: '\u{FEA2}', initial: Some('\u{FEA3}'), medial: Some('\u{FEA4}') },
        'خ' => Forms { isolated: '\u{FEA5}', final_f: '\u{FEA6}', initial: Some('\u{FEA7}'), medial: Some('\u{FEA8}') },
        'س' => Forms { isolated: '\u{FEB1}', final_f: '\u{FEB2}', initial: Some('\u{FEB3}'), medial: Some('\u{FEB4}') },
        'ش' => Forms { isolated: '\u{FEB5}', final_f: '\u{FEB6}', initial: Some('\u{FEB7}'), medial: Some('\u{FEB8}') },
        'ص' => Forms { isolated: '\u{FEB9}', final_f: '\u{FEBA}', initial: Some('\u{FEBB}'), medial: Some('\u{FEBC}') },
        'ض' => Forms { isolated: '\u{FEBD}', final_f: '\u{FEBE}', initial: Some('\u{FEBF}'), medial: Some('\u{FEC0}') },
        'ط' => Forms { isolated: '\u{FEC1}', final_f: '\u{FEC2}', initial: Some('\u{FEC3}'), medial: Some('\u{FEC4}') },
        'ظ' => Forms { isolated: '\u{FEC5}', final_f: '\u{FEC6}', initial: Some('\u{FEC7}'), medial: Some('\u{FEC8}') },
        'ع' => Forms { isolated: '\u{FEC9}', final_f: '\u{FECA}', initial: Some('\u{FECB}'), medial: Some('\u{FECC}') },
        'غ' => Forms { isolated: '\u{FECD}', final_f: '\u{FECE}', initial: Some('\u{FECF}'), medial: Some('\u{FED0}') },
        'ف' => Forms { isolated: '\u{FED1}', final_f: '\u{FED2}', initial: Some('\u{FED3}'), medial: Some('\u{FED4}') },
        'ق' => Forms { isolated: '\u{FED5}', final_f: '\u{FED6}', initial: Some('\u{FED7}'), medial: Some('\u{FED8}') },
        'ك' => Forms { isolated: '\u{FED9}', final_f: '\u{FEDA}', initial: Some('\u{FEDB}'), medial: Some('\u{FEDC}') },
        'ک' => Forms { isolated: '\u{FB8E}', final_f: '\u{FB8F}', initial: Some('\u{FB90}'), medial: Some('\u{FB91}') },
        'گ' => Forms { isolated: '\u{FB92}', final_f: '\u{FB93}', initial: Some('\u{FB94}'), medial: Some('\u{FB95}') },
        'ل' => Forms { isolated: '\u{FEDD}', final_f: '\u{FEDE}', initial: Some('\u{FEDF}'), medial: Some('\u{FEE0}') },
        'م' => Forms { isolated: '\u{FEE1}', final_f: '\u{FEE2}', initial: Some('\u{FEE3}'), medial: Some('\u{FEE4}') },
        'ن' => Forms { isolated: '\u{FEE5}', final_f: '\u{FEE6}', initial: Some('\u{FEE7}'), medial: Some('\u{FEE8}') },
        'ه' => Forms { isolated: '\u{FEE9}', final_f: '\u{FEEA}', initial: Some('\u{FEEB}'), medial: Some('\u{FEEC}') },
        'ي' => Forms { isolated: '\u{FEF1}', final_f: '\u{FEF2}', initial: Some('\u{FEF3}'), medial: Some('\u{FEF4}') },
        'ی' => Forms { isolated: '\u{FBFC}', final_f: '\u{FBFD}', initial: Some('\u{FBFE}'), medial: Some('\u{FBFF}') },
        'ـ' => Forms { isolated: '\u{0640}', final_f: '\u{0640}', initial: Some('\u{0640}'), medial: Some('\u{0640}') },
        _ => return None,
    };
    Some(f)
}

fn lam_alef_ligature(alef: char, join_prev: bool) -> Option<char> {
    let pair = match alef {
        'آ' => ('\u{FEF5}', '\u{FEF6}'),
        'أ' => ('\u{FEF7}', '\u{FEF8}'),
        'إ' => ('\u{FEF9}', '\u{FEFA}'),
        'ا' => ('\u{FEFB}', '\u{FEFC}'),
        _ => return None,
    };
    Some(if join_prev { pair.1 } else { pair.0 })
}

fn shape_arabic_chars(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        let Some(forms) = letter_forms(ch) else {
            out.push(ch);
            i += 1;
            continue;
        };

        let prev_joins = i > 0
            && letter_forms(chars[i - 1])
                .map(|pf| pf.initial.is_some())
                .unwrap_or(false);

        if ch == 'ل' && i + 1 < chars.len() {
            if let Some(lig) = lam_alef_ligature(chars[i + 1], prev_joins) {
                out.push(lig);
                i += 2;
                continue;
            }
        }

        let next_joins = i + 1 < chars.len() && letter_forms(chars[i + 1]).is_some();

        let shaped = match (prev_joins, next_joins, forms.medial, forms.initial) {
            (true, true, Some(med), _) => med,
            (false, true, _, Some(init)) => init,
            (true, false, _, _) => forms.final_f,
            _ => forms.isolated,
        };
        out.push(shaped);
        i += 1;
    }

    out
}
