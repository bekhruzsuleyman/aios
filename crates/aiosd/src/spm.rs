//! SentencePiece Unigram tokenizer, for models whose vocabulary llama.cpp
//! cannot split the same way (Alethic SFT-4). It reproduces
//! `sentencepiece.SentencePieceProcessor.encode` for Unigram models with
//! byte fallback: normalize, find the best-scoring split with Viterbi, then
//! spell pieces the vocabulary lacks as UTF-8 bytes (`<0x0A>`).
//!
//! The vocabulary comes from a JSON file written by the model converter:
//! `{"model":"unigram","unk_id":0,"eos_id":2,"pieces":[[piece,score,type],...]}`
//! with SentencePiece's types (1 normal, 2 unknown, 3 control,
//! 4 user defined, 5 unused, 6 byte).

use serde::Deserialize;
use std::collections::HashMap;

/// sentencepiece's penalty for an unknown character (unigram_model.cc).
const UNK_PENALTY: f32 = 10.0;

#[derive(Deserialize)]
struct VocabFile {
    model: String,
    unk_id: u32,
    pieces: Vec<(String, f32, u8)>,
}

pub struct Tokenizer {
    /// Pieces that can be matched in text, with their id and score.
    pieces: HashMap<String, (u32, f32)>,
    /// `<0xAB>` -> id, for byte fallback.
    bytes: [u32; 256],
    max_chars: usize,
    unk_id: u32,
    unk_score: f32,
}

