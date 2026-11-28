//! Driving the real window, on a real Windows.
//!
//! Everything else about this front end is checked by a type-checker and a
//! linter on a machine that cannot run it. That leaves exactly the faults
//! that only exist at run time, and they are the ones this window has
//! actually shipped: a `RefCell` borrowed twice in one message, a control id
//! that reaches the wrong arm, a GDI object nobody freed, a layout that
//! divides by a zero-width card.
//!
//! So this creates the window for real, clicks every control in it, drags
//! every slider, resizes it, changes the theme under it, moves it between
//! DPIs, and counts the kernel's handles before and after. None of that
//! needs a human: a GitHub runner has a desktop session, and `cargo test`
//! on the Windows job is where it runs.
//!
//! Two controls are deliberately never clicked: the two that open
//! `ChooseColorW`. It is modal and would wait for a mouse that is never
//! coming, and a test that hangs the job is worse than no test.
//!
//! If there is no desktop to put a window on -- a service, a container --
//! creation fails and the test says so and stops rather than failing. A
//! machine that cannot show a window has not told us anything about one.

use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_INVALIDATE, RDW_UPDATENOW, RedrawWindow};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::System::Threading::{
    GET_GUI_RESOURCES_FLAGS, GR_GDIOBJECTS, GR_USEROBJECTS, GetCurrentProcess, GetGuiResources,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BN_CLICKED, GetClientRect, SWP_NOMOVE, SWP_NOZORDER, SendMessageW, SetWindowPos, WM_COMMAND,
    WM_COPYDATA, WM_DISPLAYCHANGE, WM_HSCROLL, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_THEMECHANGED,
};

use whitescreen_core::Rgba;

use super::*;
use crate::cli::Options;
use crate::single::COPYDATA_TAG;

