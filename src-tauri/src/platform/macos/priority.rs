//! Keeping backup and transcription out of the way of whatever the user is doing.
//!
//! Neither has to be fast, so both run below the default priority. The scheduler then prefers
//! the efficiency cores for them, and their disk and GPU work yields to other apps.

use std::process::Command;

use libc::qos_class_t;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    /// For work the recorder must stay connected for: it yields, but still finishes promptly.
    Utility,
    /// For work nobody waits for. On Apple silicon it stays on the efficiency cores.
    Background,
}

impl Priority {
    const fn class(self) -> qos_class_t {
        match self {
            Self::Utility => qos_class_t::QOS_CLASS_UTILITY,
            Self::Background => qos_class_t::QOS_CLASS_BACKGROUND,
        }
    }

    const fn clamp(self) -> &'static str {
        match self {
            Self::Utility => "utility",
            Self::Background => "background",
        }
    }
}

/// Runs `work` on this thread at `priority`, then returns the thread to its earlier class so a
/// pooled thread does not keep it. Threads that `work` starts are not lowered with it.
pub fn run_at<T>(priority: Priority, work: impl FnOnce() -> T) -> T {
    struct Restore(qos_class_t);
    impl Drop for Restore {
        fn drop(&mut self) {
            set_current(self.0);
        }
    }
    let _restore = Restore(current());
    set_current(priority.class());
    work()
}

/// A command whose whole process runs at `priority`, every thread it starts included. A child
/// process does not inherit the class of the thread that starts it.
pub fn command_at(priority: Priority, program: &str) -> Command {
    let mut command = Command::new("/usr/sbin/taskpolicy");
    command.args(["-c", priority.clamp(), program]);
    command
}

fn current() -> qos_class_t {
    let mut class = qos_class_t::QOS_CLASS_UNSPECIFIED;
    let mut relative = 0;
    // SAFETY: Both pointers are valid for this call, and pthread_self is this live thread.
    unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative) };
    class
}

/// Best effort: a refused class leaves the thread as it was, which costs only politeness.
fn set_current(class: qos_class_t) {
    let class = match class {
        // Not settable; it is how a plain thread reads, and default is how it is scheduled.
        qos_class_t::QOS_CLASS_UNSPECIFIED => qos_class_t::QOS_CLASS_DEFAULT,
        class => class,
    };
    // SAFETY: The call only changes the calling thread's scheduling class.
    unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_runs_lowered_and_the_thread_recovers_even_after_a_panic() {
        std::thread::spawn(|| {
            let class = run_at(Priority::Utility, || current() as u32);
            assert_eq!(class, qos_class_t::QOS_CLASS_UTILITY as u32);
            assert_eq!(current() as u32, qos_class_t::QOS_CLASS_DEFAULT as u32);

            let panicked = std::panic::catch_unwind(|| {
                run_at(Priority::Background, || panic!("expected by this test"));
            });
            assert!(panicked.is_err());
            assert_eq!(current() as u32, qos_class_t::QOS_CLASS_DEFAULT as u32);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_lowered_command_still_reports_its_own_exit_status() {
        let status = |program| command_at(Priority::Background, program).status().unwrap();
        assert!(status("/usr/bin/true").success());
        assert!(!status("/usr/bin/false").success());
    }
}
