//! The person's own words, for the popup. Swooplet works in English: a sentence in another language is
//! put into English for the job, and that English must not be what the person sees as their request.
use crate::{speech_words, word_spans};

/// How many requests are remembered: one that was stopped or blocked can be gone on with later.
const MOST: usize = 24;
struct Pair {
    /// the English that the job gets, as words
    english: Vec<String>,
    said: String,
    /// belongs to the request that is being done now
    now: bool,
}
#[derive(Default)]
pub struct Own(Vec<Pair>);
impl Own {
    /// A new request, in the words that the job gets. Older ones only count when their whole English comes back.
    pub fn begin(&mut self, request: &str) {
        let words = speech_words(request);
        self.0.retain(|p| p.english != words);
        self.0.iter_mut().for_each(|p| p.now = false);
    }
    /// `said` is what the person said, `english` what the job got for it.
    pub fn add(&mut self, english: &str, said: &str) {
        let english = speech_words(english);
        if english.is_empty() || said.trim().is_empty() {
            return;
        }
        self.0.retain(|p| p.english != english);
        self.0.push(Pair { english, said: said.trim().into(), now: true });
        if self.0.len() > MOST {
            self.0.remove(0);
        }
    }
    /// The person's own words, when `text` is all of what the job got for them.
    pub fn whole(&self, text: &str) -> Option<String> {
        let words = speech_words(text);
        self.0.iter().find(|p| p.english == words).map(|p| p.said.clone())
    }
    /// A request, or a part of one, as it is shown: in the words the person used.
    pub fn shown(&self, text: &str) -> String {
        let words = speech_words(text);
        if words.is_empty() {
            return text.into();
        }
        if let Some(said) = self.whole(text) {
            return said;
        }
        let within = |p: &&Pair| p.now && p.english.windows(words.len()).any(|w| w == words);
        if let Some(p) = self.0.iter().find(within) {
            return p.said.clone();
        }
        // a request that goes on from another one: only this part of it was in another language
        let mut out = text.to_string();
        for p in self.0.iter().filter(|p| p.now) {
            out = replaced(&out, &p.english, &p.said);
        }
        out
    }
}
/// `text` with `said` wherever it has the words of `english`.
fn replaced(text: &str, english: &[String], said: &str) -> String {
    let spans = word_spans(text);
    let words: Vec<String> = spans.iter().map(|(a, b)| text[*a..*b].to_lowercase()).collect();
    let (mut out, mut from, mut i) = (String::new(), 0, 0);
    while i + english.len() <= words.len() {
        if words[i..i + english.len()] == *english {
            out += &text[from..spans[i].0];
            out += said;
            from = spans[i + english.len() - 1].1;
            i += english.len();
        } else {
            i += 1;
        }
    }
    out + &text[from..]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_foreign_request_is_shown_as_it_was_said() {
        let mut o = Own::default();
        o.begin("Open YouTube.");
        o.add("Open YouTube.", "打开YouTube");
        assert_eq!(o.shown("Open YouTube."), "打开YouTube");
        assert_eq!(o.shown("open YouTube"), "打开YouTube");
        assert_eq!(o.shown("Looking"), "Looking");
        assert_eq!(o.shown(""), "");
    }
    #[test]
    fn its_steps_and_what_it_goes_on_from() {
        let mut o = Own::default();
        o.add("Open YouTube and play some music.", "打开YouTube，放点音乐");
        o.add("Open YouTube, then play some music", "打开YouTube，放点音乐");
        assert_eq!(o.shown("play some music"), "打开YouTube，放点音乐");
        assert_eq!(o.whole("play some music"), None, "one step of two is not all that was said");
        assert_eq!(o.shown("Open notes, then Open YouTube, then play some music"), "Open notes, then 打开YouTube，放点音乐");
    }
    #[test]
    fn a_later_request_in_english_stays_english() {
        let mut o = Own::default();
        o.add("Open YouTube", "打开YouTube");
        o.begin("open YouTube and play jazz");
        assert_eq!(o.shown("open YouTube and play jazz"), "open YouTube and play jazz");
        assert_eq!(o.shown("open"), "open");
        // the one from before is gone on with
        assert_eq!(o.shown("Open YouTube"), "打开YouTube");
        // the person said it in English this time
        o.begin("Open YouTube");
        assert_eq!(o.shown("Open YouTube"), "Open YouTube");
    }
}
