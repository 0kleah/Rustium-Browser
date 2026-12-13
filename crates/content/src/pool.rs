//! A fixed set of worker threads for network and image decoding.
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

type Job = Box<dyn FnOnce() + Send>;

pub struct Pool { tx: Sender<Job> }

impl Pool {
    pub fn new(n: usize) -> Self {
        let (tx, rx) = channel::<Job>();
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..n {
            let rx = rx.clone();
            let work = move || loop {
                let job = rx.lock().unwrap().recv();
                match job { Ok(j) => { let _ = catch_unwind(AssertUnwindSafe(j)); } Err(_) => return }
            };
            std::thread::Builder::new().name("net".into()).stack_size(64 << 20).spawn(work).expect("cannot start a worker thread");
        }
        Pool { tx }
    }
    pub fn run(&self, j: Job) { let _ = self.tx.send(j); }
}
