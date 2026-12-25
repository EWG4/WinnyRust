//! Reading pages, doing what was asked for, and loading pictures, away from the window.

use std::sync::mpsc::{self, Receiver, Sender};

use rs_ui::image::{self, Icon};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    UI::WindowsAndMessaging::PostMessageW,
};

use crate::{
    index::{self, Hit},
    model::{Act, After, Answer as Reply, Change, Place},
    pages::{self, Sheet},
};

pub enum Answer {
    Rows(Place, Sheet),
    /// What there is on all pages.
    Index(Vec<Hit>),
    Done(anyhow::Result<After>),
    /// A slider may move on.
    Moved(anyhow::Result<After>),
    Picture(String, Option<Icon>),
}

pub enum Picture {
    Icon(String),
    /// Its longer side, in pixels.
    Preview(String, u32),
}

#[derive(Clone)]
struct Post {
    answers: Sender<Answer>,
    window: isize,
    message: u32,
}

impl Post {
    fn send(&self, answer: Answer) {
        if self.answers.send(answer).is_ok() {
            let window = HWND(self.window as *mut _);
            // SAFETY: posting from another thread is allowed; no pointers are passed.
            let _ = unsafe { PostMessageW(Some(window), self.message, WPARAM(0), LPARAM(0)) };
        }
    }
}

pub struct Worker {
    pages: Sender<Place>,
    pictures: Sender<Picture>,
    post: Post,
}

fn thread(name: &str, body: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(move || {
        // SAFETY: COM for this thread; paired with CoUninitialize below.
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        body();
        if com.is_ok() {
            // SAFETY: pairs with the successful CoInitializeEx above.
            unsafe { CoUninitialize() };
        }
    })?;
    Ok(())
}

impl Worker {
    pub fn start(hwnd: HWND, message: u32) -> std::io::Result<(Self, Receiver<Answer>)> {
        let (answers, results) = mpsc::channel();
        let post = Post { answers, window: hwnd.0 as isize, message };
        let (pages, wanted) = mpsc::channel::<Place>();
        let own = post.clone();
        thread("pages", move || {
            while let Ok(mut place) = wanted.recv() {
                // Only the last one is still of interest.
                while let Ok(newer) = wanted.try_recv() {
                    place = newer;
                }
                let sheet = pages::build(&place);
                own.send(Answer::Rows(place, sheet));
            }
        })?;
        let (pictures, jobs) = mpsc::channel::<Picture>();
        let own = post.clone();
        thread("pictures", move || {
            while let Ok(job) = jobs.recv() {
                let (file, picture) = match job {
                    Picture::Icon(file) => {
                        let picture = image::from_shell_item(&file, 48);
                        (file, picture)
                    }
                    Picture::Preview(file, size) => {
                        let picture = image::thumbnail(&file, size);
                        (file, picture)
                    }
                };
                own.send(Answer::Picture(file, picture.ok().map(Icon::from)));
            }
        })?;
        Ok((Self { pages, pictures, post }, results))
    }

    pub fn load(&self, place: Place) {
        let _ = self.pages.send(place);
    }

    /// Reads every page once, for the search.
    pub fn index(&self) {
        self.spawn(|| {
            let index = index::build();
            if let Err(error) = index::save(&index) {
                tracing::warn!(%error, "could not keep the index");
            }
            Answer::Index(index)
        });
    }

    pub fn picture(&self, picture: Picture) {
        let _ = self.pictures.send(picture);
    }

    /// On a thread of its own: some take a minute, and others have to go on meanwhile.
    pub fn act(&self, act: Act, change: Change) {
        let moving = matches!(change, Change::Level(_) | Change::Color(_) | Change::Clear);
        self.spawn(move || {
            let result = act(change);
            if moving { Answer::Moved(result) } else { Answer::Done(result) }
        });
    }

    pub fn reply(&self, reply: Reply, text: String) {
        self.spawn(move || Answer::Done(reply(&text)));
    }

    fn spawn(&self, body: impl FnOnce() -> Answer + Send + 'static) {
        let post = self.post.clone();
        if let Err(error) = thread("act", move || post.send(body())) {
            tracing::error!(%error, "could not start a thread");
        }
    }
}
