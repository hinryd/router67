use std::sync::{Arc, Condvar, Mutex};
use std::thread;

#[derive(Clone)]
pub struct Pool {
    inner: Arc<Inner>,
}

struct Inner {
    count: Mutex<usize>,
    cv: Condvar,
    max: usize,
}

impl Pool {
    pub fn new(max: usize) -> Self {
        let max = max.max(1);
        Self {
            inner: Arc::new(Inner {
                count: Mutex::new(0),
                cv: Condvar::new(),
                max,
            }),
        }
    }

    pub fn spawn<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let permit = self.acquire();
        thread::spawn(move || {
            f();
            drop(permit);
        });
    }

    fn acquire(&self) -> Permit {
        let Inner { count, cv, max } = &*self.inner;
        let mut guard = count.lock().expect("pool mutex poisoned");
        while *guard >= *max {
            guard = cv.wait(guard).expect("pool cv poisoned");
        }
        *guard += 1;
        Permit {
            inner: self.inner.clone(),
        }
    }
}

struct Permit {
    inner: Arc<Inner>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut guard = self.inner.count.lock().expect("pool mutex poisoned");
        *guard = guard.saturating_sub(1);
        self.inner.cv.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    #[test]
    fn never_exceeds_max_concurrency() {
        let pool = Pool::new(3);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicUsize::new(0));
        const JOBS: usize = 20;

        for _ in 0..JOBS {
            let active = active.clone();
            let peak = peak.clone();
            let done = done.clone();
            pool.spawn(move || {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(30));
                active.fetch_sub(1, Ordering::SeqCst);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }

        while done.load(Ordering::SeqCst) < JOBS {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            peak.load(Ordering::SeqCst) <= 3,
            "peak concurrency {} exceeded cap 3",
            peak.load(Ordering::SeqCst)
        );
        assert_eq!(done.load(Ordering::SeqCst), JOBS);
    }

    #[test]
    fn zero_max_is_clamped_to_one() {
        let pool = Pool::new(0);
        let done = Arc::new(AtomicUsize::new(0));
        for _ in 0..3 {
            let done = done.clone();
            pool.spawn(move || {
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
        for _ in 0..100 {
            if done.load(Ordering::SeqCst) == 3 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("jobs did not complete with clamped pool");
    }
}
