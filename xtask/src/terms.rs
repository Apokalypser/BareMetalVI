//! Banned terms: names that tie the repository to the title it runs (its
//! name, executable, publisher, characters and places). The list holds only
//! salted BLAKE3 hashes, so the repository never spells a term out, and a
//! hit is reported by hash. See docs/asset-policy.md, "Banned terms".
//!
//! Text is read as a stream of words (runs of ASCII letters and digits,
//! lowercased), so comment prefixes, punctuation, underscores, hyphens, case
//! and line breaks between the words of a term do not hide it. A term is
//! matched squashed (letters and digits only) against every run of up to
//! `MAX_WORDS` whole words joined together, and against every piece of a
//! single word, which catches a term glued into a longer name.
//! shortcut: a term split mid-word and glued to its neighbours on both sides
//! ("xyzSome name" for "some name") is missed; widen the windows if one shows up.

use std::collections::HashSet;

const SALT: &str = "baremetal-policy-terms-v1";
/// Bounds on a squashed term's length, and on the words it may span.
const MIN_LEN: usize = 4;
const MAX_LEN: usize = 24;
const MAX_WORDS: usize = 6;

/// Salted hashes of the banned terms. Add one with
/// `cargo xtask policy --hash-term "<term>"`.
pub const BANNED: &[&str] = &[
    "f1edf0714f9fe95866689d07a56620432d879a58fbb581c51ee4aa380213c3eb",
    "22da7b1c25fc5ce4b117ee624b209ca3b33f7fbeb498eb5976e73f05d14a500b",
    "e827aa200dc9172a5716fc305aa48aa3790b0c9c8f7133144f4a01eeea97c68b",
    "a25b94c718949008550c16433bc8326237feaf9ae311f22d83bee0e4c835c132",
    "8902010a8e9383f6d938c2547a4673f66d45a69113ace4db40678a37a321a1e1",
    "29f1a49a61ff3ad86f4e0f4b03b630c46a20b2da3703b60d03b4febdbe66e80d",
    "47edeee07d46ef1ea825ba86632da647a52a7931ec5d7e9589d6b4347a143787",
    "d59812eff11a1551c9bf57b96c9a6f4fabc5f43e88c50de123350af8bae08bbc",
    "94b95ac906d5c2199d86f698ace306b8f2ed5012638f46d8a1ad0ea3b3d8776c",
    "fa8b169c40f8b8073a60d091f505b02aad9c04616420893a1e6121643ef4a248",
    "3c6fc8975ff222e522e0036894b8654607304f87771bf4312b825ae5bfb7c29b",
    "4801f555408b410d21bdac26165031d975989f962df4d79af81c424baacadc4f",
];

/// A term's letters and digits, lowercased: the form that is hashed.
fn squash(term: &str) -> String {
    term.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn hash(squashed: &str) -> blake3::Hash {
    blake3::hash(format!("{SALT}:{squashed}").as_bytes())
}

/// The list entry for a term, as `--hash-term` prints it.
pub fn hash_term(term: &str) -> String {
    let squashed = squash(term);
    assert!(
        (MIN_LEN..=MAX_LEN).contains(&squashed.len()),
        "a term must have {MIN_LEN} to {MAX_LEN} letters and digits"
    );
    hash(&squashed).to_hex().to_string()
}

pub struct Scanner {
    banned: HashSet<blake3::Hash>,
    /// Words already found clean on their own: most repeat, and hashing every
    /// piece of every word is the expensive part.
    clean_words: HashSet<String>,
}

impl Scanner {
    pub fn new(banned: &[&str]) -> Self {
        Self {
            banned: banned
                .iter()
                .map(|h| blake3::Hash::from_hex(h).expect("BANNED holds 64-digit hex hashes"))
                .collect(),
            clean_words: HashSet::new(),
        }
    }

    /// Every banned term in `text`, as (1-based line, first 8 hex digits of
    /// its hash), once per line and term. The line is where the term starts.
    pub fn scan(&mut self, text: &str) -> Vec<(usize, String)> {
        let words = words(text);
        let mut hits = Vec::new();
        let mut hit = |line: usize, h: blake3::Hash| {
            let entry = (line, h.to_hex()[..8].to_owned());
            if !hits.contains(&entry) {
                hits.push(entry);
            }
        };
        for (i, (word, line)) in words.iter().enumerate() {
            // Pieces of the word itself, the word whole included.
            if word.len() >= MIN_LEN && !self.clean_words.contains(word) {
                let mut clean = true;
                for len in MIN_LEN..=word.len().min(MAX_LEN) {
                    for start in 0..=word.len() - len {
                        let h = hash(&word[start..start + len]);
                        if self.banned.contains(&h) {
                            hit(*line, h);
                            clean = false;
                        }
                    }
                }
                if clean {
                    self.clean_words.insert(word.clone());
                }
            }
            // The word joined to the next ones.
            let mut joined = word.clone();
            for (next, _) in words.iter().skip(i + 1).take(MAX_WORDS - 1) {
                joined.push_str(next);
                if joined.len() > MAX_LEN {
                    break;
                }
                if joined.len() >= MIN_LEN {
                    let h = hash(&joined);
                    if self.banned.contains(&h) {
                        hit(*line, h);
                    }
                }
            }
        }
        hits
    }
}

/// Runs of ASCII letters and digits, lowercased, with their 1-based line.
fn words(text: &str) -> Vec<(String, usize)> {
    let mut words = Vec::new();
    let (mut word, mut line) = (String::new(), 1);
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            word.push(c.to_ascii_lowercase());
            continue;
        }
        if !word.is_empty() {
            words.push((std::mem::take(&mut word), line));
        }
        if c == '\n' {
            line += 1;
        }
    }
    if !word.is_empty() {
        words.push((word, line));
    }
    words
}

