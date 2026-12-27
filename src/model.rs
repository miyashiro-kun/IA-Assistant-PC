use crate::tools;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{atomic::{AtomicBool, Ordering}, mpsc::Sender, Arc, Mutex};
use std::{fs, path::Path, path::PathBuf, thread, time::Duration};

pub const URL: &str = "http://127.0.0.1:8089/v1/chat/completions";

pub enum Ev {
    Token(String),
    Done(Result<(), String>),
}

fn base64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() * 4 / 3 + 4);
    for c in data.chunks(3) {
        let n = c.iter().enumerate().fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= c.len() { T[(n >> (18 - 6 * i)) as usize & 63] as char } else { '=' });
        }
    }
    out
}

// gambar disimpan sebagai path di riwayat, diubah ke base64 saat dikirim
fn wire(m: &Value) -> Value {
    let text = m["content"].as_str().unwrap_or("");
    match m["image"].as_str().and_then(|p| fs::read(p).ok().map(|d| (p, d))) {
        Some((p, data)) => {
            let kind = if p.to_lowercase().ends_with("png") { "png" } else { "jpeg" };
            json!({"role": m["role"], "content": [{"type": "text", "text": text},
                {"type": "image_url", "image_url": {"url": format!("data:image/{kind};base64,{}", base64(&data))}}]})
        }
        None => json!({"role": m["role"], "content": text}),
    }
}

pub fn ask(history: Vec<Value>, system: String, js: bool, ws: PathBuf, stop: Arc<AtomicBool>, tx: Sender<Ev>) {
    let result = run(history, system, js, &ws, &stop, &tx);
    let _ = tx.send(Ev::Done(result));
}

fn run(history: Vec<Value>, system: String, js: bool, ws: &Path, stop: &AtomicBool, tx: &Sender<Ev>) -> Result<(), String> {
    let skip = history.len().saturating_sub(20);
    let mut messages = vec![json!({"role": "system", "content": system})];
    messages.extend(history[skip..].iter().map(wire));
    for _ in 0..6 {
        let body = json!({"messages": messages, "tools": tools::spec(js), "stream": true});
        let mut tries = 0;
        let response = loop {
            if stop.load(Ordering::Relaxed) { return Ok(()); }
            match ureq::post(URL).send_json(body.clone()) {
                Ok(r) => break r,
                // server masih memuat model
                Err(ureq::Error::Status(503, _)) | Err(ureq::Error::Transport(_)) if tries < 600 => tries += 1,
                Err(ureq::Error::Status(code, r)) => return Err(format!("Server {code}: {}", r.into_string().unwrap_or_default())),
                Err(e) => return Err(e.to_string()),
            }
            thread::sleep(Duration::from_secs(1));
        };
        // (id, nama, argumen) dikumpulkan dari potongan stream
        let mut calls: Vec<(String, String, String)> = Vec::new();
        for line in BufReader::new(response.into_reader()).lines() {
            if stop.load(Ordering::Relaxed) { return Ok(()); }
            let line = line.map_err(|e| e.to_string())?;
            let Some(data) = line.strip_prefix("data: ") else { continue };
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            let delta = &v["choices"][0]["delta"];
            if let Some(t) = delta["content"].as_str() {
                if tx.send(Ev::Token(t.into())).is_err() { return Ok(()); }
            }
            for c in delta["tool_calls"].as_array().into_iter().flatten() {
                let i = c["index"].as_u64().unwrap_or(0) as usize;
                if i > 16 { continue; }
                while calls.len() <= i { calls.push(Default::default()); }
                calls[i].0.push_str(c["id"].as_str().unwrap_or(""));
                calls[i].1.push_str(c["function"]["name"].as_str().unwrap_or(""));
                calls[i].2.push_str(c["function"]["arguments"].as_str().unwrap_or(""));
            }
        }
        if calls.is_empty() { return Ok(()); }
        let list: Vec<Value> = calls.iter().map(|(id, n, a)| json!({"id": id, "type": "function", "function": {"name": n, "arguments": a}})).collect();
        messages.push(json!({"role": "assistant", "content": "", "tool_calls": list}));
        for (id, name, args) in calls {
            let args = serde_json::from_str(&args).unwrap_or_default();
            let out = if name == "run_js" && !js { "Error: JavaScript dimatikan".into() } else { tools::run(&name, &args, ws) };
            messages.push(json!({"role": "tool", "tool_call_id": id, "content": out}));
        }
    }
    Err("Terlalu banyak pemanggilan alat".into())
}

pub fn files(id: &str) -> [PathBuf; 2] {
    [format!("data/models/{id}.gguf").into(), format!("data/models/{id}.mmproj.gguf").into()]
}

pub fn download(id: &'static str, progress: Arc<Mutex<String>>, stop: Arc<AtomicBool>) {
    thread::spawn(move || {
        let base = format!("https://huggingface.co/NobodyWho/Google_Gemma4-{id}-GGUF/resolve/main");
        let urls = [format!("{base}/gemma-4-{id}-it-Q4_K_M.gguf"), format!("{base}/mmproj-BF16.gguf")];
        let result = urls.iter().zip(files(id)).enumerate().try_for_each(|(n, (url, dest))| fetch(url, &dest, &stop, |p| {
            *progress.lock().unwrap() = format!("Mengunduh {id}, file {} dari 2: {p}%", n + 1);
        }));
        *progress.lock().unwrap() = match result {
            Ok(()) => format!("{id} selesai diunduh"),
            Err(e) => format!("Gagal: {e}"),
        };
    });
}

// bisa dilanjutkan lewat file .part
fn fetch(url: &str, dest: &Path, stop: &AtomicBool, report: impl Fn(u64)) -> Result<(), String> {
    let e = |e: std::io::Error| e.to_string();
    if dest.exists() { return Ok(()); }
    fs::create_dir_all("data/models").map_err(e)?;
    let part = dest.with_extension("part");
    let mut have = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut req = ureq::get(url);
    if have > 0 { req = req.set("Range", &format!("bytes={have}-")); }
    let r = req.call().map_err(|e| e.to_string())?;
    if r.status() != 206 { have = 0; }
    let total = have + r.header("Content-Length").and_then(|s| s.parse::<u64>().ok()).ok_or("ukuran tidak diketahui")?;
    let mut out = fs::OpenOptions::new().create(true).write(true).append(have > 0).truncate(have == 0).open(&part).map_err(e)?;
    let mut input = r.into_reader();
    let mut buf = vec![0; 1 << 20];
    loop {
        if stop.load(Ordering::Relaxed) { return Err("dibatalkan".into()); }
        let n = input.read(&mut buf).map_err(e)?;
        if n == 0 { break; }
        out.write_all(&buf[..n]).map_err(e)?;
        have += n as u64;
        report(have * 100 / total.max(1));
    }
    if have != total { return Err("unduhan terputus, tekan Unduh lagi".into()); }
    fs::rename(part, dest).map_err(e)
}
