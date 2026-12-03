use std::{
    fs, io,
    path::Path,
    time::{Duration, Instant},
};

pub(super) fn kill_worker(staged: &ployz_build::SealedStaging) -> io::Result<()> {
    let Some(worker) = staged.worker() else {
        return Ok(());
    };
    let cgroup = Path::new("/sys/fs/cgroup").join(worker.as_str().trim_start_matches('/'));
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match fs::read_to_string(cgroup.join("cgroup.events")) {
            Ok(events) if events.lines().any(|line| line == "populated 0") => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            Ok(_) if Instant::now() >= deadline => {
                return Err(io::Error::other(format!(
                    "processes still run in {} after they were killed",
                    worker.as_str()
                )));
            }
            Ok(_) => kill_by_pidfd_under(&cgroup, worker.as_str())?,
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn kill_by_pidfd_under(directory: &Path, worker: &str) -> io::Result<()> {
    let mut cgroups = vec![directory.to_owned()];
    while let Some(cgroup) = cgroups.pop() {
        let procs = match fs::read_to_string(cgroup.join("cgroup.procs")) {
            Ok(procs) => procs,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for process in procs
            .lines()
            .filter_map(|line| line.parse().ok())
            .filter_map(|pid| process_in(pid, worker))
        {
            match rustix::process::pidfd_send_signal(&process, rustix::process::Signal::KILL) {
                Ok(()) | Err(rustix::io::Errno::SRCH) => {}
                Err(error) => return Err(error.into()),
            }
        }
        let entries = match fs::read_dir(&cgroup) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                cgroups.push(entry.path());
            }
        }
    }
    Ok(())
}

fn process_in(pid: i32, worker: &str) -> Option<std::os::fd::OwnedFd> {
    let pid = rustix::process::Pid::from_raw(pid)?;
    let process = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()?;
    fs::read_to_string(format!("/proc/{}/cgroup", pid.as_raw_nonzero()))
        .ok()?
        .lines()
        .filter_map(|line| line.strip_prefix("0::"))
        .any(|path| path == worker || path.starts_with(&format!("{worker}/")))
        .then_some(process)
}
