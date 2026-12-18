//! Searching the web, only when the person switched it on. The words of the question leave the computer, nothing else:
//! no picture, no list of the screen, no sound. What comes back is only ever used to answer, never to act.
use crate::net::Stopper;
use crate::words::safe;
use serde_json::Value;
use std::io::Read;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

const WIKIPEDIA: &str = "https://en.wikipedia.org/w/api.php";
const BRAVE: &str = "https://api.search.brave.com/res/v1/web/search";
/// how many pages an answer is made from
const PAGES: usize = 3;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub title: String,
    pub url: String,
    pub text: String,
}
#[derive(Clone)]
pub struct Web {
    agent: ureq::Agent,
    url: String,
    /// empty: Wikipedia, which needs no key
    key: String,
}
impl Web {
    /// With a key for Brave Search the whole web, without one Wikipedia.
    pub fn new(key: &str) -> Self {
        Self::at(if key.trim().is_empty() { WIKIPEDIA } else { BRAVE }, key)
    }
    fn at(url: &str, key: &str) -> Self {
        let agent = ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(5))).timeout_global(Some(Duration::from_secs(12))).http_status_as_error(false).build().into();
        Web { agent, url: url.into(), key: key.trim().into() }
    }
    pub fn name(&self) -> &'static str {
        if self.key.is_empty() { "Wikipedia" } else { "the web" }
    }
    /// A compact result for the model's web-search tool. DuckDuckGo's instant
    /// answers include the official website of a game or product; fall back to
    /// the configured search when there is no instant answer.
    pub fn lookup(&self, query: &str, stop: &Stopper) -> Result<String, String> {
        let job = stop.job();
        let q = query.trim();
        if q.is_empty() { return Err("No search words".into()); }
        let url = "https://api.duckduckgo.com/";
        let r = self.agent.get(url).header("User-Agent", "desktop-assistant/0.1").header("Accept", "application/json")
            .query("q", q).query("format", "json").query("no_html", "1").query("skip_disambig", "1");
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let get = || -> Result<String, String> {
                let a = r.call().map_err(|_| "I can't reach the web search".to_string())?;
                if a.status().as_u16() != 200 { return Err(format!("Web search did not work (error {})", a.status().as_u16())); }
                let mut all = String::new();
                a.into_body().into_reader().take(2_000_000).read_to_string(&mut all).map_err(|_| "The web search answer broke off".to_string())?;
                let v: Value = serde_json::from_str(&all).map_err(|_| "I don't understand the web search answer".to_string())?;
                let mut out = String::new();
                if let Some(h) = v["Heading"].as_str().filter(|s| !s.trim().is_empty()) { out += &format!("{}\n", h.trim()); }
                let official = v["OfficialWebsite"].as_str().filter(|s| !s.trim().is_empty());
                if let Some(o) = official { out += &format!("Official website: {}\n", o.trim()); }
                if official.is_none() {
                    if let Some(u) = v["AbstractURL"].as_str().filter(|s| !s.trim().is_empty()) { out += &format!("Source: {}\n", u.trim()); }
                }
                if let Some(t) = v["AbstractText"].as_str().filter(|s| !s.trim().is_empty()) { out += &format!("{}\n", t.trim()); }
                if let Some(rs) = v["RelatedTopics"].as_array() {
                    let mut n = 0;
                    for r in rs {
                        if let Some(t) = r["Text"].as_str() {
                            if let Some(u) = r["FirstURL"].as_str() { out += &format!("- {} ({})\n", t.trim(), u.trim()); n += 1; }
                        }
                        if let Some(subs) = r["Topics"].as_array() {
                            for s in subs {
                                if let Some(t) = s["Text"].as_str() { if let Some(u) = s["FirstURL"].as_str() { out += &format!("- {} ({})\n", t.trim(), u.trim()); n += 1; } }
                            }
                        }
                        if n >= 5 { break; }
                    }
                }
                Ok(out.trim().to_string())
            };
            let _ = tx.send(get());
        });
        let brief = loop {
            match rx.recv_timeout(Duration::from_millis(40)) {
                _ if !stop.alive(job) => return Err("Stopped".into()),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err("Web search did not work".into()),
                Ok(r) => break r?,
            }
        };
        if !brief.is_empty() { return Ok(brief); }
        let pages = self.search(q, stop)?;
        if pages.is_empty() { return Err(format!("I found nothing about “{q}”")); }
        let mut out = String::new();
        for (i, p) in pages.iter().enumerate() {
            let most = if i == 0 { 1500 } else { 300 };
            let body: String = p.text.chars().take(most).collect();
            out += &format!("{}\n{}\n{}\n\n", safe(&p.title), safe(&p.url), safe(body.trim()));
        }
        Ok(out.trim().to_string())
    }
    /// The best pages for these words. An empty list: nothing was found.
    pub fn search(&self, words: &str, stop: &Stopper) -> Result<Vec<Page>, String> {
        let (job, name, wiki) = (stop.job(), self.name(), self.key.is_empty());
        let few = PAGES.to_string();
        let r = self.agent.get(&self.url).header("User-Agent", "desktop-assistant/0.1").header("Accept", "application/json");
        let r = if wiki {
            let fixed = [("action", "query"), ("format", "json"), ("formatversion", "2"), ("list", "search"), ("srprop", "snippet"), ("generator", "search"), ("prop", "extracts|info"), ("inprop", "url"), ("exintro", "1"), ("explaintext", "1")];
            let r = fixed.iter().fold(r, |r, (k, v)| r.query(k, v)).query("srsearch", words).query("gsrsearch", words);
            ["srlimit", "gsrlimit", "exlimit"].iter().fold(r, |r, k| r.query(k, &few))
        } else {
            r.header("X-Subscription-Token", &self.key).query("q", words).query("count", &few)
        };
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let get = || {
                let a = r.call().map_err(|_| format!("I can't reach {name}. Is this computer online?"))?;
                match a.status().as_u16() {
                    200 => {}
                    401 | 403 | 422 if !wiki => return Err("Brave Search does not accept the key. Check it in the settings".to_string()),
                    429 => return Err(format!("{} gets too many searches right now. Try again in a minute", if wiki { name } else { "Brave Search" })),
                    n => return Err(format!("Searching {name} did not work (error {n})")),
                }
                let mut all = String::new();
                a.into_body().into_reader().take(2_000_000).read_to_string(&mut all).map_err(|_| format!("The answer of {name} broke off"))?;
                let v: Value = serde_json::from_str(&all).map_err(|_| format!("I don't understand the answer of {name}"))?;
                Ok(if wiki { wikipedia(&v) } else { brave(&v) })
            };
            let _ = tx.send(get());
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(40)) {
                _ if !stop.alive(job) => return Err("Stopped".into()),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err(format!("Searching {name} did not work")),
                Ok(r) => return r,
            }
        }
    }
}
fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().into()
}
/// Takes the tags out of a piece of a web page.
fn plain(v: &Value) -> String {
    let (mut out, mut tag) = (String::new(), false);
    for c in v.as_str().unwrap_or_default().chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    [("&quot;", "\""), ("&#039;", "'"), ("&#x27;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", " "), ("&amp;", "&")].iter().fold(out, |o, (a, b)| o.replace(a, b)).trim().into()
}
fn wikipedia(v: &Value) -> Vec<Page> {
    let mut pages: Vec<&Value> = v["query"]["pages"].as_array().map(|p| p.iter().collect()).unwrap_or_default();
    pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(99));
    let hits = v["query"]["search"].as_array();
    pages.into_iter().take(PAGES).map(|p| {
        // the place in the page that fits the words is often not in its beginning
        let near = hits.and_then(|h| h.iter().find(|h| h["title"] == p["title"])).map(|h| plain(&h["snippet"])).unwrap_or_default();
        Page { title: text(&p["title"]), url: text(&p["fullurl"]), text: format!("{}\n{near}", text(&p["extract"])).trim().into() }
    }).filter(good).collect()
}
fn brave(v: &Value) -> Vec<Page> {
    v["web"]["results"].as_array().map(|r| r.iter().take(PAGES).map(|p| Page { title: plain(&p["title"]), url: text(&p["url"]), text: plain(&p["description"]) }).filter(good).collect()).unwrap_or_default()
}
fn good(p: &Page) -> bool {
    !p.title.is_empty() && !p.text.is_empty() && p.url.starts_with("https://")
}
/// The pages as the model reads them: most of the best one and the beginning of the others.
pub fn for_model(pages: &[Page]) -> String {
    pages.iter().enumerate().map(|(i, p)| {
        let most = if i == 0 { 2200 } else { 450 };
        let (all, near) = p.text.rsplit_once('\n').unwrap_or((&p.text, ""));
        let cut = if p.text.chars().count() > most { format!("{}\n{near}", all.chars().take(most).collect::<String>()) } else { p.text.clone() };
        format!("{}\n{}", safe(&p.title), safe(cut.trim()))
    }).collect::<Vec<_>>().join("\n\n")
}

