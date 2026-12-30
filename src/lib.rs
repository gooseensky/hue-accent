pub mod hue;
use anyhow::Result;
use hue::Light;
use serde_json::{Value, json};
use std::collections::HashMap;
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
/// Apply the accent and return the number of selected lights reserved by Hue Sync.
pub fn sync(
    lights: &[Light],
    ids: &[String],
    last: &mut HashMap<String, u32>,
    rgb: u32,
    mut send: impl FnMut(&str, Value) -> Result<()>,
) -> Result<usize> {
    let mut streaming = 0;
    let mut result = Ok(());
    for id in ids {
        let Some(l) = lights.iter().find(|l| l.id == *id) else {
            last.remove(id);
            result = Err(anyhow::anyhow!("Missing light {id}"));
            continue;
        };
        if l.mode.as_deref() == Some("streaming") {
            // Forget the previous accent so even an unchanged color is restored.
            last.remove(id);
            streaming += 1;
            continue;
        }
        if !l.on.on {
            last.remove(id);
            continue;
        }
        if last.get(id) == Some(&rgb) {
            continue;
        }
        let [x, y] = xy(rgb, &l.color.gamut);
        match send(id, json!({"color":{"xy":{"x":x,"y":y}}})) {
            Ok(()) => {
                last.insert(id.clone(), rgb);
            }
            Err(e) => {
                last.remove(id);
                result = Err(e);
            }
        }
    }
    result.map(|()| streaming)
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
    fn light(id: &str, on: bool) -> Light {
        serde_json::from_value(
            json!({"id":id,"on":{"on":on},"color":{},"metadata":{"name":"desk"}}),
        )
        .unwrap()
    }
    #[test]
    fn entertainment_handoff() {
        let ids = ["desk".into(), "screen".into()];
        for current in [1, 2] {
            let mut last = HashMap::new();
            let mut writes = vec![];
            let mut refresh = |mode: &str, on, rgb| {
                let mut screen = light("screen", on);
                screen.mode = Some(mode.into());
                sync(
                    &[light("desk", true), screen],
                    &ids,
                    &mut last,
                    rgb,
                    |id, _| {
                        if id == "screen" {
                            assert!(on && mode == "normal");
                        }
                        writes.push((id.to_owned(), rgb));
                        Ok(())
                    },
                )
                .unwrap()
            };
            assert_eq!(refresh("normal", true, 1), 0);
            assert_eq!(refresh("streaming", true, 1), 1);
            assert_eq!(refresh("streaming", true, current), 1);
            assert_eq!(refresh("normal", current == 1, current), 0);
            assert_eq!(refresh("normal", true, current), 0);
            assert_eq!(refresh("normal", true, current), 0);
            let mut expected = vec![("desk".into(), 1), ("screen".into(), 1)];
            if current != 1 {
                expected.push(("desk".into(), current));
            }
            expected.push(("screen".into(), current));
            assert_eq!(writes, expected);
        }
    }
    #[test]
    fn lost_reply() {
        let mut last = HashMap::new();
        let mut sent = vec![];
        for rgb in [1, 2, 1] {
            let result = sync(
                &[light("a", true)],
                &["a".into()],
                &mut last,
                rgb,
                |_, _| {
                    sent.push(rgb);
                    anyhow::ensure!(rgb != 2, "response lost");
                    Ok(())
                },
            );
            assert_eq!(result.is_err(), rgb == 2);
        }
        assert_eq!(sent, [1, 2, 1]);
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
                &[light("a", on), light("b", true)],
                &["a".into()],
                &mut last,
                rgb,
                |id, p| {
                    assert_eq!(id, "a");
                    assert_eq!(p.as_object().unwrap().len(), 1);
                    assert!(p["color"]["xy"].is_object());
                    count += 1;
                    anyhow::ensure!(count != 1, "busy");
                    Ok(())
                },
            );
            assert_eq!(count, expected);
            assert_eq!(result.is_err(), expected == 1);
        }
    }
}
