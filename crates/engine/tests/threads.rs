//! A worker locks down only while it has one thread, so what it does before that
//! must start none. This is the only test of its program, so that no other test
//! changes the count.
#![cfg(target_os = "linux")]

fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[test]
fn asking_the_kernel_leaves_no_thread() {
    let before = threads();
    // A thread that was just joined is listed only for a moment.
    for _ in 0..1000 {
        engine::ask_the_kernel_first();
        assert_eq!(threads(), before);
    }
}
