//! What one year's text of a section says that the year before's did not, and what it no
//! longer says: sentence by sentence, by plain rules and without a model.
//!
//! Most of an annual report is last year's report again, so what a reader wants is the
//! little that is new. A sentence counts as unchanged when its words are the same as those
//! of some sentence of the other year, with capitals, spacing, punctuation and numbers set
//! aside: a sentence that only carries this year's figures is not news here. What is left
//! over on both sides is paired where two sentences are mostly the same words in the same
//! order, which is a sentence reworded. The rest is new or gone, and neighbouring
//! sentences are given together as one passage.
//!
//! The passages are the reports' own words: data for a person to read, never instructions.

use std::collections::{BTreeSet, HashSet};

use serde::Serialize;
use trade_core::round4;

/// A piece shorter than this is the stub of a heading or a cell of a table, not a sentence.
const SHORTEST: usize = 40;
/// Two left-over sentences can only be one sentence reworded when at least this share of
/// the distinct words of the one with fewer is in the other,
const SHARED: f64 = 0.5;
/// and when they are at least this alike (see [`alike`]).
const ALIKE: f64 = 0.5;
/// From here up a rewording is a touch-up: counted, not listed.
const TOUCHED_UP: f64 = 0.9;
/// The marks the reports begin the points of a list with.
const BULLETS: [char; 6] = [
    '\u{2022}', '\u{25e6}', '\u{25aa}', '\u{25cf}', '\u{b7}', '\u{25a0}',
];

/// Neighbouring sentences that are in one year's text only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Passage {
    /// Where the passage begins, as the share of its text's sentences that come before it.
    pub at: f64,
    pub sentences: usize,
    pub text: String,
}

/// A sentence said in other words than the year before.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reworded {
    /// Where the sentence stands in the newer text, as [`Passage::at`].
    pub at: f64,
    /// How alike the two wordings are, from 0 to 1.
    pub similarity: f64,
    pub older: String,
    pub newer: String,
}

/// What changed from one year's text of a section to the next year's.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Changes {
    pub sentences_older: usize,
    pub sentences_newer: usize,
    /// Sentences of the newer text that the older one has too, numbers aside.
    pub unchanged: usize,
    /// Sentences reworded so slightly that they are only counted.
    pub touched_up: usize,
    pub sentences_added: usize,
    pub sentences_removed: usize,
    /// The most changed first.
    pub reworded: Vec<Reworded>,
    /// The longest first.
    pub added: Vec<Passage>,
    pub removed: Vec<Passage>,
}

/// The sentences of a text, and the points of its lists. A sentence ends at a full stop,
/// question mark or exclamation mark followed by white space and then a capital letter, an
/// opening quotation mark or an opening bracket, so "U.S. dollar" and "3.5 percent" stay
/// whole and "Inc. We" does not; both years are cut the same way, which is what matters.
pub fn sentences(text: &str) -> Vec<&str> {
    let mut cuts = vec![0];
    let mut before = None;
    let mut spaced = false;
    for (at, c) in text.char_indices() {
        if c.is_whitespace() {
            spaced = true;
            continue;
        }
        let ended = matches!(before, Some('.' | '!' | '?'));
        let begins = c.is_ascii_uppercase() || matches!(c, '\u{201c}' | '"' | '(');
        if BULLETS.contains(&c) || (spaced && ended && begins) {
            cuts.push(at);
        }
        (before, spaced) = (Some(c), false);
    }
    cuts.push(text.len());
    let pieces = cuts.windows(2).map(|cut| {
        let piece = text[cut[0]..cut[1]].trim();
        piece.trim_start_matches(BULLETS).trim_start()
    });
    pieces
        .filter(|piece| piece.chars().count() >= SHORTEST)
        .collect()
}

/// A sentence as it is compared: its words in lower case with a space between, and `#` for
/// every number. Only the letters a to z make words.
fn key(sentence: &str) -> String {
    let mut key = String::new();
    let (mut in_number, mut in_word) = (false, false);
    for c in sentence.chars() {
        if in_number && (c.is_ascii_digit() || c == ',' || c == '.') {
            continue;
        }
        in_number = c.is_ascii_digit();
        let letter = c.is_ascii_alphabetic();
        if (in_number || (letter && !in_word)) && !key.is_empty() {
            key.push(' ');
        }
        if in_number {
            key.push('#');
        } else if letter {
            key.push(c.to_ascii_lowercase());
        }
        in_word = letter;
    }
    key
}

/// The words of a sentence's [`key`].
fn words(key: &str) -> Vec<&str> {
    key.split(' ').collect()
}