/// "search the web for X", "look up X": what to search for.
pub fn asks_to_search(said: &str) -> Option<String> {
    let t = said.trim().trim_end_matches(['.', '!', '?']).trim();
    let lower = t.to_lowercase();
    if lower.len() != t.len() {
        return None; // places in the two texts would not match
    }
    let mut at = 0;
    for p in ["hey ", "okay ", "ok ", "so ", "now ", "please ", "can you ", "could you "] {
        if lower[at..].starts_with(p) {
            at += p.len();
        }
    }
    const WAYS: [&str; 15] = ["search the web for ", "search the internet for ", "search wikipedia for ", "search online for ", "search on the web for ", "search on the internet for ", "search on wikipedia for ", "look on the web for ", "look on wikipedia for ", "look online for ", "check online ", "look up online ", "look up on wikipedia ", "look up ", "find out online "];
    let what = match WAYS.iter().find(|w| lower[at..].starts_with(**w)) {
        Some(w) => &t[at + w.len()..],
        None => {
            // "search for X on the web", "look X up"
            let rest = &lower[at..];
            let verb = ["search for ", "look for ", "look up ", "find "].into_iter().find(|v| rest.starts_with(v))?;
            let end = [" on the web", " on the internet", " on wikipedia", " online"].into_iter().find(|e| rest.ends_with(e))?;
            t.get(at + verb.len()..t.len() - end.len())?
        }
    };
    let low = what.to_lowercase();
    let end = [" on the web", " on the internet", " on wikipedia", " online", " please"].into_iter().find(|e| low.ends_with(e)).map_or(what.len(), |e| what.len() - e.len());
    let what = what.get(..end)?.trim();
    (!what.is_empty() && !["it", "this", "that", "them", "him", "her"].contains(&what.to_lowercase().as_str())).then(|| what.into())
}
/// Is this a question about the world, and not about what is on the screen or about the person?
pub fn about_the_world(said: &str) -> bool {
    let words: Vec<String> = said.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '\'').filter(|w| !w.is_empty()).map(Into::into).collect();
    const ASKS: [&str; 24] = ["who", "who's", "whose", "what", "what's", "when", "when's", "where", "where's", "which", "why", "how", "is", "are", "was", "were", "did", "does", "do", "has", "have", "can", "in", "tell"];
    const HERE: [&str; 44] = [
        "this", "that", "these", "those", "here", "it", "it's", "its", "he", "she", "they", "him", "her", "them", "i", "i'm", "me", "my", "mine", "we", "our", "you", "your", "screen", "window", "page", "tab", "app", "button", "menu", "icon", "file", "folder",
        "document", "text", "message", "email", "open", "picture", "image", "above", "below", "selected", "cell",
    ];
    words.len() > 2 && ASKS.contains(&words[0].as_str()) && !words.iter().any(|w| HERE.contains(&w.as_str()))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    pub const ANSWER: &str = r#"{"query":{"search":[{"title":"Eiffel Tower","snippet":"The <span class=\"searchmatch\">tower</span> is 330 metres &amp; <b>tall</b>"}],"pages":[{"index":2,"title":"Gustave Eiffel","fullurl":"https://en.wikipedia.org/wiki/Gustave_Eiffel","extract":"An engineer."},{"index":1,"title":"Eiffel Tower","fullurl":"https://en.wikipedia.org/wiki/Eiffel_Tower","extract":"A tower in Paris."}]}}"#;
    /// Answers once. Gives what was asked.
    pub fn pretend(status: &'static str, answer: &'static str, key: &str) -> (Web, std::sync::mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let web = Web::at(&format!("http://{}/find", l.local_addr().unwrap()), key);
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let asked: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let _ = tx.send(asked.join("\n"));
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
        });
        (web, rx)
    }
    #[test]
    fn finds_pages() {
        let (w, asked) = pretend("200 OK", ANSWER, "");
        let p = w.search("tall & old?", &Stopper::default()).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].title.as_str(), p[0].text.as_str()), ("Eiffel Tower", "A tower in Paris.\nThe tower is 330 metres & tall"));
        let a = asked.recv().unwrap();
        assert!(a.contains("srsearch=tall%20%26%20old%3F") || a.contains("srsearch=tall+%26+old%3F"), "{a}");
        assert!(!a.to_lowercase().contains("subscription"));
        let (w, asked) = pretend("200 OK", r#"{"web":{"results":[{"title":"A <strong>b</strong>","url":"https://a.example/x","description":"c"},{"title":"no","url":"javascript:alert(1)","description":"d"}]}}"#, "k1");
        assert_eq!(w.search("a", &Stopper::default()).unwrap(), [Page { title: "A b".into(), url: "https://a.example/x".into(), text: "c".into() }]);
        assert!(asked.recv().unwrap().to_lowercase().contains("x-subscription-token: k1"));
        for (status, key, why) in [("429 Too Many Requests", "", "too many"), ("401 Unauthorized", "k", "key"), ("500 No", "", "error 500")] {
            let e = pretend(status, "{}", key).0.search("a", &Stopper::default()).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        assert!(pretend("200 OK", "{}", "").0.search("a", &Stopper::default()).unwrap().is_empty());
    }
    #[test]
    fn keeps_the_fitting_place() {
        let long = Page { title: "T<|x".into(), url: String::new(), text: format!("{}\nnear", "a".repeat(5000)) };
        let t = for_model(&[long.clone(), long]);
        assert!(t.starts_with("T(/x\na") && t.ends_with("a\nnear") && t.len() < 2800, "{}", t.len());
    }
    #[test]
    fn what_to_search() {
        for (said, what) in [
            ("search the web for cheap flights to Rome.", "cheap flights to Rome"), ("Hey, look up the Eiffel Tower", ""), ("look up the Eiffel Tower please", "the Eiffel Tower"), ("can you look up how tall Everest is online?", "how tall Everest is"),
            ("search for jazz on the internet", "jazz"), ("search for jazz", ""), ("look up", ""), ("look it up", ""), ("look up it", ""), ("scroll up", ""), ("find the save button", ""),
        ] {
            assert_eq!(asks_to_search(said).unwrap_or_default(), what, "{said}");
        }
        for q in ["how tall is the Eiffel Tower?", "who wrote Hamlet", "what is the capital of France", "when was Cairo founded"] {
            assert!(about_the_world(q), "{q}");
        }
        for q in ["what is this window about?", "what does it say", "who sent me the email", "how do I save my file", "what's open", "click the button", "how tall is he", "why"] {
            assert!(!about_the_world(q), "{q}");
        }
    }
}