/// One test at a time.
///
/// Two of the tests below count the handles the *process* holds, which is
/// the only honest way to find a leaked brush -- and is also a number
/// another test creating a window would move. Cargo runs tests on parallel
/// threads by default, so they take this in turn instead.
///
/// It serialises the overlays too, which is worth having for its own sake:
/// eight fullscreen topmost windows at once is not a state anything here is
/// meant to survive.
static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A window, and the right to be the only test driving one.
struct Fixture {
    window: ControlWindow,
    /// Dropped last, releasing the lock after the window has gone.
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl std::ops::Deref for Fixture {
    type Target = ControlWindow;

    fn deref(&self) -> &ControlWindow {
        &self.window
    }
}

/// The window, and the state behind it, built for a test.
///
/// `None` when Windows would not give us a window at all, which is the
/// answer on a machine with no interactive desktop.
fn open() -> Option<Fixture> {
    // A panic in one test must not fail every later one, and a poisoned
    // lock says nothing about this window.
    let guard = ONE_AT_A_TIME.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let session = Session::new(&Options::default()).ok()?;
    match ControlWindow::new(session) {
        Ok(window) => Some(Fixture { window, _guard: guard }),
        Err(e) => {
            // Printed rather than swallowed: a failure here on a machine
            // that *does* have a desktop is a real one, and the only way to
            // tell the two apart is to look.
            eprintln!("no window could be created, so nothing is tested: {e}");
            None
        }
    }
}

/// Everything Windows has queued, and whatever the window does in response.
fn settle(window: &ControlWindow) {
    for _ in 0..8 {
        crate::pump();
        // Synchronously, so a painting fault is a fault in this test rather
        // than in whatever runs next.
        unsafe {
            let _ = RedrawWindow(
                Some(window.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN,
            );
        }
    }
}

fn click(window: &ControlWindow, id: usize) {
    unsafe {
        SendMessageW(
            window.hwnd,
            WM_COMMAND,
            Some(WPARAM((BN_CLICKED as usize) << 16 | id)),
            Some(LPARAM(0)),
        );
    }
    settle(window);
}

/// How many handles the process holds, of the kind that leak.
fn handles(kind: GET_GUI_RESOURCES_FLAGS) -> u32 {
    unsafe { GetGuiResources(GetCurrentProcess(), kind) }
}

/// Every control the window builds, clicked once.
///
/// The point is not what each one does -- the session's own tests cover
/// that -- but that none of them panics, double-borrows, or leaves the
/// window unable to paint. A click is the only path that reaches most of
/// `command`, and `command` is where the state is mutated.
#[test]
fn every_control_can_be_clicked() {
    let Some(window) = open() else { return };
    settle(&window);

    let ids: Vec<usize> = {
        let state = unsafe { &*window.state }.borrow();
        state
            .controls
            .iter()
            .map(|c| c.id)
            // The two that open the modal colour dialog, which would wait
            // for a mouse that is never coming.
            .filter(|id| *id != ID_CHIP_LAST && *id != ID_SECOND_COLOR)
            .collect()
    };
    assert!(ids.len() > 10, "the window should have built its controls: {ids:?}");

    for id in ids {
        click(&window, id);
    }

    // Twice over: the second pass is the one that catches a control that
    // only works from its starting state -- a toggle that cannot be
    // untoggled, a mode that cannot be left.
    let ids: Vec<usize> = {
        let state = unsafe { &*window.state }.borrow();
        state
            .controls
            .iter()
            .map(|c| c.id)
            .filter(|id| *id != ID_CHIP_LAST && *id != ID_SECOND_COLOR)
            .collect()
    };
    for id in ids {
        click(&window, id);
    }
}

/// Showing the overlays and taking them down again, from the window.
///
/// The one path that puts something on a screen, and the one that has to
/// come back from it.
#[test]
fn the_overlays_go_up_and_come_down() {
    let Some(window) = open() else { return };
    settle(&window);

    click(&window, ID_SHOW);
    assert!(
        unsafe { &*window.state }.borrow().session.is_showing(),
        "Show should put the overlays up",
    );

    click(&window, ID_HIDE);
    assert!(
        !unsafe { &*window.state }.borrow().session.is_showing(),
        "Hide should take them down again",
    );
}

/// Every slider, dragged from one end of its range to the other.
///
/// `WM_HSCROLL` is how a drag arrives, and the handler reads the position
/// back off the control -- so this sets the control and then says so, which
/// is what the trackbar itself does.
#[test]
fn every_slider_covers_its_range() {
    let Some(window) = open() else { return };
    settle(&window);

    for meter in Meter::ALL {
        let (min, max) = meter.range();
        let Some(bar) = ({
            let state = unsafe { &*window.state }.borrow();
            state.control(meter.id()).map(|c| c.hwnd)
        }) else {
            panic!("{} has no slider", meter.label());
        };

        for position in [min, (min + max) / 2, max, min] {
            unsafe {
                SendMessageW(bar, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(position as isize)));
                SendMessageW(
                    window.hwnd,
                    WM_HSCROLL,
                    Some(WPARAM(0)),
                    Some(LPARAM(bar.0 as isize)),
                );
            }
            settle(&window);

            let state = unsafe { &*window.state }.borrow();
            assert_eq!(
                meter.position(&state.session),
                position,
                "{} should come back as what it was dragged to",
                meter.label(),
            );
            // And the readout has to be something: an empty one means the
            // number vanished from the window.
            assert!(!meter.readout(&state.session).is_empty());
        }
    }
}

/// The window at the sizes a person can drag it to, including ones the
/// layout has no room for.
///
/// A card narrower than its contents is where a width goes negative, and a
/// negative width handed to GDI is where a layout stops being a layout.
#[test]
fn any_size_lays_out_and_paints() {
    let Some(window) = open() else { return };

    for (width, height) in [(1400, 1000), (900, 820), (400, 300), (1, 1), (2000, 1400)] {
        unsafe {
            let _ = SetWindowPos(window.hwnd, None, 0, 0, width, height, SWP_NOMOVE | SWP_NOZORDER);
        }
        settle(&window);

        let state = unsafe { &*window.state }.borrow();
        for card in &state.chrome.cards {
            assert!(card.right >= card.left, "a card went inside out at {width}x{height}");
            assert!(card.bottom >= card.top, "a card went inside out at {width}x{height}");
        }
    }
}

/// Light to dark, a new accent colour, a new scale factor, a monitor
/// arriving. Everything the system can change under a running window.
#[test]
fn the_window_survives_the_system_changing_under_it() {
    let Some(window) = open() else { return };
    settle(&window);

    for _ in 0..3 {
        unsafe {
            // What Windows sends when the apps go light or dark.
            let name: Vec<u16> = "ImmersiveColorSet".encode_utf16().chain(Some(0)).collect();
            SendMessageW(
                window.hwnd,
                WM_SETTINGCHANGE,
                Some(WPARAM(0)),
                Some(LPARAM(name.as_ptr() as isize)),
            );
            SendMessageW(window.hwnd, WM_THEMECHANGED, None, None);
            SendMessageW(window.hwnd, WM_DISPLAYCHANGE, None, None);
        }
        settle(&window);

        // A move to a screen at another scale factor. The suggested
        // rectangle is the one Windows would offer.
        let suggested = RECT { left: 100, top: 100, right: 1300, bottom: 1100 };
        for dpi in [96u32, 144, 192, 96] {
            unsafe {
                SendMessageW(
                    window.hwnd,
                    WM_DPICHANGED,
                    Some(WPARAM((dpi as usize) << 16 | dpi as usize)),
                    Some(LPARAM(&raw const suggested as isize)),
                );
            }
            settle(&window);
            assert_eq!(
                unsafe { &*window.state }.borrow().dpi,
                dpi,
                "the window should take the dpi it was moved to",
            );
        }
    }
}

/// Nothing accumulates.
///
/// Every face in this window is drawn with brushes and pens it creates and
/// frees, and a repaint happens hundreds of times a minute while a slider
/// is moving -- so one that forgets a brush is a process that runs out of
/// GDI objects in an afternoon. The kernel's own count is the only honest
/// witness.
#[test]
fn repainting_leaks_no_handles() {
    let Some(window) = open() else { return };

    // The first few passes settle the caches the system fills in lazily --
    // theme data, the font the controls were handed -- so they are not
    // counted as a leak.
    for _ in 0..20 {
        settle(&window);
    }
    let gdi = handles(GR_GDIOBJECTS);
    let user = handles(GR_USEROBJECTS);
    assert!(gdi > 0, "the process should hold GDI objects, so the count works");

    for _ in 0..200 {
        settle(&window);
    }

    // Exactly equal is too strong a claim -- the system may cache something
    // of its own on the way past -- but the growth has to be bounded and
    // small. A leaked brush per repaint would be hundreds.
    let grown_gdi = handles(GR_GDIOBJECTS).saturating_sub(gdi);
    let grown_user = handles(GR_USEROBJECTS).saturating_sub(user);
    assert!(grown_gdi < 32, "repainting leaked {grown_gdi} GDI objects");
    assert!(grown_user < 32, "repainting leaked {grown_user} USER objects");
}

/// The same, for the windows themselves: a monitor arriving rebuilds every
/// row, and a row is a window.
#[test]
fn rebuilding_the_monitor_list_leaks_no_windows() {
    let Some(window) = open() else { return };
    settle(&window);

    let before = handles(GR_USEROBJECTS);
    for _ in 0..50 {
        // Each one tears the rows down and builds them again. The monitors
        // have not actually changed, so this is the idle path -- which is
        // the one that runs on every display change a machine sees.
        rebuild_monitors(window.hwnd, unsafe { &*window.state });
        settle(&window);
    }
    let grown = handles(GR_USEROBJECTS).saturating_sub(before);
    assert!(grown < 32, "rebuilding the list leaked {grown} window handles");
}

/// Cycle cannot be armed on a queue too short to be one, and says so.
///
/// The GTK build greys its switch out on the same test. A control that
/// silently did nothing when clicked would be worse than either.
#[test]
fn cycle_is_unavailable_until_the_queue_is_a_sequence() {
    let Some(window) = open() else { return };
    settle(&window);

    let cycle = {
        let state = unsafe { &*window.state }.borrow();
        state.control(ID_CYCLE).map(|c| c.hwnd).expect("the Cycle box exists")
    };
    assert!(
        unsafe { IsWindowEnabled(cycle) }.as_bool(),
        "the default queue is playable, so Cycle is available",
    );

    // Down to the floor, which is the shortest a queue goes.
    for _ in 0..(whitescreen_core::queue::MAX_LEN + 4) {
        let step = {
            let state = unsafe { &*window.state }.borrow();
            state.controls.iter().find(|c| matches!(c.kind, Kind::QueueStep(_))).map(|c| c.hwnd)
        };
        let Some(step) = step else { break };
        unsafe {
            SendMessageW(step, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        settle(&window);
    }
    // The floor is itself playable, so it stays available -- that is the
    // point of where the floor is.
    assert!(unsafe { IsWindowEnabled(cycle) }.as_bool());

    // A queue forced below the floor from outside, which a hand-edited
    // settings file can do.
    {
        let mut state = unsafe { &*window.state }.borrow_mut();
        state.session.set_queue_colors(&[Rgba::new(255, 255, 255)]);
        assert!(!state.session.cycle_playable(), "one colour is not a sequence");
        state.session.set_cycle_armed(true);
        assert!(!state.session.cycle_armed(), "and cannot be armed");
    }
    rebuild_queue_strip(window.hwnd, unsafe { &*window.state });
    settle(&window);
    assert!(
        !unsafe { IsWindowEnabled(cycle) }.as_bool(),
        "and the window greys the box out rather than refusing in silence",
    );
}

/// The queue strip: a step per colour, one added, one taken away.
#[test]
fn the_queue_can_be_edited_from_the_strip() {
    let Some(window) = open() else { return };
    settle(&window);

    let steps = |window: &ControlWindow| -> usize {
        let state = unsafe { &*window.state }.borrow();
        state.controls.iter().filter(|c| matches!(c.kind, Kind::QueueStep(_))).count()
    };
    let colors = |window: &ControlWindow| unsafe { &*window.state }.borrow().session.queue_colors();

    assert_eq!(steps(&window), colors(&window).len(), "a swatch per step");
    let was = colors(&window).len();
    assert!(was >= whitescreen_core::queue::MIN_LEN, "the default queue is playable");

    click(&window, ID_QUEUE_ADD);
    assert_eq!(colors(&window).len(), was + 1, "Add should append a step");
    assert_eq!(steps(&window), was + 1, "and the strip should grow with it");

    // Right-clicking a step takes it out again.
    let first = {
        let state = unsafe { &*window.state }.borrow();
        state.controls.iter().find(|c| matches!(c.kind, Kind::QueueStep(_))).map(|c| c.hwnd)
    };
    if let Some(step) = first {
        unsafe {
            SendMessageW(step, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        settle(&window);
        assert_eq!(colors(&window).len(), was, "a right-click should remove that step");
        assert_eq!(steps(&window), was, "and the strip should shrink with it");
    }

    // Never past the ceiling, however many times Add is pressed.
    for _ in 0..(whitescreen_core::queue::MAX_LEN + 4) {
        click(&window, ID_QUEUE_ADD);
    }
    assert_eq!(
        colors(&window).len(),
        whitescreen_core::queue::MAX_LEN,
        "the queue should stop at its ceiling",
    );

    // And never below the floor, however many are removed.
    for _ in 0..(whitescreen_core::queue::MAX_LEN + 4) {
        let step = {
            let state = unsafe { &*window.state }.borrow();
            state.controls.iter().find(|c| matches!(c.kind, Kind::QueueStep(_))).map(|c| c.hwnd)
        };
        let Some(step) = step else { break };
        unsafe {
            SendMessageW(step, WM_RBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        settle(&window);
    }
    assert_eq!(
        colors(&window).len(),
        whitescreen_core::queue::MIN_LEN,
        "and stop at its floor, because one colour is not a cycle",
    );
}

/// Clicking a monitor's colour chip aims the card at that screen.
///
/// The row has two targets in one control -- the box and the chip -- so
/// this is the test that they do not do each other's job.
#[test]
fn a_monitor_chip_aims_the_card_and_the_box_still_ticks() {
    let Some(window) = open() else { return };
    settle(&window);

    let (row, key, covered_before) = {
        let state = unsafe { &*window.state }.borrow();
        let Some(control) = state.controls.iter().find(|c| c.kind == Kind::Monitor) else {
            // A machine with no monitors has no rows, and nothing to say.
            return;
        };
        (control.hwnd, state.monitor_key(control.id), state.checked(control.id))
    };

    // Inside the chip at the right-hand end.
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(row, &raw mut client);
    }
    let chip_x = client.right - 4;
    let middle = (client.top + client.bottom) / 2;
    press(row, chip_x, middle);
    settle(&window);

    assert_eq!(
        unsafe { &*window.state }.borrow().target,
        key,
        "clicking the chip should aim the card at that screen",
    );
    assert_eq!(
        unsafe { &*window.state }.borrow().session.selection().is_empty(),
        covered_before,
        "and should not have changed what is covered",
    );

    // Again, to go back to all of them.
    press(row, chip_x, middle);
    settle(&window);
    assert_eq!(
        unsafe { &*window.state }.borrow().target,
        None,
        "clicking it twice goes back to every screen",
    );

    // And a press on the label, which is the box's half of the row: it
    // must reach the button rather than being eaten by the aiming.
    press(row, client.left + 4, middle);
    settle(&window);
    assert_eq!(
        unsafe { &*window.state }.borrow().target,
        None,
        "a press away from the chip does not aim",
    );
}

/// Press and release the mouse at a point inside a control.
fn press(control: HWND, x: i32, y: i32) {
    let at = LPARAM((y << 16 | (x & 0xFFFF)) as isize);
    unsafe {
        SendMessageW(control, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
        SendMessageW(control, WM_LBUTTONUP, Some(WPARAM(0)), Some(at));
    }
}

/// A forwarded command line reaches the window and does what it says.
///
/// The path a keybind takes: a second `whitescreen --color red --show`
/// finds this window and hands it the arguments. Driven through the message
/// rather than through `single::forward`, because what has to be proved is
/// that the window's end of it works -- finding the window is Windows' job
/// and needs two processes to test.
#[test]
fn a_forwarded_command_line_is_obeyed() {
    let Some(window) = open() else { return };
    settle(&window);

    // A colour and a pattern, which is what a keybind usually carries.
    forward_to(&window, &["--color", "red", "--pattern", "wedge", "--show"]);
    {
        let state = unsafe { &*window.state }.borrow();
        assert_eq!(state.session.shared_color(), Rgba::new(255, 0, 0));
        assert_eq!(state.session.fill(), whitescreen_core::Fill::Wedge);
        assert!(state.session.is_showing(), "a forwarded line shows the overlays");
    }

    // And the other keybind.
    forward_to(&window, &["--hide"]);
    {
        let state = unsafe { &*window.state }.borrow();
        assert!(!state.session.is_showing(), "--hide takes them down");
        // What was set stays set: --hide means stop, not reset.
        assert_eq!(state.session.shared_color(), Rgba::new(255, 0, 0));
    }

    // Nonsense is dropped rather than acted on, and does not take the
    // window with it.
    forward_to(&window, &["--color", "octarine"]);
    forward_to(&window, &["--what"]);
    forward_to(&window, &[]);
    settle(&window);
    assert_eq!(
        unsafe { &*window.state }.borrow().session.shared_color(),
        Rgba::new(255, 0, 0),
        "a line that will not parse changes nothing",
    );
}

/// A message that is not ours is ignored.
///
/// `WM_COPYDATA` can come from any process on the desktop, so believing one
/// without checking the tag would be reading another application's memory
/// as a command line.
#[test]
fn copydata_from_somebody_else_is_ignored() {
    let Some(window) = open() else { return };
    settle(&window);
    click(&window, ID_CHIP_FIRST + 2); // red
    let before = unsafe { &*window.state }.borrow().session.shared_color();

    let payload: Vec<u16> = "--color\tblue".encode_utf16().collect();
    for tag in [0usize, 1, COPYDATA_TAG ^ 0xFFFF] {
        let data = COPYDATASTRUCT {
            dwData: tag,
            cbData: std::mem::size_of_val(payload.as_slice()) as u32,
            lpData: payload.as_ptr() as *mut _,
        };
        let answered = unsafe {
            SendMessageW(
                window.hwnd,
                WM_COPYDATA,
                Some(WPARAM(0)),
                Some(LPARAM(&raw const data as isize)),
            )
        };
        assert_eq!(answered.0, 0, "an untagged message should not be claimed");
    }
    // And one with no payload at all.
    unsafe {
        SendMessageW(window.hwnd, WM_COPYDATA, Some(WPARAM(0)), Some(LPARAM(0)));
    }
    settle(&window);

    assert_eq!(
        unsafe { &*window.state }.borrow().session.shared_color(),
        before,
        "nothing but our own message may change the colour",
    );
}

/// Hand the window a command line the way a second instance would.
fn forward_to(window: &ControlWindow, args: &[&str]) {
    let joined = args.join("\t");
    let wide: Vec<u16> = joined.encode_utf16().collect();
    let data = COPYDATASTRUCT {
        dwData: COPYDATA_TAG,
        cbData: std::mem::size_of_val(wide.as_slice()) as u32,
        lpData: wide.as_ptr() as *mut _,
    };
    unsafe {
        SendMessageW(
            window.hwnd,
            WM_COPYDATA,
            Some(WPARAM(0)),
            Some(LPARAM(&raw const data as isize)),
        );
    }
    settle(window);
}

/// A colour reaches the screens as the chips set it.
///
/// Not a Win32 test at all: a check that the window and the command line
/// still agree, since both write the same `Session` and the window is the
/// half with no tests of its own.
#[test]
fn a_chip_sets_the_colour_the_overlays_will_use() {
    let Some(window) = open() else { return };
    settle(&window);

    for (at, (_, expected)) in CHIPS.iter().enumerate() {
        click(&window, ID_CHIP_FIRST + at);
        let state = unsafe { &*window.state }.borrow();
        assert_eq!(
            state.session.shared_color(),
            *expected,
            "chip {at} should set the colour it shows",
        );
    }

    // And a key light, which is the other row of chips.
    click(&window, ID_KELVIN_FIRST);
    let state = unsafe { &*window.state }.borrow();
    assert_ne!(state.session.shared_color(), Rgba::WHITE, "a key light is not plain white");
}
