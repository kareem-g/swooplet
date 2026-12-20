//! On a Wayland session every parked door answers with the same plain sentence:
//! no screenshot portal picker, no raw portal error, no picture, no injected
//! key. This runs for real on a Wayland desktop and says so quietly elsewhere.
use swooplet_brain::run::{Act, Rect};
use swooplet_linux::{Linux, WAYLAND_PARKED, WAYLAND_SOON};

fn says_soon(e: &str) -> bool {
    e == WAYLAND_SOON
}

fn desktop() -> Linux {
    let folder = std::env::temp_dir().join("swooplet-parked-test");
    std::fs::create_dir_all(&folder).expect("a folder to keep its notes in");
    Linux::new(folder, Box::new(|_| {}))
}

#[test]
fn parked_doors_answer_plainly() {
    if !swooplet_linux::wayland() {
        eprintln!("not a Wayland session: nothing is parked here");
        return;
    }
    assert!(WAYLAND_PARKED, "the doors opened; move this test with the gate");
    let l = desktop();
    // seeing the screen
    let e = l.picture(None, &[]).err().expect("the screen is parked");
    assert!(says_soon(&e), "picture said: {e}");
    let e = l.shot(None, 512, 288, &[]).expect_err("the shot is parked");
    assert!(says_soon(&e), "shot said: {e}");
    assert!(swooplet_linux::glimpse(Rect { x: 0.0, y: 0.0, w: 100.0, h: 80.0 }).is_none(), "the glass behind a window must stay plain");
    assert!(swooplet_linux::glimpse_live(Rect { x: 0.0, y: 0.0, w: 100.0, h: 80.0 }, &[]).is_none(), "the live stream must stay off");
    let e = swooplet_linux::glance("").expect_err("the glance for the phone is parked");
    assert!(says_soon(&e), "glance said: {e}");
    // the hands
    l.begin(false, None);
    let e = l.act(&Act::Key("Return".into(), 1)).expect_err("the keys are parked");
    assert!(says_soon(&e), "key said: {e}");
    let e = l.act(&Act::Type("x".into(), false)).expect_err("the typing is parked");
    assert!(says_soon(&e), "type said: {e}");
    l.end();
}
