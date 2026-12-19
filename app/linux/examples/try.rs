//! Tries the Linux part on the app in front: `try list`, `try click Save`, `try set "Search" hello`, `try type hello`, `try key ctrl+a`, `try open Calculator`, `try window left`, `try scroll down`, `try shot picture.jpg`
use swooplet_brain::run::{Act, Spot};
use swooplet_brain::words::{How, Platform, cell_keys, cell_wait, make_list_for};
use swooplet_linux::Linux;

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = a.iter().map(String::as_str).collect();
    let l = Linux::new(std::env::temp_dir(), Box::new(|_| {}));
    let t = std::time::Instant::now();
    let s = l.screen().expect("no accessibility");
    let list = make_list_for(&s, a.get(1).unwrap_or(&""));
    eprintln!("read {} in {:.0} ms", s.app, t.elapsed().as_secs_f64() * 1000.0);
    let row = |n: &str| {
        let want = n.trim().to_lowercase();
        list.rows.iter().find(|r| r.name.trim().to_lowercase() == want)
            .or_else(|| list.rows.iter().find(|r| r.name.to_lowercase().contains(&want)))
            .cloned().unwrap_or_else(|| panic!("no {n} in\n{}", list.text))
    };
    let act = match a[..] {
        ["shot", file] => {
            let p = l.picture(None, &[]).unwrap();
            return std::fs::write(file, p.jpeg().unwrap()).unwrap();
        }
        ["where", n] => return println!("{:?}", l.rect(row(n).id)),
        ["click", n] if row(n).role == "menu" => Act::Menu(row(n).name),
        ["click", n] => Act::Click(How::Click, Spot::Row(row(n))),
        ["mouse", n] => Act::Click(How::Click, Spot::At(l.rect(row(n).id).unwrap().middle().0, l.rect(row(n).id).unwrap().middle().1)),
        ["set", n, v] => Act::Set(row(n), v.into()),
        ["type", t] => Act::Type(t.into(), false),
        ["key", k] => Act::Key(k.into(), 1),
        ["cell", c] => {
            if let Some(r) = l.cell(cell_keys(&s.app, Platform::Linux), c) {
                return println!("{c}: {r:?} after {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
            for a in [Act::Key(cell_keys(&s.app, Platform::Linux).into(), 1), Act::Type(c.into(), false), Act::Key("enter".into(), 1)] {
                l.act(&a).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(cell_wait(&s.app)));
            }
            return;
        }
        ["open", n] => Act::Open(n.into()),
        ["window", w] => Act::Window(w.into()),
        ["scroll", w] => Act::Scroll(w.into(), 5),
        _ => return println!("app {}\n{}", s.app, list.text),
    };
    let t = std::time::Instant::now();
    l.act(&act).unwrap();
    eprintln!("did it in {:.0} ms", t.elapsed().as_secs_f64() * 1000.0);
}
