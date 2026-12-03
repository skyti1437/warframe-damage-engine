use std::io;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

type Job = Box<dyn FnOnce() + Send>;

pub struct TaskPool(mpsc::SyncSender<Job>);

impl TaskPool {
    pub fn new() -> io::Result<Self> {
        let (send, recv) = mpsc::sync_channel::<Job>(32);
        let recv = Arc::new(Mutex::new(recv));
        for index in 0..8 {
            let recv = recv.clone();
            thread::Builder::new().name(format!("http-parser-{index}")).spawn(move || loop {
                let job = recv.lock().unwrap().recv();
                match job { Ok(job) => job(), Err(_) => break }
            })?;
        }
        Ok(Self(send))
    }

    pub fn try_spawn(&self, job: Job) {
        // Dropping a rejected job closes its socket and returns its permit.
        let _ = self.0.try_send(job);
    }
}