impl Tokenizer {
    pub fn load(path: &std::path::Path) -> Result<Tokenizer, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Tokenizer::from_json(&text)
    }

    pub fn from_json(text: &str) -> Result<Tokenizer, String> {
        let v: VocabFile = serde_json::from_str(text).map_err(|e| format!("vocab: {e}"))?;
        if v.model != "unigram" {
            return Err(format!("vocab: model {:?} is not unigram", v.model));
        }
        let normal_max = v
            .pieces
            .iter()
            .filter(|p| p.2 == 1)
            .map(|p| p.1)
            .fold(f32::MIN, f32::max);
        let normal_min = v
            .pieces
            .iter()
            .filter(|p| p.2 == 1)
            .map(|p| p.1)
            .fold(f32::MAX, f32::min);
        let mut pieces = HashMap::new();
        let mut bytes = [u32::MAX; 256];
        let mut max_chars = 1;
        for (id, (piece, score, kind)) in v.pieces.iter().enumerate() {
            let id = id as u32;
            match kind {
                1 => {
                    pieces.insert(piece.clone(), (id, *score));
                }
                // A user-defined piece always wins where it matches.
                4 => {
                    let n = piece.chars().count() as f32;
                    pieces.insert(piece.clone(), (id, n * normal_max - 0.1));
                }
                6 => {
                    let hex = piece
                        .strip_prefix("<0x")
                        .and_then(|h| h.strip_suffix('>'))
                        .ok_or_else(|| format!("vocab: bad byte piece {piece:?}"))?;
                    let b = u8::from_str_radix(hex, 16)
                        .map_err(|_| format!("vocab: bad byte piece {piece:?}"))?;
                    bytes[b as usize] = id;
                    continue;
                }
                _ => continue,
            }
            max_chars = max_chars.max(piece.chars().count());
        }
        if bytes.contains(&u32::MAX) {
            return Err("vocab: byte fallback needs all 256 byte pieces".into());
        }
        Ok(Tokenizer {
            pieces,
            bytes,
            max_chars,
            unk_id: v.unk_id,
            unk_score: normal_min - UNK_PENALTY,
        })
    }

    /// The model's normalizer: a space becomes `▁`; a literal `▁` and the
    /// private-use escape character are escaped so they stay distinct.
    fn normalize(text: &str) -> String {
        let mut out = String::with_capacity(text.len() + 8);
        for c in text.chars() {
            match c {
                ' ' => out.push('▁'),
                '▁' => out.push_str("\u{e000}0"),
                '\u{e000}' => out.push_str("\u{e000}1"),
                c => out.push(c),
            }
        }
        out
    }

    pub fn encode(&self, text: &str) -> Vec<u32> {
        let norm = Tokenizer::normalize(text);
        // Byte offsets of every character, plus the end.
        let starts: Vec<usize> = norm
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(norm.len()))
            .collect();
        let n = starts.len() - 1;
        // best[i]: (score, start char, id) of the best split of the first i chars.
        let mut best: Vec<(f32, usize, u32)> = vec![(f32::NEG_INFINITY, 0, 0); n + 1];
        best[0].0 = 0.0;
        for i in 0..n {
            let base = best[i].0;
            if base == f32::NEG_INFINITY {
                continue;
            }
            let mut single = false;
            for len in 1..=self.max_chars.min(n - i) {
                let s = &norm[starts[i]..starts[i + len]];
                if let Some(&(id, score)) = self.pieces.get(s) {
                    single |= len == 1;
                    let cand = base + score;
                    if cand > best[i + len].0 {
                        best[i + len] = (cand, i, id);
                    }
                }
            }
            if !single {
                let cand = base + self.unk_score;
                if cand > best[i + 1].0 {
                    best[i + 1] = (cand, i, self.unk_id);
                }
            }
        }
        // Walk back, then spell unknown spans as bytes.
        let mut spans = Vec::new();
        let mut end = n;
        while end > 0 {
            let (_, start, id) = best[end];
            spans.push((start, end, id));
            end = start;
        }
        spans.reverse();
        let mut ids = Vec::with_capacity(spans.len());
        for (start, end, id) in spans {
            if id == self.unk_id {
                for b in norm[starts[start]..starts[end]].bytes() {
                    ids.push(self.bytes[b as usize]);
                }
            } else {
                ids.push(id);
            }
        }
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiny() -> Tokenizer {
        let mut pieces: Vec<(String, f32, u8)> = vec![
            ("<unk>".into(), 0.0, 2),
            ("<s>".into(), 0.0, 3),
            ("</s>".into(), 0.0, 3),
        ];
        for b in 0..=255u8 {
            pieces.push((format!("<0x{b:02X}>"), 0.0, 6));
        }
        for (p, s) in [
            ("h", -5.0),
            ("e", -5.0),
            ("l", -5.0),
            ("o", -5.0),
            ("he", -6.0),
            ("hell", -7.0),
            ("hello", -12.0),
            ("▁", -3.0),
            ("<user>", 0.0),
        ] {
            pieces.push((p.into(), s, if p == "<user>" { 4 } else { 1 }));
        }
        let json = serde_json::json!({"model":"unigram","unk_id":0,"eos_id":2,"pieces":pieces});
        Tokenizer::from_json(&json.to_string()).unwrap()
    }

    #[test]
    fn viterbi_picks_the_best_split_and_bytes_for_unknowns() {
        let t = tiny();
        let id = |p: &str| t.pieces[p].0;
        // hello (-12) ties hell + o (-7 - 5): the split found first stays,
        // as in sentencepiece, which only replaces a strictly better one.
        assert_eq!(t.encode("hello"), vec![id("hello")]);
        // hel has no piece: he + l (-11) beats h + e + l (-15).
        assert_eq!(t.encode("hel"), vec![id("he"), id("l")]);
        assert_eq!(t.encode("he he"), vec![id("he"), id("▁"), id("he")]);
        // "\n" is not a piece: byte fallback.
        assert_eq!(t.encode("h\n"), vec![id("h"), t.bytes[b'\n' as usize]]);
        // Two unknown characters, one of them two bytes long.
        assert_eq!(
            t.encode("é!"),
            vec![t.bytes[0xC3], t.bytes[0xA9], t.bytes[b'!' as usize]]
        );
        assert_eq!(t.encode("<user>h"), vec![id("<user>"), id("h")]);
    }

    /// Every case in a file of `{"text":..,"ids":[..]}` lines made with
    /// sentencepiece itself. Run with
    /// `AIOS_SPM_VOCAB=vocab.json AIOS_SPM_CASES=cases.jsonl cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn matches_sentencepiece_on_real_text() {
        let vocab = std::env::var("AIOS_SPM_VOCAB").expect("AIOS_SPM_VOCAB");
        let cases = std::env::var("AIOS_SPM_CASES").expect("AIOS_SPM_CASES");
        let t = Tokenizer::load(std::path::Path::new(&vocab)).unwrap();
        let (mut same, mut total, mut tokens) = (0, 0, 0);
        let mut first_bad = None;
        for line in std::fs::read_to_string(&cases).unwrap().lines() {
            let v: serde_json::Value = serde_json::from_str(line).unwrap();
            let want: Vec<u32> = serde_json::from_value(v["ids"].clone()).unwrap();
            let got = t.encode(v["text"].as_str().unwrap());
            total += 1;
            tokens += want.len();
            if got == want {
                same += 1;
            } else if first_bad.is_none() {
                first_bad = Some((v["text"].to_string(), want, got));
            }
        }
        eprintln!("identical: {same}/{total} texts, {tokens} tokens");
        assert_eq!(same, total, "first difference: {first_bad:?}");
    }
}
