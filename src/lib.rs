use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpStream},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub struct Bridge {
    pub ip: Ipv4Addr,
    pub cert: Vec<u8>,
    pub key: String,
    pub ids: Vec<String>,
}
impl Bridge {
    pub fn request(&mut self, method: &str, path: &str, data: Value) -> Result<Value> {
        let t = Duration::from_secs(6);
        let tcp = TcpStream::connect_timeout(&(self.ip, 443).into(), t)?;
        tcp.set_read_timeout(Some(t))?;
        tcp.set_write_timeout(Some(t))?;
        // Pin the local bridge certificate before sending any credentials.
        let mut tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()?
            .connect(&self.ip.to_string(), tcp)?;
        let cert = tls
            .peer_certificate()?
            .context("Missing certificate")?
            .to_der()?;
        if self.cert.is_empty() && path == "/api" && self.key.is_empty() {
            self.cert = cert.clone()
        }
        ensure!(
            self.cert == cert,
            "Bridge certificate changed. Verify the IP and pair again."
        );
        let body = if data.is_null() {
            String::new()
        } else {
            data.to_string()
        };
        ensure!(
            !self.key.contains(['\r', '\n']) && !path.contains(['\r', '\n']),
            "Invalid request"
        );
        let auth = if self.key.is_empty() {
            String::new()
        } else {
            format!("hue-application-key: {}\r\n", self.key)
        };
        write!(
            tls,
            "{method} {path} HTTP/1.1\r\nHost: {}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.ip,
            body.len()
        )?;
        tls.flush()?;
        response(tls)
    }
    pub fn lights(&mut self) -> Result<Vec<Value>> {
        let v = self.request("GET", "/clip/v2/resource/light", Value::Null)?;
        Ok(v["data"]
            .as_array()
            .context("Missing lights")?
            .iter()
            .filter(|l| l["color"].is_object())
            .cloned()
            .collect())
    }
}
fn response(stream: impl Read) -> Result<Value> {
    let mut input = BufReader::new(stream.take(4194304));
    let mut lines = (&mut input).lines();
    let status = lines.next().context("No response")??;
    ensure!(
        status
            .split_whitespace()
            .nth(1)
            .is_some_and(|s| s.starts_with('2')),
        "{status}"
    );
    let (mut chunked, mut length) = (false, 4194304);
    for line in lines {
        let line = line?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            match k.to_lowercase().as_str() {
                "content-length" => length = v.trim().parse()?,
                "transfer-encoding" => chunked = v.trim().eq_ignore_ascii_case("chunked"),
                _ => {}
            }
        }
    }
    let v: Value = if chunked {
        serde_json::from_reader(chunked_transfer::Decoder::new(input))?
    } else {
        serde_json::from_reader(input.take(length))?
    };
    ensure!(
        v["errors"][0].is_null(),
        "{}",
        v["errors"][0]["description"]
    );
    Ok(v)
}
fn xy(rgb: u32, g: &Value) -> [f64; 2] {
    let [r, gc, b, _] = rgb.to_le_bytes().map(|n| {
        let v = n as f64 / 255.;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let x = 0.4124564 * r + 0.3575761 * gc + 0.1804375 * b;
    let y = 0.2126729 * r + 0.7151522 * gc + 0.072175 * b;
    let z = 0.0193339 * r + 0.119192 * gc + 0.9503041 * b;
    let s = x + y + z;
    let p = if s == 0. {
        [0.3127, 0.329]
    } else {
        [x / s, y / s]
    };
    if !g.is_object() {
        return p;
    }
    let [a, b, c] = ["red", "green", "blue"].map(|k| {
        [
            g[k]["x"].as_f64().unwrap_or_default(),
            g[k]["y"].as_f64().unwrap_or_default(),
        ]
    });
    let mut best = p;
    let mut distance = f64::INFINITY;
    let mut signs = 0;
    for ([u, v], [i, j]) in [(a, b), (b, c), (c, a)] {
        let (dx, dy) = (i - u, j - v);
        let cross = dx * (p[1] - v) - dy * (p[0] - u);
        if cross > 0. {
            signs |= 1
        }
        if cross < 0. {
            signs |= 2
        }
        let t = (((p[0] - u) * dx + (p[1] - v) * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
        let q = [u + t * dx, v + t * dy];
        let d = (q[0] - p[0]).hypot(q[1] - p[1]);
        if d < distance {
            distance = d;
            best = q
        }
    }
    if signs == 3 { best } else { p }
}
pub fn sync(
    lights: &[Value],
    ids: &[String],
    last: &mut HashMap<String, u32>,
    rgb: u32,
    mut send: impl FnMut(&str, Value) -> Result<()>,
) -> Result<()> {
    let mut result = Ok(());
    for id in ids {
        let Some(l) = lights.iter().find(|l| l["id"] == *id) else {
            last.remove(id);
            result = Err(anyhow::anyhow!("Missing light {id}"));
            continue;
        };
        if l["on"]["on"] != true {
            last.remove(id);
            continue;
        }
        if last.get(id) == Some(&rgb) {
            continue;
        }
        let [x, y] = xy(rgb, &l["color"]["gamut"]);
        match send(id, json!({"color":{"xy":{"x":x,"y":y}}})) {
            Ok(()) => {
                last.insert(id.clone(), rgb);
            }
            Err(e) => result = Err(e),
        }
    }
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn colors() {
        assert!((xy(255, &Value::Null)[0] - 0.64).abs() < 0.001);
        assert!((xy(0xff0000, &Value::Null)[1] - 0.06).abs() < 0.001);
        let g = json!({"red":{"x":0.5,"y":0},"blue":{"x":0,"y":0},"green":{"x":0,"y":0.5}});
        assert!((xy(255, &g).iter().sum::<f64>() - 0.5).abs() < 1e-6);
    }
    #[test]
    fn replies() {
        assert_eq!(
            response(
                &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n"[..]
            )
            .unwrap(),
            json!({})
        );
        assert!(response(&b"HTTP/1.1 403 Forbidden\r\n\r\n{}"[..]).is_err());
    }
    #[test]
    fn updates() {
        let mut last = HashMap::new();
        let mut count = 0;
        for (on, rgb, expected) in [
            (false, 1, 0),
            (true, 1, 1),
            (true, 1, 2),
            (true, 1, 2),
            (true, 2, 3),
            (false, 2, 3),
            (true, 2, 4),
        ] {
            let result = sync(
                &[
                    json!({"id":"a","on":{"on":on}}),
                    json!({"id":"b","on":{"on":true}}),
                ],
                &["a".into()],
                &mut last,
                rgb,
                |id, p| {
                    assert_eq!(id, "a");
                    assert_eq!(p.as_object().unwrap().len(), 1);
                    assert!(p["color"]["xy"].is_object());
                    count += 1;
                    ensure!(count != 1, "busy");
                    Ok(())
                },
            );
            assert_eq!(count, expected);
            assert_eq!(result.is_err(), expected == 1);
        }
    }
}
