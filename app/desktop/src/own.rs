//! The person's own words, for the popup. Swooplet works in English: a request in another language is
//! put into English for the job, and that English must not be what the person sees.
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
impl Pair {
    fn has(&self, words: &[String]) -> bool {
        !words.is_empty() && self.english.windows(words.len()).any(|w| w == words)
    }
}
/// A step in the language of a request.
struct Label {
    english: Vec<String>,
    /// the request it belongs to, in the person's own words
    said: String,
    text: String,
}
#[derive(Default)]
pub struct Own {
    pairs: Vec<Pair>,
    labels: Vec<Label>,
    /// the request of now, in the words that the job got first
    request: Vec<String>,
    /// all of the request of now was said in another language: these words
    all: Option<String>,
    /// steps that were said in English while it was being done
    plain: Vec<Vec<String>>,
    /// what the card is about, in the words of the job
    ask: String,
}
impl Own {
    /// A new request, in the words that the job gets. Older ones only count when their whole English comes back.
    pub fn begin(&mut self, request: &str) {
        let words = speech_words(request);
        self.pairs.retain(|p| p.english != words);
        self.pairs.iter_mut().for_each(|p| p.now = false);
        (self.request, self.all) = (words, None);
        self.plain.clear();
        self.ask.clear();
    }
    /// `said` is what the person said, `english` what the job got for it.
    pub fn add(&mut self, english: &str, said: &str) {
        let (english, said) = (speech_words(english), said.trim());
        if english.is_empty() || english == speech_words(said) {
            return; // nothing was put into other words
        }
        if english == self.request {
            self.all = Some(said.into());
        }
        self.pairs.retain(|p| p.english != english);
        self.pairs.push(Pair { english, said: said.into(), now: true });
        if self.pairs.len() > MOST {
            self.pairs.remove(0);
        }
    }
    /// The person went on in English: these steps are shown as they are.
    pub fn add_plain(&mut self, steps: &[String]) {
        self.all = None;
        self.plain.extend(steps.iter().map(|s| speech_words(s)));
    }
    /// The person's own words, when `text` is all of what the job got for them.
    pub fn whole(&self, text: &str) -> Option<String> {
        let words = speech_words(text);
        self.pairs.iter().find(|p| p.english == words).map(|p| p.said.clone())
    }
    /// The sentence that `text` is all or a part of.
    fn sentence(&self, text: &str) -> Option<String> {
        let words = speech_words(text);
        self.whole(text).or_else(|| self.pairs.iter().find(|p| p.now && p.has(&words)).map(|p| p.said.clone()))
    }
    /// A request, or a part of one, as it is shown: in the words the person used.
    pub fn shown(&self, text: &str) -> String {
        let words = speech_words(text);
        if words.is_empty() || self.plain.contains(&words) {
            return text.into();
        }
        if let Some(said) = self.sentence(text) {
            return said;
        }
        // a request that goes on from another one: only this part of it was in another language
        let mut out = text.to_string();
        for p in self.pairs.iter().filter(|p| p.now) {
            out = replaced(&out, &p.english, &p.said);
        }
        // the brain may use other words for it than the job got
        self.all.clone().filter(|_| out == text).unwrap_or(out)
    }
    /// The card is about `ask` now.
    pub fn card(&mut self, ask: &str) -> String {
        self.ask = ask.into();
        self.shown(ask)
    }
    /// The words of the person that `step` comes from. None: it was asked for in English.
    fn from(&self, step: &str) -> Option<String> {
        if self.plain.contains(&speech_words(step)) {
            return None;
        }
        self.sentence(step).or_else(|| self.all.clone()).or_else(|| self.sentence(&self.ask))
    }
    /// Was this step asked for in another language?
    pub fn foreign(&self, step: &str) -> bool {
        self.from(step).is_some()
    }
    /// A step for the card. None: its words in the person's language are not known yet.
    pub fn step(&self, step: &str) -> Option<String> {
        let Some(said) = self.from(step) else { return Some(step.into()) };
        let words = speech_words(step);
        let label = self.labels.iter().find(|l| l.said == said && l.english == words).map(|l| l.text.clone());
        label.or_else(|| self.whole(step))
    }
    /// The steps for the card, empty where there are no words for them yet.
    pub fn steps(&self, steps: &[String]) -> Vec<String> {
        steps.iter().map(|s| self.step(s).unwrap_or_default()).collect()
    }
    /// The step for the pill, which always has words to show.
    pub fn now(&self, step: &str) -> String {
        self.step(step).or_else(|| self.from(step)).unwrap_or_else(|| step.into())
    }
    /// What there are no words for yet: a sentence and its steps. Always None for a request in English.
    pub fn missing(&self, steps: &[String]) -> Option<(String, Vec<String>)> {
        let said = steps.iter().find(|s| self.step(s).is_none()).and_then(|s| self.from(s))?;
        let mut open: Vec<String> = vec![];
        for s in steps.iter().filter(|s| self.step(s).is_none() && self.from(s).as_ref() == Some(&said)) {
            if !open.contains(s) {
                open.push(s.clone());
            }
        }
        Some((said, open))
    }
    /// `texts`: the steps in the language of `said`; an empty one stays unknown.
    pub fn learn(&mut self, said: &str, steps: &[String], texts: Vec<String>) {
        for (s, text) in steps.iter().zip(texts).filter(|(_, t)| !t.is_empty()) {
            self.labels.push(Label { english: speech_words(s), said: said.into(), text });
        }
        let over = self.labels.len().saturating_sub(MOST * 8);
        self.labels.drain(..over);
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
    fn list(s: &[&str]) -> Vec<String> {
        s.iter().map(|s| s.to_string()).collect()
    }
    #[test]
    fn a_foreign_request_is_shown_as_it_was_said() {
        let mut o = Own::default();
        o.begin("Open YouTube.");
        o.add("Open YouTube.", "打开YouTube");
        assert_eq!(o.shown("Open YouTube."), "打开YouTube");
        assert_eq!(o.shown("open YouTube"), "打开YouTube");
        assert_eq!(o.shown("Go to the YouTube website"), "打开YouTube", "the brain's own words for it");
        assert_eq!(o.shown(""), "");
    }
    #[test]
    fn its_steps_and_what_it_goes_on_from() {
        let mut o = Own::default();
        o.begin("Open notes");
        o.add("Open YouTube and play some music.", "打开YouTube，放点音乐");
        o.add("Open YouTube, then play some music", "打开YouTube，放点音乐");
        assert_eq!(o.shown("play some music"), "打开YouTube，放点音乐");
        assert_eq!(o.whole("play some music"), None, "one step of two is not all that was said");
        assert_eq!(o.card("Open notes, then Open YouTube, then play some music"), "Open notes, then 打开YouTube，放点音乐");
        // only the steps of the sentence in another language are without words
        let steps = list(&["Open notes", "Open YouTube", "play some music"]);
        assert_eq!(o.steps(&steps), ["Open notes", "", ""]);
        assert_eq!(o.missing(&steps), Some(("打开YouTube，放点音乐".into(), list(&["Open YouTube", "play some music"]))));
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
    #[test]
    fn steps_get_their_words_later_and_never_show_the_english() {
        let said = "打开YouTube，放点音乐";
        let mut o = Own::default();
        o.begin("Open YouTube and play some music");
        o.add("Open YouTube and play some music", said);
        assert_eq!(o.card("Open YouTube and play some music"), said);
        // the planner's own words count too
        let steps = list(&["Open YouTube", "Press play"]);
        assert_eq!(o.steps(&steps), ["", ""]);
        assert_eq!(o.now("Press play"), said);
        assert_eq!(o.missing(&steps), Some((said.into(), steps.clone())));
        o.learn(said, &steps, list(&["打开YouTube", ""]));
        assert_eq!(o.steps(&steps), ["打开YouTube", ""], "one that came back in English stays empty");
        o.learn(said, &steps[1..], list(&["点击播放"]));
        assert_eq!(o.steps(&steps), ["打开YouTube", "点击播放"]);
        assert_eq!(o.now("Press play"), "点击播放");
        assert_eq!(o.missing(&steps), None);
        // more is said in English
        o.add_plain(&list(&["open notes"]));
        assert_eq!(o.step("open notes"), Some("open notes".into()));
        assert_eq!(o.steps(&steps), ["打开YouTube", "点击播放"]);
        // gone on with later
        o.begin("continue");
        o.card("Open YouTube and play some music");
        assert_eq!(o.steps(&steps), ["打开YouTube", "点击播放"]);
        assert_eq!(o.step("Close it"), None);
    }
    #[test]
    fn every_script_is_shown_as_it_was_said() {
        let english = "Open the mail, then read the last message";
        let steps = list(&["Open the mail", "read the last message"]);
        for said in [
            "apri la posta e leggi l'ultimo messaggio",
            "открой почту и прочитай последнее письмо",
            "افتح البريد واقرأ آخر رسالة",
            "मेल खोलो और आखिरी संदेश पढ़ो",
            "メールを開いて最後のメッセージを読んで",
            "메일을 열고 마지막 메시지를 읽어 줘",
            "เปิดอีเมลแล้วอ่านข้อความล่าสุด",
            "मेल खोलो और last message पढ़ो",
        ] {
            let mut o = Own::default();
            o.begin(english);
            o.add(english, said);
            assert_eq!(o.card(english), said);
            assert_eq!(o.steps(&steps), ["", ""], "{said}");
            assert_eq!(o.missing(&steps), Some((said.into(), steps.clone())));
        }
    }
    #[test]
    fn an_english_request_never_asks_for_step_words() {
        let mut o = Own::default();
        o.add("Open YouTube", "打开YouTube");
        for ask in ["open notes and save it", "open the café page"] {
            o.begin(ask);
            o.add(ask, ask); // written down, but it was English
            assert_eq!(o.card(ask), ask);
            let steps = list(&["open notes", "save it"]);
            assert_eq!(o.steps(&steps), steps);
            assert_eq!(o.missing(&steps), None);
        }
    }
}
