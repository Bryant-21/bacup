//! Lists the most frequent transcript words the lexicon lacks (they fall back to letter-to-sound): `oov <transcripts.tsv>...`.

fn main() {
    let lexicon = lipgen::g2p::Lexicon::default();
    let mut counts = std::collections::HashMap::<String, usize>::new();
    for path in std::env::args().skip(1) {
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let text = line.splitn(3, '\t').nth(2).unwrap_or("");
            for word in lipgen::g2p::normalize(text) {
                let stem = ["'s", "'ll", "'re", "'ve", "'d", "n't"].iter().find_map(|s| word.strip_suffix(s)).unwrap_or(&word);
                if word != lipgen::g2p::PAUSE && !lexicon.contains(&word) && !lexicon.contains(stem) {
                    *counts.entry(word.clone()).or_default() += 1;
                }
            }
        }
    }
    let mut sorted: Vec<_> = counts.into_iter().collect();
    sorted.sort_by(|a, b| b.1.cmp(&a.1));
    println!("{} distinct OOV words, {} occurrences", sorted.len(), sorted.iter().map(|s| s.1).sum::<usize>());
    for (word, n) in sorted.iter().take(200) {
        println!("{n:6} {word}");
    }
}
