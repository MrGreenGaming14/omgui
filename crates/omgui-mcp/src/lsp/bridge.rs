//! The bridge owns no language server and has no fallback command. Never pass
//! protocol bytes to a recycled loopback port without authenticating both ends.
use omgui_util::error::{Errc, Error, Result, fail};
use std::{env, io::{self, Read, Write}, net::{Shutdown, SocketAddr, TcpStream}, time::Duration};

pub(crate) fn bridge() -> Result<()> {
    let invalid = || Error::new(Errc::InvalidArgument, "Invalid shared LSP route");
    let endpoint: SocketAddr = env::var("OMGUI_LSP_ENDPOINT").ok().and_then(|s| s.parse().ok()).ok_or_else(invalid)?;
    if !endpoint.ip().is_loopback() || endpoint.port() == 0 { return Err(invalid()); }
    let file = std::fs::File::open(env::var_os("OMGUI_LSP_TOKEN_FILE").ok_or_else(invalid)?)?;
    let mut token = Vec::with_capacity(65);
    file.take(65).read_to_end(&mut token)?;
    if token.len() != 64 || !token.iter().all(u8::is_ascii_hexdigit) { return Err(invalid()); }
    let deadline = Duration::from_secs(5);
    let mut socket = TcpStream::connect_timeout(&endpoint, deadline)?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(deadline))?;
    socket.write_all(&token[..32])?;
    let mut proof = [0; 32];
    socket.read_exact(&mut proof)?;
    if proof != token[32..] { return fail(Errc::Auth, "Shared LSP endpoint did not authenticate"); }
    socket.set_read_timeout(None)?;
    // Don't hold process shutdown hostage to a blocked stdin after the broker exits.
    let mut upstream = socket.try_clone()?;
    std::thread::Builder::new().spawn(move || {
        let _ = io::copy(&mut io::stdin().lock(), &mut upstream);
        let _ = upstream.shutdown(Shutdown::Write);
    })?;
    let mut output = io::stdout().lock();
    let mut buf = [0; 16384];
    loop {
        let n = socket.read(&mut buf)?;
        if n == 0 { return Ok(()); }
        output.write_all(&buf[..n])?;
        output.flush()?;
    }
}
