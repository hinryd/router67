use std::sync::atomic::{AtomicBool, Ordering};

static REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn is_requested() -> bool {
    REQUESTED.load(Ordering::Relaxed)
}

extern "C" fn handle(_: libc::c_int) {
    REQUESTED.store(true, Ordering::Relaxed);
}

pub fn install_handlers() {
    let h = handle as *const () as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGINT, h);
        libc::signal(libc::SIGTERM, h);
    }
}
