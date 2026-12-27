use std::time::{Duration, Instant};

use windows::Win32::{
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
    UI::WindowsAndMessaging::WS_POPUP,
};

use super::*;

fn window(size: (i32, i32)) -> (Rc<Tasks>, ViewWindow<Tasks>) {
    // SAFETY: COM for this test thread.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let options = ViewOptions {
        class: "rs-tasks-test",
        title: "",
        rect: RECT { left: 100, top: 100, right: 100 + size.0, bottom: 100 + size.1 },
        scale: 1.0,
        style: WS_POPUP,
        ex_style: Default::default(),
        edge: Edge::Window,
    };
    let tasks = Rc::new(Tasks::new(Saved::default(), History::default()));
    let window = ViewWindow::create(&options, Rc::clone(&tasks)).unwrap();
    tasks.attach(window.hwnd()).unwrap();
    (tasks, window)
}

/// Measures until there are rates and the background thread knows this process.
fn ready(tasks: &Tasks) {
    let me = std::process::id();
    let start = Instant::now();
    loop {
        tasks.measure();
        std::thread::sleep(Duration::from_millis(60));
        tasks.take_answers();
        let known = tasks.known.borrow().keys().any(|(pid, _)| *pid == me);
        let looked = !tasks.services.borrow().is_empty() && !tasks.users.borrow().is_empty();
        if known && looked && tasks.serial.get() > 3 {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "nothing was measured");
    }
}

#[test]
fn every_page_lists_and_draws_something() {
    let (tasks, window) = window((1200, 760));
    ready(&tasks);
    for (page, ..) in Page::ALL {
        tasks.go(page);
        window.snapshot().unwrap();
        if page.is_list() && page != Page::Startup {
            assert!(!tasks.lines.borrow().is_empty(), "{page:?}");
        }
    }
    // Every column there is, in both directions.
    for (page, ..) in Page::ALL.into_iter().filter(|(page, ..)| page.is_list()) {
        tasks.go(page);
        tasks.reset_columns();
        for &field in page.all_columns() {
            tasks.show_column(field, true);
            tasks.sort_by(field);
            tasks.sort_by(field);
        }
        assert_eq!(tasks.table().columns.len(), page.all_columns().len());
        window.snapshot().unwrap();
    }
}

#[test]
fn from_a_process_to_its_details_and_back() {
    let (tasks, _window) = window((1200, 760));
    ready(&tasks);
    tasks.search.set(&std::process::id().to_string());
    tasks.arrange();
    tasks.step(true);
    let what = tasks.chosen_what().unwrap();
    assert!(matches!(what, lists::What::Group(_)));
    tasks.act(Act::ToDetails);
    assert_eq!(tasks.page.get(), Page::Details);
    let process = tasks.process_of(tasks.chosen_what().unwrap()).unwrap();
    assert_eq!(process.pid, std::process::id());
    assert!(tasks.line_text(tasks.chosen_what().unwrap()).contains(&process.pid.to_string()));
}

#[test]
fn columns_keep_their_width_and_place() {
    let (tasks, _window) = window((1200, 760));
    tasks.go(Page::Details);
    tasks.set_width(Field::Pid, 130.0);
    tasks.set_width(Field::Status, 1.0);
    assert_eq!(tasks.width_of(Field::Pid), 130.0);
    assert!(tasks.width_of(Field::Status) > 20.0, "it must stay possible to grip it");
    tasks.show_column(Field::User, false);
    assert!(!tasks.table().columns.iter().any(|(field, _)| *field == Field::User));
    let saved = postcard::to_stdvec(&*tasks.saved.borrow()).unwrap();
    let loaded: Saved = postcard::from_bytes(&saved).unwrap();
    assert_eq!(loaded, *tasks.saved.borrow());
    tasks.reset_columns();
    assert_eq!(tasks.table().columns.len(), Page::Details.first_columns().len());
}

/// `RS_PICTURES=folder cargo test -p rs-tasks -- --ignored pictures`
#[test]
#[ignore = "needs a folder for the pictures"]
fn pictures() {
    let folder = std::path::PathBuf::from(std::env::var("RS_PICTURES").unwrap());
    let (tasks, window) = window((1240, 780));
    ready(&tasks);
    let settle = |rounds: u32| {
        for round in 0..rounds {
            if round % 8 == 0 {
                tasks.measure();
            }
            window.snapshot().unwrap();
            std::thread::sleep(Duration::from_millis(16));
            tasks.take_answers();
        }
    };
    settle(200);
    for (page, title, _) in Page::ALL {
        tasks.go(page);
        settle(60);
        if page.is_list() {
            tasks.step(true);
            if let Some(index) = tasks.chosen_line() {
                tasks.toggle(index);
            }
            settle(50);
        }
        window.save_picture(&folder.join(format!("tasks-{title}.bmp"))).unwrap();
    }
    tasks.go(Page::Performance);
    for (index, device) in tasks.devices().into_iter().enumerate() {
        tasks.device.set(device);
        settle(50);
        window.save_picture(&folder.join(format!("tasks-device-{index}.bmp"))).unwrap();
    }
    tasks.device.set(Device::Cpu);
    tasks.saved.borrow_mut().cores = true;
    settle(50);
    window.save_picture(&folder.join("tasks-cores.bmp")).unwrap();
    tasks.act(Act::Run);
    settle(50);
    window.save_picture(&folder.join("tasks-run.bmp")).unwrap();
}

#[test]
fn charts_keep_their_time() {
    let ago = |time| Instant::now() - Duration::from_millis(time);
    assert_eq!(super::steps_between(ago(1010), 1000), 1);
    assert_eq!(super::steps_between(ago(5020), 1000), 5, "behind a game");
    assert_eq!(super::steps_between(ago(120), 1000), 1, "asked for by hand");
    assert_eq!(super::steps_between(ago(9000), 0), 1, "paused");
    // A window that is not on the screen is still measured for, only less often.
    let (_, window) = window((900, 600));
    assert_eq!(super::pace(window.hwnd(), 1000), 5000);
    assert_eq!(super::pace(window.hwnd(), 0), 0);
}

#[test]
#[ignore = "a measurement"]
fn frame_times() {
    let (tasks, window) = window((1240, 780));
    ready(&tasks);
    for (page, ..) in Page::ALL {
        tasks.go(page);
        for _ in 0..80 {
            window.snapshot().unwrap();
            std::thread::sleep(Duration::from_millis(5));
        }
        let start = Instant::now();
        for _ in 0..100 {
            window.snapshot().unwrap();
        }
        let frame = start.elapsed() / 100;
        let start = Instant::now();
        for _ in 0..20 {
            tasks.arrange();
        }
        println!("{page:?}: {frame:?} per frame, {:?} to arrange", start.elapsed() / 20);
    }
}
