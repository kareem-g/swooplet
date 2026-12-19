//! Searching the web, only when the person switched it on. The words of the question leave the computer, nothing else:
//! no picture, no list of the screen, no sound. What comes back is only ever used to answer, never to act.
use crate::net::Stopper;
use crate::words::safe;
use serde_json::Value;
use std::collections::HashSet;
use std::io::Read;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

const WIKIPEDIA: &str = "https://en.wikipedia.org/w/api.php";
const BRAVE: &str = "https://api.search.brave.com/res/v1/web/search";
/// how many pages an answer is made from
const PAGES: usize = 3;
/// hits fetched from Wikipedia before sorting out the best few
const CANDIDATES: usize = 8;
/// compact excerpts: the model on this computer is small
const EXCERPT_CHARS: usize = 620;
const ANSWER_CHARS: usize = 700;
/// below this, results are too weak to throw any away
const MIN_KEEP_SCORE: f64 = 2.5;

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
    /// DuckDuckGo instant answers, for the model's web-search tool
    lookup_url: String,
}
/// One GET with retries: local networks sometimes drop the first connection
/// (IPv6 route unavailable, brief DNS failure). The configured query is
/// rebuilt each try because ureq requests are consumed by call().
fn get(agent: &ureq::Agent, url: &str, headers: &[(String, String)], query: &[(String, String)]) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    let mut last = None;
    for attempt in 0..4 {
        let mut r = agent.get(url);
        for (k, v) in headers {
            r = r.header(k.as_str(), v.as_str());
        }
        for (k, v) in query {
            r = r.query(k.as_str(), v.as_str());
        }
        match r.call() {
            Ok(a) => return Ok(a),
            Err(e) => {
                last = Some(e);
                if attempt < 3 { std::thread::sleep(Duration::from_millis(180)); }
            }
        }
    }
    Err(last.unwrap())
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && (w.chars().count() >= 2 || !w.is_ascii()))
        .map(|w| w.to_lowercase())
        .collect()
}
fn terms(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(query) {
        if !out.contains(&w) { out.push(w); }
    }
    out
}
fn content_terms(s: &str) -> HashSet<String> {
    words(s).into_iter().collect()
}
fn has_term(text: &str, term: &str) -> bool {
    words(text).into_iter().any(|w| w == term)
}
fn coverage(terms: &[String], text: &str) -> f64 {
    if terms.is_empty() { return 0.0; }
    let have = content_terms(text);
    terms.iter().filter(|t| have.contains(*t)).count() as f64 / terms.len() as f64
}
fn first_sentence(text: &str) -> String {
    let para = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    for (i, c) in para.char_indices() {
        if matches!(c, '.' | '!' | '?') {
            let after = i + c.len_utf8();
            let next = para[after..].chars().next();
            if next.is_none() || next.is_some_and(char::is_whitespace) {
                return para[..after].trim().to_string();
            }
        }
    }
    para.trim().to_string()
}
fn split_sentences(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines().map(str::trim).filter(|p| !p.is_empty()) {
        let mut start = 0;
        for (i, c) in para.char_indices() {
            if matches!(c, '.' | '!' | '?') {
                let after = i + c.len_utf8();
                let next = para[after..].chars().next();
                if next.is_none() || next.is_some_and(char::is_whitespace) {
                    let piece = para[start..after].trim();
                    if !piece.is_empty() { out.push(piece.to_string()); }
                    start = after;
                }
            }
        }
        let rest = para[start..].trim();
        if !rest.is_empty() { out.push(rest.to_string()); }
    }
    out
}
fn cut(text: &str, max: usize) -> String {
    let t = text.trim();
    if max == 0 { return String::new(); }
    if t.chars().count() <= max { return t.to_string(); }
    let mut out: String = t.chars().take(max).collect();
    if let Some(i) = out.rfind(|c: char| c.is_whitespace()) {
        if i >= max / 2 { out.truncate(i); }
    }
    out.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-' | '—')).trim_end().to_string()
}

