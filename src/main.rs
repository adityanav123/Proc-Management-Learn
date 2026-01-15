use anyhow::{Context, Result};
use clap::Parser;
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use nix::libc;


#[derive(Parser, Debug)]
#[command(author, version, about)]
struct Args {
    #[arg(long, help = "Log Path")]
    log: PathBuf,

    #[arg(long, help = "Status Log Path")]
    status: PathBuf,

    #[arg(long, help = "Current Working Directory")]
    cwd: Option<PathBuf>,

    #[arg(long, default_value_t = 0, help = "Timeout in s")]
    timeout_sec: u64,

    #[arg(last = true, required = true)]
    cmd: Vec<String>,
}

#[derive(Serialize)]
struct Status {
    state: String,
    ts: f64,
    pid: Option<i32>,
    exit_code: Option<i32>,
    cmd: Vec<String>,
    log: String,
    ended_ts: Option<f64>,
}

fn curr_timestamp() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::from_secs(0))
        .as_secs_f64()
}

fn write_to_json(path: &PathBuf, data: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|s| s.to_str()).unwrap_or("json")
    ));
    let mut f = File::create(&tmp).with_context(|| format!("create tmp status {:?}", tmp))?;
    serde_json::to_writer_pretty(&mut f, data).context("write json")?;
    f.write_all(b"\n")?;
    f.sync_all().ok(); // best effort
    fs::rename(&tmp, path).with_context(|| format!("rename {:?} -> {:?}", tmp, path))?;
    Ok(())
}

// Execute Program and track it
fn main() -> Result<()> {
    let args = Args::parse();
    let cmd = args
        .cmd
        .iter()
        .skip_while(|s| s.as_str() == "--")
        .cloned()
        .collect::<Vec<_>>();
    anyhow::ensure!(!cmd.is_empty(), "no command after --");

    if let Some(parent) = args.log.parent() {
        fs::create_dir_all(parent).with_context(|| format!("mkdir {:?}", parent))?;
    }
    if let Some(parent) = args.status.parent() {
        fs::create_dir_all(parent).with_context(|| format!("mkdir {:?}", parent))?;
    }

    let starting = Status {
        state: "starting".to_string(),
        ts: curr_timestamp(),
        pid: None,
        exit_code: None,
        cmd: cmd.clone(),
        log: args.log.display().to_string(),
        ended_ts: None,
    };

    write_to_json(&args.status, &starting)?; // starting start of the command

    // log file descr
    let logf = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&args.log)
        .with_context(|| format!("open log {:?}", args.log))?;

    // duplicate it, for stderr
    let logf_err = logf
        .try_clone()
        .with_context(|| format!("clone log fd for stderr"))?;

    let mut command = Command::new(&cmd[0]);
    command.args(&cmd[1..]);
    command.stdout(Stdio::from(logf));
    command.stderr(Stdio::from(logf_err));

    if let Some(curr_working_dir) = &args.cwd {
        command.current_dir(curr_working_dir);
    }

    // putting the child into a newly created session/process group.
    // eg. start_new_session in python
    #[cfg(target_family = "unix")]
    {
        use std::os::unix::process::CommandExt;

        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }

    let mut child = command.spawn().context("a CHILD spawned!")?;
    let pid = child.id() as i32;

    let running = Status {
        state: "running".to_string(),
        ts: curr_timestamp(),
        pid: Some(pid),
        exit_code: None,
        cmd: cmd.clone(),
        log: args.log.display().to_string(),
        ended_ts: None,
    };
    write_to_json(&args.status, &running)?;

    // timeout chk
    let exit_code = if args.timeout_sec > 0 {
        wait_with_timeout(&mut child, Duration::from_secs(args.timeout_sec))?
    } else {
        let status = child.wait().context("wait child")?;
        status.code().unwrap_or(0) // will return the command status
    };

    // command is exited
    let exited = Status {
        state: "exited".to_string(),
        ts: running.ts,
        pid: Some(pid),
        exit_code: Some(exit_code),
        cmd,
        log: args.log.display().to_string(),
        ended_ts: Some(curr_timestamp()), // exited currently
    };
    write_to_json(&args.status, &exited)?;

    std::process::exit(exit_code);
}

fn wait_with_timeout(child: &mut std::process::Child, timeout: Duration) -> Result<i32> {
    use std::thread;
    let start = std::time::Instant::now();

    loop {
        if let Some(status) = child.try_wait().context("try_wait")? {
            return Ok(status.code().unwrap_or(0));
        }
        if start.elapsed() >= timeout {
            // kill process group (child is session leader due to setsid, so pgid == pid)
            #[cfg(target_family = "unix")]
            {
                use nix::sys::signal::{Signal, killpg};
                use nix::unistd::Pid;
                let pg = Pid::from_raw(child.id() as i32);
                let _ = killpg(pg, Signal::SIGTERM);
                thread::sleep(Duration::from_secs(3));
                let _ = killpg(pg, Signal::SIGKILL);
            }
            // Ensure child is reaped
            let _ = child.wait();
            return Ok(124);
        }
        thread::sleep(Duration::from_millis(200));
    }
}



/*
How to use: 
./rust_run_command \
  --log /tmp/job123.log \
  --status /tmp/job123.status.json \
  -- /bin/bash script.sh <script_args>

or

./rust_run_command --log ... --status ... -- ./script.sh --foo bar

*/