//! Shared transcript runner, compiled with rustc so it has no Cargo dependencies.
use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("fake harness: {error}");
            ExitCode::from(3)
        }
    }
}

fn run() -> io::Result<u8> {
    let executable = env::current_exe()?;
    let dir = executable.parent().unwrap();
    let args: Vec<_> = env::args_os().skip(1).collect();
    let mut stdout = io::stdout().lock();
    match args.first().and_then(|arg| arg.to_str()) {
        Some("--version") => {
            io::copy(&mut File::open(dir.join("version"))?, &mut stdout)?;
            return Ok(0);
        }
        Some("--help") => {
            if let Some(mut help) = optional(File::open(dir.join("help")))? {
                if let Some(mut count) = optional(OpenOptions::new().append(true).open(dir.join("help-count")))? {
                    count.write_all(b"x")?;
                }
                if let Some(mut failure) = optional(File::open(dir.join("help-stderr")))? {
                    io::copy(&mut failure, &mut io::stderr().lock())?;
                    return Ok(1);
                }
                io::copy(&mut help, &mut stdout)?;
                return Ok(0);
            }
        }
        Some("config") => {
            if let Some(code) = config(dir, &args[1..], &mut stdout)? {
                return Ok(code);
            }
        }
        _ => {}
    }

    // Only an RPC launch consumes the one-use script, not a config or version probe.
    let first = if matches!(args.as_slice(), [mode, rpc, ..] if mode == "--mode" && rpc == "rpc-ui") {
        let path = dir.join("first-script");
        let script = optional(fs::read_to_string(&path))?;
        if script.is_some() {
            fs::remove_file(path)?;
        }
        script
    } else {
        None
    };
    record_launch(dir, &args, if first.is_some() { "first-args" } else { "args" })?;
    let mut stdin = io::stdin().lock();
    if args.first().is_some_and(|arg| arg == "-p") {
        if let Some(mut answer) = optional(File::open(dir.join("answer")))? {
            return one_shot(dir, &args, &mut answer, &mut stdin, &mut stdout);
        }
    }
    transcript(dir, &mut stdin, &mut stdout, first)
}

fn optional<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

// These probes do not overwrite the logs from the actual RPC launch.
fn config(dir: &Path, args: &[OsString], stdout: &mut impl Write) -> io::Result<Option<u8>> {
    let agent = env::var_os("PI_CODING_AGENT_DIR");
    if args.len() == 1 && args[0] == "path" {
        if let Some(agent) = agent {
            writeln!(stdout, "{}", agent.to_string_lossy())?;
            return Ok(Some(0));
        }
        return Ok(None);
    }
    let path = match args {
        [list, scope, global, json] if list == "list" && scope == "--scope" && global == "global" && json == "--json" => {
            if let Some(mut response) = optional(File::open(dir.join("config-response")))? {
                if !agent.as_deref().is_some_and(|agent| Path::new(agent).is_dir()) {
                    return Ok(Some(9));
                }
                if fs::read_to_string("config.yml")?.contains("bad") {
                    eprintln!("bad key");
                    return Ok(Some(1));
                }
                io::copy(&mut response, stdout)?;
                return Ok(Some(0));
            }
            agent.map(|agent| Path::new(&agent).join("config.json"))
        }
        [list, scope, project, json] if list == "list" && scope == "--scope" && project == "project" && json == "--json" => Some("project.json".into()),
        [list, json] if list == "list" && json == "--json" => Some("native-policy.json".into()),
        _ => return Ok(None),
    };
    if !dir.join("help").is_file() {
        return Ok(None);
    }
    let Some(mut file) = optional(path.map_or_else(|| Err(io::ErrorKind::NotFound.into()), File::open))? else {
        return Ok(Some(1));
    };
    io::copy(&mut file, stdout)?;
    Ok(Some(0))
}

fn record_launch(dir: &Path, args: &[OsString], args_file: &str) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(dir.join(args_file))?);
    for arg in args {
        writeln!(file, "{}", arg.to_string_lossy())?;
    }
    file.flush()?;
    let mut file = BufWriter::new(File::create(dir.join("env"))?);
    for (key, value) in env::vars_os() {
        writeln!(file, "{}={}", key.to_string_lossy(), value.to_string_lossy())?;
    }
    file.flush()
}

fn one_shot(dir: &Path, args: &[OsString], answer: &mut File, stdin: &mut impl Read, stdout: &mut impl Write) -> io::Result<u8> {
    let mut input = String::new();
    stdin.read_to_string(&mut input)?;
    fs::write(dir.join("stdin"), &input)?;
    if let Some(config) = args.windows(2).find(|pair| pair[0] == "--config") {
        fs::copy(&config[1], dir.join("overlay"))?;
    }
    if input.contains("fail") {
        eprintln!("no smol model configured");
        return Ok(2);
    }
    if input.contains("echo") {
        stdout.write_all(input.as_bytes())?;
    } else {
        io::copy(answer, stdout)?;
    }
    Ok(0)
}

