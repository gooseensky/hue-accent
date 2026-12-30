use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, BufReader, Read},
    net::Ipv4Addr,
    sync::{Arc, OnceLock},
    time::Duration,
};

#[derive(Serialize, Deserialize)]
pub struct Bridge {
    pub ip: Ipv4Addr,
    pub cert: Vec<u8>,
    pub key: String,
    pub ids: Vec<String>,
}
#[derive(Deserialize)]
pub struct Light {
    pub id: String,
    pub mode: Option<String>,
    pub metadata: Metadata,
    pub on: Power,
    pub color: Color,
}
#[derive(Deserialize)]
pub struct Metadata {
    pub name: String,
}
#[derive(Deserialize)]
pub struct Power {
    pub on: bool,
}
#[derive(Deserialize)]
pub struct Color {
    #[serde(default)]
    pub gamut: Value,
}
#[derive(Deserialize)]
struct Reply<T> {
    errors: Vec<HueError>,
    data: Vec<T>,
}
#[derive(Deserialize)]
struct HueError {
    description: String,
}
#[derive(Deserialize)]
struct Resource {
    rid: String,
    rtype: String,
}

fn decode<T: DeserializeOwned>(reader: impl Read) -> Result<Vec<T>> {
    let reply: Reply<T> = serde_json::from_reader(reader.take(4194304))?;
    if let Some(error) = reply.errors.first() {
        anyhow::bail!("Hue: {}", error.description)
    }
    Ok(reply.data)
}
fn acknowledge(reader: impl Read, id: &str) -> Result<()> {
    let data = decode::<Resource>(reader)?;
    ensure!(
        data.iter().any(|r| r.rtype == "light" && r.rid == id),
        "Bridge did not confirm light {id}"
    );
    Ok(())
}
// First-use trust is restricted to pairing. Check every new TLS connection
// before handing the stream to the HTTP client, including reconnects.
struct Pinned {
    tls: native_tls::TlsConnector,
    cert: Arc<OnceLock<Vec<u8>>>,
}
impl ureq::TlsConnector for Pinned {
    fn connect(
        &self,
        name: &str,
        io: Box<dyn ureq::ReadWrite>,
    ) -> std::result::Result<Box<dyn ureq::ReadWrite>, ureq::Error> {
        let stream = self
            .tls
            .connect(name, io)
            .map_err(|e| io::Error::other(e.to_string()))?;
        let cert = stream
            .peer_certificate()
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("Missing certificate"))?
            .to_der()
            .map_err(io::Error::other)?;
        if self.cert.get_or_init(|| cert.clone()) != &cert {
            return Err(
                io::Error::other("Bridge certificate changed. Verify IP and pair again.").into(),
            );
        }
        Ok(Box::new(stream))
    }
}
#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    base: String,
    key: String,
}
impl Client {
    fn build(ip: Ipv4Addr, key: String, cert: Arc<OnceLock<Vec<u8>>>) -> Result<Self> {
        ensure!(ip.is_private(), "Expected a private IPv4 address");
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()?;
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(5))
            .timeout_read(Duration::from_secs(90))
            .timeout_write(Duration::from_secs(6))
            .tls_connector(Arc::new(Pinned { tls, cert }))
            .build();
        Ok(Self {
            agent,
            base: format!("https://{ip}"),
            key,
        })
    }
    pub fn new(b: &Bridge) -> Result<Self> {
        ensure!(
            !b.cert.is_empty() && !b.key.is_empty(),
            "Missing pairing information"
        );
        Self::build(
            b.ip,
            b.key.clone(),
            Arc::new(OnceLock::from(b.cert.clone())),
        )
    }
    pub fn pair(ip: Ipv4Addr) -> Result<Bridge> {
        let pin = Arc::new(OnceLock::new());
        let c = Self::build(ip, String::new(), pin.clone())?;
        let v: Value = c
            .agent
            .post(&format!("{}/api", c.base))
            .timeout(Duration::from_secs(8))
            .send_json(json!({"devicetype":"HueAccent#Windows"}))?
            .into_json()?;
        let key = v[0]["success"]["username"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Pairing failed. Press the bridge button and try again.")?
            .to_owned();
        Ok(Bridge {
            ip,
            key,
            cert: pin.get().context("Missing certificate")?.clone(),
            ids: vec![],
        })
    }
    fn request(&self, method: &str, path: &str) -> ureq::Request {
        self.agent
            .request(method, &format!("{}{path}", self.base))
            .set("hue-application-key", &self.key)
    }
    pub fn lights(&self) -> Result<Vec<Light>> {
        let response = self
            .request("GET", "/clip/v2/resource/light")
            .timeout(Duration::from_secs(7))
            .call()?;
        decode::<Value>(response.into_reader())?
            .into_iter()
            .filter(|v| v["color"].is_object())
            .map(|v| Ok(serde_json::from_value(v)?))
            .collect()
    }
    pub fn set(&self, id: &str, data: Value) -> Result<()> {
        let response = self
            .request("PUT", &format!("/clip/v2/resource/light/{id}"))
            .timeout(Duration::from_secs(7))
            .send_json(data)?;
        ensure!(
            response.status() == 200,
            "Unexpected HTTP status {}",
            response.status()
        );
        acknowledge(response.into_reader(), id)
    }
    pub fn events(&self, mut notify: impl FnMut(Option<String>) -> Result<()>) -> Result<()> {
        let response = self
            .request("GET", "/eventstream/clip/v2")
            .set("Accept", "text/event-stream")
            .call()?;
        ensure!(
            response.status() == 200 && response.content_type() == "text/event-stream",
            "Event stream unavailable"
        );
        notify(None)?;
        let mut reader = BufReader::new(response.into_reader());
        loop {
            let mut line = String::new();
            let n = (&mut reader).take(1048576).read_line(&mut line)?;
            ensure!(n > 0 && n < 1048576, "Event stream interrupted");
            if let Some(data) = line.strip_prefix("data:") {
                for id in light_events(data)? {
                    notify(Some(id))?;
                }
            }
        }
    }
}
fn light_events(data: &str) -> Result<Vec<String>> {
    let events: Vec<Value> = serde_json::from_str(data)?;
    Ok(events
        .iter()
        .flat_map(|e| e["data"].as_array().into_iter().flatten())
        .filter(|v| v["type"] == "light" && (v["on"]["on"].is_boolean() || v["mode"].is_string()))
        .filter_map(|v| v["id"].as_str().map(String::from))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_write() {
        for bad in [
            r#"{}"#,
            r#"{"errors":[],"data":[]}"#,
            r#"{"errors":[{"description":"busy"}],"data":[{"rid":"a","rtype":"light"}]}"#,
            r#"{"errors":[],"data":[{"rid":"b","rtype":"light"}]}"#,
        ] {
            assert!(acknowledge(bad.as_bytes(), "a").is_err())
        }
        assert!(
            acknowledge(
                br#"{"errors":[],"data":[{"rid":"a","rtype":"light"}]}"#.as_slice(),
                "a"
            )
            .is_ok()
        )
    }
    #[test]
    fn ignore_color_echoes() {
        let data = r#"[{"data":[
            {"type":"light","id":"a","color":{}},
            {"type":"light","id":"b","on":{"on":false}},
            {"type":"light","id":"c","mode":"streaming"},
            {"type":"light","id":"d","mode":"normal"}
        ]}]"#;
        assert_eq!(light_events(data).unwrap(), ["b", "c", "d"]);
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use std::{io::Write, net::TcpListener, thread};

    // Keep requests on one local socket to exercise the actual client pool.
    #[test]
    fn bridge_round_trip() -> Result<()> {
        let server = TcpListener::bind("127.0.0.1:0")?;
        let client = Client {
            base: format!("http://{}", server.local_addr()?),
            agent: ureq::AgentBuilder::new().redirects(0).build(),
            key: "test-key".into(),
        };
        let task = thread::spawn(move || -> Result<()> {
            let (mut socket, _) = server.accept()?;
            socket.set_read_timeout(Some(Duration::from_secs(5)))?;
            let mut reader = BufReader::new(socket.try_clone()?);
            for (method, reply) in [
                (
                    "GET /clip/v2/resource/light ",
                    r#"{"errors":[],"data":[{"id":"desk","metadata":{"name":"Desk"},"on":{"on":true},"color":{}},{"id":"white"}]}"#,
                ),
                (
                    "PUT /clip/v2/resource/light/desk ",
                    r#"{"errors":[],"data":[{"rtype":"light","rid":"desk"}]}"#,
                ),
                (
                    "PUT /clip/v2/resource/light/desk ",
                    r#"{"errors":[],"data":[{"rtype":"light","rid":"other"}]}"#,
                ),
                (
                    "PUT /clip/v2/resource/light/desk ",
                    r#"{"errors":[{"description":"busy"}],"data":[]}"#,
                ),
            ] {
                let mut first = String::new();
                reader.read_line(&mut first)?;
                assert!(first.starts_with(method));
                let mut key = false;
                let mut len = 0;
                for line in (&mut reader).lines() {
                    let line = line?.to_lowercase();
                    if line.is_empty() {
                        break;
                    }
                    key |= line == "hue-application-key: test-key";
                    if let Some(size) = line.strip_prefix("content-length: ") {
                        len = size.parse()?
                    }
                }
                assert!(key);
                let mut body = vec![0; len];
                reader.read_exact(&mut body)?;
                if method.starts_with("PUT") {
                    assert_eq!(
                        serde_json::from_slice::<Value>(&body)?,
                        json!({"color":{"xy":{"x":0.2,"y":0.3}}})
                    )
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                )?;
            }
            Ok(())
        });
        let lights = client.lights()?;
        assert_eq!(lights.len(), 1);
        let write = || client.set(&lights[0].id, json!({"color":{"xy":{"x":0.2,"y":0.3}}}));
        write()?;
        assert!(write().is_err());
        assert!(write().is_err());
        task.join().unwrap()
    }
}
