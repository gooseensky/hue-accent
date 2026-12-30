use crate::tray;
use anyhow::{Context, Result, ensure};
use hue_accent::{
    hue::{Bridge, Client},
    sync,
};
use std::path::Path;
use std::{
    env, fs, io, net::Ipv4Addr, os::windows::process::CommandExt, process::Command, thread::sleep,
    time::Duration,
};
use std::{sync::mpsc, time::Instant};
use windows_sys::Win32::{
    Foundation::LocalFree, Security::Cryptography::*, System::Console::FreeConsole,
};
use winreg::{RegKey, enums::HKEY_CURRENT_USER};

const CONFIG: &str = "bridge.bin";
fn protect(mut bytes: Vec<u8>, save: bool) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into()?,
        pbData: bytes.as_mut_ptr(),
    };
    let null = std::ptr::null_mut();
    unsafe {
        let mut out = std::mem::zeroed();
        let ok = if save {
            CryptProtectData(
                &input,
                null,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // DPAPI owns the output allocation until LocalFree.
        let result = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(result)
    }
}
fn load() -> Result<Bridge> {
    Ok(serde_json::from_slice(&protect(fs::read(CONFIG)?, false)?)?)
}
fn ask(prompt: &str) -> Result<String> {
    println!("{prompt}");
    let mut s = String::new();
    io::stdin().read_line(&mut s)?;
    Ok(s.trim().to_owned())
}
fn setup() -> Result<()> {
    let (run, _) = RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")?;
    let _setup_lock = fs::File::create("setup.lock")?;
    _setup_lock.try_lock().context("Setup is already open")?;
    let mut pair = true;
    if fs::exists(CONFIG)? {
        println!(
            "{}",
            if running()? {
                fs::read_to_string("status.txt").unwrap_or_default()
            } else {
                "Monitor stopped".into()
            }
        );
        let menu = "1  Choose lights\n2  Pair again\n3  Stop and forget\n4  Pause or resume\n5  Restart monitor\nEnter  Exit";
        match ask(menu)?.as_str() {
            "1" => pair = false,
            "2" => {}
            "4" => {
                ensure!(running()?, "Monitor stopped. Use option 5.");
                toggle()?;
                return Ok(());
            }
            "5" => {
                stop()?;
                return start(&env::current_exe()?);
            }
            "3" => {
                stop()?;
                if let Err(e) = run.delete_value("HueAccentRust")
                    && e.kind() != io::ErrorKind::NotFound
                {
                    return Err(e.into());
                }
                fs::remove_file(CONFIG)?;
                for path in ["paused", "bridge.tmp", "ready", "status.txt", "quit"] {
                    remove(path)?;
                }
                println!("Stopped and removed local pairing.");
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
    let mut bridge = if pair {
        let ip = discover()?;
        ensure!(ip.is_private(), "Expected private IPv4 address");
        ask(&format!(
            "Verify {ip} in the Hue app. Press the bridge button, then Enter within 30 seconds."
        ))?;
        Client::pair(ip)?
    } else {
        load()?
    };
    let lights = Client::new(&bridge)?.lights()?;
    ensure!(!lights.is_empty(), "No color lights found");
    for (i, l) in lights.iter().enumerate() {
        println!("{}  {}", i + 1, l.metadata.name)
    }
    let answer = ask("Enter light numbers separated by commas or all")?;
    let indices: Vec<usize> = if answer.eq_ignore_ascii_case("all") {
        (1..=lights.len()).collect()
    } else {
        answer
            .split(',')
            .map(|s| s.trim().parse())
            .collect::<Result<_, _>>()?
    };
    bridge.ids.clear();
    for i in indices {
        ensure!((1..=lights.len()).contains(&i), "Invalid number");
        bridge.ids.push(lights[i - 1].id.clone())
    }
    bridge.ids.sort();
    bridge.ids.dedup();
    accent()?;
    if !ask("Start sync now and at sign-in? [y/N]")?.eq_ignore_ascii_case("y") {
        return Ok(());
    }
    let exe = env::current_exe()?;
    fs::write("bridge.tmp", protect(serde_json::to_vec(&bridge)?, true)?)?;
    stop()?;
    fs::rename("bridge.tmp", CONFIG)?;
    remove("paused")?;
    run.set_value("HueAccentRust", &format!("\"{}\" --monitor", exe.display()))?;
    start(&exe)
}
fn accent() -> Result<u32> {
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\DWM")?;
    Ok(k.get_value::<u32, _>("AccentColor")? & 0xffffff)
}
pub fn run() {
    let arg = env::args().nth(1);
    let background = arg.as_deref() == Some("--monitor");
    let deploying = arg.as_deref() == Some("--deploy");
    if background {
        unsafe {
            FreeConsole();
        }
    }
    let result = (|| -> Result<()> {
        let local =
            std::path::PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?);
        let dir = local.join("HueAccentRust");
        fs::create_dir_all(&dir)?;
        env::set_current_dir(dir)?;
        if deploying {
            deploy(&local.join("Programs/Hue Accent/hue-accent.exe"))
        } else if background {
            monitor()
        } else {
            setup()
        }
    })();
    if deploying {
        if let Err(e) = result {
            eprintln!("Deploy failed: {e:#}");
            std::process::exit(1);
        }
    } else if background {
        if let Err(e) = result {
            tray::error(&format!("Hue Accent stopped. {e:#}"));
        }
    } else {
        if let Err(e) = result {
            println!("Error: {e:#}")
        }
        let _ = ask("Press Enter to close.");
    }
}

fn discover() -> Result<Ipv4Addr> {
    println!("Searching for Hue Bridges on your local network...");
    let mut found = std::collections::BTreeSet::new();
    if let Ok(service) = mdns_sd::ServiceDaemon::new() {
        if let Ok(events) = service.browse("_hue._tcp.local.") {
            let end = Instant::now() + Duration::from_secs(3);
            while let Ok(event) = events.recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                if let mdns_sd::ServiceEvent::ServiceResolved(info) = event {
                    found.extend(
                        info.get_addresses_v4()
                            .into_iter()
                            .copied()
                            .filter(Ipv4Addr::is_private),
                    );
                }
            }
        }
        let _ = service.shutdown();
    }
    for (i, ip) in found.iter().enumerate() {
        println!("{}  {ip}", i + 1)
    }
    let input = ask("Enter a bridge number or its IPv4 address")?;
    if let Ok(i) = input.parse::<usize>() {
        return found
            .into_iter()
            .nth(i.checked_sub(1).context("Invalid number")?)
            .context("Invalid number");
    }
    Ok(input.parse()?)
}
fn remove(path: &str) -> Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
pub fn toggle() -> Result<()> {
    if fs::exists("paused")? {
        remove("paused")
    } else {
        fs::write("paused", b"")?;
        Ok(())
    }
}
fn running() -> Result<bool> {
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open("monitor.lock")?;
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(e) => Err(e.into()),
    }
}
fn stop() -> Result<()> {
    if running()? {
        fs::write("stop", b"")?;
        for _ in 0..200 {
            if !running()? {
                break;
            }
            sleep(Duration::from_millis(100))
        }
        ensure!(!running()?, "Monitor is still stopping. Try again shortly.");
    }
    remove("stop")
}
fn deploy(installed: &Path) -> Result<()> {
    let _setup_lock = fs::File::create("setup.lock")?;
    _setup_lock
        .try_lock()
        .context("Setup or deployment is already running")?;
    ensure!(
        installed.is_file(),
        "No installation at {}",
        installed.display()
    );
    load().context("Check your saved pairing before deploying")?;
    let source = env::current_exe()?;
    ensure!(
        source.canonicalize()? != installed.canonicalize()?,
        "Run cargo deploy from the repository"
    );
    replace_monitor(
        &source,
        installed,
        || {
            let was_running = running()?;
            stop()?;
            Ok(was_running)
        },
        start,
    )?;
    println!(
        "Deployed {} to {}",
        env!("CARGO_PKG_VERSION"),
        installed.display()
    );
    Ok(())
}

fn replace_monitor(
    source: &Path,
    installed: &Path,
    stop_monitor: impl FnOnce() -> Result<bool>,
    mut launch: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let staged = installed.with_extension("exe.new");
    let backup = installed.with_extension("exe.bak");
    ensure!(
        !backup.exists(),
        "Previous backup still exists at {}",
        backup.display()
    );
    fs::copy(source, &staged)?;
    fs::copy(installed, &backup)?;
    let mut restart = false;
    let mut replaced = false;
    let result = (|| -> Result<()> {
        restart = stop_monitor()?;
        // The lock is released just before Windows unmaps the executable.
        for attempt in 0..=30 {
            match fs::rename(&staged, installed) {
                Ok(()) => break,
                Err(e) if attempt < 30 && matches!(e.raw_os_error(), Some(5 | 32)) => {
                    sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e.into()),
            }
        }
        replaced = true;
        launch(installed)
    })();
    if result.is_err() && replaced {
        fs::rename(&backup, installed)
            .with_context(|| format!("Restore failed. Backup at {}", backup.display()))?;
    } else {
        fs::remove_file(&backup)?;
        if !replaced {
            fs::remove_file(&staged)?;
        }
    }
    if let Err(error) = result {
        if restart {
            launch(installed)
                .with_context(|| format!("Deploy failed ({error:#}) and restart failed"))?;
        }
        return Err(error);
    }
    Ok(())
}

fn start(exe: &Path) -> Result<()> {
    remove("ready")?;
    let mut child = Command::new(exe)
        .arg("--monitor")
        .creation_flags(0x08000000)
        .spawn()?;
    for _ in 0..100 {
        ensure!(child.try_wait()?.is_none(), "Monitor exited during startup");
        if fs::read_to_string("ready").ok() == Some(child.id().to_string()) && running()? {
            println!("Monitor running. Open Hue Accent for live status.");
            return Ok(());
        }
        sleep(Duration::from_millis(100));
    }
    child.kill()?;
    child.wait()?;
    anyhow::bail!("Could not confirm startup. Reopen for status.")
}

enum Event {
    Connected,
    Disconnected,
    LightChanged(String),
    Accent,
    Controls,
    WatchFailed,
}
fn watch_windows(dir: &Path, tx: &mpsc::Sender<Event>) -> Result<()> {
    use std::os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0},
        Storage::FileSystem::*,
        System::{
            Registry::{REG_NOTIFY_CHANGE_LAST_SET, RegNotifyChangeKeyValue},
            Threading::*,
        },
    };
    struct Changes(HANDLE);
    impl Drop for Changes {
        fn drop(&mut self) {
            unsafe {
                FindCloseChangeNotification(self.0);
            }
        }
    }

    let path: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
    let raw =
        unsafe { FindFirstChangeNotificationW(path.as_ptr(), 0, FILE_NOTIFY_CHANGE_FILE_NAME) };
    ensure!(raw != INVALID_HANDLE_VALUE, "Cannot watch monitor controls");
    let changes = Changes(raw);
    // Close the gap between the monitor's initial flag check and watcher startup.
    tx.send(Event::Controls)?;
    let raw = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
    ensure!(!raw.is_null(), "Cannot create accent event");
    let accent_event = unsafe { OwnedHandle::from_raw_handle(raw) };
    let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\DWM")?;
    let handles = [changes.0, accent_event.as_raw_handle()];
    let arm = || unsafe {
        RegNotifyChangeKeyValue(
            key.raw_handle() as _,
            0,
            REG_NOTIFY_CHANGE_LAST_SET,
            handles[1],
            1,
        )
    };
    ensure!(arm() == 0, "Cannot watch accent color");
    tx.send(Event::Accent)?;
    loop {
        // Re-arm before notifying so changes during the refresh aren't lost.
        match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) } {
            WAIT_OBJECT_0 => {
                ensure!(
                    unsafe { FindNextChangeNotification(changes.0) } != 0,
                    "Control watch failed"
                );
                tx.send(Event::Controls)?;
            }
            n if n == WAIT_OBJECT_0 + 1 => {
                ensure!(arm() == 0, "Accent watch failed");
                tx.send(Event::Accent)?;
            }
            _ => return Err(io::Error::last_os_error().into()),
        }
    }
}
fn watch(client: Client, tx: mpsc::Sender<Event>) {
    let windows = tx.clone();
    std::thread::spawn(move || {
        if watch_windows(Path::new("."), &windows).is_err() {
            let _ = windows.send(Event::WatchFailed);
        }
    });
    std::thread::spawn(move || {
        let mut delay = 2;
        loop {
            let _ = client.events(|id| {
                if id.is_none() {
                    delay = 2
                }
                tx.send(id.map_or(Event::Connected, Event::LightChanged))?;
                Ok(())
            });
            if tx.send(Event::Disconnected).is_err() {
                break;
            }
            sleep(Duration::from_secs(delay));
            delay = (delay * 2).min(60);
        }
    });
}
fn stopping() -> Result<bool> {
    Ok(fs::exists("quit")? || fs::exists("stop")? || !fs::exists(CONFIG)?)
}
fn monitor() -> Result<()> {
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open("monitor.lock")?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(fs::TryLockError::WouldBlock) => return Ok(()),
        Err(e) => return Err(e.into()),
    }
    remove("quit")?;
    remove("stop")?;
    let b = load()?;
    let client = Client::new(&b)?;
    let (tx, rx) = mpsc::channel();
    watch(client.clone(), tx);
    let mut rgb = accent()?;
    let mut last = std::collections::HashMap::new();
    let mut connected = false;
    let mut paused = false;
    let mut next = Instant::now();
    let mut fallback = next + Duration::from_secs(10);
    let mut retry = 2;
    let mut status = String::new();
    let mut message = String::from("Starting");
    let mut pending = None;
    let mut watch_failed = false;
    let tray = tray::start();
    fs::write("status.txt", &message)?;
    fs::write("ready", std::process::id().to_string())?;
    while !stopping()? {
        let now = Instant::now();
        let mut changed = now >= fallback;
        for event in pending.take().into_iter().chain(rx.try_iter()).take(256) {
            match event {
                Event::WatchFailed => watch_failed = true,
                Event::Accent => changed = true,
                Event::LightChanged(id) if b.ids.contains(&id) => {
                    last.remove(&id);
                    next = now
                }
                Event::Connected => {
                    connected = true;
                    next = now
                }
                Event::Disconnected => {
                    connected = false;
                    next = next.min(now + Duration::from_secs(10))
                }
                _ => {}
            }
        }
        if changed {
            fallback = now + Duration::from_secs(10);
            if let Ok(new) = accent()
                && new != rgb
            {
                rgb = new;
                next = now;
            }
        }
        if paused != fs::exists("paused")? {
            paused = !paused;
            last.clear();
            next = now;
            if paused {
                message = "Paused".into()
            }
        }
        if !paused && now >= next {
            let check = (|| -> Result<usize> {
                rgb = accent()?;
                let lights = client.lights().inspect_err(|_| last.clear())?;
                sync(&lights, &b.ids, &mut last, rgb, |id, p| {
                    ensure!(!stopping()? && !fs::exists("paused")?, "Stopping or paused");
                    let result = client.set(id, p);
                    sleep(Duration::from_millis(110));
                    result
                })
            })();
            let delay = match check {
                Ok(streaming) => {
                    let [r, g, blue, _] = rgb.to_le_bytes();
                    message = format!(
                        "#{r:02X}{g:02X}{blue:02X} | {} synced | {}",
                        last.len(),
                        if connected { "live" } else { "polling" }
                    );
                    if streaming > 0 {
                        message.push_str(&format!(" | Entertainment sync active ({streaming})"));
                    }
                    retry = 2;
                    if connected && streaming == 0 { 120 } else { 10 }
                }
                Err(e) => {
                    let seconds = retry;
                    retry = (retry * 2).min(60);
                    message = format!("Retry in {seconds}s: {e:#}");
                    seconds
                }
            };
            next = Instant::now() + Duration::from_secs(delay);
        }
        if message != status {
            fs::write("status.txt", &message)?;
            if let Some(icon) = &tray {
                icon.update(&message)
            }
            status = message.clone();
        }
        let mut deadline = if paused { fallback } else { fallback.min(next) };
        if watch_failed {
            deadline = deadline.min(Instant::now() + Duration::from_secs(1));
        }
        pending = match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(event) => Some(event),
            Err(mpsc::RecvTimeoutError::Timeout) => None,
            Err(e) => return Err(e.into()),
        };
    }
    remove("ready")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn control_notifications() -> Result<()> {
        let dir = env::temp_dir().join(format!("hue-controls-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let path = dir.clone();
        let (tx, rx) = mpsc::channel();
        let watcher = std::thread::spawn(move || watch_windows(&path, &tx));
        let wait_control = || -> Result<()> {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                if matches!(
                    rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))?,
                    Event::Controls
                ) {
                    return Ok(());
                }
            }
        };
        wait_control()?;
        let paused = dir.join("paused");
        fs::write(&paused, b"")?;
        wait_control()?;
        fs::remove_file(paused)?;
        wait_control()?;
        fs::write(dir.join("stop"), b"")?;
        wait_control()?;
        drop(rx);
        fs::write(dir.join("quit"), b"")?;
        assert!(watcher.join().unwrap().is_err());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn deployment_and_rollback() -> Result<()> {
        let dir = env::temp_dir().join(format!("hue-deploy-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let source = dir.join("build.exe");
        let installed = dir.join("installed.exe");
        fs::write(&source, b"new")?;
        fs::write(&installed, b"old")?;
        let mut launches = Vec::new();
        let result = replace_monitor(
            &source,
            &installed,
            || Ok(true),
            |path| {
                let bytes = fs::read(path)?;
                launches.push(bytes.clone());
                ensure!(bytes != b"new", "Simulated startup failure");
                Ok(())
            },
        );
        assert!(result.is_err());
        assert_eq!(launches, [b"new", b"old"]);
        assert_eq!(fs::read(&installed)?, b"old");
        replace_monitor(
            &source,
            &installed,
            || Ok(true),
            |path| {
                assert_eq!(fs::read(path)?, b"new");
                Ok(())
            },
        )?;
        assert_eq!(fs::read_dir(&dir)?.count(), 2);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn encrypted_settings_round_trip() -> Result<()> {
        let plain = b"temporary test key".to_vec();
        let encrypted = protect(plain.clone(), true)?;
        assert_ne!(encrypted, plain);
        assert_eq!(protect(encrypted, false)?, plain);
        Ok(())
    }
    #[test]
    fn single_monitor_lock() -> Result<()> {
        let path = env::temp_dir().join(format!("hue-accent-{}.lock", std::process::id()));
        let first = fs::File::create_new(&path)?;
        first.try_lock()?;
        let second = fs::OpenOptions::new().write(true).open(&path)?;
        assert!(matches!(
            second.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(first);
        second.try_lock()?;
        drop(second);
        fs::remove_file(path)?;
        Ok(())
    }
}
