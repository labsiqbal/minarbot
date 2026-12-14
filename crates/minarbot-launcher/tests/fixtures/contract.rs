use std::{
    env, ffi::CString, fmt,
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    os::unix::net::UnixStream,
};

#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open(path: *const i8, db: *mut *mut std::ffi::c_void) -> i32;
    fn sqlite3_exec(db: *mut std::ffi::c_void, sql: *const i8, callback: *const std::ffi::c_void, arg: *mut std::ffi::c_void, error: *mut *mut i8) -> i32;
    fn sqlite3_close(db: *mut std::ffi::c_void) -> i32;
}
unsafe extern "C" fn first_integer(value: *mut std::ffi::c_void, _: i32, columns: *mut *mut i8, _: *mut *mut i8) -> i32 {
    unsafe {
        let text = std::ffi::CStr::from_ptr(*columns).to_string_lossy();
        *(value as *mut i64) = text.parse().unwrap_or(0);
    }
    0
}
fn quote(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""), '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
fn disconnected(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
    )
}
fn write_response(connection: &mut TcpStream, response: fmt::Arguments<'_>) -> io::Result<()> {
    match connection.write_fmt(response) {
        Err(error) if disconnected(&error) => Ok(()),
        result => result,
    }
}
/// `MINARBOT_FIXTURE_MODE` is a mode with `+` flags: `legacy` (no launcher health
/// endpoint), `no-write` (the endpoint reports a database failure), `crashN` (exit N ms
/// after listening), `waitN` (start listening N ms after opening the data), `schemaN`
/// (refuse data with a newer `user_version`, else migrate it to N; `opaque` refuses it
/// with a plain SQLite error), `refuse-marks` (fail on data a `mark` release wrote) and
/// `mark` (write a row naming this version).
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let version = env!("MINARBOT_FIXTURE_VERSION");
    let mut flags = env!("MINARBOT_FIXTURE_MODE").split('+');
    let mode = flags.next().unwrap_or("healthy");
    let flags: Vec<&str> = flags.collect();
    let number = |prefix: &str| flags.iter().find_map(|flag| flag.strip_prefix(prefix)?.parse::<u64>().ok());
    // Fails the way the real server's main does when it refuses unmarked data.
    if mode == "refuse" { return Err("This database does not carry the Minarbot data marker. Install fresh.".into()); }
    let file = CString::new(format!("{}/minarbot.sqlite", env::var("MINARBOT_DATA_DIR")?))?;
    let mut sql = String::from(if matches!(mode, "healthy" | "expired-probe") {
        "CREATE TABLE IF NOT EXISTS data(value TEXT);CREATE TABLE IF NOT EXISTS turns(status TEXT);"
    } else {
        "DELETE FROM data;INSERT INTO data VALUES('trial damage');"
    });
    if flags.contains(&"mark") { sql.push_str(&format!("INSERT INTO data VALUES('written by {version}');")); }
    let mut db = std::ptr::null_mut();
    unsafe {
        if sqlite3_open(file.as_ptr(), &mut db) != 0 { return Err("Fixture database open failed".into()); }
        if let Some(schema) = number("schema") {
            let mut found: i64 = 0;
            let query = CString::new("PRAGMA user_version")?;
            sqlite3_exec(db, query.as_ptr(), first_integer as *const std::ffi::c_void, &mut found as *mut i64 as *mut std::ffi::c_void, std::ptr::null_mut());
            // Refuses newer data with the real server's message, or with a plain SQLite
            // error, as releases did that changed the schema before checking its version.
            if found > schema as i64 {
                sqlite3_close(db);
                return Err(if flags.contains(&"opaque") { "no such column: added_later" } else { "Unsupported local database version" }.into());
            }
            sql.push_str(&format!("PRAGMA user_version={schema};"));
        }
        if flags.contains(&"refuse-marks") {
            let mut found: i64 = 0;
            let query = CString::new("SELECT count(*) FROM data WHERE value LIKE 'written by %'")?;
            sqlite3_exec(db, query.as_ptr(), first_integer as *const std::ffi::c_void, &mut found as *mut i64 as *mut std::ffi::c_void, std::ptr::null_mut());
            if found > 0 { sqlite3_close(db); return Err("Fixture cannot open marked data".into()); }
        }
        let sql = CString::new(sql)?;
        let result = sqlite3_exec(db, sql.as_ptr(), std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut());
        sqlite3_close(db);
        if result != 0 { return Err("Fixture database write failed".into()); }
    }
    if mode == "exit" { std::process::exit(1); }
    if let Some(delay) = number("wait") { std::thread::sleep(std::time::Duration::from_millis(delay)); }
    let listener = TcpListener::bind(format!("127.0.0.1:{}", env::var("PORT")?))?;
    if let Some(delay) = number("crash") {
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(delay));
            eprintln!("Error: \"Fixture server stopped.\"");
            std::process::exit(3);
        });
    }
    let mut expire_probe = mode == "expired-probe";
    for connection in listener.incoming() {
        let mut connection = connection?;
        let mut request = [0; 4096];
        match connection.read(&mut request) {
            Ok(0) => continue,
            Err(error) if disconnected(&error) => continue,
            result => {
                result?;
            }
        }
        let mut committed = String::from("null");
        if let (Ok(id), Ok(path)) = (env::var("MINARBOT_UPDATE_TRIAL"), env::var("MINARBOT_LAUNCHER_SOCKET")) {
            let mut socket = UnixStream::connect(path)?;
            writeln!(socket, "{{\"type\":\"trial\",\"id\":{}}}", quote(&id))?;
            socket.shutdown(std::net::Shutdown::Write)?;
            let mut response = String::new(); socket.read_to_string(&mut response)?;
            if response.contains("\"committed\":true") { committed = quote(&id); }
        }
        if std::mem::take(&mut expire_probe) {
            // Wait for the launcher's probe deadline to close its side of the connection.
            connection.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
            io::copy(&mut connection, &mut io::sink())?;
        }
        let variables = env::vars().filter(|(k, _)| k.starts_with("LAUNCHER_") || matches!(k.as_str(), "PORT" | "MINARBOT_DATA_DIR" | "MINARBOT_LAUNCHER_SOCKET" | "MINARBOT_UPDATE_TRIAL" | "MINARBOT_LAUNCHER_PROBATION_MS")).map(|(k,v)| format!("{}:{}",quote(&k),quote(&v))).collect::<Vec<_>>().join(",");
        // A real server that restarted into this release answers a sender's late apply poll
        // with the launcher's attempt ID, which is the receipt ID of the peer request.
        if request.starts_with(b"POST /api/peer/updates/apply ") {
            if let Ok(id) = env::var("MINARBOT_UPDATE_TRIAL") {
                let body = format!("{{\"accepted\":true,\"id\":{}}}", quote(&id));
                write_response(
                    &mut connection,
                    format_args!("HTTP/1.1 202 Accepted\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body),
                )?;
                continue;
            }
        }
        if !flags.contains(&"legacy") && request.starts_with(b"GET /api/launcher/health ") {
            let reported = if mode == "wrong" { "0.0.0" } else { version };
            let (status, body) = if flags.contains(&"no-write") {
                ("503 Service Unavailable", format!("{{\"version\":{},\"error\":\"attempt to write a readonly database\"}}", quote(reported)))
            } else {
                ("200 OK", format!("{{\"version\":{},\"database\":\"ok\"}}", quote(reported)))
            };
            write_response(
                &mut connection,
                format_args!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nx-minarbot-launcher-health: 1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body),
            )?;
            continue;
        }
        let pid = std::process::id();
        let body = format!("{{\"version\":{},\"pid\":{pid},\"native\":true,\"connected\":true,\"committed\":{committed},\"env\":{{{variables}}}}}", quote(if mode == "wrong" { "0.0.0" } else { version }));
        write_response(
            &mut connection,
            format_args!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n", body.len(), body),
        )?;
    }
    Ok(())
}
