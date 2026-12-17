//! Sums are worked out here, exactly. A small language model only guesses them.

/// A fraction, so that nothing is rounded on the way.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Num(i128, i128);
impl Num {
    fn new(a: i128, b: i128) -> Option<Num> {
        let (mut x, mut y) = (a.checked_abs()?, b.checked_abs()?);
        if y == 0 {
            return None;
        }
        while y != 0 {
            (x, y) = (y, x % y);
        }
        let x = if b < 0 { -x.max(1) } else { x.max(1) };
        Some(Num(a / x, b / x))
    }
    fn add(self, o: Num) -> Option<Num> {
        Num::new(self.0.checked_mul(o.1)?.checked_add(o.0.checked_mul(self.1)?)?, self.1.checked_mul(o.1)?)
    }
    fn mul(self, o: Num) -> Option<Num> {
        Num::new(self.0.checked_mul(o.0)?, self.1.checked_mul(o.1)?)
    }
    fn power(self, o: Num) -> Option<Num> {
        if o.1 != 1 || o.0.abs() > 200 {
            return None;
        }
        let r = (0..o.0.abs()).try_fold(Num(1, 1), |a, _| a.mul(self))?;
        if o.0 < 0 { Num::new(r.1, r.0) } else { Some(r) }
    }
    /// With commas, and with at most eight places after the point.
    fn show(self) -> Option<String> {
        const P: i128 = 100_000_000;
        let n = self.0.checked_abs()?.checked_mul(P)?;
        let (round, rest) = (n.checked_add(self.1 / 2)? / self.1, n % self.1);
        let whole = (round / P).to_string();
        let mut s = String::new();
        for (i, c) in whole.chars().enumerate() {
            if i > 0 && (whole.len() - i) % 3 == 0 {
                s.push(',');
            }
            s.push(c);
        }
        let part = format!("{:08}", round % P);
        let part = part.trim_end_matches('0');
        if !part.is_empty() {
            s += &format!(".{part}");
        }
        Some(format!("{}{}{s}", if rest != 0 { "about " } else { "" }, if self.0 < 0 { "\u{2212}" } else { "" }))
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Bit {
    Num(Num),
    Op(char),
}

const ASKS: [&str; 14] = ["what is", "what's", "whats", "how much is", "how much are", "what are", "what does", "calculate", "compute", "work out", "tell me", "solve", "can you", "please"];
const SMALL: [&str; 20] = ["zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten", "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen", "nineteen"];
const TENS: [&str; 8] = ["twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety"];

/// "five hundred and nine" at the start of these words: the number and how many words it took.
fn spoken(w: &[&str]) -> Option<(i128, usize)> {
    let (mut all, mut now, mut used, mut i) = (0i128, 0i128, 0, 0);
    while i < w.len() {
        let next = w.get(i + 1).copied().unwrap_or("");
        let small = |x: &str| SMALL.iter().position(|s| *s == x).map(|n| n as i128);
        let ten = |x: &str| TENS.iter().position(|s| *s == x).map(|n| (n as i128 + 2) * 10);
        match w[i] {
            "a" if used == 0 && matches!(next, "hundred" | "thousand" | "million") => now = 1,
            "and" if used > 0 && now % 100 == 0 && (small(next).is_some() || ten(next).is_some()) => {}
            "hundred" if used > 0 && now > 0 => now *= 100,
            x @ ("thousand" | "million" | "billion") if used > 0 => {
                all += now.max(1) * match x { "thousand" => 1_000, "million" => 1_000_000, _ => 1_000_000_000 };
                now = 0;
            }
            x => match small(x).or(ten(x)) {
                Some(n) if used == 0 || (n < 10 && now % 10 == 0) || now % 100 == 0 => now += n,
                _ => break,
            },
        }
        i += 1;
        used = i;
    }
    (used > 0).then_some((all + now, used))
}
/// Numbers and signs; None as soon as there is anything else.
fn bits(t: &str) -> Option<Vec<Bit>> {
    // "1,000" is one number; signs stand alone
    let c: Vec<char> = t.chars().collect();
    let mut s = String::new();
    for (i, &x) in c.iter().enumerate() {
        let digit = |k: usize| c.get(k).is_some_and(char::is_ascii_digit);
        match x {
            ',' if i > 0 && digit(i - 1) && digit(i + 1) && digit(i + 2) && digit(i + 3) && !digit(i + 4) => {}
            'x' if i > 0 && (digit(i - 1) || c[i - 1] == ' ') && (digit(i + 1) || c.get(i + 1) == Some(&' ')) => s += " * ",
            '*' if c.get(i + 1) == Some(&'*') => s += " ^",
            '*' if i > 0 && c[i - 1] == '*' => s.push(' '),
            '+' | '-' | '*' | '/' | '^' | '(' | ')' | '%' => s.extend([' ', x, ' ']),
            '\u{d7}' | '\u{b7}' => s += " * ",
            '\u{f7}' => s += " / ",
            '\u{2212}' | '\u{2013}' => s += " - ",
            x => s.push(x),
        }
    }
    let w: Vec<&str> = s.split_whitespace().collect();
    let (mut all, mut i) = (vec![], 0);
    while i < w.len() {
        let next = w.get(i + 1).copied().unwrap_or("");
        let (take, new): (usize, Vec<Bit>) = match (w[i], next) {
            ("multiplied" | "divided", "by") => (2, vec![Bit::Op(if w[i] == "divided" { '/' } else { '*' })]),
            ("times", _) => (1, vec![Bit::Op('*')]),
            ("plus", _) => (1, vec![Bit::Op('+')]),
            ("minus", _) => (1, vec![Bit::Op('-')]),
            ("over", _) => (1, vec![Bit::Op('/')]),
            ("%" | "percent", "of") => (2, vec![Bit::Op('/'), Bit::Num(Num(100, 1)), Bit::Op('*')]),
            ("%" | "percent", _) => (1, vec![Bit::Op('/'), Bit::Num(Num(100, 1))]),
            ("squared", _) => (1, vec![Bit::Op('^'), Bit::Num(Num(2, 1))]),
            ("to", "the") if w.get(i + 2..i + 4) == Some(&["power", "of"]) => (4, vec![Bit::Op('^')]),
            (x, _) if x.len() == 1 && "+-*/^()".contains(x) => (1, vec![Bit::Op(x.chars().next()?)]),
            (x, _) if x.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
                let (a, b) = x.split_once('.').unwrap_or((x, ""));
                if a.len() + b.len() > 18 || !a.chars().chain(b.chars()).all(|c| c.is_ascii_digit()) {
                    return None;
                }
                let more = match next { "hundred" => 100, "thousand" => 1_000, "million" => 1_000_000, "billion" => 1_000_000_000, _ => 1 };
                let n = Num::new(format!("0{a}{b}").parse::<i128>().ok()? * more, 10i128.pow(b.len() as u32))?;
                (if more > 1 { 2 } else { 1 }, vec![Bit::Num(n)])
            }
            _ => {
                let (n, used) = spoken(&w[i..])?;
                (used, vec![Bit::Num(Num(n, 1))])
            }
        };
        all.extend(new);
        i += take;
    }
    Some(all)
}
/// Plus and minus, then times and divide, then powers.
fn work(b: &[Bit], at: &mut usize, level: u8) -> Option<Num> {
    let op = |at: usize| match b.get(at) { Some(Bit::Op(c)) => *c, _ => ' ' };
    if level == 3 {
        let r = match b.get(*at)? {
            Bit::Num(n) => *n,
            Bit::Op('(') => {
                *at += 1;
                let r = work(b, at, 0)?;
                if op(*at) != ')' {
                    return None;
                }
                r
            }
            _ => return None,
        };
        *at += 1;
        return Some(r);
    }
    if level == 2 {
        if op(*at) == '-' {
            *at += 1;
            return work(b, at, 2)?.mul(Num(-1, 1));
        }
        let a = work(b, at, 3)?;
        if op(*at) != '^' {
            return Some(a);
        }
        *at += 1;
        return a.power(work(b, at, 2)?);
    }
    let mut a = work(b, at, level + 1)?;
    loop {
        let o = op(*at);
        if !(if level == 0 { ['+', '-'] } else { ['*', '/'] }).contains(&o) {
            return Some(a);
        }
        *at += 1;
        let n = work(b, at, level + 1)?;
        a = match o { '+' => a.add(n)?, '-' => a.add(n.mul(Num(-1, 1))?)?, '*' => a.mul(n)?, _ => a.mul(Num::new(n.1, n.0)?)? };
    }
}
/// Is this nothing but a sum, such as "12+30"?
pub fn is_sum(t: &str) -> bool {
    t.chars().all(|c| c.is_ascii_digit() || " .,+-*/()^\u{d7}\u{f7}\u{2212}".contains(c)) && sum(&format!("what is {t}")).is_some()
}
/// Do these words ask for the result of a sum?
pub fn wants_result(said: &str) -> bool {
    let s = said.to_lowercase();
    ["work out", "calculate", "compute", "solve", "figure out", "how much", "what is", "what's", "result", "add up"].iter().any(|w| s.contains(w))
}
/// A breath inside a sum is heard as a sign: "five hundred, nine times one hundred" and "five hundred? nine times one hundred" are 509 x 100.
fn joined(t: &str) -> String {
    const BIG: [&str; 4] = ["hundred", "thousand", "million", "billion"];
    const SIGNS: [&str; 8] = ["times", "plus", "minus", "divided", "multiplied", "over", "by", "and"];
    let w: Vec<&str> = t.split(' ').collect();
    let number = |x: &str| SMALL.contains(&x) || TENS.contains(&x) || x.starts_with(|c: char| c.is_ascii_digit());
    let mut out: Vec<String> = vec![];
    for (i, x) in w.iter().enumerate() {
        let bare = x.trim_end_matches([',', '.', '?', ';']);
        let next = w.get(i + 1).map_or("", |n| n.trim_end_matches([',', '.', '?', ';']));
        let breath = bare.len() < x.len() && !next.is_empty() && (SIGNS.contains(&next) || SIGNS.contains(&bare) || (number(next) && (BIG.contains(&bare) || bare.ends_with("00"))));
        // "500, 9": one number, in two pieces
        match (breath, bare.parse::<u64>(), next.parse::<u64>()) {
            (true, Ok(a), Ok(b)) if b > 0 && a % 10u64.pow(b.to_string().len() as u32) == 0 => out.push(format!("\u{1}{a}")),
            (true, ..) => out.push(bare.into()),
            _ => out.push((*x).into()),
        }
    }
    for i in 0..out.len() {
        if let Some(a) = out[i].strip_prefix('\u{1}').and_then(|a| a.parse::<u64>().ok()) {
            let end = w[i + 1].trim_start_matches(|c: char| c.is_ascii_digit()).to_string();
            let b: u64 = w[i + 1][..w[i + 1].len() - end.len()].parse().unwrap_or(0);
            out[i + 1] = format!("{}{end}", a + b);
            out[i].clear();
        }
    }
    out.retain(|x| !x.is_empty());
    out.join(" ")
}
/// "what is 509 times 100?" gives the sum as it was understood and its result. None: it is not a plain sum.
pub fn sum(words: &str) -> Option<(String, String)> {
    let low = words.to_lowercase();
    let low = joined(&low);
    let mut t = low.trim().trim_end_matches(['?', '.', '!', '=', ' ']);
    let mut asked = false;
    while let Some(rest) = ASKS.iter().find_map(|a| t.strip_prefix(a)).filter(|r| !r.starts_with(char::is_alphabetic)) {
        (t, asked) = (rest.trim_start_matches([' ', ',', ':']), true);
    }
    for end in [" equal", " please", " equals", " make"] {
        t = t.strip_suffix(end).unwrap_or(t).trim_end_matches(',');
    }
    let b = bits(t)?;
    let signs = b.iter().filter(|x| matches!(x, Bit::Op(c) if "+-*/^".contains(*c))).count();
    // without a question, "24/7", "555-1234" and "10/12/2026" are no sums
    if signs == 0 || (!asked && !t.contains(' ') && t.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '/')) {
        return None;
    }
    let mut at = 0;
    let r = work(&b, &mut at, 0).filter(|_| at == b.len())?;
    let mut s = String::new();
    for (i, x) in b.iter().enumerate() {
        let tight = i == 0 || matches!(b[i - 1], Bit::Op('(' | '^')) || matches!(x, Bit::Op(')' | '^')) || (matches!(b[i - 1], Bit::Op('-')) && (i == 1 || matches!(b[i - 2], Bit::Op(c) if c != ')')));
        if !tight {
            s.push(' ');
        }
        match x { Bit::Num(n) => s += &n.show()?, Bit::Op(c) => s.push(match c { '*' => '\u{d7}', '/' => '\u{f7}', '-' => '\u{2212}', c => *c }) }
    }
    Some((s, r.show()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plain_sums() {
        assert!(is_sum("12+30") && is_sum("4 \u{d7} (2 + 1)"));
        assert!(!is_sum("12+30=") && !is_sum("42") && !is_sum("Buy 2 + 1 free"));
    }
    #[test]
    fn sums() {
        for (said, want) in [
            ("509 * 100", "50,900"), ("What is 509 times 100?", "50,900"), ("calculate 509x100", "50,900"), ("five hundred and nine times a hundred", "50,900"), ("what's 4197 multiplied by 771", "3,235,887"),
            ("12.5% of 840", "105"), ("what is 15 percent of eighty", "12"), ("1,250 + 750", "2,000"), ("2 + 3 * 4", "14"), ("(2 + 3) * 4", "20"), ("10 / 4", "2.5"), ("what is 10/3?", "about 3.33333333"), ("3 minus 5", "\u{2212}2"),
            ("0.1 + 0.2", "0.3"), ("2^10", "1,024"), ("12 squared", "144"), ("twenty five plus two thousand three hundred", "2,325"), ("-3 * -2", "6"), ("what does 7 times 8 equal", "56"), ("2 million divided by 4", "500,000"), ("What is five hundred, nine times one hundred?", "50,900"), ("What is five hundred? Nine times one hundred.", "50,900"), ("What is 500, 9 times 100?", "50,900"), ("what is 12, times 15", "180"), ("what is 2,000, plus 5", "2,005"), ("-2^2", "\u{2212}4"), ("2 to the power of 8", "256"),
        ] {
            assert_eq!(sum(said).map(|s| s.1).as_deref(), Some(want), "{said}");
        }
        assert_eq!(sum("what is 509 times 100?").unwrap().0, "509 \u{d7} 100");
    }
    #[test]
    fn not_sums() {
        for said in ["509", "what is this", "call 555-1234", "555-1234", "24/7", "10/12/2026", "press 7", "type 5 + 5", "10 / 0", "press ctrl+5", "open the calculator", "one more time", "two times", "what is 5 times", "", "what is", "scroll down 5", "9999999999999999999999 * 2", "undo that two times"] {
            assert_eq!(sum(said), None, "{said}");
        }
    }
}
