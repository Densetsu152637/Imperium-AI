//! The fixed prompt set a benchmark sends.

use super::*;

/// One prompt of the fixed set.
pub(super) struct Prompt {
    pub(super) name: &'static str,
    /// How many times [`PASSAGE`] is repeated before the instruction; 0 for none.
    pub(super) passages: usize,
    pub(super) instruction: &'static str,
    pub(super) max_tokens: u32,
}

/// A passage of plain prose, repeated to make the longer prompts. Fixed, so results from
/// different days compare.
pub(super) const PASSAGE: &str = "A harbour town keeps its ledger in three columns: what arrived by sea, \
what left by road, and what was promised but never came. The clerk, a patient woman named Ilsa, \
checks each entry against the tide tables, because a ship that was late for the tide was late \
for everything else. In spring the cargoes are timber and salt; in autumn they are wool, \
barrels of pickled fish, and the occasional crate of glass wrapped in straw. Merchants argue \
over weights, captains argue over berths, and the harbour master argues with the weather, \
which does not answer. Ilsa writes it all down in the same careful hand, and when the ledger \
is full she copies it fair and sends the old one to the cellar, where the damp keeps it honest. \n\n";

/// The fixed prompt set: a short question, a paragraph-sized document, and a long one. The
/// long one is left out for a model whose context is too small for it.
pub(super) const PROMPTS: [Prompt; 3] = [
    Prompt {
        name: "short",
        passages: 0,
        instruction: "Explain in two sentences why the sky is blue.",
        max_tokens: 96,
    },
    Prompt {
        name: "medium",
        passages: 2,
        instruction: "Summarise the text above in three sentences.",
        max_tokens: 128,
    },
    Prompt {
        name: "long",
        passages: 10,
        instruction: "Summarise the text above in three sentences.",
        max_tokens: 128,
    },
];

impl Prompt {
    pub(super) fn text(&self) -> String {
        format!("{}{}", PASSAGE.repeat(self.passages), self.instruction)
    }

    /// The prompt's size in tokens, estimated, for the runtime's reservation.
    pub(super) fn estimate(&self) -> u32 {
        let chars = self.text().len();
        u32::try_from(chars.div_ceil(CHARS_PER_TOKEN)).unwrap_or(u32::MAX)
    }
}