#[cfg(test)]
mod tests {
    use super::{Scanner, hash_term};

    /// Dummy terms, hashed here: the tests never hold a real one.
    fn scanner() -> (Scanner, String, String) {
        let (two, one) = (hash_term("Plover Quince"), hash_term("zorbex"));
        let s = Scanner::new(&[two.as_str(), one.as_str()]);
        (s, two[..8].to_owned(), one[..8].to_owned())
    }

    #[test]
    fn term_split_across_comment_lines() {
        let (mut s, two, _) = scanner();
        let rs = "fn f() {}\n/// Loads the plover\n/// quince table.\nfn g() {}\n";
        assert_eq!(s.scan(rs), [(2, two.clone())]);
        let rs = "// the Plover\n    // Quince\n";
        assert_eq!(s.scan(rs), [(1, two.clone())]);
        let sh = "# set by plover\n# quince-runner\n";
        assert_eq!(s.scan(sh), [(1, two)]);
    }

    #[test]
    fn term_with_punctuation_case_and_underscores() {
        let (mut s, two, one) = scanner();
        for text in [
            "let plover_quince = 1;",
            "PLOVER-QUINCE",
            "a Plover.Quince b",
            "struct PloverQuince;",
            "ploverquince",
        ] {
            assert_eq!(s.scan(text), [(1, two.clone())], "{text}");
        }
        // Glued into a longer word, and a one-word term.
        assert_eq!(s.scan("myZorbexHelper()"), [(1, one.clone())]);
        assert_eq!(s.scan("ZORBEX's"), [(1, one)]);
    }

    #[test]
    fn term_in_a_file_name() {
        let (mut s, two, one) = scanner();
        assert_eq!(s.scan("tools/scenes/plover-quince-pier.txt"), [(1, two)]);
        assert_eq!(s.scan("docs/Zorbex_notes.md"), [(1, one)]);
    }

    #[test]
    fn term_in_a_commit_message() {
        let (mut s, two, _) = scanner();
        let msg = "Fix the white sky\n\nSeen at the Plover\nQuince scene since #12.\n";
        assert_eq!(s.scan(msg), [(3, two)]);
    }

    #[test]
    fn clean_text_passes() {
        let (mut s, ..) = scanner();
        let text = "/// Plover counts.\nfn quince() {}\n// zorb_ox\nplover_x_quince\n";
        assert!(s.scan(text).is_empty());
        assert!(s.scan("crates/a/src/plover.rs").is_empty());
    }

    #[test]
    fn hash_ignores_case_and_punctuation() {
        assert_eq!(hash_term("Plover Quince"), hash_term("plover_quince"));
        assert_ne!(hash_term("Plover Quince"), hash_term("Plover Quincy"));
    }
}
