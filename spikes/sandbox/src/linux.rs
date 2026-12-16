use std::collections::BTreeMap;

use landlock::{
    ABI, Access, AccessFs, AccessNet, CompatLevel, Compatible, Ruleset, RulesetAttr, RulesetStatus,
    Scope,
};
use libc::c_long;
use seccompiler::{
    BpfProgram, SeccompAction, SeccompCmpArgLen::Dword, SeccompCmpArgLen::Qword, SeccompCmpOp::Eq,
    SeccompCmpOp::MaskedEq, SeccompCondition, SeccompFilter, SeccompRule, TargetArch, apply_filter,
};

use crate::Level;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

pub fn lock_down(level: Level) -> std::result::Result<(), String> {
    let run = || -> Result<()> {
        if level == Level::None {
            return Ok(());
        }
        let threads = std::fs::read_dir("/proc/self/task")?.count();
        if threads != 1 {
            return Err(format!("{threads} threads are already running").into());
        }
        harden_process()?;
        if level != Level::Seccomp {
            no_files_or_network()?;
        }
        if level != Level::Landlock {
            few_system_calls()?;
        }
        Ok(())
    };
    run().map_err(|error| format!("cannot sandbox the worker: {error}"))
}

fn check(result: i32) -> Result<()> {
    if result == -1 {
        Err(std::io::Error::last_os_error().into())
    } else {
        Ok(())
    }
}

fn harden_process() -> Result<()> {
    unsafe {
        // Required by both layers. Also stops setuid programs from helping.
        check(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0))?;
        // Other workers cannot read this one's memory, and crashes do not write
        // user data to disk.
        check(libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0))?;
        let none = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        check(libc::setrlimit(libc::RLIMIT_CORE, &none))?;
        check(libc::setrlimit(libc::RLIMIT_FSIZE, &none))?;
    }
    Ok(())
}

/// Handles every kind of access the kernel knows and allows none of it.
fn no_files_or_network() -> Result<()> {
    let status = Ruleset::default()
        // Linux 5.13 and later. Without this the worker does not start.
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V1))?
        // Newer kernels cover more. Use whatever this one has.
        .set_compatibility(CompatLevel::BestEffort)
        .handle_access(AccessFs::from_all(ABI::V6))?
        .handle_access(AccessNet::from_all(ABI::V6))?
        .scope(Scope::from_all(ABI::V6))?
        .create()?
        .restrict_self()?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err("Landlock is not available".into());
    }
    Ok(())
}