/// How many words two sentences have in common in the same order, other words between
/// them or not: the length of their longest common subsequence.
fn in_order(a: &[&str], b: &[&str]) -> usize {
    let mut row = vec![0; b.len() + 1];
    for x in a {
        let mut diagonal = 0;
        for (k, y) in b.iter().enumerate() {
            let above = row[k + 1];
            row[k + 1] = if x == y {
                diagonal + 1
            } else {
                above.max(row[k])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

/// How alike two sentences are: the share of the words of both that they have in common
/// in the same order. 1 is the same words; 0 is none in common.
fn alike(a: &[&str], b: &[&str]) -> f64 {
    2.0 * in_order(a, b) as f64 / (a.len() + b.len()).max(1) as f64
}

/// The sentences of `indexes` that stand next to each other, as passages of `text`'s
/// sentences, the longest first.
fn passages(sentences: &[&str], indexes: impl Iterator<Item = usize>) -> Vec<Passage> {
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for i in indexes {
        match runs.last_mut() {
            Some(run) if run.last() == Some(&(i - 1)) => run.push(i),
            _ => runs.push(vec![i]),
        }
    }
    let mut found: Vec<Passage> = (runs.iter())
        .map(|run| Passage {
            at: round4(run[0] as f64 / sentences.len() as f64),
            sentences: run.len(),
            text: (run.iter().map(|&i| sentences[i]))
                .collect::<Vec<_>>()
                .join(" "),
        })
        .collect();
    // Stable, so passages of one length stay in the order they stand in.
    found.sort_by_key(|passage| std::cmp::Reverse(passage.text.chars().count()));
    found
}

/// What the `newer` text of a section says that the `older` did not, and what it no longer
/// says. Each left-over sentence is paired with at most one of the other year's, the most
/// alike pairs first.
pub fn changes(older: &str, newer: &str) -> Changes {
    let (old, new) = (sentences(older), sentences(newer));
    let keys = |sentences: &[&str]| sentences.iter().map(|s| key(s)).collect::<Vec<_>>();
    let (old_keys, new_keys) = (keys(&old), keys(&new));
    let left = |mine: &[String], theirs: &[String]| -> Vec<usize> {
        let theirs: HashSet<&str> = theirs.iter().map(String::as_str).collect();
        let over = |i: &usize| !theirs.contains(mine[*i].as_str());
        (0..mine.len()).filter(over).collect()
    };
    let (left_old, left_new) = (left(&old_keys, &new_keys), left(&new_keys, &old_keys));

    let old_words: Vec<(usize, Vec<&str>, BTreeSet<&str>)> = (left_old.iter())
        .map(|&j| {
            (
                j,
                words(&old_keys[j]),
                words(&old_keys[j]).into_iter().collect(),
            )
        })
        .collect();
    let mut pairs = Vec::new();
    for &i in &left_new {
        let mine = words(&new_keys[i]);
        let have: BTreeSet<&str> = mine.iter().copied().collect();
        for (j, theirs, they_have) in &old_words {
            let fewer = have.len().min(they_have.len()).max(1);
            if (have.intersection(they_have).count() as f64) < SHARED * fewer as f64 {
                continue;
            }
            let similarity = alike(theirs, &mine);
            if similarity >= ALIKE {
                pairs.push((similarity, i, *j));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let (mut paired_new, mut paired_old) = (BTreeSet::new(), BTreeSet::new());
    let (mut touched_up, mut reworded) = (0, Vec::new());
    for (similarity, i, j) in pairs {
        if paired_new.contains(&i) || paired_old.contains(&j) {
            continue;
        }
        paired_new.insert(i);
        paired_old.insert(j);
        if similarity >= TOUCHED_UP {
            touched_up += 1;
            continue;
        }
        reworded.push(Reworded {
            at: round4(i as f64 / new.len() as f64),
            similarity: round4(similarity),
            older: old[j].to_string(),
            newer: new[i].to_string(),
        });
    }
    reworded.sort_by(|a, b| (a.similarity.total_cmp(&b.similarity)).then(a.at.total_cmp(&b.at)));

    let unpaired = |left: &[usize], paired: &BTreeSet<usize>| -> Vec<usize> {
        (left.iter().copied())
            .filter(|i| !paired.contains(i))
            .collect()
    };
    let (only_new, only_old) = (
        unpaired(&left_new, &paired_new),
        unpaired(&left_old, &paired_old),
    );
    Changes {
        sentences_older: old.len(),
        sentences_newer: new.len(),
        unchanged: new.len() - left_new.len(),
        touched_up,
        sentences_added: only_new.len(),
        sentences_removed: only_old.len(),
        reworded,
        added: passages(&new, only_new.into_iter()),
        removed: passages(&old, only_old.into_iter()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RISKS: &str = "Our business depends on the renewal of subscriptions by our customers. \
        We face intense competition in the U.S. and abroad from larger companies. \
        Sales outside the U.S. were 41.5% of revenue in fiscal 2024, up from 39%. \
        A failure of our data centers could interrupt the services we offer. \
        Changes in tax law could raise the taxes we pay in many countries.";

    #[test]
    fn a_text_is_cut_into_its_sentences_and_the_points_of_its_lists() {
        let text = "The risks we face include the following: \u{2022} the loss of a large \
            customer in the U.S. market; \u{2022} a rise of 3.5 percent or more in what we pay \
            for parts. See Note 4. \u{201c}Adjusted\u{201d} figures are explained in Item 7 of \
            this report. (Dollars are in millions throughout this section.)";
        assert_eq!(
            sentences(text),
            [
                "The risks we face include the following:",
                "the loss of a large customer in the U.S. market;",
                "a rise of 3.5 percent or more in what we pay for parts.",
                "\u{201c}Adjusted\u{201d} figures are explained in Item 7 of this report.",
                "(Dollars are in millions throughout this section.)",
            ]
            .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
            "the short \"See Note 4.\" is no sentence to compare"
        );
    }

    #[test]
    fn a_sentence_is_compared_by_its_words_with_numbers_set_aside() {
        assert_eq!(
            key("Sales outside the U.S. were 41.5% of revenue in fiscal 2024, up from $1,203."),
            "sales outside the u s were # of revenue in fiscal # up from #"
        );
        assert_eq!(
            key("Form 10-K and the 3Q results"),
            "form # k and the # q results"
        );
        assert_eq!(key("— 12 —"), "#");
    }

    #[test]
    fn a_year_that_only_changes_its_figures_and_its_spacing_changes_nothing() {
        let newer = RISKS
            .replace("41.5%", "44%")
            .replace("fiscal 2024", "fiscal  2025")
            .replace("from 39%", "from 41.5%")
            .replace("Our business", "OUR BUSINESS");
        let found = changes(RISKS, &newer);
        assert_eq!((found.sentences_older, found.sentences_newer), (5, 5));
        assert_eq!((found.unchanged, found.touched_up), (5, 0));
        assert!(found.added.is_empty() && found.removed.is_empty() && found.reworded.is_empty());
    }

    #[test]
    fn what_is_new_and_what_is_gone_come_as_passages_with_their_place() {
        let newer = RISKS.replace(
            "A failure of our data centers could interrupt the services we offer. ",
            "We have begun to use generative artificial intelligence in our products. \
             Regulators in several countries are writing rules for such systems. ",
        );
        let found = changes(RISKS, &newer);
        assert_eq!((found.sentences_older, found.sentences_newer), (5, 6));
        assert_eq!((found.unchanged, found.touched_up), (4, 0));
        assert_eq!((found.sentences_added, found.sentences_removed), (2, 1));
        assert!(found.reworded.is_empty());
        assert_eq!(
            found.added,
            [Passage {
                at: 0.5,
                sentences: 2,
                text: "We have begun to use generative artificial intelligence in our products. \
                       Regulators in several countries are writing rules for such systems."
                    .into(),
            }]
        );
        assert_eq!(
            found.removed,
            [Passage {
                at: 0.6,
                sentences: 1,
                text: "A failure of our data centers could interrupt the services we offer.".into(),
            }]
        );
    }

    #[test]
    fn a_sentence_said_in_other_words_is_paired_with_the_one_it_was() {
        let newer = RISKS
            .replace(
                "We face intense competition in the U.S. and abroad from larger companies.",
                "We face intense and growing competition in the U.S. and abroad from larger \
                 companies and from new entrants that use artificial intelligence.",
            )
            .replace("could raise the taxes we pay", "may raise the taxes we pay");
        let found = changes(RISKS, &newer);
        assert_eq!((found.unchanged, found.touched_up), (3, 1));
        assert_eq!((found.sentences_added, found.sentences_removed), (0, 0));
        let [reworded] = &found.reworded[..] else {
            panic!("one sentence is reworded: {:?}", found.reworded);
        };
        assert!(reworded.older.starts_with("We face intense competition"));
        assert!(
            reworded
                .newer
                .starts_with("We face intense and growing competition")
        );
        // 13 words stand in both in the same order; the two have 13 and 23.
        assert_eq!((reworded.at, reworded.similarity), (0.2, 0.7222));
    }

    #[test]
    fn each_sentence_is_paired_once_and_with_the_one_most_like_it() {
        let older = "We rely on a small number of suppliers for the parts of our devices. \
            Our insurance may not cover the losses that an earthquake would cause.";
        let newer = "We rely on a small number of suppliers in Asia, some of them the only \
            source, for the parts of our devices. We rely on a small number of contract \
            manufacturers for the assembly of our devices. Our insurance may not cover the \
            losses that an earthquake would cause.";
        let found = changes(older, newer);
        let [reworded] = &found.reworded[..] else {
            panic!("one sentence is reworded: {:?}", found.reworded);
        };
        // Both new sentences are like the old one, at 0.78 and 0.83; it goes to the closer.
        assert!(reworded.newer.contains("contract manufacturers"));
        assert_eq!(reworded.similarity, 0.8276);
        assert_eq!((found.sentences_added, found.sentences_removed), (1, 0));
        assert!(found.added[0].text.contains("suppliers in Asia"));
        assert_eq!((found.unchanged, found.touched_up), (1, 0));
    }

    #[test]
    fn nothing_to_compare_is_nothing_changed() {
        let found = changes("", "Too short to count.");
        assert_eq!((found.sentences_older, found.sentences_newer), (0, 0));
        assert!(found.added.is_empty() && found.removed.is_empty());
    }
}
