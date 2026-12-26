#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod tools;

use eframe::egui;
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use serde_json::{json, Value};
use std::{fs, path::PathBuf, process, sync::mpsc, thread};

const URL: &str = "http://127.0.0.1:8089/v1/chat/completions";

#[derive(Default)]
struct App {
    chats: Vec<Vec<Value>>,
    current: usize,
    input: String,
    status: String,
    reply: Option<mpsc::Receiver<(usize, Result<String, String>)>>,
    server: Option<process::Child>,
    cache: CommonMarkCache,
}

fn ask(mut messages: Vec<Value>, ws: PathBuf) -> Result<String, String> {
    let skip = messages.len().saturating_sub(20);
    messages.drain(..skip);
    messages.insert(0, json!({"role": "system", "content": "Kamu asisten pemecah masalah. Pakai alat untuk menghitung dan membaca file."}));
    // maksimal 5 putaran alat
    for _ in 0..5 {
        let r: Value = ureq::post(URL)
            .send_json(json!({"messages": messages, "tools": tools::spec()}))
            .map_err(|e| e.to_string())?
            .into_json()
            .map_err(|e| e.to_string())?;
        let msg = r["choices"][0]["message"].clone();
        let Some(calls) = msg["tool_calls"].as_array().cloned() else {
            return Ok(msg["content"].as_str().unwrap_or("").to_string());
        };
        messages.push(msg);
        for c in calls {
            let args = serde_json::from_str(c["function"]["arguments"].as_str().unwrap_or("{}")).unwrap_or_default();
            let out = tools::run(c["function"]["name"].as_str().unwrap_or(""), &args, &ws);
            messages.push(json!({"role": "tool", "tool_call_id": c["id"], "content": out}));
        }
    }
    Err("Terlalu banyak pemanggilan alat".into())
}

impl App {
    fn ws(&self) -> PathBuf {
        PathBuf::from(format!("data/ws/{}", self.current))
    }
    fn persist(&self) {
        let _ = fs::create_dir_all("data");
        if let Err(e) = fs::write("data/history.json", json!(self.chats).to_string()) {
            eprintln!("{e}");
        }
    }
    fn start_model(&mut self) {
        let Some(exe) = rfd::FileDialog::new().set_title("Pilih llama-server").pick_file() else { return };
        let Some(model) = rfd::FileDialog::new().add_filter("GGUF", &["gguf"]).pick_file() else { return };
        self.stop_model();
        match process::Command::new(exe).arg("-m").arg(model).args(["--port", "8089", "--jinja"]).spawn() {
            Ok(child) => {
                self.server = Some(child);
                self.status = "Model dimuat, tunggu sebentar".into();
            }
            Err(e) => self.status = e.to_string(),
        }
    }
    fn stop_model(&mut self) {
        if let Some(mut c) = self.server.take() {
            let _ = c.kill();
        }
    }
    fn send(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() || self.reply.is_some() {
            return;
        }
        self.input.clear();
        self.chats[self.current].push(json!({"role": "user", "content": text}));
        self.persist();
        let (tx, rx) = mpsc::channel();
        let (messages, ws, id) = (self.chats[self.current].clone(), self.ws(), self.current);
        thread::spawn(move || tx.send((id, ask(messages, ws))));
        self.reply = Some(rx);
        self.status = "Berpikir…".into();
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some((id, result)) = self.reply.as_ref().and_then(|r| r.try_recv().ok()) {
            self.reply = None;
            match result {
                Ok(t) => {
                    self.chats[id].push(json!({"role": "assistant", "content": t}));
                    self.status.clear();
                    self.persist();
                }
                Err(e) => self.status = e,
            }
        }
        if self.reply.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
        egui::SidePanel::left("side").show(ctx, |ui| {
            if ui.button("Chat baru").clicked() {
                self.chats.push(Vec::new());
                self.current = self.chats.len() - 1;
            }
            if ui.button("Muat model").clicked() {
                self.start_model();
            }
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (i, c) in self.chats.iter().enumerate().rev() {
                    let title: String = c.first().and_then(|m| m["content"].as_str()).unwrap_or("Chat baru").chars().take(24).collect();
                    if ui.selectable_label(i == self.current, title).clicked() {
                        self.current = i;
                    }
                }
            });
        });
        egui::TopBottomPanel::bottom("input").show(ctx, |ui| {
            ui.label(&self.status);
            ui.add(egui::TextEdit::multiline(&mut self.input).hint_text("Tulis masalah Anda…").desired_width(f32::INFINITY));
            ui.horizontal(|ui| {
                if ui.button("+ File / ZIP").clicked() {
                    if let Some(f) = rfd::FileDialog::new().pick_file() {
                        self.status = match tools::import(&f, &self.ws()) {
                            Ok(()) => "File ditambahkan".into(),
                            Err(e) => e.to_string(),
                        };
                    }
                }
                if ui.add_enabled(self.reply.is_none(), egui::Button::new("Kirim")).clicked() {
                    self.send();
                }
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                for (i, m) in self.chats[self.current].iter().enumerate() {
                    ui.strong(if m["role"] == "user" { "Anda" } else { "IA Assistant" });
                    ui.push_id(i, |ui| CommonMarkViewer::new().show(ui, &mut self.cache, m["content"].as_str().unwrap_or("")));
                    ui.add_space(12.0);
                }
            });
        });
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop_model();
    }
}

fn main() -> eframe::Result {
    let mut chats: Vec<Vec<Value>> = fs::read_to_string("data/history.json")
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if chats.is_empty() {
        chats.push(Vec::new());
    }
    let mut app = App::default();
    app.current = chats.len() - 1;
    app.chats = chats;
    eframe::run_native("IA Assistant", Default::default(), Box::new(|_| Ok(Box::new(app))))
}