/// Everything not listed fails with "operation not permitted".
fn few_system_calls() -> Result<()> {
    let any = Vec::new;
    let when = |conditions: Vec<SeccompCondition>| -> Result<Vec<SeccompRule>> {
        Ok(vec![SeccompRule::new(conditions)?])
    };
    let equals = |index, values: &[i64]| -> Result<Vec<SeccompRule>> {
        values
            .iter()
            .map(|value| {
                let condition = SeccompCondition::new(index, Dword, Eq, *value as u32 as u64)?;
                Ok(SeccompRule::new(vec![condition])?)
            })
            .collect()
    };
    let own_pid = unsafe { libc::getpid() } as i64;
    let thread = (libc::CLONE_VM | libc::CLONE_THREAD | libc::CLONE_SIGHAND) as u64;

    #[cfg_attr(not(target_arch = "x86_64"), allow(unused_mut))]
    let mut rules: BTreeMap<c_long, Vec<SeccompRule>> = [
        // Memory. V8 compiles code, so executable memory has to be allowed.
        (libc::SYS_mmap, any()),
        (libc::SYS_munmap, any()),
        (libc::SYS_mprotect, any()),
        (libc::SYS_mremap, any()),
        (libc::SYS_madvise, any()),
        (libc::SYS_brk, any()),
        // Files and sockets that are already open.
        (libc::SYS_read, any()),
        (libc::SYS_write, any()),
        (libc::SYS_writev, any()),
        (libc::SYS_readv, any()),
        (libc::SYS_recvfrom, any()),
        (
            libc::SYS_sendto,
            when(vec![SeccompCondition::new(4, Qword, Eq, 0)?])?,
        ),
        (libc::SYS_close, any()),
        (libc::SYS_fstat, any()),
        (libc::SYS_ioctl, equals(1, &[libc::FIONBIO as i64])?),
        // Not F_SETOWN, which can make the kernel send signals for us.
        (
            libc::SYS_fcntl,
            equals(
                1,
                &[
                    libc::F_GETFD as i64,
                    libc::F_GETFL as i64,
                    libc::F_SETFL as i64,
                    libc::F_DUPFD_CLOEXEC as i64,
                ],
            )?,
        ),
        // Waiting
        (libc::SYS_epoll_create1, any()),
        (libc::SYS_epoll_ctl, any()),
        (libc::SYS_epoll_pwait, any()),
        (libc::SYS_eventfd2, any()),
        (libc::SYS_ppoll, any()),
        (libc::SYS_futex, any()),
        (libc::SYS_nanosleep, any()),
        (libc::SYS_clock_nanosleep, any()),
        (libc::SYS_clock_gettime, any()),
        (libc::SYS_clock_getres, any()),
        (libc::SYS_gettimeofday, any()),
        (libc::SYS_restart_syscall, any()),
        // Threads, but not processes.
        (
            libc::SYS_clone,
            when(vec![SeccompCondition::new(
                0,
                Qword,
                MaskedEq(thread),
                thread,
            )?])?,
        ),
        // Refused by the second filter below.
        (libc::SYS_clone3, any()),
        (libc::SYS_set_robust_list, any()),
        (libc::SYS_rseq, any()),
        (libc::SYS_membarrier, any()),
        (libc::SYS_sched_yield, any()),
        (libc::SYS_sched_getaffinity, any()),
        (libc::SYS_sched_getscheduler, any()),
        (libc::SYS_sched_getparam, any()),
        (libc::SYS_gettid, any()),
        (libc::SYS_getpid, any()),
        (libc::SYS_exit, any()),
        (libc::SYS_exit_group, any()),
        // Reading limits, and only its own.
        (
            libc::SYS_prlimit64,
            when(vec![
                SeccompCondition::new(0, Dword, Eq, 0)?,
                SeccompCondition::new(2, Qword, Eq, 0)?,
            ])?,
        ),
        // Names for threads and memory. Cosmetic, but V8 calls them constantly.
        (
            libc::SYS_prctl,
            equals(0, &[libc::PR_SET_NAME as i64, libc::PR_SET_VMA as i64])?,
        ),
        // Signals, and only to itself, so that a crash is still a crash.
        (libc::SYS_rt_sigaction, any()),
        (libc::SYS_rt_sigprocmask, any()),
        (libc::SYS_rt_sigreturn, any()),
        (libc::SYS_sigaltstack, any()),
        (libc::SYS_tgkill, equals(0, &[own_pid])?),
        (libc::SYS_getrandom, any()),
    ]
    .into_iter()
    .collect();
    #[cfg(target_arch = "x86_64")]
    for call in [
        libc::SYS_epoll_wait,
        libc::SYS_poll,
        libc::SYS_pkey_alloc,
        libc::SYS_pkey_free,
        libc::SYS_pkey_mprotect,
    ] {
        rules.insert(call, any());
    }

    let arch = TargetArch::try_from(std::env::consts::ARCH)?;
    let denied = SeccompAction::Errno(libc::EPERM as u32);
    let main: BpfProgram =
        SeccompFilter::new(rules, denied, SeccompAction::Allow, arch)?.try_into()?;

    // `clone3` passes its flags in memory, where a filter cannot see them.
    // Saying it does not exist makes the C library use `clone` instead.
    let missing = SeccompAction::Errno(libc::ENOSYS as u32);
    let clone3 = BTreeMap::from([(libc::SYS_clone3, any())]);
    let clone3: BpfProgram =
        SeccompFilter::new(clone3, SeccompAction::Allow, missing, arch)?.try_into()?;

    // `clone3` first: installing a filter is itself a call the main one denies.
    apply_filter(&clone3)?;
    apply_filter(&main)?;
    Ok(())
}
