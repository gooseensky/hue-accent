use anyhow::{Context, Result, ensure};
use hue_accent::{Bridge, sync};
use serde_json::json;
use std::{
    env, fs, io, net::Ipv4Addr, os::windows::process::CommandExt, process::Command, thread::sleep,
    time::Duration,
};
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
    let mut pair = true;
    if fs::exists(CONFIG)? {
        println!("{}", fs::read_to_string("status.txt").unwrap_or_default());
        match ask("1 Choose lights or resume   2 Pair again   3 Stop and forget   Enter Exit")?
            .as_str()
        {
            "1" => pair = false,
            "2" => {}
            "3" => {
                if let Err(e) = run.delete_value("HueAccentRust") {
                    if e.kind() != io::ErrorKind::NotFound {
                        return Err(e.into());
                    }
                }
                fs::remove_file(CONFIG)?;
                println!("Sync will stop after the current check.");
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
    let mut bridge = if pair {
        let ip: Ipv4Addr =
            ask("On a trusted network, enter the Hue Bridge IPv4 address")?.parse()?;
        ensure!(ip.is_private(), "Expected a private IPv4 address");
        let mut b = Bridge {
            ip,
            cert: vec![],
            key: String::new(),
            ids: vec![],
        };
        ask("Press the bridge button, then press Enter within 30 seconds.")?;
        let r = b.request("POST", "/api", json!({"devicetype":"HueAccent#Windows"}))?;
        b.key = r[0]["success"]["username"]
            .as_str()
            .context("Pairing failed. Check the bridge button and try again.")?
            .into();
        b
    } else {
        load()?
    };
    let lights = bridge.lights()?;
    ensure!(!lights.is_empty(), "No color lights found");
    for (i, l) in lights.iter().enumerate() {
        println!("{}  {}", i + 1, l["metadata"]["name"])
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
        bridge
            .ids
            .push(lights[i - 1]["id"].as_str().context("Missing ID")?.into())
    }
    bridge.ids.sort();
    bridge.ids.dedup();
    accent()?;
    if !ask("Start sync now and at sign-in? [y/N]")?.eq_ignore_ascii_case("y") {
        return Ok(());
    }
    let exe = env::current_exe()?;
    fs::write("bridge.tmp", protect(serde_json::to_vec(&bridge)?, true)?)?;
    fs::rename("bridge.tmp", CONFIG)?;
    run.set_value("HueAccentRust", &format!("\"{}\" --monitor", exe.display()))?;
    Command::new(exe)
        .arg("--monitor")
        .creation_flags(0x08000000)
        .spawn()?;
    println!("Enabled. Open again for status or to stop.");
    Ok(())
}
fn accent() -> Result<u32> {
    let k = RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Microsoft\Windows\DWM")?;
    Ok(k.get_value::<u32, _>("AccentColor")? & 0xffffff)
}
fn monitor() -> Result<()> {
    let lock = fs::File::create("monitor.lock")?;
    if lock.try_lock().is_err() {
        return Ok(());
    }
    let mut last = Default::default();
    let mut previous = Vec::new();
    while fs::exists(CONFIG)? {
        let mut check = || -> Result<String> {
            let data = fs::read(CONFIG)?;
            if data != previous {
                last = std::collections::HashMap::new();
                previous = data
            }
            let mut b: Bridge = serde_json::from_slice(&protect(previous.clone(), false)?)?;
            let rgb = accent()?;
            let lights = b.lights()?;
            sync(&lights, &b.ids.clone(), &mut last, rgb, |id, p| {
                let result = b.request("PUT", &format!("/clip/v2/resource/light/{id}"), p);
                sleep(Duration::from_millis(110));
                result.map(|_| ())
            })?;
            let [r, g, b, _] = rgb.to_le_bytes();
            Ok(format!(
                "Monitoring #{r:02X}{g:02X}{b:02X} | {} lights on",
                last.len()
            ))
        };
        fs::write("status.txt", check().unwrap_or_else(|e| format!("{e:#}")))?;
        sleep(Duration::from_secs(4))
    }
    Ok(())
}
pub fn run() {
    let background = env::args().nth(1).as_deref() == Some("--monitor");
    if background {
        unsafe {
            FreeConsole();
        }
    }
    let result = (|| -> Result<()> {
        let dir =
            std::path::PathBuf::from(env::var_os("LOCALAPPDATA").context("Missing LOCALAPPDATA")?)
                .join("HueAccentRust");
        fs::create_dir_all(&dir)?;
        env::set_current_dir(dir)?;
        if background { monitor() } else { setup() }
    })();
    if !background {
        if let Err(e) = result {
            println!("Error: {e:#}")
        }
        let _ = ask("Press Enter to close.");
    }
}