fn transcript(dir: &Path, stdin: &mut impl BufRead, stdout: &mut impl Write, first: Option<String>) -> io::Result<u8> {
    let mut stdin_log = File::create(dir.join("stdin.log"))?;
    let mut jam_log = File::create(dir.join("jam.log"))?;
    let script = match first {
        Some(script) => script,
        None => fs::read_to_string(dir.join("script"))?,
    };
    let mut jam = None;
    let mut ids = BTreeMap::new();
    let mut line = String::new();
    for step in script.split_terminator('\n') {
        let step = step.strip_suffix('\r').unwrap_or(step);
        let (step, lane) = if let Some(step) = step.strip_prefix("jam ") {
            if jam.is_none() {
                jam = Some(open_jam()?);
            }
            (step, jam.as_mut())
        } else {
            (step, None)
        };

        if let Some(reply) = step.strip_prefix("> ") {
            let out: &mut dyn Write = match lane {
                Some(socket) => socket.get_mut(),
                None => stdout,
            };
            respond(out, reply, &ids)?;
        } else if let Some(spec) = step.strip_prefix("< ") {
            let (want, name) = spec.split_once(' ').unwrap_or((spec, ""));
            let on_jam = lane.is_some();
            let (input, log): (&mut dyn BufRead, &mut File) = match lane {
                Some(socket) => (socket, &mut jam_log),
                None => (stdin, &mut stdin_log),
            };
            if !read_logged(input, log, &mut line)? {
                return Ok(0);
            }
            if !["\"type\":\"", "\"method\":\"", "\"id\":\""].iter().any(|marker| {
                line.split(marker).skip(1).any(|value| value.strip_prefix(want).is_some_and(|rest| rest.starts_with('"')))
            }) {
                return Err(io::Error::other(format!("expected {want}, got {line}")));
            }
            if !name.is_empty() {
                if let Some(id) = request_id(&line) {
                    ids.insert(name.to_owned(), id.to_owned());
                }
                if on_jam
                    && let Some((_, value)) = line.split_once("\"attemptId\":\"")
                    && let Some((attempt, _)) = value.split_once('"')
                {
                    ids.insert(format!("{name}_attempt"), attempt.to_owned());
                }
            }
        } else if let Some(gate) = step.strip_prefix("await-file ") {
            let gate = dir.join(gate);
            for _ in 0..500 {
                if gate.is_file() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            if !gate.is_file() {
                return Err(io::Error::other(format!("timed out waiting for {}", gate.display())));
            }
        } else if let Some(message) = step.strip_prefix("stderr ") {
            eprintln!("{message}");
        } else if let Some(code) = step.strip_prefix("exit ") {
            return code.parse::<i32>().map(|code| code as u8).map_err(io::Error::other);
        }
    }
    while read_logged(stdin, &mut stdin_log, &mut line)? {}
    Ok(0)
}

fn open_jam() -> io::Result<BufReader<File>> {
    #[cfg(unix)]
    if env::var_os("OMGUI_JAM_FD").is_some_and(|fd| fd == "3") {
        use std::os::fd::FromRawFd;
        // RpcClient passes ownership of its private Unix socket on fd 3.
        return Ok(BufReader::new(unsafe { File::from_raw_fd(3) }));
    }
    Err(io::Error::other("missing Jam fd"))
}

fn read_logged(input: &mut (impl BufRead + ?Sized), log: &mut File, line: &mut String) -> io::Result<bool> {
    line.clear();
    input.read_line(line)?;
    if !line.ends_with('\n') {
        return Ok(false);
    }
    log.write_all(line.as_bytes())?;
    line.pop();
    Ok(true)
}

fn request_id(line: &str) -> Option<&str> {
    let marker = "\"id\":";
    // OMP adds its ID after the payload, which can contain its own "id".
    if let Some((_, tail)) = line.strip_suffix('}').and_then(|line| line.rsplit_once(marker)) {
        let tail = tail.strip_prefix('"').unwrap_or(tail);
        let id = tail.strip_suffix('"').unwrap_or(tail);
        if !id.is_empty() && !id.contains(['"', ',', '{', '}']) {
            return Some(id);
        }
    }
    let (_, tail) = line.split_once(marker)?;
    tail.strip_prefix('"').unwrap_or(tail).split(['"', ',', '}']).next()
}

fn respond(out: &mut dyn Write, mut reply: &str, ids: &BTreeMap<String, String>) -> io::Result<()> {
    while let Some((prefix, rest)) = reply.split_once("{{") {
        let Some((name, tail)) = rest.split_once("}}") else { break };
        if let Some(id) = ids.get(name) {
            out.write_all(prefix.as_bytes())?;
            out.write_all(id.as_bytes())?;
            reply = tail;
        } else {
            // Keep unknown placeholders verbatim without skipping a subsequent known one.
            let through_open = prefix.len() + 2;
            out.write_all(reply.as_bytes().split_at(through_open).0)?;
            reply = rest;
        }
    }
    writeln!(out, "{reply}")?;
    out.flush()
}
