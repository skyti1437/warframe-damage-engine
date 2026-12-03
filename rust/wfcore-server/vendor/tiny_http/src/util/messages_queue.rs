use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

struct State<T> {
    items: VecDeque<T>,
    unblocks: usize,
    closed: bool,
}

impl<T> State<T> {
    fn waiting(&self) -> bool { self.items.is_empty() && self.unblocks == 0 && !self.closed }

    fn pop(&mut self) -> Option<T> {
        if self.unblocks == 0 { self.items.pop_front() } else { self.unblocks -= 1; None }
    }
}

pub struct MessagesQueue<T> {
    state: Mutex<State<T>>,
    capacity: usize,
    ready: Condvar,
}

impl<T> MessagesQueue<T> {
    pub fn with_capacity(capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State { items: VecDeque::with_capacity(capacity), unblocks: 0, closed: false }),
            capacity, ready: Condvar::new(),
        })
    }

    pub fn try_push(&self, value: T) -> bool {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.items.len() >= self.capacity { return false; }
        state.items.push_back(value);
        self.ready.notify_one();
        true
    }

    pub fn unblock(&self) {
        let mut state = self.state.lock().unwrap();
        state.unblocks = state.unblocks.saturating_add(1);
        self.ready.notify_one();
    }

    pub fn close(&self) {
        self.state.lock().unwrap().closed = true;
        self.ready.notify_all();
    }

    pub fn pop(&self) -> Option<T> {
        self.ready.wait_while(self.state.lock().unwrap(), |s| s.waiting()).unwrap().pop()
    }

    pub fn try_pop(&self) -> Option<T> {
        self.state.lock().unwrap().pop()
    }

    pub fn pop_timeout(&self, timeout: Duration) -> Option<T> {
        self.ready.wait_timeout_while(self.state.lock().unwrap(), timeout, |s| s.waiting()).unwrap().0.pop()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unblock_and_close_work_at_capacity() {
        let queue = MessagesQueue::with_capacity(1);
        assert!(queue.try_push(1));
        assert!(!queue.try_push(2));
        queue.unblock();
        assert_eq!(queue.pop(), None);
        assert_eq!(queue.pop(), Some(1));
        queue.close();
        assert!(!queue.try_push(3));
        assert_eq!(queue.pop(), None);
    }
}