/// The opening sentence plus the sentences that answer the parts of the query
/// the opening does not. The search snippet is used only when it adds a
/// missing query word, not as a random citation line.
fn excerpt(terms: &[String], extract: &str, snippet: &str, max: usize) -> String {
    let extract = extract.trim();
    let snippet = snippet.trim();
    let mut out = String::new();
    if !extract.is_empty() {
        let mut sents = split_sentences(extract);
        if !sents.is_empty() {
            let lead = sents.remove(0);
            let mut covered: HashSet<String> = terms.iter().filter(|t| has_term(&lead, t)).cloned().collect();
            let mut picked: Vec<(usize, String)> = Vec::new();
            let mut length = lead.chars().count();
            if !terms.iter().all(|t| covered.contains(t)) && !sents.is_empty() {
                let mut missing: Vec<String> = terms.iter().filter(|t| !covered.contains(*t)).cloned().collect();
                let mut scored: Vec<(usize, f64)> = Vec::new();
                for (i, s) in sents.iter().enumerate() {
                    let mut score = 0.0;
                    let mut hit = 0usize;
                    for t in &missing {
                        if has_term(s, t) {
                            hit += 1;
                            let freq = sents.iter().filter(|x| has_term(x, t)).count() as f64;
                            score += 1.0 / (1.0 + freq);
                        }
                    }
                    if hit > 0 { score += hit as f64 * 0.2; scored.push((i, score)); }
                }
                scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                for (i, _) in scored {
                    let s = &sents[i];
                    let add = s.chars().count() + 1;
                    if length + add > max { continue; }
                    picked.push((i, s.clone()));
                    length += add;
                    for t in &missing {
                        if has_term(s, t) { covered.insert(t.clone()); }
                    }
                    missing.retain(|t| !covered.contains(t));
                    if missing.is_empty() { break; }
                }
                picked.sort_by_key(|(i, _)| *i);
            }
            let mut parts = vec![lead];
            parts.extend(picked.into_iter().map(|(_, s)| s));
            out = parts.join(" ");
            if out.chars().count() > max { out = cut(&out, max); }
        }
    }
    if out.is_empty() {
        if !snippet.is_empty() {
            let snips = split_sentences(snippet);
            out = match snips.first() {
                Some(first) => cut(first, max),
                None => cut(snippet, max),
            };
        }
        return out;
    }
    if !snippet.is_empty() {
        let missing: Vec<&String> = terms.iter().filter(|t| !has_term(&out, t)).collect();
        if !missing.is_empty() {
            let snips = split_sentences(snippet);
            let mut best: Option<(usize, usize, usize, &String)> = None;
            for (i, s) in snips.iter().enumerate() {
                if s.chars().count() < 8 || out.contains(s.as_str()) { continue; }
                let miss = missing.iter().filter(|t| has_term(s, t)).count();
                if miss == 0 { continue; }
                let total = terms.iter().filter(|t| has_term(s, t)).count();
                let better = match &best {
                    None => true,
                    Some((bm, bt, bi, _)) => miss > *bm || (miss == *bm && (total > *bt || (total == *bt && i < *bi))),
                };
                if better { best = Some((miss, total, i, s)); }
            }
            if let Some((_, _, _, s)) = best {
                let room = max.saturating_sub(out.chars().count() + 1);
                if room >= 20 {
                    out.push('\n');
                    out.push_str(&cut(s, room));
                }
            }
        }
    }
    out
}

fn score_page(terms: &[String], title: &str, extract: &str, snippet: &str) -> f64 {
    if terms.is_empty() { return 0.0; }
    let title_terms: Vec<String> = words(title);
    let matched_title_terms = terms.iter().filter(|t| title_terms.contains(t)).count();
    let title_cov = matched_title_terms as f64 / terms.len() as f64;
    let (title_precision, extra_title) = if matched_title_terms > 0 && !title_terms.is_empty() {
        let matched = title_terms.iter().filter(|t| terms.contains(t)).count();
        let extra = title_terms.iter().filter(|t| !terms.contains(t)).count();
        (matched as f64 / title_terms.len() as f64, extra as f64)
    } else {
        (0.0, 0.0)
    };
    let lead = first_sentence(extract);
    let lead_cov = coverage(terms, &lead);
    let full_cov = coverage(terms, &format!("{title}\n{extract}\n{snippet}"));
    let snippet_cov = coverage(terms, snippet);
    let mut score = 2.0 * title_cov + 3.0 * title_precision + 4.0 * lead_cov + 2.0 * full_cov + snippet_cov - extra_title;
    if lead_cov >= 1.0 { score += 2.0; }
    score
}

