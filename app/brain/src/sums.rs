//! Exact symbolic sums. Only numeric literals and arithmetic symbols are
//! parsed here; natural-language wording belongs to the model.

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
        Num::new(
            self.0.checked_mul(o.1)?.checked_add(o.0.checked_mul(self.1)?)?,
            self.1.checked_mul(o.1)?,
        )
    }
    fn mul(self, o: Num) -> Option<Num> {
        Num::new(self.0.checked_mul(o.0)?, self.1.checked_mul(o.1)?)
    }
    fn power(self, o: Num) -> Option<Num> {
        if o.1 != 1 || o.0.abs() > 200 {
            return None;
        }
        let r = (0..o.0.abs()).try_fold(Num(1, 1), |a, _| a.mul(self))?;
        if o.0 < 0 {
            Num::new(r.1, r.0)
        } else {
            Some(r)
        }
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
        Some(format!(
            "{}{}{s}",
            if rest != 0 { "~" } else { "" },
            if self.0 < 0 { "\u{2212}" } else { "" }
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Bit {
    Num(Num),
    Op(char),
}

/// Numbers and symbols; None as soon as anything else appears.
fn bits(t: &str) -> Option<Vec<Bit>> {
    let c: Vec<char> = t.chars().collect();
    let mut s = String::new();
    for (i, &x) in c.iter().enumerate() {
        let digit = |k: usize| c.get(k).is_some_and(char::is_ascii_digit);
        match x {
            ',' if i > 0
                && digit(i - 1)
                && digit(i + 1)
                && digit(i + 2)
                && digit(i + 3)
                && !digit(i + 4) => {}
            'x' | 'X' if i > 0
                && (digit(i - 1) || c[i - 1] == ' ')
                && (digit(i + 1) || c.get(i + 1) == Some(&' ')) =>
            {
                s += " * "
            }
            '*' if c.get(i + 1) == Some(&'*') => s += " ^",
            '*' if i > 0 && c[i - 1] == '*' => s.push(' '),
            '+' | '-' | '*' | '/' | '^' | '(' | ')' | '%' => s.extend([' ', x, ' ']),
            '\u{d7}' | '\u{b7}' => s += " * ",
            '\u{f7}' => s += " / ",
            '\u{2212}' | '\u{2013}' => s += " - ",
            x if x.is_ascii_digit() || x == '.' || x.is_whitespace() => s.push(x),
            _ => return None,
        }
    }
    let w: Vec<&str> = s.split_whitespace().collect();
    let mut all = Vec::new();
    let mut i = 0;
    while i < w.len() {
        let x = w[i];
        let bit = match x {
            "%" => vec![Bit::Op('/'), Bit::Num(Num(100, 1))],
            "+" | "-" | "*" | "/" | "^" | "(" | ")" => vec![Bit::Op(x.chars().next()?)],
            x if x.starts_with(|c: char| c.is_ascii_digit() || c == '.') => {
                let (a, b) = x.split_once('.').unwrap_or((x, ""));
                if a.is_empty() && b.is_empty()
                    || a.len() + b.len() > 18
                    || !a.chars().chain(b.chars()).all(|c| c.is_ascii_digit())
                {
                    return None;
                }
                let n = Num::new(format!("0{a}{b}").parse::<i128>().ok()?, 10i128.pow(b.len() as u32))?;
                vec![Bit::Num(n)]
            }
            _ => return None,
        };
        all.extend(bit);
        i += 1;
    }
    Some(all)
}

/// Plus and minus, then times and divide, then powers.
fn work(b: &[Bit], at: &mut usize, level: u8) -> Option<Num> {
    let op = |at: usize| match b.get(at) {
        Some(Bit::Op(c)) => *c,
        _ => ' ',
    };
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
        a = match o {
            '+' => a.add(n)?,
            '-' => a.add(n.mul(Num(-1, 1))?)?,
            '*' => a.mul(n)?,
            _ => a.mul(Num::new(n.1, n.0)?)?,
        };
    }
}

/// Is this nothing but a symbolic sum, such as "12+30"?
pub fn is_sum(t: &str) -> bool {
    let t = t.trim();
    !t.is_empty()
        && t.chars().all(|c| {
            c.is_ascii_digit() || " .,+-*/()^xX%\u{d7}\u{f7}\u{b7}\u{2212}\u{2013}".contains(c)
        })
        && sum(t).is_some()
}

/// "=509*100", written the way a spreadsheet formula starts. The "=" already
/// says that it is a sum, so "=24/7" counts too.
pub fn formula(text: &str) -> Option<(String, String)> {
    let expr = text.trim().strip_prefix('=')?;
    let spaced: String = expr
        .chars()
        .flat_map(|c| if matches!(c, '-' | '/') { vec![' ', c, ' '] } else { vec![c] })
        .collect();
    sum(&spaced)
}

/// "509 * 100" gives the sum as understood and its result.
/// None when the text is not a plain symbolic expression.
pub fn sum(expr: &str) -> Option<(String, String)> {
    let t = expr.trim().trim_end_matches(['?', '.', '!', '=', ' ']);
    let b = bits(t)?;
    let signs = b
        .iter()
        .filter(|x| matches!(x, Bit::Op(c) if "+-*/^".contains(*c)))
        .count();
    // without a space, "24/7", "555-1234" and "10/12/2026" are not sums
    if signs == 0
        || (!t.contains(' ')
            && t.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '/'))
    {
        return None;
    }
    let mut at = 0;
    let r = work(&b, &mut at, 0).filter(|_| at == b.len())?;
    let mut s = String::new();
    for (i, x) in b.iter().enumerate() {
        let tight = i == 0
            || matches!(b[i - 1], Bit::Op('(' | '^'))
            || matches!(x, Bit::Op(')' | '^'))
            || (matches!(b[i - 1], Bit::Op('-'))
                && (i == 1 || matches!(b[i - 2], Bit::Op(c) if c != ')')));
        if !tight {
            s.push(' ');
        }
        match x {
            Bit::Num(n) => s += &n.show()?,
            Bit::Op(c) => s.push(match c {
                '*' => '\u{d7}',
                '/' => '\u{f7}',
                '-' => '\u{2212}',
                c => *c,
            }),
        }
    }
    Some((s, r.show()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn formulas_are_worked_out() {
        assert_eq!(formula("=509*100").unwrap().1, "50,900");
        assert_eq!(formula("= 24/6").unwrap().1, "4");
        assert_eq!(formula("=12-5").unwrap().1, "7");
        assert!(formula("509*100").is_none());
        assert!(formula("=SUM(A1:A4)").is_none());
        assert!(formula("=A1+2").is_none());
    }
    #[test]
    fn plain_symbolic_sums() {
        assert!(is_sum("12+30") && is_sum("4 \u{d7} (2 + 1)"));
        assert!(!is_sum("12+30=") && !is_sum("42") && !is_sum("2 + x"));
    }
    #[test]
    fn sums() {
        for (expr, want) in [
            ("509 * 100", "50,900"),
            ("509x100", "50,900"),
            ("1,250 + 750", "2,000"),
            ("2 + 3 * 4", "14"),
            ("(2 + 3) * 4", "20"),
            ("10 / 4", "2.5"),
            ("10 / 3", "~3.33333333"),
            ("3 - 5", "\u{2212}2"),
            ("0.1 + 0.2", "0.3"),
            ("2^10", "1,024"),
            ("-3 * -2", "6"),
            ("-2^2", "\u{2212}4"),
            ("2^8", "256"),
            ("50%", "0.5"),
        ] {
            assert_eq!(sum(expr).map(|s| s.1).as_deref(), Some(want), "{expr}");
        }
        assert_eq!(sum("509 * 100").unwrap().0, "509 \u{d7} 100");
    }
    #[test]
    fn not_sums() {
        for expr in [
            "509", "555-1234", "24/7", "10/12/2026", "10 / 0", "", "   ", "2 + ",
            "9999999999999999999999 * 2", "hello", "5 + x",
        ] {
            assert_eq!(sum(expr), None, "{expr}");
        }
    }
}