impl Web {
    /// With a key for Brave Search the whole web, without one Wikipedia.
    pub fn new(key: &str) -> Self {
        Self::at(if key.trim().is_empty() { WIKIPEDIA } else { BRAVE }, key)
    }
    fn at(url: &str, key: &str) -> Self {
        let agent = ureq::Agent::config_builder().ip_family(ureq::config::IpFamily::Ipv4Only).timeout_connect(Some(Duration::from_secs(5))).timeout_global(Some(Duration::from_secs(12))).http_status_as_error(false).build().into();
        Web { agent, url: url.into(), key: key.trim().into(), lookup_url: "https://api.duckduckgo.com/".into() }
    }
    pub fn name(&self) -> &'static str {
        if self.key.is_empty() { "Wikipedia" } else { "the web" }
    }
    fn instant(&self, q: &str, stop: &Stopper) -> Result<Value, String> {
        let job = stop.job();
        let (agent, url) = (self.agent.clone(), self.lookup_url.clone());
        let query: Vec<(String, String)> = [("q", q), ("format", "json"), ("no_html", "1"), ("skip_disambig", "1")].into_iter().map(|(k, v)| (k.into(), v.into())).collect();
        let headers: Vec<(String, String)> = vec![("User-Agent".into(), "desktop-assistant/0.1".into()), ("Accept".into(), "application/json".into())];
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let fetch = || -> Result<Value, String> {
                let a = get(&agent, &url, &headers, &query).map_err(|_| "I can't reach the web search".to_string())?;
                if a.status().as_u16() != 200 { return Err(format!("Web search did not work (error {})", a.status().as_u16())); }
                let mut all = String::new();
                a.into_body().into_reader().take(2_000_000).read_to_string(&mut all).map_err(|_| "The web search answer broke off".to_string())?;
                serde_json::from_str(&all).map_err(|_| "I don't understand the web search answer".to_string())
            };
            let _ = tx.send(fetch());
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(40)) {
                _ if !stop.alive(job) => return Err("Stopped".into()),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Err("Web search did not work".into()),
                Ok(r) => return r,
            }
        }
    }
    /// A compact result for the model's web-search tool. DuckDuckGo's instant
    /// answers include the official website of a game or product; fall back to
    /// the configured search when there is no usable instant answer.
    pub fn lookup(&self, query: &str, stop: &Stopper) -> Result<String, String> {
        let q = query.trim();
        if q.is_empty() { return Err("No search words".into()); }
        let brief = match self.instant(q, stop) {
            Ok(v) => instant_brief(&v, q),
            Err(e) if e == "Stopped" => return Err(e),
            Err(_) => String::new(),
        };
        if !brief.is_empty() { return Ok(brief); }
        let pages = self.search(q, stop)?;
        if pages.is_empty() { return Err(format!("I found nothing about “{q}”")); }
        let mut out = String::new();
        for p in pages.iter() {
            let body = cut(&p.text, 750);
            out += &format!("{}\n{}\n{}\n\n", safe(&p.title), safe(&p.url), safe(&body));
        }
        Ok(out.trim().to_string())
    }
    /// The official website for a name, from DuckDuckGo's instant answers.
    /// Used only to resolve what the model chose to open; never to decide.
    pub fn official(&self, name: &str, stop: &Stopper) -> Result<Option<String>, String> {
        let q = name.trim();
        if q.is_empty() { return Ok(None); }
        match self.instant(q, stop) {
            Ok(v) => Ok(official_url(&v)),
            Err(e) if e == "Stopped" => Err(e),
            Err(_) => Ok(None),
        }
    }
    /// The best pages for these words. An empty list: nothing was found.
    pub fn search(&self, words: &str, stop: &Stopper) -> Result<Vec<Page>, String> {
        let (job, name, wiki) = (stop.job(), self.name(), self.key.is_empty());
        let (agent, url, key) = (self.agent.clone(), self.url.clone(), self.key.clone());
        let mut headers: Vec<(String, String)> = vec![("User-Agent".into(), "desktop-assistant/0.1".into()), ("Accept".into(), "application/json".into())];
        let mut query: Vec<(String, String)> = Vec::new();
        if wiki {
            for (k, v) in [("action", "query"), ("format", "json"), ("formatversion", "2"), ("list", "search"), ("srprop", "snippet"), ("generator", "search"), ("prop", "extracts|info"), ("inprop", "url"), ("exintro", "1"), ("explaintext", "1")] {
                query.push((k.into(), v.into()));
            }
            let searched = words.trim();
            let few = CANDIDATES.to_string();
            for (k, v) in [("srsearch", searched), ("gsrsearch", searched), ("srlimit", few.as_str()), ("gsrlimit", few.as_str()), ("exlimit", few.as_str())] {
                query.push((k.into(), v.into()));
            }
        } else {
            headers.push(("X-Subscription-Token".into(), key));
            let few = PAGES.to_string();
            for (k, v) in [("q", words.trim()), ("count", few.as_str())] {
                query.push((k.into(), v.into()));
            }
        }
        let rank_query = words.to_string();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let fetch = || {
                let a = get(&agent, &url, &headers, &query).map_err(|_| format!("I can't reach {name}. Is this computer online?"))?;
                match a.status().as_u16() {
                    200 => {}
                    401 | 403 | 422 if !wiki => return Err("Brave Search does not accept the key. Check it in the settings".to_string()),
                    429 => return Err(format!("{} gets too many searches right now. Try again in a minute", if wiki { name } else { "Brave Search" })),
                    n => return Err(format!("Searching {name} did not work (error {n})")),
                }
                let mut all = String::new();
                a.into_body().into_reader().take(2_000_000).read_to_string(&mut all).map_err(|_| format!("The answer of {name} broke off"))?;
                let v: Value = serde_json::from_str(&all).map_err(|_| format!("I don't understand the answer of {name}"))?;
                Ok(if wiki { wikipedia(&v, &rank_query) } else { brave(&v) })
            };
            let _ = tx.send(fetch());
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

fn safe_web_url(raw: &str) -> Option<String> {
    let s = raw.trim().trim_matches(|c| c == '"' || c == '\'' || c == '`');
    if !(s.starts_with("https://") || s.starts_with("http://")) || s.chars().any(char::is_whitespace) || s.contains('@') { return None; }
    let host = s.split_once("://")?.1.split('/').next().unwrap_or("");
    if host.len() < 3 || !host.contains('.') || host.starts_with('.') || host.ends_with('.') { return None; }
    Some(s.to_string())
}
fn official_url(v: &Value) -> Option<String> {
    v["OfficialWebsite"].as_str().and_then(safe_web_url)
}
fn gather_topics(v: &Value, out: &mut Vec<(String, String)>) {
    let Some(arr) = v.as_array() else { return; };
    for r in arr {
        if let (Some(t), Some(u)) = (r["Text"].as_str(), r["FirstURL"].as_str()) {
            let t = plain_str(t);
            let u = u.trim();
            if !t.is_empty() && safe_web_url(u).is_some() && !out.iter().any(|(x, _)| x == &t) {
                out.push((t, u.to_string()));
            }
        }
        if r["Topics"].is_array() { gather_topics(&r["Topics"], out); }
    }
}
fn instant_brief(v: &Value, query: &str) -> String {
    let terms = terms(query);
    let heading = v["Heading"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let official = v["OfficialWebsite"].as_str().and_then(safe_web_url);
    let source = v["AbstractURL"].as_str().map(str::trim).filter(|s| safe_web_url(s).is_some());
    let answer = v["Answer"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let definition = v["Definition"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let abstract_text = v["AbstractText"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let mut body = String::new();
    let mut substantive = false;
    if let Some(o) = &official { body += &format!("Official website: {}\n", o); substantive = true; }
    if official.is_none() {
        if let Some(u) = source { body += &format!("Source: {}\n", u); }
    }
    if let Some(a) = answer { body += &format!("{}\n", cut(a, 400)); substantive = true; }
    if let Some(d) = definition { body += &format!("{}\n", cut(d, 400)); substantive = true; }
    if let Some(t) = abstract_text {
        let picked = excerpt(&terms, t, "", ANSWER_CHARS);
        if !picked.is_empty() { body += &format!("{}\n", picked); substantive = true; }
    }
    if !substantive {
        let mut topics = Vec::new();
        gather_topics(&v["RelatedTopics"], &mut topics);
        gather_topics(&v["Results"], &mut topics);
        let mut scored: Vec<(f64, usize, (String, String))> = topics.into_iter().enumerate().map(|(i, t)| {
            let score = if terms.is_empty() { 1.0 } else { coverage(&terms, &t.0) + 0.2 * coverage(&terms, &t.1) };
            (score, i, t)
        }).filter(|(score, _, _)| terms.is_empty() || *score > 0.0).collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        for (_, _, (t, u)) in scored.into_iter().take(3) {
            body += &format!("- {} ({})\n", cut(&t, 140), u);
            substantive = true;
        }
    }
    if !substantive { return String::new(); }
    let mut out = String::new();
    if let Some(h) = heading { out += &format!("{}\n", h); }
    out += &body;
    out.trim().to_string()
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().trim().into()
}
fn plain_str(raw: &str) -> String {
    let (mut out, mut tag) = (String::new(), false);
    for c in raw.chars() {
        match c {
            '<' => tag = true,
            '>' if tag => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    [("&quot;", "\""), ("&#039;", "'"), ("&#x27;", "'"), ("&lt;", "<"), ("&gt;", ">"), ("&nbsp;", " "), ("&amp;", "&")].iter().fold(out, |o, (a, b)| o.replace(a, b)).trim().into()
}
/// Takes the tags out of a piece of a web page.
fn plain(v: &Value) -> String {
    plain_str(v.as_str().unwrap_or_default())
}
fn page_values(v: &Value) -> Vec<&Value> {
    match &v["query"]["pages"] {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ => Vec::new(),
    }
}
fn wikipedia(v: &Value, query: &str) -> Vec<Page> {
    let terms = terms(query);
    let hits = v["query"]["search"].as_array();
    let mut found: Vec<(f64, i64, Page)> = page_values(v).into_iter().map(|p| {
        let title = text(&p["title"]);
        let url = {
            let u = text(&p["fullurl"]);
            if u.is_empty() { text(&p["canonicalurl"]) } else { u }
        };
        let extract = text(&p["extract"]);
        let snippet = hits.and_then(|hs| hs.iter().find(|h| text(&h["title"]) == title)).map(|h| plain(&h["snippet"])).unwrap_or_default();
        let body = excerpt(&terms, &extract, &snippet, EXCERPT_CHARS);
        let score = score_page(&terms, &title, &extract, &snippet);
        let index = p["index"].as_i64().unwrap_or(99);
        (score, index, Page { title, url, text: body })
    }).filter(|(_, _, p)| good(p)).collect();
    found.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    if let Some(best) = found.first().map(|x| x.0) {
        if best >= MIN_KEEP_SCORE {
            found.retain(|(score, _, _)| *score >= best * 0.5);
        }
    }
    found.into_iter().take(PAGES).map(|(_, _, p)| p).collect()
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

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    pub const ANSWER: &str = r#"{"query":{"search":[{"title":"Eiffel Tower","snippet":"The <span class=\"searchmatch\">tower</span> is 330 metres &amp; <b>tall</b>"}],"pages":[{"index":2,"title":"Gustave Eiffel","fullurl":"https://en.wikipedia.org/wiki/Gustave_Eiffel","extract":"An engineer."},{"index":1,"title":"Eiffel Tower","fullurl":"https://en.wikipedia.org/wiki/Eiffel_Tower","extract":"A tower in Paris."}]}}"#;
    /// Answers once. Gives what was asked.
    pub fn pretend(status: &str, answer: &str, key: &str) -> (Web, std::sync::mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let web = Web::at(&format!("http://{}/find", l.local_addr().unwrap()), key);
        let (tx, rx) = channel();
        let (status, answer) = (status.to_string(), answer.to_string());
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let asked: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let _ = tx.send(asked.join("\n"));
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
        });
        (web, rx)
    }
    pub fn lookup_pretend() -> (Web, std::sync::mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let mut web = Web::at(&format!("http://{addr}/find"), "");
        web.lookup_url = format!("http://{addr}/lookup");
        let (tx, rx) = channel();
        let body = r#"{"Heading":"Eiffel Tower","AbstractText":"The Eiffel Tower is 330 metres tall.","AbstractURL":"https://en.wikipedia.org/wiki/Eiffel_Tower"}"#.to_string();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let asked: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let _ = tx.send(asked.join("\n"));
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        });
        (web, rx)
    }
    /// A local instant-answer server that gives the same body to each call.
    fn instant_server(body: &'static str, answers: usize) -> (Web, std::sync::mpsc::Receiver<String>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let mut web = Web::at(&format!("http://{addr}/find"), "");
        web.lookup_url = format!("http://{addr}/lookup");
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for _ in 0..answers {
                let (mut s, _) = l.accept().unwrap();
                let asked: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let _ = tx.send(asked.join("\n"));
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        (web, rx)
    }
    const CEO_ANSWER: &str = r#"{
      "query": {
        "search": [
          {"title":"Removal of Sam Altman from OpenAI","snippet":"Reuters. <b>OpenAI</b> board ousted <b>CEO</b>."},
          {"title":"OpenAI","snippet":"<b>OpenAI</b> is an AI company."},
          {"title":"Sam Altman","snippet":"<b>CEO</b> of <b>OpenAI</b> since 2019."},
          {"title":"Mira Murati","snippet":"interim CEO"}
        ],
        "pages": [
          {"index":1,"title":"Removal of Sam Altman from OpenAI","fullurl":"https://en.wikipedia.org/wiki/Removal_of_Sam_Altman_from_OpenAI","extract":"On November 17, 2023, OpenAI's board of directors ousted co-founder and chief executive Sam Altman. The board appointed Mira Murati as interim CEO and later Emmett Shear as CEO."},
          {"index":2,"title":"OpenAI","fullurl":"https://en.wikipedia.org/wiki/OpenAI","extract":"OpenAI Group PBC is an American artificial intelligence company. It develops generative AI models.\nIn November 2023, OpenAI's board removed Sam Altman as CEO, but reinstated him five days later."},
          {"index":3,"title":"Sam Altman","fullurl":"https://en.wikipedia.org/wiki/Sam_Altman","extract":"Samuel Harris Altman is an American entrepreneur who has been the chief executive officer (CEO) of OpenAI since 2019, except for a brief removal in 2023."},
          {"index":4,"title":"Mira Murati","fullurl":"https://en.wikipedia.org/wiki/Mira_Murati","extract":"Mira Murati is an Albanian-American business executive. She briefly served as interim CEO of OpenAI in 2023."}
        ]
      }
    }"#;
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
    fn ranks_current_answer_over_old_events() {
        let (w, asked) = pretend("200 OK", CEO_ANSWER, "");
        let p = w.search("who is the CEO of OpenAI?", &Stopper::default()).unwrap();
        assert_eq!(p[0].title, "Sam Altman");
        assert_eq!(p.len(), 2, "weak event pages are filtered: {:?}", p.iter().map(|x| &x.title).collect::<Vec<_>>());
        assert!(p.iter().any(|x| x.title == "OpenAI"));
        assert!(p.iter().all(|x| x.title != "Removal of Sam Altman from OpenAI" && x.title != "Mira Murati"));
        assert!(p[0].text.contains("CEO") && p[0].text.contains("OpenAI"));
        let a = asked.recv().unwrap();
        // No hardcoded question-word table: the query is sent as the person asked it.
        assert!(a.contains("srsearch=who%20is%20the%20CEO%20of%20OpenAI%3F") || a.contains("srsearch=who+is+the+CEO+of+OpenAI%3F"), "{a}");
    }
    #[test]
    fn picks_relevant_later_sentence() {
        let body = r#"{"query":{"search":[{"title":"Eiffel Tower","snippet":"The tower is in Paris."}],"pages":[{"index":1,"title":"Eiffel Tower","fullurl":"https://en.wikipedia.org/wiki/Eiffel_Tower","extract":"The Eiffel Tower is a wrought-iron lattice tower in Paris, France. It is named after Gustave Eiffel. The tower is 330 metres tall and is the tallest structure in Paris."}]}}"#;
        let (w, _) = pretend("200 OK", body, "");
        let p = w.search("how tall is the Eiffel Tower?", &Stopper::default()).unwrap();
        assert_eq!(p.len(), 1);
        assert!(p[0].text.contains("330 metres tall"), "{}", p[0].text);
        assert!(p[0].text.chars().count() <= EXCERPT_CHARS);
    }
    #[test]
    fn lookup_falls_back_when_instant_fails_and_stays_compact() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let mut web = Web::at(&format!("http://{addr}/find"), "");
        web.lookup_url = format!("http://{addr}/lookup");
        let (tx, rx) = channel();
        let answer = CEO_ANSWER.to_string();
        std::thread::spawn(move || {
            for i in 0..2 {
                let (mut s, _) = l.accept().unwrap();
                let asked: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
                let first = asked.first().cloned().unwrap_or_default();
                let _ = tx.send(first);
                if i == 0 {
                    let _ = write!(s, "HTTP/1.1 500 No\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
                } else {
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
                }
            }
        });
        let out = web.lookup("who is the CEO of OpenAI?", &Stopper::default()).unwrap();
        assert!(out.contains("Sam Altman") && out.contains("CEO"), "{out}");
        assert!(!out.contains("interim"), "{out}");
        assert!(out.len() < 2200, "{}", out.len());
        assert!(rx.recv().unwrap().starts_with("GET /lookup"));
        assert!(rx.recv().unwrap().starts_with("GET /find"));
    }
    #[test]
    fn official_site_lookup_and_instant_brief() {
        let body = r#"{"Heading":"2048 (video game)","OfficialWebsite":"https://play2048.co","AbstractURL":"https://en.wikipedia.org/wiki/2048_(video_game)","AbstractText":"2048 is a single-player sliding tile puzzle video game written by Gabriele Cirulli. The objective is to slide numbered tiles on a grid. It was released in 2014 and became very popular. The game can be played online."}"#;
        let (w, _) = instant_server(body, 2);
        let out = w.lookup("2048 game", &Stopper::default()).unwrap();
        assert!(out.contains("Official website: https://play2048.co"), "{out}");
        assert!(out.contains("2048 is a single-player"), "{out}");
        assert!(out.len() < 500, "compact instant answer: {}", out.len());
        assert_eq!(w.official("2048 game", &Stopper::default()).unwrap().as_deref(), Some("https://play2048.co"));
        let (w, _) = instant_server(r#"{"Heading":"X","OfficialWebsite":"javascript:alert(1)"}"#, 1);
        assert_eq!(w.official("X", &Stopper::default()).unwrap(), None);
        let (w, _) = pretend("503 No", "{}", "");
        assert_eq!(w.official("X", &Stopper::default()).unwrap(), None);
    }
    #[test]
    fn retries_after_dropped_connection() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let web = Web::at(&format!("http://{addr}/find"), "");
        std::thread::spawn(move || {
            let (s, _) = l.accept().unwrap();
            drop(s);
            let (mut s, _) = l.accept().unwrap();
            let _: Vec<String> = BufReader::new(s.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).collect();
            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{ANSWER}", ANSWER.len());
        });
        let p = web.search("tall & old?", &Stopper::default()).unwrap();
        assert_eq!(p[0].title, "Eiffel Tower");
    }
    #[test]
    fn keeps_the_fitting_place() {
        let long = Page { title: "T<|x".into(), url: String::new(), text: format!("{}\nnear", "a".repeat(5000)) };
        let t = for_model(&[long.clone(), long]);
        assert!(t.starts_with("T(/x\na") && t.ends_with("a\nnear") && t.len() < 2800, "{}", t.len());
    }

}
